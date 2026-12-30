# Agent Note: 统一回忆状态机 RecallSession 与引导热身录音/ASR 槽隔离

Status: implemented

## Problem

在拆分前，引导课热身复习（`GuidedSessionState.warmup_*` 与 `state_v2.rs` 的 19 个热身方法）与独立复习队列（`AppState.review_*`、`review_engine.rs`、`state.rs::rate_current_card`）以双胞胎形式并存，同时存在四类结构性缺陷：

1. **交互与评分行为持续漂移**：两处各维护一套几乎同构的字段与方法，但重复选择保护、FSRS 评分防重、失败提示与回滚语义各自演化，任意改动都必须双写且极易漏同步。
2. **引导热身与引导口语串用录音状态与 ASR 槽**：引导热身共用 `AppState.speaking_is_recording`、`speaking_recording_elapsed_ms`、`AppState.asr_guided` 以及宽泛的 `ErrorScope::Guided` 失败回写分支，且 `AppState::poll` 按路由而非录音归属回写计时，导致热身录音标志/计时或转写取消/错误会串扰同一引导会话的口语练习步骤。
3. **乐观评分回滚缺少细粒度隔离**：整份替换 `GuidedSessionState` 快照的旧回滚无法安全处理并发乐观评分下的 `done` 增量、已删卡防复活、延迟录音回收以及用户离开热身并进入后续步骤后的不强拽保护。
4. **扁平 `AppState` 难以渐进归拢领域状态**：如果不先建立可复用的纯内存状态机与领域效应执行边界，后续把独立复习与其余领域子状态从 `AppState`/`state_v2.rs` 渐进拆分时会在 UI 回调与事件分发之间产生双向耦合。

## Decision

1. **`RecallSession` 归属 `english-app`（`crates/app/src/review/{mod,recall,executor}.rs`）而非 `english-core`**：
   - `RecallSession` 直接持有桌面 UI 交互态（`rune::TextEdit`、`AsyncStatus`、`TranscribeSlot`、`ErrorScope`）并产出声明式 `RecallEffect` 列表；`english-core` 严禁依赖 `rune`/`antd-rune`，继续专注纯 FSRS 调度（`english_core::schedule`）与题型构建/判题纯函数（`build_warmup_challenge`、`check_warmup_*`）。
   - `crates/app/src/review/executor.rs` 提供统一异步落库执行器 `AppState::run_persist_rating`（基于 `spawn_blocking` 调用 `Storage::record_card_review_tx` 及可选错题写入，统一回发 `AppEvent::RatingSettled`，并提供可注入闭包的 `run_persist_rating_with` 供确定性失败测试）与 `execute_recall_effects` 效应解释器。

2. **以 `RecallPolicy` 显式编码迁移期入口差异而非强行抹平**：
   - `RecallPolicy::guided_warmup_default()` 保持引导热身既有产品契约：`RatingAdvanceTiming::Optimistic`、`max_queue_len = Some(8)`、`capture_mistake_on_again = false`、`write_unit_progress_on_finish = true`、`sync_current_from_queue_head = true`、`show_dictation_diff = false`、`replay_falls_back_to_last_recording = false`、`DistractorPolicy::CurrentUnitLinesThenFillOthers`、Again 提示文案「已放回热身队尾，稍后再巩固一次」。
   - `RecallPolicy::standalone_default()` 为下一阶段独立复习接入预留等价策略：`RatingAdvanceTiming::AfterPersistAck`、`max_queue_len = None`、`capture_mistake_on_again = true`、`write_unit_progress_on_finish = false`、`sync_current_from_queue_head = false`、`show_dictation_diff = true`、`replay_falls_back_to_last_recording = true`、`DistractorPolicy::StandaloneFirstTwelveCurriculumLines`。
   - 两条路径共用同一套 `pending_ratings` 同卡防重（禁止同一 `card_id` 并发落库竞态）、`done` 增量回滚（乐观失败仅撤销本笔非 `Again` 评分的 `done` 增量）、会话级 `guided_step_advanced` + `guided_post_warmup_progressed` 步骤回退保护、延迟回收 `deferred_reclaim_paths` 与已删卡修剪（`prune_to_existing_cards`，与 [画像保存与后台列表快照的单调水位线防乱序回滚守卫](../bug-fix/2026-12-28-profile-and-snapshot-async-ordering-guards.md) 协同守住幽灵卡不复活不变量）。

3. **引导热身接入 `RecallSession` 并彻底隔离录音归属与 ASR 槽**：
   - `GuidedSessionState` 移除 12 个 `warmup_*` 散字段，收敛为单个 `pub recall: RecallSession` 与轻量 `warmup_advance_rollback: Option<WarmupAdvanceRollback>`；移除 `AppState.guided_rate_snapshots` 与 `guided_warmup_last_rated_card`。
   - `AppState` 用 `pub recording_owner: Option<RecordingOwner>` 取代 `ActiveRecordingKind`，`AppState::poll`、`navigate`、录音中断/失败/超时自动收尾均按 `recording_owner` 精确同步或清理目标会话字段；引导热身使用 `gs.recall.{is_recording,recording_elapsed_ms,voice_slot}`，不再读写 `speaking_is_recording`/`speaking_recording_elapsed_ms`/`asr_guided`；`AppState.asr_guided` 专供引导口语步骤使用（详见 [本地 Whisper 有界可取消转写与分流程 ASR 槽](../bug-fix/2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)）。
   - 新增带 `(host, session_epoch, seq, card_id)` 的 `AppEvent::{RatingSettled,RecallVoiceTranscribed,RecallAsrCancelled,RecallVoiceTranscribeFailed}`；`AppEvent::Error { scope: ErrorScope::Guided, .. }` 与 `AsrCancelled { scope: ErrorScope::Guided, .. }` 不再重置 `gs.recall.voice_status`；`shortcuts.rs` 收敛为共享 `handle_recall_shortcut(RecallHost, &Key)`。录音延迟回收与孤儿清扫路径同步接入 [个人录音源头堵漏与启动延迟孤儿清扫](../bug-fix/2026-12-29-orphan-recording-reclamation-and-tts-cache-resilience.md) 的 `collect_active_ui_slot_audio_paths` / `detach_and_reclaim_abandoned_recording`。

## Alternatives considered

- **把 `RecallSession` 下沉到 `english-core`，在 `english-app` 再维护一层 `TextEdit`/UI 同步适配器** — 最强理由是 `english-core` 天然无 UI 依赖、纯单测最轻量；但 `TextEdit` 光标/选区、异步 `TranscribeSlot` 与录音状态若拆到两层双向镜像，会重新引入一层易漂移的胶水同步代码。把 `RecallSession` 放在 `english-app::review` 且不持有 `Storage`/`Audio`/`Runtime` 句柄，既保持纯内存毫秒级单测，又零镜像样板且严守 `english-core` 禁 `rune` 红线。
- **继续保留 `GuidedWarmupRateSnapshot` 整份克隆 `GuidedSessionState` 做失败回滚** — 最强理由是单卡失败恢复代码短、无需维护 `PromptSnapshot`；但在用户连续乐观评分多卡或已进入后续阅读/练习步骤后，整份覆盖 `self.guided` 会把用户后续完成的练习答案、词汇标记甚至口语草稿全部抹掉。按 `PendingRating` 记录每张卡的 `prev_card`/`prev_queue_index`/`PromptSnapshot` + 仅回滚本笔 `done` 增量 + `guided_post_warmup_progressed` 护栏，既能完整恢复热身作答，又不破坏后续步骤数据。
- **保留 `guided_warmup_last_rated_card` 允许同一张 `card_id` 在前一次 `Again` 尚未落库时再次提交评分** — 最强理由是旧测试无需等待首笔异步写库即可同步连评 `A -> B -> A`；但同一张卡并发进入两个 `spawn_blocking` FSRS 写库会造成乱序覆盖 `cards` 记录并覆盖 `pending_ratings` 回滚快照。严格按 `card_id` 拦截在途重复提交才符合 `srs-core-and-daily-plan` 规格契约与数据一致性。

## Consequences

- **收益**：引导热身全部 19 个方法与 12 个状态字段收敛到统一纯状态机 + 薄包装；热身录音与转写状态与引导口语彻底物理隔离；乐观评分失败支持细粒度队列/计数/作答快照/延迟录音回收与步骤回退护栏；快捷键处理已完成合并，为下一阶段（独立复习迁入 `ReviewDomainState` 与彻底清理 `ActiveRecallState`）提供现成执行器与事件协议。
- **代价与已知上限**：过渡期内 `AppEvent` 暂时并存旧 `CardRated`/`CardRatingFailed`/`WarmupVoiceTranscribed`（供尚未迁移的独立复习与兼容调用使用）与新 `RatingSettled`/`RecallVoice*` 事件；同一张卡在 `Again` 异步落库完成前若瞬间转回队首，需等待该卡首笔持久化结算后方可再次评分（本地 SQLite 通常在毫秒级完成）。**重访信号**：当独立复习完成接入 `ReviewDomainState` 且所有平铺旧事件迁移完毕时，回收旧平铺事件变体并同步更新本笔记中的事件与字段布局事实。

## Verification

- `cargo test --locked -p english-app --lib review::recall`：17 项纯内存状态机与边界回归单测全部通过。
- `cargo test --locked -p english-app --test suite_core_flows recall_session_unified`：新增 5 项端到端集成测试（`guided_warmup_asr_slot_isolated_from_guided_speaking`、`warmup_recording_flags_do_not_leak_into_guided_speaking`、`guided_warmup_persist_failure_rolls_back_queue_and_answer_snapshot`、`guided_warmup_again_policy_does_not_capture_mistake_by_default`、`guided_warmup_eight_card_cap_and_standalone_queue_independence`）全部通过。
- `cargo test --workspace --locked`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py` 与 Agent Notes 三线门禁脚本全部通过。
