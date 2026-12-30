# Agent Note: CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约

Status: implemented

## Problem

第三批之前仓库只有 `.github/workflows/ci.yml` 里一个 22 行的 `test` job（`windows-latest` 上裸跑 `cargo test --workspace`，连 `--locked` 都没有），存在五个工程化缺口：

1. 没有 `cargo fmt --check`、`cargo clippy` 门禁。实测仓库累积了 66 条 clippy 警告（`clippy` 默认退出码仍为 0），其中包含 4 处测试里 `MutexGuard` 跨 `.await` 持有（`await_holding_lock`），代码格式也从未统一格式化。
2. `workspace-and-storage` 规格规定的依赖边界（`core`/`storage` 不依赖 `rune`/`antd-rune`、`app` 不直接依赖 `reqwest`/`rusqlite`）只靠人工 review 或临时命令检查；第二批之前 `app` 就偷偷直接依赖了 `reqwest` 和 `zip` 很久没人发现。没有 RustSec 漏洞审计（`cargo audit`）。
3. 纯逻辑 crate（`english-core`、`english-storage`、`english-ai`）没有任何非 Windows 平台测试覆盖（它们本身零 UI/原生音频依赖，在 Linux 本地全绿，见 [Linux 无头 Player 的 GStreamer 运行时与插件路径配置](../testing/2026-12-28-linux-headless-player-gstreamer-runtime.md)），Windows 特有回归之外的平台行为无 CI 保护。
4. Release 打包出来的 `english-studio.exe` 文件名不体现版本，`Cargo.toml` workspace 版本长期停留在 `0.1.0`，即使推 `v0.3.0` tag，exe 内部也没有写入对应 `FileVersion`/`ProductVersion`（Windows 资源管理器「属性 → 详细信息」版本为空或是 Cargo 默认 0.1.0，用户无法分辨手里装的是哪个 Release）。

> **部分取代提示（历史 `## Decision` 保留原记录）**：本条 `test-cross` 的 macOS 标签后来先后经仓库作者指令改为仅 ARM 架构（见 [CI 跨平台测试 macOS 仅使用 ARM 架构运行器](../../implemented/process/2026-12-29-ci-macos-arm-only-per-human-request.md)）及因托管 ARM64 池持续排队超时而彻底移除 macOS、仅保留 `ubuntu-latest`（见 [CI 跨平台测试移除 macOS，仅保留 Windows 全量与 Ubuntu POSIX 测试](../../implemented/process/2026-12-30-ci-drop-macos-from-test-cross.md)）；下方 `## Decision` 中关于 `macos-15-intel` 的描述保留为历史决策记录，其余 CI 门禁与矩阵规则仍现行有效。

## Decision

1. **`cargo clippy --workspace --all-targets -- -D warnings` 在仓库内清零，并先审后改**：
   - 优先用 `cargo clippy --fix` 处理机器可安全应用的机械建议，再逐条处理剩余 29 条（不全局 `allow`）：
     - 4 处测试 `await_holding_lock`：原来 `let req_body = &captured.lock().unwrap()[0].1;` 的引用绑定延长了 MutexGuard 临时生命周期跨过后面的 `.await`，改为 `.clone()` 出 `String` 立即释放锁，或将紧邻的断言（≤5 行、无其他 `let`）收进独立 `{ ... }` 块作用域结束守卫——修真实锁生命周期而非加 allow（实现中曾因跨行正则匹配过宽误包了上百行导致变量出界，已通过解包恢复并收紧匹配范围修正）。
     - 测试 `field_reassign_with_default` 改写为 `LearnerProfile { field: ..., ..LearnerProfile::default() }` 字面量（后续仍有字段改动的保留 `mut`）。
     - 5 处手写 `if x == 0 { default } else { (a*100)/x }` 除法收敛为 `english_core::percent_ratio(num, den, empty_default)`（内部用 `(num * 100).checked_div(den).unwrap_or(empty_default)` 天然不被 `manual_checked_ops` 命中）。
     - 4 处复杂集合/闭包类型用函数内局部 `type` 别名命名（如 `PairRankKey`、`MissedAgg`、`WordbookSelector`、`ProgressSaveArgs`）；`library.rs` 用 `sort_by_key(|ws| Reverse(ws.updated_at))`；`profile.rs` 合并两个完全相同的 `if` 分支体（`cond1 || cond2`）。
     - 确属 API 形态取舍的少数函数/方法/函数加**单点** `#[allow(...)]` 并写一行理由注释：`too_many_arguments` 仅用于纯聚合切片参数函数（`compute_study_stats_with_boundary`、`compute_daily_goal_progress_with_boundary`）、单事务多表合并内部函数 `upsert_v2_backup_rows` 与行内 token 渲染函数 `render_clickable_line`；`should_implement_trait` 仅用于 `MinimalPairSession::next(&mut self) -> bool`（返回是否还有下一题的游标推进而非 `Iterator`）；`arc_with_non_send_sync` 加在 `AppState::build` 函数上（音频播放器所有权在 UI 线程，但 `Arc<Mutex<...>>` 结构布局保持一致）。
   - 全量执行一次 `cargo fmt --all` 使整个仓库满足 `cargo fmt --all -- --check`（之后新增代码同样格式化）。
2. **`.github/workflows/ci.yml` 六个 job 与权限收紧（`permissions: contents: read`）**：
   - 工作流级并发取消：`concurrency: { group: ci-${{ github.workflow }}-${{ github.ref }}, cancel-in-progress: true }`——同一 PR 的新 push 或 `main` 新提交立即取消同分支正在运行/排队的旧 CI 运行，避免过期任务（尤其排队中的 macOS job）占用 runner 配额与队列位置；`pull_request` 的 `github.ref`（`refs/pull/N/merge`）与 push 的 `refs/heads/...` 天然隔离互不取消。
   - `fmt`（`ubuntu-latest`）：`rustfmt` 组件，`cargo fmt --all -- --check`。
   - `clippy`（`windows-latest`）：`clippy` 组件，`cargo clippy --workspace --all-targets --locked -- -D warnings`（在 Windows runner 上同时覆盖 `#[cfg(windows)]` 代码与 `winresource` 构建脚本分支的 lint；优化报告曾建议移到 `ubuntu-latest` 提速，本批审计后明确保留在 Windows，理由见下方 Alternatives 新增条）。
   - `boundaries`（`ubuntu-latest`）：运行仓库脚本 `python3 scripts/verify-workspace-boundaries.py`（Python 3 在所有 GitHub runner 预装，跨平台本地与 CI 同一套断言）。脚本通过 `cargo metadata --locked` 与 `cargo tree --locked`（不需编译原生 UI/GStreamer 库）断言：
     - `english-core` 与 `english-storage` 在 normal/build 依赖的直接列表与传递 `cargo tree` 中均不含 `rune`、`rune-*`、`antd-*`/`antd-rune`；
     - `english-app` 在 `kind == None` 的普通直接依赖与 `cargo tree --edges normal --depth 1` 顶行中均不含 `rusqlite`、`reqwest`、`zip`（它们的测试 dev-dependencies 允许含 `zip`/`rusqlite` 用于构造测试夹具；`reqwest` 连 dev-deps 也移除）；
     - 扫描 `crates/app/src/**/*.rs`（去掉 `//` 注释后）禁止出现 `reqwest`、`rusqlite` 或 `zip::` 字样；
     - 校验 `crates/{core,storage,audio,ai}/src/lib.rs` 前 600 字节含 `#![forbid(unsafe_code)]`。任何一条违反立即非零退出并列出具体路径。
   - `test-cross`（矩阵 `[ubuntu-latest, macos-15-intel]`，`fail-fast: false`，`timeout-minutes: 20`）：macOS 标签固定为 **`macos-15-intel`（Intel x64 标准池）** 而不用 `macos-latest` 或 `macos-15`——实测与查证 GitHub 官方 runner 文档发现当前标准 `macos-latest`/`macos-15`/`macos-26` 全部是 **arm64**（M1）标签，共享同一个拥堵的 arm64 runner 池（PR #1 的 `macos-latest` 多次排队 10–15 分钟未分配 runner 被取消；本批 PR #3 首轮 `macos-15` 同样排队 15 分 14 秒未获 runner 被取消，注解明确给出 `The job was not acquired by Runner of type hosted` 与 `Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times`）。因此固定到标准 Intel 池 `macos-15-intel` 才能真正绕开 arm64 容量瓶颈；`test-cross` 只跑 `cargo test --locked -p english-core -p english-storage -p english-ai`（这三个 crate 零 `rune`/GStreamer 动态加载依赖，纯逻辑与 SQLite/子进程测试在 Intel macOS Darwin 与 arm64 无差别覆盖，且同样已在 x86_64 的 Ubuntu 与 Windows 运行，macOS 覆盖目的是验证 Darwin 平台而非特定 CPU 指令集）。`timeout-minutes: 20` 只计 runner 开始执行后的时长（正常约 2 分钟跑完），20 分钟绰绰有余。
   - `audit`（`ubuntu-latest`）：用 `taiki-e/install-action@v2`（预编译二进制秒级安装，不在 CI 里源码编译几分钟 `cargo-audit`）安装 `cargo-audit` 后运行 `cargo audit`，RustSec 漏洞阻断合并。`zip` 使用主版本 `9`（`default-features = false, features = ["deflate"]`，锁文件钉 `9.10.1`），修复 `zip 2.6.1` 触发的 6 条 RustSec 提取安全公告（RUSTSEC-2026-0367/0368/0369/0429/0545/0548；最低修复线 `>=9.0.5`）；`chrono` 的 `RUSTSEC-2026-0543`（unmaintained）仅为 allowed warning 不阻断。`zip 9` 的读取契约变化：`ZipFile::name()` 返回 `ZipResult<Cow<str>>`（调用方 `backup.rs`/`asr_install.rs`/`ecdict.rs` 映射错误后 `?`，`phoneme_audio.rs` 与测试 `v6_tts_and_deletion.rs` 处理 `Result`），`by_index`/`by_name` 在打开条目时强制拒绝中央目录重名条目并校验本地头与中央目录头一致性（不匹配返回 `ZipError::InvalidArchive`），在我们的 `is_symlink()`/`safe_archive_name`/`enclosed_name` 白名单审查之上提供底层防御。
   - `test`（`windows-latest`，`needs: [fmt, clippy, boundaries]`）：保留原全工作区 Windows 测试，命令为 `cargo test --workspace --locked --no-fail-fast`（锁定依赖可重现；`--no-fail-fast` 保证单个测试目标失败时仍跑完其余测试目标——曾因默认 fail-fast 在 `v11_offline_asr_install` 处提前中止，连续掩盖其后的 `v12`–`v15`、`v2`–`v9` 及 `english-audio`/`english-core`/`english-storage` 测试结果；任一测试失败整体退出码仍为非零、照常阻断）。前置门禁 `fmt`/`clippy`/`boundaries` 仍在 `needs` 中快速失败节省 Windows runner 时间。`verify-notes.yml` 保持独立运行既有 Agent Notes 三线门禁。
3. **Release 标签版本单一来源与 Windows `FileVersion`/`ProductVersion` 双层嵌入**：
   - `crates/app/build.rs` 重构为即使 `icon.ico` 缺失也在 Windows 上调用 `res.compile()`（原版只在 icon 存在时才 compile 资源！），并通过纯函数 `parse_numeric_triplet(&CARGO_PKG_VERSION)`（剥 `v` 前缀、`-`/`+` 后缀、每段夹取到 `0..=65535`）与 `pack_four_u16` 计算 `(major<<48)|(minor<<32)|(patch<<16)|0` 传给 `winresource::VersionInfo::{FILEVERSION, PRODUCTVERSION}`（`set_version_info` 接受按 `MAJOR<<48...` 打包的 `u64`——已核对 `winresource 0.1.34` 源码 `write_resource_file` 确实右移生成 `FILEVERSION a,b,c,d`），同时 `.set("FileVersion", "X.Y.Z.0")` 与 `.set("ProductVersion", "X.Y.Z")` 写 StringFileInfo 可读字符串，加 `cargo:rerun-if-env-changed=CARGO_PKG_VERSION`。纯函数解析与位打包用 `rustc --test crates/app/build.rs` 在 Linux 本地实测通过（单测不进正常 build script 编译）。
   - `release.yml` 在 toolchain/cache 之后、测试与构建之前新增 `id: release_version` 的 `pwsh` 步骤：
     - 若 `github.ref` 以 `refs/tags/v` 开头（push tag 触发）：强制校验 tag 匹配 `^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$`（拒绝 `v1.2`、`vfoo` 或非法字符，不匹配直接 `throw` 失败）；取去掉前导 `v` 的版本号。
     - 若 `workflow_dispatch` 手动触发（非 tag ref）：沿用根 `Cargo.toml` 里现有的 workspace 版本号（不强求伪造 tag）。
     - 用 .NET `[System.Text.RegularExpressions.Regex]::new('(?m)^version = "[^"]+"').Replace($raw, "version = \`"$version\`"", 1)` 只替换 workspace 根 `Cargo.toml` `[workspace.package]` 的 `version` 行（各子 crate 都是 `version.workspace = true` 自动继承），用 **UTF-8 无 BOM** `[System.IO.File]::WriteAllText` 写回（防止 PowerShell `Set-Content` 默认编码写入 BOM 导致 TOML 解析报错），并通过 `GITHUB_OUTPUT` 输出 `version` 与 `core_version`（去 `-` 后缀部分）供后续步骤引用。
     - 因为改了 `Cargo.toml` 的 workspace 包版本而 `Cargo.lock` 中 workspace 成员版本还记录旧值，后续测试/构建**有意不带 `--locked`**（`cargo test --workspace` / `cargo build --release -p english-app`），让 Cargo 在临时 CI 工作区自动把 workspace 成员版本号同步进锁文件，第三方依赖版本仍按锁文件保持不变。版本改动只存在于 CI runner 临时文件系统，不回写仓库分支。
   - 构建后新增 `Verify Windows exe version metadata` 步骤：检查 `english-studio.exe` 存在且非空，用 PowerShell `(Get-Item ...).VersionInfo` 读取 Windows 资源 `FileVersion` 与 `ProductVersion`，断言非空且 `ProductVersion` 以 `core_version` 开头、`FileVersion` 以 `"$core_version.0"` 开头（不一致直接失败，阻止发布无版本或错版本的 exe）。
   - 打包步骤保留原有 README/LICENSE/两份 `NOTICE.md`、SHA-256 `.sha256` 文件、`upload-artifact` 与 tag 下 `softprops/action-gh-release`（`generate_release_notes: true`），额外在压缩后校验 zip 大于 1 MiB（防止空包/路径错误静默发布）。

## Alternatives considered

- **clippy 门禁在 CI 设为 `continue-on-error: true` 或只在改动行上跑 clippy** — 最强论据是无需一次性清理 66 条历史警告就能立刻加进 workflow；但不阻断的 warning job 几天内就会被开发者忽略，形同虚设，行级 diff clippy 又需要额外工具。一次性在本地修清并实测 `cargo clippy --workspace --all-targets -- -D warnings` 退出码为 0 后全量阻断，才是可长期依赖的门禁。
- **把 `clippy` job 从 `windows-latest` 移到 `ubuntu-latest`（优化报告 CI-2 建议 1）** — 最强论据是 Ubuntu runner 上 clippy 更便宜、冷编译通常更快，可与 `fmt`/`boundaries` 并行减轻前置等待；但本仓 `clippy --workspace --all-targets` 刻意依赖 Windows runner 覆盖 `#[cfg(windows)]` 专属代码与 `winresource` 构建脚本分支（`winresource` API 块非 Windows 下无法类型检查，Linux 只能跑 `--target` 交叉 `cargo check` 且仍需 MSVC target 工具链），移走会让 Windows 专属 lint 退回无人把守（本仓多次 Windows-only bug 正是靠 Windows CI 暴露）。`test` job 已保留 `needs: [fmt, clippy, boundaries]` 快速失败，故本批保留 `clippy` 在 `windows-latest`；若未来要压 `clippy` 分钟数，应评估 `rust-cache` `shared-key` 与依赖缓存调优而非砍掉 Windows lint 覆盖。
- **Release 直接要求开发者先手动改 `Cargo.toml` 提 PR 再推 tag，CI 只校验 tag == Cargo.toml 版本不做替换** — 最强论据是仓库提交中的 `Cargo.toml` 版本号永远与 Release tag 一致（干净可溯源）；但多出“手动改版本→提 PR→合并→打 tag”人工步骤，一旦忘记同步就卡住发布，且手动 dispatch 又需要另一套分支。CI 在构建前把 tag 版本临时同步进 workspace `Cargo.toml` 并让 `env!("CARGO_PKG_VERSION")` 自动流入 exe 和日志版本号，单一事实源就是 tag 本身；代价只是仓库 `main` 的静态 `Cargo.toml` 版本号不随每次 tag 自动 commit（对不依赖 crates.io 发布的本地桌面应用完全无影响）。若未来要把 `english-*` 发布到 crates.io 再改为「先合版本 PR 再严格比对 tag 相等」模式。
- **版本检查用 CI 脚本直接二进制 patch exe 资源（如 `rcedit`）替代 `build.rs` 内嵌** — 最强论据是只改 workflow 不改 Rust 代码；但引入未钉死的第三方下载工具二进制（供应链风险）且每次本地手动 release 构建行为不一致。用既有已声明的 `[target.'cfg(windows)'.build-dependencies] winresource = "0.1"` 在 `build.rs` 嵌入是零新增依赖的标准做法（`Cargo.lock` 无需新增包）。
- **`cargo audit` 报 `zip 2.6.1` 漏洞时在 `audit.toml` 按 advisory id 忽略而不升级** — 最强论据是 6 条公告主要针对 `ZipArchive::extract`/`ZipStreamReader::extract`（我们手工逐条校验后 `io::copy` 落盘，并未调用 `extract`），加忽略配置只需几行 TOML；但保留含已知漏洞的 2.x 依赖会让未来改用 `extract` 或流式接口时暴露真实风险，且每次升级都要维护豁免清单。按门禁既定重访信号优先升级依赖到已修复的 `zip 9`（`^9` 锁 `9.10.1`），适配 `.name()` 返回 `ZipResult` 的小幅 API 变更即可零豁免通过审计。
- **跨平台 Linux 测试 job 也在 `ubuntu-latest` 上跑整个 workspace（包括 `english-app`）** — 最强论据是连 GUI crate 的单元测试也能在 Linux 过一遍；但仓库 `rune`/`english-audio` 在 Linux 依赖系统 GStreamer `wavparse`（`plugins-good`）与非标准 Debian scanner 路径（详见互链的 GStreamer 笔记），GitHub `ubuntu-latest` 需要额外 `apt-get` 安装一整套 GStreamer 与图形开发头文件，增加 CI 脆弱点与分钟数。选择 `test-cross` 只测零 UI 依赖的三个纯 crate（覆盖领域/存储/AI 核心逻辑），完整 `app` 测试留在原生目标平台 `windows-latest`。

## Consequences

- **收益**：代码风格、clippy 告警、依赖红线、unsafe 头约束、RustSec 漏洞与核心纯逻辑跨平台测试全部有自动化阻断门禁，第二批修好的 `app` 直接依赖红线以后不可能悄悄回退；推 `vX.Y.Z` tag 后打出的 Windows exe 在资源管理器属性和运行时环境变量里都是精确对应的版本号，Release 步骤会自检版本元数据，不匹配不发版；脚本 `scripts/verify-workspace-boundaries.py` 本地与 CI 共用同一实现，避免 CI 写了本地跑不了的检查。
- **代价与已知上限**：全仓首次 `cargo fmt` 造成跨文件的纯格式 diff（一次性成本，之后 `--check` 保证增量整洁）；`cargo fmt`/`clippy`/`audit`/`test-cross` 新增 GitHub Actions 分钟消耗（`test` 设了 `needs` 快速失败，`clippy` 限定 `windows-latest` 已本地验证其非 Windows 部分）；`cargo-audit 0.23.0` 可用预编译 musl 二进制本地直接实测（升级 `zip 9` 后 0 漏洞退出码 0，仅 `chrono` unmaintained allowed warning）；`pwsh` 未在本地容器实测（已通过 YAML 1.2 严格解析、静态核对 PowerShell 标准 .NET API 签名与运算符优先级、用 `rustc --test` 实测版本位打包纯函数来缓解）；Windows-only `winresource` 调用块无法在 Linux 交叉类型检查（严格按本地缓存的 `winresource-0.1.34/lib.rs` 真实函数签名编写，由 CI `clippy` 与 `release` 在 Windows 上做最终类型与链接验证）。**重访信号**：当 `cargo audit` 因新披露的上游传递依赖漏洞失败时评估升级依赖或按 RustSec advisory id 提交带到期日评审的忽略配置；当第三方 action（`taiki-e/install-action`）需升级安全策略时在 workflow 中 pin 完整 commit SHA（当前跟随 `@v2` 主版本标签是现有 `actions/*` 的一致风格）；当未来提供 macOS 安装包 Release 时扩展 release 矩阵并把版本嵌入方式替换为 `Info.plist` 的 `CFBundleShortVersionString`。

## Verification

- 本地实测全部通过：
  - `cargo fmt --all -- --check` 退出码 `0`。
  - `cargo clippy --workspace --all-targets --locked -- -D warnings` 退出码 `0`，0 警告。
  - `python3 scripts/verify-workspace-boundaries.py` 输出 `Workspace boundaries OK`（在第二批移除 `reqwest`/`zip` 后的依赖树上实测通过）。
  - `rustc --test crates/app/build.rs -o /tmp/engez-tooling/build_rs_tests && /tmp/engez-tooling/build_rs_tests`：`version_parsing_and_packing_matches_winresource_layout` 通过（验证 `v1.12.3-rc.1` 解析为 `(1,12,3)`、越界夹取到 `65535`、`pack_four_u16` 位布局解包还原 `(0,2,5,0)`）。
  - `cargo test --workspace --locked` 全绿、`cargo build --locked -p english-app --bin english-studio` 成功。
  - `.github/workflows/ci.yml`、`release.yml`、`verify-notes.yml` 用 Node `yaml` 包按 YAML 1.2 解析成功，job 列表完整符合设计；`winresource` 的 `set_version_info`/`VersionInfo`/`set` 签名与位解包 `write_resource_file` 逻辑已对照本地 registry 的 `winresource-0.1.34/lib.rs` 第 64–80、465–471、530–555 行逐一核对。

> **部分取代提示（历史 `## Decision` 保留原记录）**：本笔记中「边界脚本校验细节」与「Release 由 CI 改写 `Cargo.toml` 临时同步版本、测试/构建不带 `--locked`」两项决定后来被 [Release 流水线并行与双门禁、边界脚本防绕过加固、定时安全审计与分支保护建议](2026-12-29-release-parallel-gates-boundary-hardening-and-scheduled-audit.md) 取代：现行边界脚本按依赖 `kind`、`cargo tree --target all`、真实 `forbid(unsafe_code)` 属性并扫描 `crates/app/build.rs`，且带 `--self-test`；现行 Release 要求在 `main` 上用普通提交同步 `Cargo.toml`/`Cargo.lock` 版本后再打 tag，CI 只校验并全部使用 `--locked`，并新增 `quality` 门禁与定时 `audit-scheduled.yml`。后续 `ci.yml`/`release.yml` 的集成测试聚合（59→9 伞形目标）、`test` 与 `clippy` 并行及 `rust-cache` `shared-key` 见 [集成测试聚合降链接数、CI 并行化与跨 Job 共享 `rust-cache`（CI-2）](2026-12-29-ci-test-binary-consolidation-and-shared-cache.md)。其余 CI 门禁与矩阵规则仍现行有效。
