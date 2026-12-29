# Agent Note: 异步集成测试改用条件轮询与 `snapshot_seq`

Status: implemented

## Problem

GitHub Actions 的 `CI`（run `51912571110`）与 `Release Windows`（run `51912570765`）在 `windows-latest` 上连续失败于 `crates/app/tests/v2_guided_session.rs:167`（`left: A1, right: B1`）。根因是测试普遍采用裸事件计数 `wait_for_events(state, N)`：

1. `start_guided_session` 与每步 `guided_next_step` 各派生一次 `AppEvent::UnitProgressSaved`，但循环只等待固定 1 个事件，且 `persist_unit_progress` 会先乐观调用 `merge_unit_progress` 更新内存状态。
2. 内存条件提前满足后，尾部在途的 `UnitProgressSaved` 仍留在后台队列中；当测试直接写入 `CefrLevel::B1` 到 SQLite 并调用 `refresh_all()` + `wait_for_events(1)` 时，较慢的 CI Runner 上 `SnapshotLoaded` 晚于残留 `UnitProgressSaved` 到达，`wait_for_events(1)` 误消费旧事件即返回，读到的仍是 `A1`。
3. 审计发现 `v3_phonetics.rs`、`v4_mistakes_and_shadowing.rs`、`v2_settings_and_export.rs`、`v2_startup_and_onboarding.rs` 与 `v5_quick_dict_heatmap_polish.rs` 同样存在多事件异步派发与乐观更新下的计数错位风险。

## Decision

1. 在 `AppState`（`crates/app/src/state.rs`）中增加单调递增计数器 `snapshot_seq: u64`，仅在 `AppEvent::SnapshotLoaded` 完整应用后执行 `saturating_add(1)`，不改动 `SnapshotLoaded` 整表替换语义（`BackupImported` 依赖该语义）。
2. 新增共享测试辅助模块 `crates/app/tests/common/mod.rs`，提供 `wait_until(state, label, pred)`（8 秒超时、15 ms 间隔 `drain_events` 轮询）、`refresh_and_wait(state)`（等待 `snapshot_seq > before`）与 `complete_onboarding_and_wait(state)`（等待 `snapshot_seq > before && onboarding_completed`）。各辅助函数标注 `#[allow(dead_code)]` 以兼容仅引用子集的集成测试二进制。
3. 将上述 6 个异步集成测试中的裸 `wait_for_events` 全部替换为基于状态谓词的 `common::wait_until` / `common::refresh_and_wait` / `common::complete_onboarding_and_wait`。对存在乐观内存更新或后续需要重读整库的步骤（如 `unit_progress` 完成/掌握门槛、`profile` 变更、`add_word_to_review`、评分复习），谓词同时核验内存状态与 SQLite 持久化行；对 `detach_external_ecdict` 这类可能与前序状态同值的操作，调用前先清空 `settings_draft.ecdict_notice` 再等待新通知到达。

## 关键不变量

- 任何测试在调用 `refresh_all()` 读取数据库前，必须（must）确认前置异步写入已在 SQLite 落盘，而不能只看乐观更新后的内存字段。
- `AppState::snapshot_seq` 必须（must）在 `AppEvent::SnapshotLoaded` 所有字段赋值完毕后才递增，避免观察到半应用快照。
- `wait_until` 的超时与失败信息必须（must）带清晰 `label`，避免无上下文断言失败。
- **墙钟硬截止与内层预算不打架（CI-4a 收敛纪律）**：测试若用 `tokio::time::timeout` 包外层硬截止，外层时长必须（must）大于被测内部超时/取消预算；内层不得再叠一个比外层更紧或接近的 `elapsed() < ...` 重复墙钟断言（高负载 CI 上外层未超时内层先误炸，例如外层 3s 内层 `<2s`、外层 6s 内层 whisper 预算 10s）——只断言返回了正确的 `Timeout`/`Cancelled` 错误类型与副作用（临时文件清理、子进程已 reap）即可，外层 `timeout` 本身就是墙钟硬截止。文件/PID 落盘同步用带长上限（如最长 10s）的条件轮询提前退出，不用固定次数短轮询猜最坏调度延迟。Mock 包装脚本里的长睡眠（`sleep 30`/`ping -n 30`）只需略大于内层超时（如内层 1s 配 6s），并配合生产侧 Windows `taskkill /T /F` 进程树清理消除孙进程占管道导致的测试二进制 30s 拖尾（见 [本地 whisper.cpp 有界可取消执行笔记](../bug-fix/2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)）。

## Alternatives considered

- **在测试中插入固定 `sleep(200ms)` 排空在途事件** — 最强论据是改动极小、无需新增字段；但在高负载 CI 虚拟机上固定时长既不可靠又拖慢全量测试，且掩盖真正的完成条件。
- **在 CI 中强行加入 `--test-threads=1`** — 最强论据是减少并发争用；但问题根因是单测试内 `AppState` 自身后台任务与主线程测试之间的事件乱序，串行跑测试无法消除 `UnitProgressSaved` 抢占 `SnapshotLoaded` 的竞态。
- **在测试模式下把 `spawn_blocking` 改为同步执行** — 最强论据是消除所有异步时序；但会让测试偏离真实桌面端异步事件回传路径，失去捕获真实 `AppEvent` 顺序/覆盖缺陷的能力。

## Consequences

- **收益**：彻底根治 `CI` 与 `Release Windows` 上的 `left: A1, right: B1` 偶发/必现失败，并统一消除 6 个异步集成测试中的事件计数竞态；新增 `snapshot_seq` 仅占 8 字节且无运行时开销。
- **代价与已知上限**：部分测试谓词直接查询 SQLite 以确认落盘，耦合了一层存储校验；`phase1_loop.rs`、`phase2_listening.rs`、`phase3_speaking.rs`、`phase4_integration.rs` 与 `v2_practice_modes.rs` 在当日曾因改动窗口避让而暂缓迁移，**现已在第二批 CI-4 c 中全部 `mod common;` 迁入 `common::wait_until`/`common::refresh_and_wait`**（这 5 个文件中所有 `wait_for_events(N)` 计数等待与本地重复 `wait_for_events` helper 均已清零，`refresh_all(); wait_for_events(1)` 统一改为按本次 `snapshot_seq` 等快照；同时 `v11_offline_asr_install.rs` 的模型下载中取消测试已由固定 `sleep(120ms)` 改为服务端已发送模型字节计数 `>= 64 KiB` 且客户端进度处于模型阶段后才触发取消，见 `v11_offline_asr_install` 中 `model_bytes_sent` 条件等待）。Linux 无头环境下跑文件播放测试所需的 GStreamer 运行库与插件前置条件见 [Linux 无头测试运行 rune::Player 的 GStreamer 运行时前置条件](../../implemented/testing/2026-12-28-linux-headless-player-gstreamer-runtime.md)。**重访信号**：若未来新增异步测试再次出现基于事件个数 `N` 而非业务状态条件的同步模式，应直接复用 `common::wait_until`/`common::refresh_and_wait` 拒绝引入新的 `wait_for_events`。

与测试等待策略配套的竞态根因治理案例（第四批收尾）：高并发压力下暴露的 `ProfileSaved`/`SnapshotLoaded` 乱序回滚与快照重建复习队列幽灵卡并非测试假 flaky，而是通过状态机单调序号围栏与复习队列引用不变量根治的（配套确定性事件注入回归测试 `v12_state_consistency_races.rs` 和 80 进程并发 0 失败验证，详见互链笔记 [画像保存与后台列表快照的单调水位线防乱序回滚守卫](../../implemented/bug-fix/2026-12-28-profile-and-snapshot-async-ordering-guards.md)）。

## Verification

- 本地运行 Agent Notes 三线门禁（`verify-agent-note-tree.ts`、`verify-agent-note-format.ts`、`verify-archived-agent-notes.ts`）。
- 本地 `cargo test --workspace` 全量通过且零警告。
- 连续 5 轮压测 6 个修改后的异步集成测试目标全部通过。
- 推送 `origin/main` 后验证 GitHub Actions `CI` 与 `Verify Agent Notes` 均为 `success`。
