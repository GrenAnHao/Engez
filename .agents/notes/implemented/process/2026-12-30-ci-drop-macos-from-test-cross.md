# Agent Note: CI 跨平台测试移除 macOS，仅保留 Windows 全量与 Ubuntu POSIX 测试

Status: implemented

## Problem

在 [CI 跨平台测试 macOS 仅使用 ARM 架构运行器](2026-12-29-ci-macos-arm-only-per-human-request.md) 之后，GitHub 托管的 macOS ARM64 runner 池持续出现容量不足导致每次提交在 CI 卡死 15 分钟后被平台取消（`steps: []`、`conclusion: cancelled`，check-run annotation 明确返回 `Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.` 与 `The job was not acquired by Runner of type hosted even after multiple attempts`）：

1. `macos-latest`（解析至 `macos-26-arm64`）在 PR #17（run `52512615719`，跨两天连续 4 次）及 `main`（run `52517360488`）均排队 15m02s 未获 runner 而被取消。
2. 随后在本 PR 尝试固定到 `macos-15`（ARM64，run `52655935678`，job `162952296195`）同样持续排队超 13 分钟仍为 `queued`（0 步骤执行，此前 PR #8 亦曾连续两次 15m02s 被取消）。

本项目交付目标为 Windows 桌面应用（`release.yml` 仅发布 Windows 包），仓库维护者明确决定不再在 PR CI 中跑 macOS 测试，以免反复消耗时间并阻塞正常合入。

## Decision

1. **`.github/workflows/ci.yml` 的 `test-cross` 改为直接运行在 `ubuntu-latest`，彻底移除 macOS 矩阵项**：
   - `runs-on: ubuntu-latest`、`timeout-minutes: 20`，保留 `Swatinem/rust-cache@v2` 的 `shared-key: "cross-ubuntu-latest"`（无缝复用既有 Ubuntu 依赖缓存）与 `cargo test --locked -p english-core -p english-storage -p english-ai`（继续覆盖非 Windows POSIX 路径、文件权限/符号链接与 SQLite 原子替换逻辑）。
   - 全仓完整构建与 UI/音频测试仍由 `windows-latest` 上的 `clippy`（`windows-clippy`）与 `test`（`windows-test`）并行保障；加上 `fmt`、`boundaries`、`audit` 与 `verify-notes`（`verify`），PR 总检查项收敛为 **7 项**，全部运行在稳定快速的 Ubuntu 与 Windows 托管池。
2. **取代上一篇笔记中的 macOS CI 配置**：保留 [CI 跨平台测试 macOS 仅使用 ARM 架构运行器](2026-12-29-ci-macos-arm-only-per-human-request.md) 原始 `## Decision` 历史记录并建立双向互链。

## Alternatives considered

- **继续在 `macos-latest` 与 `macos-15` 之间切换或加长重试** — 最强理由：保留 Darwin 平台的 CI 覆盖。—— **被否**：实测两个 GitHub 托管 ARM64 池均存在 15 分钟平台队列获取超时（且 `macos-14` 已被托管路由秒拒），无法稳定运行，且维护者明确指示移除 macOS 测试。
- **回退到 `macos-15-intel`（Intel）** — 最强理由：Intel 池分配快。—— **被否**：违背维护者“不需要 Intel macOS”的既定约束，且当前项目不以 macOS 作为发布平台。
- **给 `test-cross (macos)` 加 `continue-on-error: true`** — 最强理由：排队取消不再标红。—— **被否**：每次 PR 仍会空等 15 分钟消耗队列，且会掩盖真实失败。

## Consequences

- **收益**：彻底消除 GitHub macOS ARM64 runner 容量不足引发的 15 分钟排队阻塞与假红，PR CI 整体墙钟收敛到稳定可控区间；同时保留 Windows 全量测试与 Ubuntu POSIX 跨平台覆盖。
- **代价与已知上限**：PR CI 不再自动验证 macOS（Darwin）特有编译或系统调用行为（如 macOS 专有文件路径或 keychain/音频 API 差异；当前非 UI 逻辑 crate 在 Ubuntu POSIX 下的覆盖与 Darwin 高度一致）。**重访信号**：当项目计划正式发布 macOS 安装包、接入稳定自托管 Mac runner，或 GitHub 托管 macOS ARM64 队列容量恢复稳定且维护者要求重新纳入时，可再恢复 ARM64 macOS 矩阵项。

## Verification

- 本地验证：`cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py --self-test`、`python3 scripts/verify-workspace-boundaries.py`、Agent Notes 三线门禁（tree / format / archived）全部通过。
- 远端 CI 验证：本 PR 全部 7 项 CI 检查（`fmt`、`boundaries`、`audit`、`verify`、`clippy`、`test-cross`、`test`）均在 GitHub Actions 实跑通过。

## Related notes

- 取代 [CI 跨平台测试 macOS 仅使用 ARM 架构运行器](2026-12-29-ci-macos-arm-only-per-human-request.md)（彻底从 `ci.yml` 移除 macOS runner）。
- 与 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)、[集成测试聚合降链接数、CI 并行化与跨 Job 共享 `rust-cache`（CI-2）](2026-12-29-ci-test-binary-consolidation-and-shared-cache.md) 及 [Linux 无头 Player 的 GStreamer 运行时与插件路径配置](../testing/2026-12-28-linux-headless-player-gstreamer-runtime.md) 互链同步现行 `test-cross` 仅运行于 `ubuntu-latest`。
