# Agent Note: CI 跨平台测试 macOS 仅使用 ARM 架构运行器

Status: implemented

## Problem

第一批止血 PR（见 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)）曾把 `.github/workflows/ci.yml` 的 `test-cross` macOS 矩阵项设为 `macos-15-intel`，目的是避开当时排队拥挤的 arm64 池（`macos-latest`/`macos-15`）。但实际运行暴露出 Intel runner 的两个现实问题：

1. 用户在飞书明确给出指令（trigger `1578308d533a6894749d37072ee46472`）：「CI 不需要 macOS Intel 版本，只需要 ARM 架构的就行了」。这是仓库作者对 CI 目标平台的明确产品/流程决定，优先于 agent 当时为绕排队自行选择的 Intel 标签。
2. 实测 `macos-15-intel` 在 GitHub Actions 上运行慢且对兄弟 PR 分支缓存不友好：Intel 机器编译 `core`/`storage`/`ai` 非 UI 测试冷编译一次约 10–12 分钟（接近 job 20 分钟超时），而 GitHub 分支级缓存隔离使每个新开 PR 分支几乎都要重新冷编译；此外本项目桌面应用目标用户使用的是 Apple Silicon（ARM）Mac，Intel 覆盖对真实目标硬件收益低，arm64 Darwin 才是用户需要的平台验证。

## Decision

1. **`.github/workflows/ci.yml` 的 `test-cross` 矩阵固定为 `os: [ubuntu-latest, macos-14]`**，彻底移除 `macos-15-intel`（以及任何 Intel macOS 标签）：
   - 只跑非 UI 逻辑 crate 命令保持不变：`cargo test --locked -p english-core -p english-storage -p english-ai`；`fail-fast: false` 与 `timeout-minutes: 20` 保持不变。
   - macOS 标签选 **`macos-14`** 而非 `macos-latest`：两者都是 Apple Silicon **arm64**，但实测 `macos-latest` 当前解析到 `macos-26-arm64` 预览池（PR #3 首轮在 `macos-15`/`macos-latest` 曾排队 15 分 14 秒未分配到 runner 被 GitHub 取消），而 `macos-14` 是正式 GA 的 macOS 14 arm64 标签，同样满足用户「只要 ARM」的要求且尽量避开预览版系统池排队。
   - 保留 `macos-14` 与 `ubuntu-latest` 两个 `test-cross` 矩阵项，加上 `fmt`（ubuntu）、`clippy`（windows）、`boundaries`（ubuntu）、`audit`（ubuntu）、`test`（windows）与独立 `verify-notes.yml` 的 `verify` 共 8 项 PR 检查（与之前检查总数一致，不额外删减测试门禁）。
2. **后续 PR 一律以 `macos-14`（arm64）矩阵为准**：仓库后续优化批次 PR 与新分支基座同步该矩阵；不在其它工作流中新增 Intel macOS job。
3. 本决定**只取代** [CI 质量与依赖边界门禁笔记](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md) 中 `test-cross` 的 macOS 标签选择（原 `macos-15-intel` 及其避开 arm64 池的理由在该笔记中保留为历史决策记录，其 `## Decision` 不改写反面），其余 CI 门禁（fmt/clippy/boundaries/audit/Windows 全量 test、concurrency 取消、权限收紧）继续原样有效。

## Alternatives considered

- **保留 `macos-15-intel`（或同时保留 Intel + ARM 两个 macOS 矩阵项）** — 最强理由：Intel 池历史上更容易立即分配到 runner，多跑一个架构覆盖更广。—— **被否**：直接违背用户「不需要 Intel、只要 ARM」的明确指令；同时跑两套 macOS 还会让每次 PR 多承担一份慢速 Intel 冷编译成本和队列压力。
- **用 `macos-latest` 或 `macos-15` 作为 ARM 标签** — 最强理由：标签自动跟随最新 macOS 版本，无需手动维护版本号。—— **被否**：实测这两个标签当前都落到 GitHub 的 `macos-26-arm64` 预览系统池，之前已发生 15 分钟以上排队无 runner 被取消的事故；`macos-14` 同为 ARM64 但属于稳定 GA 标签。重访信号：未来 `macos-14` 退役或 `macos-latest` 对应正式 GA 稳定池排队显著改善时，再跟随官方标签迁移（仍保持 arm64）。
- **把 CI 矩阵改为只跑 Ubuntu + Windows、完全去掉 macOS** — 最强理由：macOS job 排队/冷编译是 CI 总时长瓶颈，去掉最快。—— **被否**：用户明确说「只需要 ARM 架构的就行了」，即保留 ARM macOS 测试而非删掉 macOS 测试；macOS 的 `#[cfg(unix)]` 脚本 mock、路径与信号处理仍需要 Darwin 平台覆盖。

## Consequences

- **收益**：CI 跨平台矩阵只覆盖用户实际需要的 ARM Mac（`macos-14` arm64）与 Ubuntu/Windows，不再有 Intel macOS 编译耗时；`macos-14` GA 池相比 `macos-26` 预览池更可控，同时严格遵从了用户的平台偏好指令。
- **代价与已知上限**：`macos-14` 属 arm64 池，若 GitHub 整个 arm64 池容量紧张仍可能排队（工作流级 `concurrency` 取消和 `timeout-minutes: 20` 限制最长执行时长；排队本身不计入 `timeout-minutes`，但若极端排队也可在 GitHub 重新运行 job）。非 UI 三个 crate 均为纯 Rust/SQLite/脚本逻辑，arm64 与 Intel 代码路径一致，去掉 Intel 标签不会漏掉架构特有代码分支（仓库内无 `cfg(target_arch)` 平台特定逻辑依赖）。
- **重访信号**：当 `macos-14` GA 标签弃用、或用户要求升级 macOS 大版本测试时，切到当时的正式 GA ARM64 标签（继续保持 arm64 不用 Intel）；若 `cargo audit`/CI 矩阵未来统一收敛检查名，需同步确认分支保护/合并检查口径（当前 `main` 未开启强制状态检查保护）。
