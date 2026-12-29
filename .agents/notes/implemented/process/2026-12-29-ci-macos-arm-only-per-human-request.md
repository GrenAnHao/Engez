# Agent Note: CI 跨平台测试 macOS 仅使用 ARM 架构运行器

Status: implemented

## Problem

第一批止血 PR（见 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)）曾把 `.github/workflows/ci.yml` 的 `test-cross` macOS 矩阵项设为 `macos-15-intel`，目的是避开当时排队拥挤的 arm64 池。但 Intel runner 实测与目标硬件都不理想，且用户在飞书明确给出指令（trigger `1578308d533a6894749d37072ee46472`）：「CI 不需要 macOS Intel 版本，只需要 ARM 架构的就行了」——这是仓库作者对 CI 目标平台的明确决定，优先于 agent 为绕排队自行选择的 Intel 标签。

## Decision

1. **`.github/workflows/ci.yml` 的 `test-cross` 矩阵固定为 `os: [ubuntu-latest, macos-15]`**，彻底移除 `macos-15-intel`（以及任何 Intel macOS 标签）：
   - `macos-15` 是 GitHub 标准 arm64（Apple Silicon）标签。实测第一批在 `macos-15` 上曾正常被 GitHub 队列接受并派发（当时失败原因是 arm64 池排队容量提示与超时，而非配置不支持）；本变更已在 PR #8 的 CI 上实际调度验证（若排队则观察实际结果并据实汇报）。
   - 只跑非 UI 逻辑 crate 命令保持不变：`cargo test --locked -p english-core -p english-storage -p english-ai`；`fail-fast: false` 与 `timeout-minutes: 20` 保持不变。PR 检查总数仍为 8 项（`fmt`、`clippy` Windows、`boundaries`、`audit`、`test` Windows、`verify` 加 2 个 `test-cross`）。
2. **后续 PR 一律以 ARM macOS 矩阵为准**：后续优化批次 PR 基于含本变更的新 `main` 自然继承 `macos-15`（arm64）配置，不在任何工作流新增 Intel macOS job。
3. 本决定**只取代**旧 CI 质量笔记中 `test-cross` 的 macOS 标签选择（原 `macos-15-intel` 描述在该笔记 `## Decision` 保留为历史记录并附取代互链），其余 CI 门禁、并发取消与权限条款继续原样有效。

## Alternatives considered

- **用 `macos-14` 作为 ARM 标签（首次提交尝试）** — 最强理由：macOS 14 是较早的正式 GA 版本，理论上池子较老熟。—— **被否（实测失败证据）**：在 PR #8 首轮运行中 `macos-14` job 在 1 秒内被取消（`runner_name` 为空），GitHub check-run annotation 明确报错 `The configuration 'macos-14-arm64-us-default' is not supported`——该标签在当前仓库/账号的 GitHub 托管 runner 路由下不受支持。故改为已证实可进入队列的 `macos-15`（arm64）。
- **保留 `macos-15-intel` 或同时跑 Intel + ARM 两个 macOS job** — 最强理由：Intel 池分配更快、多架构覆盖更广。—— **被否**：违背用户「不需要 Intel、只要 ARM」的明确指令，且慢速 Intel 冷编译拖长 CI。
- **用 `macos-latest` 标签代替 `macos-15`** — 最强理由：不用手写系统版本号。—— **被否**：`macos-latest` 是浮动标签（实测曾解析到 macOS 26 arm64 预览系统池），钉死 `macos-15` 同为 arm64 且行为与镜像可预期；若未来 `macos-15` 退役再切到当时正式的 ARM 标签。

## Consequences

- **收益**：CI 的 macOS 测试完全面向用户实际使用的 ARM Apple Silicon Mac（`macos-15`），移除慢速且不被需要的 Intel job；PR 检查数量与核心测试门禁保持完整。
- **代价与已知上限**：arm64 runner 池存在容量排队波动（GitHub 提示 `Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times`）——排队阶段若超过 GitHub 托管上限会被平台取消（`conclusion: cancelled`），可通过 `gh run rerun --failed` 在容量空闲时重跑（超时 `timeout-minutes: 20` 只计开跑后时长，正常开跑后非 UI 编译测试在分钟级完成）。若 `macos-15` 也遭遇极端持续排队，可选择同样受支持的其他 arm64 标签（如 `macos-15` 重试或 `macos-latest`）并在汇报中如实说明，绝不静默改回 Intel。
- **重访信号**：当 `macos-15` arm64 被官方弃用、或出现稳定的非预览新版 ARM 标签、或用户变更目标硬件要求时调整；变更时继续保持 ARM 架构而非 Intel。
