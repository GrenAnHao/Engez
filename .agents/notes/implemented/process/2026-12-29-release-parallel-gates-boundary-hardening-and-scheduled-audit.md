# Agent Note: Release 流水线并行与双门禁、边界脚本防绕过加固、定时安全审计与分支保护建议

Status: implemented

## Problem

优化报告第三批 CI-1/CI-5/CI-6 指向既有 CI 与发版体系的三个缺口（现状依据见 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)）：

1. **Release 串行且无门禁**：`release.yml` 在单个 Windows job 里先跑 release 版本重写 `Cargo.toml`、再 `cargo test --workspace`（debug，约 15m33s）后从零 `cargo build --release`（约 10m31s），总墙钟 27m42s；测试与构建都不带 `--locked`（因为构建前临时改了 workspace 版本，Cargo 必须回写 `Cargo.lock`）；不跑 `fmt`/`clippy`/`audit`/`boundaries`/Agent Notes 门禁；tag 提交是否在 `main`、版本是否与仓库一致均不校验，版本在仓库长期漂移（`Cargo.toml`/`Cargo.lock` 永远是 `0.1.0`）。
2. **边界脚本可静默绕过**：`scripts/verify-workspace-boundaries.py` 只检查 `english-app` 的 normal 直接依赖而漏掉 build-dependencies 与 `crates/app/build.rs`（仓库已有 `cfg(windows)` build-dep `winresource`），dev `reqwest` 不拦；`cargo tree` 未传 `--target all`，Linux 上 `cfg(windows)` 传递依赖不可见；`#![forbid(unsafe_code)]` 只做前 600 字节字符串包含检查（注释写一行就能骗过）；`english-audio` 的 C 绑定依赖完全没查；源码扫描用 `line.split("//", 1)[0]` 剥注释会误伤 `"http://..."` 后的真实违规且看不出 `use zip as z;` 别名；脚本本身没有任何防回归自测。
3. **安全公告缺独立预警与分支保护缺位**：`audit` 只在 push/PR 跑，上游 `zip` 的 RUSTSEC-2026 公告在两次提交之间披露导致绿过的代码突然变红并阻塞无关 PR；`main` 未开分支保护，允许直推与红着合并。仓库设置只能由仓库所有者开启，CI 不能也不应通过 API 越权修改。

## Decision

1. **Release 流水线改为并行 fan-out + 仓库内版本单一事实源（`release.yml` + 新 `scripts/check-release-version.py`）**：
   - 发版版本策略翻转：**不再由 CI 改写 `Cargo.toml`**。发版前必须在 `main` 上用普通提交把 `Cargo.toml` 的 `[workspace.package] version` 与 `Cargo.lock` 同步到目标版本，再打 `vX.Y.Z` tag；手动 `workflow_dispatch` 直接用 `Cargo.toml` 当前版本（只构建打包、不发 Release）。
   - `release-version` job（ubuntu，5 分钟上限）：`actions/checkout` `fetch-depth: 0`；**仅真实 tag 推送**（`github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')`）时先 `git fetch --no-tags origin +refs/heads/main:refs/remotes/origin/main`（不带 `--depth`，`--depth=0` 会被 git 拒绝）再 `git merge-base --is-ancestor "$GITHUB_SHA" origin/main` 确认被发版的提交已包含在 `main` 中，然后跑 `scripts/check-release-version.py --event "${{ github.event_name }}"`（先用 `--self-test` 跑纯 Python 回归 fixture）：校验 tag 匹配 `^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$`、tag 版本 == `Cargo.toml` workspace 版本、`Cargo.lock` 中五个工作区 crate（`english-core`/`english-storage`/`english-ai`/`english-audio`/`english-app`）版本全部等于发版版本；输出 `version`/`core_version`/`is_tag`。版本不一致时错误信息直接给出「先提交版本 bump 再打 tag」与同步 `Cargo.lock` 的命令提示。
   - **手动触发始终是 dry-run**：`workflow_dispatch` 即使选择 tag 作为 ref，也按事件类型（`--event workflow_dispatch`）走 `Cargo.toml` 当前版本的手动分支、`is_tag=false`，且 `publish-release` 的 `if` 同时要求 `github.event_name == 'push'`，绝不创建 GitHub Release。
   - `quality`（ubuntu，30 分钟上限，与 `test`、`build-windows` 并行）：`cargo fmt --all -- --check`、边界脚本 `--self-test` + 正式校验、Agent Notes 三线门禁（`AGENT_NOTE_ARCHIVE_BASE_REF: HEAD^`，`fetch-depth: 0`；Node 24，`npx --yes tsx`）、`taiki-e/install-action` 安装预编译 `cargo-audit` 后 `cargo audit`。
   - `test`（windows-latest，60 分钟上限，与 `build-windows` 并行）：`cargo clippy --workspace --all-targets --locked -- -D warnings` 后 `cargo test --workspace --locked --no-fail-fast`——全部 `--locked`，锁文件与清单不同步直接失败。
   - `build-windows`（windows-latest，60 分钟上限，`needs: [release-version]`）：`cargo build --release --locked -p english-app`；`build.rs` 继续用 `winresource` 嵌入 `FileVersion`（`X.Y.Z.0`）与 `ProductVersion`（`X.Y.Z`），PowerShell 读取 exe `VersionInfo` 与 `needs.release-version.outputs.core_version` 比对；打包、`SHA-256`、上传 artifact 不变。
   - `publish-release`（ubuntu，15 分钟上限，`needs: [release-version, quality, test, build-windows]`，仅 `push` tag）：下载 artifact，`sha256sum -c` 校验压缩包后由 `softprops/action-gh-release@v2` 创建 Release。手动触发到此前的构建/打包为止，不发布。
   - **最小权限**：workflow 顶层 `permissions: contents: read`，只有 `publish-release` 单独声明 `permissions: { contents: write }`；运行 `npx tsx`/仓库构建脚本的 `quality`/`test`/`build-windows` 不持有写 token。
   - 新增工作流级 `concurrency: { group: release-${{ github.ref }}, cancel-in-progress: false }`，同一 tag 不并发重入。
2. **边界脚本按「依赖种类 + 全目标 + 真实源码」加固，并内置自测**：
   - 依赖策略改为 `cargo metadata --locked --no-deps` 按 `kind` 判断：`english-core`/`english-storage` 的 normal/build/dev **所有**直接依赖都禁 `rune`/`rune-*`/`antd-*`；`english-app` 的 normal 与 build 直接依赖禁 `rusqlite`/`reqwest`/`zip`，dev 直接依赖额外禁 `reqwest`（dev `zip`/`rusqlite` 仍允许做测试夹具）；`english-audio` 的 normal/build 直接依赖禁 C 绑定黑名单（`libloading`、`ffmpeg-sys-next`/`ffmpeg-sys`、`libsqlite3-sys`、`libusb-sys`、`openssl-sys`、`alsa-sys`、`gstreamer-sys`、`glib-sys`、`gobject-sys`、`gtk-sys`、`cc`、`bindgen`）及非白名单 `*-sys`/`*-sys-*`（白名单 `windows-sys`、`js-sys`、`web-sys`）。
   - 所有 `cargo tree` 调用补 `--target all`（并设 `CARGO_TERM_COLOR=never`）：纯 crate 做 normal/build 传递闭包检查（覆盖 `cfg(windows)` 等非 host 目标）；`english-app` 与 `english-audio` 另用 `--depth 1` 顶行与元数据交叉核对直接/build 依赖。注意 `english-app` 正常依赖合法地经 `english-storage`/`english-ai` 传递到 `rusqlite`/`reqwest`/`zip`，因此 app 的传递树只核对 depth-1，不能全树禁。
   - 新增小型 Rust 词法剥除器 `strip_rust_comments_and_strings`：处理 `//`、可嵌套 `/* ... */`、普通字符串转义与 `r"..."`/`r#"..."#`/`br#"..."#`/`cr#"..."#` 原始字符串，以及字符/字节字符字面量（`'"'`、`b'"'`、`'\\''`、`'\\u{...}'`；生命周期 `'a` 不误吃），保留换行与字符位置；在其上做两类扫描：
     - `#![forbid(unsafe_code)]` 必须是**crate 根开头**的真实 inner attribute（在首个 item 之前的连续 `#![...]` 属性中，且参数含 `unsafe_code`（支持多 lint）；模块级 `mod fake { #![forbid(unsafe_code)] }`、放在 `use`/item 之后的属性、注释/字符串里的文本、`deny(unsafe_code)`、`cfg_attr(..., forbid(unsafe_code))` 均不算）；通过 `cargo metadata` 枚举五个 crate（core/storage/audio/ai/app）的每个 `lib`/`bin` target 根文件（含 `english-app` 的 `crates/app/src/main.rs`），逐一要求 crate 根属性。
     - `english-app` 的 `src/**/*.rs` **与 `build.rs`** 在剥除后匹配：`\b(?:reqwest|rusqlite)\b`、`\bzip\s*::`、`\b(?:use|extern\s+crate)\s+(?:::)?\s*zip\b`，并额外解析 `use ... ;` 语句体覆盖花括号分组别名（`use {zip as z};`、`use std::{fs, zip as z};`）——覆盖 `use zip as z;`、`extern crate zip as z;`、`zip ::` 空白、前导 `::zip::`、`"http://..."` 同行后接违规调用；字符串/注释里的字样不再误报。
   - 脚本内置 `--self-test`（纯 Python、无 cargo）覆盖上述不可绕过场景与元数据 kind 策略、`cargo tree` 解析、临时 fixture 目录；正常运行时也先跑一遍自测再校验仓库，`ci.yml` 的 `boundaries` job 与 `release.yml` 的 `quality` job 均显式先跑 `--self-test`。
3. **定时安全审计独立成工作流（新 `.github/workflows/audit-scheduled.yml`）**：
   - 触发：`schedule: cron '17 2 * * *'`（每日 UTC 02:17）+ `workflow_dispatch`；`permissions: { contents: read, issues: write }`；`concurrency: { group: audit-scheduled, cancel-in-progress: false }`。
   - 步骤：安装 Rust 与预编译 `cargo-audit` → 跑 `cargo audit` 捕获输出与退出码（不直接失败，先写 `GITHUB_STEP_SUMMARY`）→ 失败时 `gh label create security-audit --force` 后用 `gh issue list --label security-audit --state open` 去重：已有打开的 issue 则评论追加本次输出与 run 链接，否则新建 `[定时审计] cargo audit 发现依赖安全公告，请升级或评估`；所有 issue/评论正文以 `This is by an automated agent, not a human.` 开头并附前 150 行日志与 run URL；最后一步在失败路径 `exit 1` 让 workflow 显式标红。成功时给所有打开的 `security-audit` issue 评论已恢复并关闭。
   - **`main` 分支保护不在代码里自动改**：仓库保护规则只能由仓库所有者开启，脚本不调用 `gh api` 改设置；已在 README「数据安全、备份恢复与自动发布」与 PR 中明确人工动作——为 `main` 开启保护并要求 `fmt`、`verify`、`clippy`、`boundaries`、`audit`、`test-cross`、`test` 检查通过后再合并（如保留直推习惯，至少将 `test` 与 `audit` 设为 required check）。定时审计工作流与 `ci.yml` 解耦，公告披露不再把无关 PR 卡红。

## Alternatives considered

- **保留「CI 构建前临时把 tag 版本写进 `Cargo.toml`、测试/构建不带 `--locked`」** — 最强理由：发版只需推 tag 一个动作，不用先提版本 bump 提交。**被否**：仓库 `Cargo.toml`/`Cargo.lock` 与 tag 长期漂移、无法启用 `--locked` 可重现构建，且 CI 在工作区改清单文件本身违背「仓库即事实源」；改为普通提交 bump `Cargo.toml`+`Cargo.lock` 后打 tag，CI 只做严格校验，`check-release-version.py` 对忘记 bump/忘记同步锁文件给出明确报错。代价是发版多一个提交步骤，可由后续自动 bump PR 缓解。
- **用「该提交在 `main` 的最近一次 CI 为 success」API 查询替代在 release 里重跑质量门禁** — 最强理由：不重复消耗 runner 分钟。**被否**：tag 可能先于 CI 完成推送（查询到 pending/无记录），`main` 的 CI 也可能因无关原因红；重跑 `fmt`/边界/notes/`audit`/`clippy`/`test` 才真正保证被发布提交自身满足所有门禁，且 `quality`（ubuntu）与 `test`/`build-windows`（Windows）并行，不增加关键路径。
- **Release 的 `test` 串行 `needs: [quality]` 省 runner 分钟** — 最强理由：质量门禁失败时不浪费 Windows 构建。**被否**：直接目标是把 27m42s 的墙钟压到约 15 分钟，串行会让 Ubuntu 质量门禁（2–4 分钟）叠加在关键路径上；并行 fan-out 后 `publish-release` 仍由 `needs` 保证只有全部通过才发 Release，失败 tag 只是多花并行 job 分钟而不会发布。
- **用 `cargo-deny`/`cargo-acl`/`syn` 全量解析替代手写词法剥除器** — 最强理由：语义级准确、不误报。**被否**：给 CI 增加编译工具链依赖与分钟数，且本仓只需拦截少数 crate 名；小型词法剥除器零依赖、可被 `--self-test` 固定回归样例，并严格优于原先 `split("//")`。
- **把每日 `audit` 直接加进 `ci.yml` 的 `schedule` 触发** — 最强理由：少一个 workflow 文件、复用同一套 job。**被否**：`ci.yml` 的 `audit` job 是 PR 阻断门禁，若在同一 workflow 挂 `schedule`，定时跑出的失败无法自动建 Issue 且会与 PR 检查语义混淆；独立 `audit-scheduled.yml` 可用 `issues: write` 做「失败建/更新 issue、恢复自动关闭」的完整预警闭环，也不与在途 `ci.yml` 改动冲突。
- **由工作流用 `gh api` 给 `main` 开启分支保护** — 最强理由：一步到位补齐 CI-1。**被否**：分支保护是仓库所有者级设置，自动化脚本不应静默改仓库治理配置，且需要 admin 权限；保留为 PR/README 中的人工动作清单。

## Consequences

- **收益**：发版流水线由单 job 串行 27m42s 改为三路并行（`quality`/`test`/`build-windows`）+ 轻量 `release-version`/`publish-release`，关键路径约等于 Windows `clippy+test` 或 release 构建的较长者（约 15 分钟量级）；发布前强制校验 `--locked`、tag 提交在 `main`、tag == `Cargo.toml` == `Cargo.lock`，并补齐 `fmt`/边界/Agent Notes/`audit`/`clippy`/全工作区测试门禁，红 `main` 或错版本不会再被打成 Release；边界脚本覆盖 build-dependencies、`build.rs`、dev `reqwest`、C 绑定、全目标传递依赖、别名/字符串/注释绕过与真实 `forbid(unsafe_code)`，且自测可在本地与 CI 无 cargo 秒级运行；RustSec 公告有每日独立预警与自动 Issue/关闭闭环。
- **代价与已知上限**：
  - 发版新增「先在 `main` 提交 `Cargo.toml`+`Cargo.lock` 版本 bump 再打 tag」的人工步骤；漏 bump 时 `release-version` job 秒级失败并给出指引，已同步 `README.md`。重访信号：若人工步骤经常被遗忘，可加一个手动触发的 `bump-version` workflow 自动提 bump PR 再打 tag。
  - `quality` job 额外消耗 Ubuntu runner 分钟（fmt/边界/notes/audit，约 2–4 分钟）且与 Windows `test`/`build-windows` 并行时无法提前终止失败构建；`publish-release` 的 `needs` 保证绝不发布失败产物。
  - 边界脚本更严格：以后若要在 `english-app` 加 dev `reqwest`、或给 `english-audio` 加 `windows-sys` 之外的新 `*-sys`/`cc` 依赖，必须显式修改脚本策略与笔记（这是有意的门禁代价）；`cargo tree --target all` 会解析 wasm/windows 等所有目标依赖，对纯 crate 的 UI 检查更严但不变慢（仅元数据解析）。
  - 定时审计的 Issue 生命周期依赖 `security-audit` 标签与 `issues: write` 权限；若仓库禁用 Actions 创建 Issue 需改为通知渠道。目前 cron 为每日 UTC 02:17、失败建/更新单条打开 issue，若公告量大需评估在 issue 内按 advisory 分组或改由 Dependabot/Renovate 承接。重访信号：`audit` 出现需要按 advisory id 带到期日豁免时再评估 `audit.toml` 或 cargo-deny。
  - `main` 分支保护仍未自动开启：需仓库所有者在 GitHub 设置中手动开启并选择必需检查（见上）；在此之前直推与红着合并仍可能发生，只能靠 release 门禁兜底。
  - 边界脚本自测在每次运行时都先执行（约 <0.1s），`--self-test` 只跑自测不校验仓库；`check-release-version.py` 自测只覆盖版本/标签/锁文件不变量，不替代真实 tag 流程演练（由下一次发版在 Windows runner 上做端到端验证，重访信号即首次发版）。

## Verification

- 本地实测（在 `base: main` 的独立 worktree 上）：
  - `python3 scripts/verify-workspace-boundaries.py --self-test`：通过（覆盖注释/字符串/`deny`/`cfg_attr`/模块级/非开头伪装 `forbid`、`use zip as`/`extern crate zip as`/`use {zip as z}`/`use std::{fs, zip as z}`/`zip ::`/`::zip::`、`"http://..."` 后违规调用、`'"'`/`b'"'`/`'\\''`/`'\\u{...}'` 字符字面量、生命周期、`build.rs` 违规、metadata kind 策略、tree 解析、lib/bin target fixture）。
  - `python3 scripts/verify-workspace-boundaries.py`：`Workspace boundaries OK`（真实工作区通过，含 `--target all` 的 `core`/`storage` 传递树与 app/audio depth-1 核对）。
  - `python3 scripts/check-release-version.py --self-test`：通过（tag 匹配/预发布/非法 tag/版本不匹配/手动触发/手动触发选 tag ref 仍 dry-run/锁文件版本过期/缺工作区 crate）。
  - `python3 scripts/check-release-version.py --ref refs/tags/v0.1.0 --ref-name v0.1.0` 输出 `version=0.1.0`、`core_version=0.1.0`、`is_tag=true`；`--ref refs/tags/v0.2.0` 正确以非零退出并提示先 bump；`--ref refs/heads/main` 正确走手动分支。
  - 用 Node `yaml@2` 解析 `ci.yml`/`release.yml`/`audit-scheduled.yml`/`verify-notes.yml` 全部成功，job 依赖符合设计；提取非 PowerShell `run` 脚本用 `bash -n` 检查全部通过；`release.yml` 顶层权限为 `contents: read`、仅 `publish-release` 具备 `contents: write`，tag 包含性检查用不带 `--depth` 的 `git fetch` 且仅真实 tag 推送执行。
- 本 PR 不改 Rust 代码与测试；全工作区 `cargo test --workspace --locked --no-fail-fast`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check` 与 Agent Notes 三线门禁仍由 `base: main` 的 PR CI 实跑验证（其中 `quality` 的 notes 门禁与边界脚本、`test` 的 clippy/test 在本 PR 的 CI 上等价覆盖）。
- 未在本地实机验证的部分：`release.yml` 的 Windows 端到端发版流程（需推 `v*` tag 或手动 dispatch 才会在 Windows runner 上执行）；`audit-scheduled.yml` 的 Issue 建/关闭环（需 `issues: write` 与定时/手动触发）。两者 YAML/脚本语法与逻辑已静态校验，重访信号为首次发版与首次定时审计运行。
