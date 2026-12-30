# Agent Note: 集成测试聚合降链接数、CI 并行化与跨 Job 共享 `rust-cache`（CI-2）

Status: implemented

## Problem

1. **59 个独立集成测试二进制放大 Windows MSVC 链接耗时**：5 个工作区 crate 原先默认 `autotests = true`，合计生成 **59 个独立集成测试可执行文件**（`english-app` 30 个、`english-storage` 15 个、`english-ai` 8 个、`english-audio` 3 个、`english-core` 3 个），加上 5 个 lib 单元测试共 **64 个**链接目标。Windows CI 上 `english-app` 每个测试二进制都要独立链接完整的 `rune`/`antd-rune`/桌面图形栈，仅编译链接阶段就占去约 5 分钟（占整个 `test` job 绝大部分墙钟时间）。
2. **Windows `clippy` 与 `test` 串行且缓存未跨 job 共享**：`.github/workflows/ci.yml` 中 `test` 声明 `needs: [fmt, clippy, boundaries]`，必须等 `windows-latest` 上的 `clippy`（约 1.5–2 分钟）完全结束后才启动；同时 `Swatinem/rust-cache@v2` 未配置 `shared-key`，默认按 job 名称隔离缓存，导致 `clippy`、`test` 与 `release.yml` 的 Windows `test` 各自冷编第三方依赖。

## Decision

1. **按领域将 59 个集成测试聚合为 9 个伞形测试目标（总链接目标从 64 降至 14）**：
   - 5 个 crate 的 `Cargo.toml` 全部显式设置 `autotests = false`，声明显式 `[[test]]` 聚合入口，并通过 `#[path = "<file>.rs"] mod <stem>;` 原地挂载现有测试文件（**不移动测试文件**，避免破坏 git 历史与并行 PR 冲突）：
     - `crates/core`（3 → 1）：`suite_core.rs`
     - `crates/audio`（3 → 1）：`suite_audio.rs`
     - `crates/ai`（8 → 1）：`suite_ai.rs`
     - `crates/storage`（15 → 2）：`suite_storage_core.rs`（8 文件）、`suite_storage_safety.rs`（7 文件）
     - `crates/app`（30 → 4）：`suite_core_flows.rs`（8 文件）、`suite_learning_v2.rs`（8 文件）、`suite_audio_and_media.rs`（5 文件）、`suite_safety_and_state.rs`（9 文件）
   - `crates/app/tests/*.rs` 中原本行首的 `mod common;` 统一改为 `use super::common;`，由 4 个伞形入口各自顶层声明一次 `mod common;`。
   - `crates/ai/tests/config_atomic_tests.rs` 中自举子进程调用 `current_exe() --exact` 改为按 `module_path!()` 动态拼装模块限定名，并额外校验子进程输出含 `"1 passed"`，杜绝聚合后过滤器失配导致 0 测试空跑的假绿。
2. **防遗漏门禁：边界脚本自动拦截未登记与重复挂载的测试文件（`scripts/verify-workspace-boundaries.py`）**：
   - 新增 `integration_test_registration_errors(pkgs)`（含 `--self-test` 防绕过回归夹具）：先经 Rust 词法去注释（保留字符串字面量，屏蔽 `//` 与嵌套 `/* ... */`），在顶层联合解析 `#[path = "..."]` 与后续 `mod <ident>;` 并按 `(src.parent / rel).resolve()` 核验目标文件真实存在且位于 `tests/` 顶层，既拦截 `autotests = false` 下未登记的孤儿 `tests/*.rs`（含被注释掉、子目录路径同名或 `#[path = "a.rs"] mod orphan;` 错位等绕过形态），又拦截同一测试文件在多个伞形套或独立 `[[test]]` 中重复挂载。
3. **CI `clippy` 与 `test` 并行 + `rust-cache` 按 profile 隔离 `shared-key`（`.github/workflows/{ci,release}.yml`）**：
   - `ci.yml` 中 `test.needs` 从 `[fmt, clippy, boundaries]` 收敛为 `[fmt, boundaries]`（两项 Ubuntu 门禁仅 ~15 秒），使 Windows `clippy` 与 `test` 并行执行，直接从关键路径砍掉 `clippy` 等待时间；同时保留 `clippy` 在 `windows-latest` 上执行，确保 `crates/app/build.rs`（`winresource`）与 `#[cfg(windows)]` 分支仍受严格 `-D warnings` 审查且不在 Ubuntu 引入 GStreamer apt 脆弱依赖。
   - 按编译 profile 显式配置 `Swatinem/rust-cache@v2` 的 `shared-key`：`ci.yml` 的 `clippy` 跑 `dev` profile（仅产出三方依赖 `.rmeta`），使用独立 `shared-key: "windows-clippy"`；`ci.yml` 的 `test` 与 `release.yml` 的 `test` 同跑 `test` profile（产出完整 `.rlib`），共享 `shared-key: "windows-test"`，避免 `clippy` 抢先写入 `.rmeta`-only 不可变缓存键导致 `test` 永久回退冷编；`release.yml` 的 `build-windows` 使用独立 `shared-key: "windows-release"`；`ci.yml` 的 `boundaries` 与 `test-cross` 分别使用 `ubuntu-deps` 与 `cross-${{ matrix.os }}`。`test-cross` 继续保留 `[ubuntu-latest, macos-latest]`（仅 ARM64 macOS）。

## Alternatives considered

- **把 `clippy` 迁到 `ubuntu-latest` 并 `apt-get install` GStreamer/桌面开发头文件** — 最强论据是 Ubuntu runner 启动更快、分钟成本更低；但本仓库 `rune`/`english-audio` 在 Linux 依赖整套非默认 GStreamer 插件与图形头文件（见 [CI 质量与依赖边界门禁笔记](2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)），且 Linux `clippy` 无法检查 `crates/app/build.rs` 与 `#[cfg(windows)]` 生产代码。保留 Windows `clippy` 同时让 `test` 与其并行运行，既省去 2 分钟关键路径等待又零损失 Windows 覆盖面。
- **开启 `rust-cache` 的 `cache-workspace-crates: true`** — 最强论据是增量编译可复用工作区自身 rlib；但多个分支并发读写同一 `shared-key` 时，缓存体积迅速膨胀（含 debug symbols）且 `clippy` 与 `test` 编译特征不同易触发缓存抖动/失配。保持默认仅缓存第三方依赖（已覆盖 `rune`/`skia`/`symphonia`/`rusqlite`/`tokio` 等 95% 编译大头），靠聚合测试二进制直接消灭 50 次 MSVC 链接收益最确定。
- **把现有 59 个测试文件物理移动到子目录（如 `tests/core_flows/...`）** — 最强论据是不需要 `#[path = "..."]`；但会造成 59 次文件 rename，与并行开发中的其他优化 PR 产生大面积路径冲突。保留原文件路径 + `#[path = "..."]` 聚合 + 边界脚本防孤儿校验，兼顾零冲突与防遗漏。

## Consequences

- **收益**：工作区集成测试链接目标从 **59 个缩减至 9 个**（全仓 64 → 14，`english-app` 巨型二进制从 30 → 4），保留全部测试用例数量与按模块/函数名过滤能力（如 `cargo test v23_stale_temp` 或 `cargo test --test suite_audio_and_media v23`）；Windows `test` 不再等待 `clippy` 串行排队，且与 Release `test` 共享 `windows-test` 的 `.rlib` 缓存（`clippy` 独立使用 `windows-clippy` 避免 `.rmeta`-only 投毒）；新增测试文件未挂入或重复挂入伞形套时由 `verify-workspace-boundaries.py` 强制报错。
- **代价与已知上限**：此前直接按旧单文件名调用 `cargo test --test v6_tts_and_deletion` 的命令需改为按过滤器 `cargo test v6_tts_and_deletion` 或 `--test suite_audio_and_media v6_tts_and_deletion`；同一伞形二进制内的多个测试模块共享同一进程地址空间（现有测试已严格隔离 `tempdir()` 且进程全局 `CLEANUP_ONCE` 用例继续以子进程 `--exact` 隔离）。**重访信号**：若后续某个伞形套内测试并发竞争进程全局环境变量（`set_var`）或单套编译时间显著不均，可将其拆为独立 `[[test]]` 目标并在边界脚本保持自动校验。

## Verification

- 本地全量核验：
  - `python3 scripts/verify-workspace-boundaries.py --self-test` 与 `python3 scripts/verify-workspace-boundaries.py` 通过（含孤儿测试文件自测夹具与全工作区 59 个测试文件 100% 登记验证）。
  - `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 通过。
  - `cargo test --workspace --locked --no-fail-fast` 全量通过，总测试数与聚合前严格一致（含 `config_atomic_tests::stale_hidden_config_temps_cleanup_removes_only_old_hidden_files` 子进程 `1 passed` 断言）。
  - Agent Notes 三线门禁通过。

## Related notes

- 与 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md) 部分重叠（将其 `test` 依赖图改为与 `clippy` 并行、为各 job 配置 `rust-cache` `shared-key`，并将工作区集成测试聚合为 9 个伞形目标）。
- 与 [Release 流水线并行与双门禁、边界脚本防绕过加固、定时安全审计与分支保护建议](2026-12-29-release-parallel-gates-boundary-hardening-and-scheduled-audit.md) 部分重叠（为 `release.yml` 补充 `shared-key`，并在边界脚本新增 `autotests = false` 防孤儿测试守卫）。
- 后续 `test-cross` 移除 macOS 矩阵项、仅保留 `ubuntu-latest`（沿用 `cross-ubuntu-latest` 缓存键）见 [CI 跨平台测试移除 macOS，仅保留 Windows 全量与 Ubuntu POSIX 测试](2026-12-30-ci-drop-macos-from-test-cross.md)。
