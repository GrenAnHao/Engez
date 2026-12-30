# Agent Note: CI 跨平台测试 macOS 仅使用 ARM 架构运行器

Status: implemented

> **取代提示（历史 `## Decision` 保留原记录）**：因 GitHub 托管 macOS ARM64 池（`macos-latest` 与 `macos-15`）均持续出现排队 15 分钟无 runner 被平台取消，经维护者明确决策已从 `.github/workflows/ci.yml` 彻底移除 macOS 测试，`test-cross` 现仅运行 `ubuntu-latest`，详见 [CI 跨平台测试移除 macOS，仅保留 Windows 全量与 Ubuntu POSIX 测试](2026-12-30-ci-drop-macos-from-test-cross.md)。

## Problem

第一批止血 PR（见 [CI 质量与依赖边界门禁笔记](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)）曾把 `.github/workflows/ci.yml` 的 `test-cross` macOS 矩阵项设为 `macos-15-intel` 以避开当时拥挤的 arm64 池。但用户在飞书明确指令（trigger `1578308d533a6894749d37072ee46472`）：「CI 不需要 macOS Intel 版本，只需要 ARM 架构的就行了」——仓库作者明确要求 CI 只跑 ARM Mac，优先于 agent 为绕排队选的 Intel 标签。同时实测发现当前时段 GitHub 不同 arm64 标签镜像池的可用容量差异很大，需要按真实调度结果选可运行的 ARM 标签。

## Decision

1. **`.github/workflows/ci.yml` 的 `test-cross` 矩阵固定为 `os: [ubuntu-latest, macos-latest]`**，彻底移除 `macos-15-intel`（以及任何 Intel macOS 标签）：
   - `macos-latest` 在 GitHub Actions 上是 **Apple Silicon arm64** 标签（第一批实测其解析到 `macos-26-arm64` arm64 镜像池）。
   - 只跑非 UI 逻辑 crate 命令保持不变：`cargo test --locked -p english-core -p english-storage -p english-ai`；`fail-fast: false` 与 `timeout-minutes: 20` 不变。PR 检查总数仍为 8 项（`fmt`、`clippy` Windows、`boundaries`、`audit`、`test` Windows、`verify` 加 2 个 `test-cross`）。
2. **后续 PR 一律以 ARM macOS 矩阵为准**：后续优化批次 PR 基于含本变更的新 `main` 自然继承 ARM 配置，不在任何工作流新增 Intel macOS job。若 `macos-latest` 也遭遇 GitHub 纯排队 15 分钟容量超时（job `cancelled` 且 `runner_name` 为空），只能做有界重跑或由用户决定是否合并不受分支保护的 `main` 或给纯排队取消设置容忍，绝不擅自改回 Intel。
3. 本决定**只取代**旧 CI 质量笔记中 `test-cross` 的 macOS 标签选择（原 `macos-15-intel` 描述在该笔记 `## Decision` 保留为历史记录并附取代互链），其余 CI 门禁、并发取消与权限条款继续原样有效。

## Alternatives considered

- **用 `macos-14` 作为 ARM 标签（首次尝试）** — 最强理由：较早的正式 GA 版本标签。—— **被否（实测失败）**：在 PR #8 首轮运行中 `macos-14` job 1 秒内被取消（`runner_name` 为空），annotation 明确报错 `The configuration 'macos-14-arm64-us-default' is not supported`——该标签在当前仓库/账号托管 runner 路由下不受支持。
- **用 `macos-15` 固定版本标签作为 ARM 标签（第二次尝试，含一次重跑共 2 次）** — 最强理由：固定 macOS 15 版本不用浮动标签，且配置受支持（能正常 `queued` 进入队列而非秒拒）。—— **被否（实测持续容量不足）**：在 PR #8 上两次尝试（首次 run 与 `rerun --failed` 各一次）均**精确排队 15 分 02 秒后被平台容量取消**（第一次 `08:10:23`–`08:25:25`、第二次 `08:27:57`–`08:42:59`），两次 `runner_name` 均为空、`steps` 为 0（代码完全未运行）。GitHub 的 macOS arm64 队列在 `macos-15` 镜像池上存在超过 15 分钟平台队列获取上限的容量瓶颈；继续无限重跑同一标签违反「有界重试、不无限循环」原则。因此改试指向另一镜像池（`macos-26-arm64`）的同架构标签 `macos-latest`。
- **保留 `macos-15-intel` 或重新加回 Intel job** — 最强理由：Intel 池分配快、CI 立刻能绿。—— **被否**：直接违背用户「不需要 Intel、只要 ARM」的明确指令。

## Consequences

- **收益**：CI 的 macOS 测试完全面向 ARM Apple Silicon（`macos-latest` arm64），彻底去除用户不需要的慢速 Intel job；严格遵从用户的平台偏好，同时避开已证实秒拒的 `macos-14` 和已证实两次 15 分钟容量超时的 `macos-15` 镜像池。
- **代价与已知上限**：`macos-latest` 是浮动标签（系统镜像随 GitHub 默认迁移）且同属 arm64 总池，若整个 arm64 池持续满载仍可能遭遇 15 分钟纯排队取消（此时 PR 的 `mergeStateStatus` 为 `UNSTABLE`；因 `main` 未开启分支强制保护，真人可决定是否直接合并已人工审查的 PR 并稍后重跑该 job，或在 Issue #2 CI-2 建议的方向下给纯排队取消单独设置非阻断策略——涉及是否容忍取消的策略改变交由用户拍板，agent 不擅自把测试设为可失败忽略）。重访信号：当 arm64 池容量恢复、`macos-15` 不再排队取消、或用户给出新的 macOS 标签偏好时调整（仍保持 ARM）。
