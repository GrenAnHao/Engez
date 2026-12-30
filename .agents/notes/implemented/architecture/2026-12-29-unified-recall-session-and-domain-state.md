# Agent Note: 统一回忆状态机 RecallSession、ReviewDomainState 与录音/ASR 槽隔离

Status: implemented

## Problem

在拆分前，引导课热身复习（`GuidedSessionState.warmup_*` 与 `state_v2.rs` 的 19 个热身方法）与独立复习队列（`AppState.current_review`/`review_queue`/`review_recall: ActiveRecallState`/`asr_review` 等 13 个散字段、`review_engine.rs`、`state.rs::rate_current_card`）以双胞胎形式并存，同时存在四类结构性缺陷：

1. **交互与评分行为持续漂移**：两处各维护一套几乎同构的字段与方法，但重复选择保护、FSRS 评分防重、失败提示与回滚语义各自演化，任意改动都必须双写且极易漏同步；视图层 `views/active_recall.rs` 与快捷键层 `shortcuts.rs` 也被迫维持两套平行的字段提取逻辑。
2. **引导热身与引导口语串用录音状态与 ASR 槽**：引导热身共用 `AppState.speaking_is_recording`、`speaking_recording_elapsed_ms`、`AppState.asr_guided` 以及宽泛的 `ErrorScope::Guided` 失败回写分支，且 `AppState::poll` 按路由而非录音归属回写计时，导致热身录音标志/计时或转写取消/错误会串扰同一引导会话的口语练习步骤。
3. **乐观评分回滚缺少细粒度隔离**：整份替换 `GuidedSessionState` 快照的旧回滚无法安全处理并发乐观评分下的 `done` 增量、已删卡防复活、延迟录音回收以及用户离开热身并进入后续步骤后的不强拽保护。
4. **扁平 `AppState` 难以渐进归拢领域状态**：如果不先建立可复用的纯内存状态机与领域容器（`ReviewDomainState`）及效应执行边界，后续把其余领域子状态从 `AppState`/`state_v2.rs` 渐进拆分时会在 UI 回调与事件分发之间产生双向耦合。

## Decision

1. **`RecallSession` 归属 `english-app`（`crates/app/src/review/{mod,recall,executor}.rs`）而非 `english-core`**：
   - `RecallSession` 直接持有桌面 UI 交互态（`rune::TextEdit`、`AsyncStatus`、`TranscribeSlot`、`ErrorScope`）并产出声明式 `RecallEffect` 列表；`english-core` 严禁依赖 `rune`/`antd-rune`，继续专注纯 FSRS 调度（`english_core::schedule`）与题型构建/判题纯函数（`build_warmup_challenge`、`check_warmup_*`）。
   - `crates/app/src/review/executor.rs` 提供统一异步落库执行器 `AppState::run_persist_rating`（基于 `spawn_blocking` 调用 `Storage::record_card_review_tx` 及可选错题写入，统一回发 `AppEvent::RatingSettled`，并提供可注入闭包的 `run_persist_rating_with` 供确定性失败测试）与 `execute_recall_effects` 效应解释器。

2. **以 `RecallPolicy` 显式编码双入口迁移期差异而非强行抹平**：
   - `RecallPolicy::guided_warmup_default()` 保持引导热身既有产品契约：`RatingAdvanceTiming::Optimistic`、`queue_cap = Some(8)`、`capture_mistake_on_again = false`、`write_unit_progress_on_finish = true`、`sync_current_from_queue_head = true`、`replay_falls_back_to_last_recording = false`、`DistractorPolicy::CurrentUnitLinesThenFillOthers`、Again 提示文案「已放回热身队尾，稍后再巩固一次」。
   - `RecallPolicy::standalone_default()` 保持独立复习与错题专项队列既有产品契约：`RatingAdvanceTiming::AfterPersistAck`、`queue_cap = None`、`capture_mistake_on_again = true`、`write_unit_progress_on_finish = false`、`sync_current_from_queue_head = false`、`replay_falls_back_to_last_recording = true`、`DistractorPolicy::StandaloneFirstTwelveCurriculumLines`。
   - 两条路径共用同一套 `pending_ratings` 同卡防重（禁止同一 `card_id` 并发落库竞态）、`done` 增量回滚（乐观失败仅撤销本笔非 `Again` 评分的 `done` 增量）、会话级 `guided_step_advanced` + `guided_post_warmup_progressed` 步骤回退保护、延迟回收 `deferred_reclaim_paths` 与已删卡修剪（`prune_to_existing_cards`，与 [画像保存与后台列表快照的单调水位线防乱序回滚守卫](../bug-fix/2026-12-28-profile-and-snapshot-async-ordering-guards.md) 协同守住幽灵卡不复活不变量）。

3. **引导热身与独立复习双入口接入 `RecallSession`，统一视图/快捷键并隔离录音归属与 ASR 槽**：
   - **引导热身**：`GuidedSessionState` 移除 12 个 `warmup_*` 散字段，收敛为单个 `pub recall: RecallSession` 与轻量 `warmup_advance_rollback: Option<WarmupAdvanceRollback>`；移除 `AppState.guided_rate_snapshots` 与 `guided_warmup_last_rated_card`。
   - **独立复习**：在 `crates/app/src/review/mod.rs` 定义 `ReviewDomainState { pub recall: RecallSession }` 挂载为 `AppState.review`（并迁入 `enrich_warmup_challenge_lexicon` 与 `ReviewDomainState::sync_after_cards_snapshot`，统一收拢 `SnapshotLoaded`/`CardsAndStatsRefreshed` 后的空闲队列重建与已删卡修剪，避免 `MistakesRefreshed` 跨通道覆盖卡片/计划/回忆草稿，见 [错题与卡片快照字段归属契约](../bug-fix/2026-12-29-mistakes-and-cards-snapshot-field-ownership.md)）；移除 `AppState` 顶层 13 个独立复习散字段（`current_review`、`review_queue`、`review_answer_shown`、`review_session_done`、`review_dictation_edit`、`review_dictation_diff`、`review_recall`、`review_is_recording`、`review_recording_elapsed_ms`、`review_last_recording_path`、`asr_review`、`review_rating_pending`、`standalone_last_rated_card`）及 `ActiveRecallState` 结构体；`review_engine.rs`、`start_review_queue`、`rate_current_card`、`MistakeQueueReady` 与 `prune_review_queue_to_existing_cards` 全部收敛为 `review.recall` 薄包装与效应执行；旧 `AppEvent::CardRated`/`CardRatingFailed` 委托到同一结算路径（成功落库统一发出 `RatingSettled` + `CardsAndStatsRefreshed`）。
   - **统一视图与快捷键**：`views/active_recall.rs` 通过统一只读投影 `RecallViewState::from_session`/`from_app` 取数（消除双分支字段提取并按 `is_current_rating_pending()` 禁用评分按钮），保留 `guided-warmup`/`review-recall`/`guided-rate`/`rate` 全部组件 key；`shortcuts.rs` 通过单一 `handle_recall_shortcut(RecallHost, &Key)` 从单一 `&RecallSession` 读取状态并复用 `can_rate_current()` 防重。
   - **录音归属与 ASR 槽隔离**：`AppState` 用 `pub recording_owner: Option<RecordingOwner>` 取代 `ActiveRecordingKind`，`AppState::poll`、`navigate`、录音中断/失败/超时自动收尾均按 `recording_owner` 精确同步或清理目标会话字段；引导热身与独立复习分别独占各自 `RecallSession` 内的 `{is_recording,recording_elapsed_ms,voice_slot}`，`AppState.asr_guided` 专供引导口语步骤使用（详见 [本地 Whisper 有界可取消转写与分流程 ASR 槽](../bug-fix/2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)）。新增带 `(host, session_epoch, seq, card_id)` 的 `AppEvent::{RatingSettled,RecallVoiceTranscribed,RecallAsrCancelled,RecallVoiceTranscribeFailed}`；`AppEvent::Error { scope: ErrorScope::Guided | ErrorScope::Review, .. }` 不再按 scope 猜写 `voice_status`。录音延迟回收与孤儿清扫路径同步接入 [个人录音源头堵漏与启动延迟孤儿清扫](../bug-fix/2026-12-29-orphan-recording-reclamation-and-tts-cache-resilience.md) 的 `collect_active_ui_slot_audio_paths` / `detach_and_reclaim_abandoned_recording`。

4. **领域子模块第一批归拢（`roleplay/` 与 `backup/`）及 `AppEvent` 过渡双变体转发规则**：
   - **角色扮演域（`crates/app/src/roleplay/mod.rs`）**：将 `RoleplayState` 定义迁入 `crate::roleplay`（`state_v2.rs` 保留 `pub use crate::roleplay::RoleplayState;` 兼容），把原 `AppState` 顶层的 `roleplay_scenarios`、`dialogue_sessions`、`asr_roleplay`、`roleplay_session_guard`、`roleplay_turn_guard` 收拢进 `AppState.roleplay`（字段名分别为 `scenarios`、`dialogue_sessions`、`asr_slot`、`session_guard`、`turn_guard`）；新增 `RoleplayEvent`（`SessionStarted`/`ReplyReady`/`Transcribed`/`IssueSaveFailed`）与 `AppState::handle_roleplay_event`，并将角色扮演相关业务方法（含 `roleplay_toggle_recording`/`finish_roleplay_recording`）整体迁入 `src/roleplay/mod.rs`。
   - **备份与删除域（`crates/app/src/backup/mod.rs`）**：新增 `BackupDomainState` 挂载为 `AppState.backup`，收拢原顶层 `export_status`、`import_status`、`pending_restore_path`、`include_external_audio_in_zip`、`backup_cancel_flag`（字段名 `cancel_flag`）与 `pending_deletions`；新增 `BackupEvent`（`DataExported`/`BackupImported`/`ZipBackupExported`/`ZipBackupImported`/`TransferProgress`/`TransferCancelled`/`UserRecordsDeleted`/`UserRecordDeleteFailed`）与 `AppState::handle_backup_event`，并将 JSON/ZIP 导出导入与恢复确认门方法从 `state.rs`/`ecdict_manager.rs` 迁入 `src/backup/mod.rs`（`state_deletion.rs` 统一写入 `self.backup.pending_deletions` 并发送 `AppEvent::Backup(...)`）。
   - **过渡双变体转发规则**：`AppEvent` 新增包装变体 `AppEvent::Roleplay(RoleplayEvent)`、`AppEvent::Backup(BackupEvent)`、`AppEvent::Wordbook(WordbookEvent)` 与 `AppEvent::Settings(SettingsEvent)`，生产发送点一律切换至领域包装变体；过渡期内 `AppEvent` 仍保留原有平铺变体并在 `apply_event` 中用一行转发到各领域处理器，确保尚未迁完的测试与外部事件注入无缝兼容，待全部领域子模块拆分完成后的收尾批统一回收无发送点的旧变体。

5. **领域子模块第二批归拢（`wordbook/` 与 `settings/`）**：
   - **词书与词态域（`crates/app/src/wordbook/mod.rs`）**：新增 `WordbookDomainState` 挂载为 `AppState.wordbook`（与测验状态 `AppState.wordbook_study` 明确区隔），收拢 `wordbooks`、`active_wordbook_progress`、`active_wordbook_batch`、`word_states`、`word_state_filter`、`word_state_search_edit`、`word_state_visible_limit`、考纲范围状态（`exam_wordbook_scopes`/`applied_exam_wordbook_scopes`/`wordbook_scope_*`）与批次守卫（`batch_guard`/`latest_req_id`/`apply_watermark`/`pending_known`）。`wordbook` 域作为 `word_states` 的唯一写属主并强制单调 `updated_at` 写库与事件回写守卫，对外提供只读访问器 `AppState::word_states()` / `AppState::word_state(&lemma)`；新增 `WordbookEvent`（`BatchLoaded`/`WordStateUpdated`/`WordStateWriteFailed`/`WordAddedToReview`/`UnitKeyVocabEnrolled`/`ExamScopeApplied`）与 `AppState::handle_wordbook_event`，并将原 `state_v2.rs` 的词书选书、批次加载、词态标记与单元核心词入队方法迁入 `src/wordbook/mod.rs`。
   - **设置、TTS 与离线资产域（`crates/app/src/settings/{mod,tts}.rs`）**：新增 `SettingsDomainState` 挂载为 `AppState.settings`，收拢 `settings_draft`（`SettingsDraft`）、`ai_config`、`ai_config_sources`、`tts_state`（`TtsRuntimeState`）、`tts_cache_clearing`、`openai_tts_cooldown_until_ms`、`local_tts` 及序号水位线（与 [本地系统 TTS 独占后台线程队列与异步音色缓存](2026-12-30-background-local-tts-queue.md) 同步）、在线 TTS 并发/坏缓存守卫、`ecdict_*`、`asr_*`/`selected_whisper_model_tier`/`homebrew_whisper_*` 与麦克风设备选择状态；新增 `SettingsEvent` 及拆分为 `handle_profile_saved`/`handle_ai_tts_event`/`handle_offline_asset_event` 的领域处理器，并将画像偏好与混合/本地 TTS 播报方法迁入 `src/settings/{mod,tts}.rs`（`state_v2.rs` 暂保留 `SettingsDraft`/`TtsRuntimeState`/`friendly_tts_fallback_reason` 兼容重导出）。`ErrorScope::AiTest`/`ErrorScope::Settings` 统一路由到 `AppState::handle_settings_error`，绝不窥探或改写 `backup.import_status`。

## Alternatives considered

- **把 `RecallSession` 下沉到 `english-core`，在 `english-app` 再维护一层 `TextEdit`/UI 同步适配器** — 最强理由是 `english-core` 天然无 UI 依赖、纯单测最轻量；但 `TextEdit` 光标/选区、异步 `TranscribeSlot` 与录音状态若拆到两层双向镜像，会重新引入一层易漂移的胶水同步代码。把 `RecallSession` 放在 `english-app::review` 且不持有 `Storage`/`Audio`/`Runtime` 句柄，既保持纯内存毫秒级单测，又零镜像样板且严守 `english-core` 禁 `rune` 红线。
- **继续保留 `GuidedWarmupRateSnapshot` 整份克隆 `GuidedSessionState` 做失败回滚** — 最强理由是单卡失败恢复代码短、无需维护 `PromptSnapshot`；但在用户连续乐观评分多卡或已进入后续阅读/练习步骤后，整份覆盖 `self.guided` 会把用户后续完成的练习答案、词汇标记甚至口语草稿全部抹掉。按 `PendingRating` 记录每张卡的 `prev_card`/`prev_queue_index`/`PromptSnapshot` + 仅回滚本笔 `done` 增量 + `guided_post_warmup_progressed` 护栏，既能完整恢复热身作答，又不破坏后续步骤数据。
- **保留 `guided_warmup_last_rated_card` 允许同一张 `card_id` 在前一次 `Again` 尚未落库时再次提交评分** — 最强理由是旧测试无需等待首笔异步写库即可同步连评 `A -> B -> A`；但同一张卡并发进入两个 `spawn_blocking` FSRS 写库会造成乱序覆盖 `cards` 记录并覆盖 `pending_ratings` 回滚快照。严格按 `card_id` 拦截在途重复提交才符合 `srs-core-and-daily-plan` 规格契约与数据一致性。

## Consequences

- **收益**：引导热身与独立复习（含错题专项队列）彻底消除双胞胎实现，全部收敛到单一 `RecallSession` 状态机、`ReviewDomainState`、只读 `RecallViewState` 与共享 `handle_recall_shortcut`；热身与独立复习录音/ASR 槽物理隔离且零串扰；双入口 FSRS 调度序列与画像期望保持率严格一致，失败路径均支持防重解锁与无损恢复。
- **代价与已知上限**：过渡期内 `AppEvent` 暂时保留旧平铺变体 `CardRated`/`CardRatingFailed`/`WarmupVoiceTranscribed`/`ReviewVoiceTranscribed` 的兼容委托臂（供尚未切到领域子事件的测试调用）；同一张卡在 `Again` 异步落库完成前若瞬间转回队首，需等待该卡首笔持久化结算后方可再次评分（本地 SQLite 通常在毫秒级完成）。**重访信号**：当后续领域子模块（`roleplay`/`backup`/`wordbook`/`settings`/`curriculum`/`lexicon`/`practice`）拆分完成并收敛顶层 `AppEvent` 为领域子事件枚举时，回收已无发送点的旧平铺事件变体并同步更新本笔记的领域状态布局。

## Verification

- `cargo test --locked -p english-app --lib review::recall`：17 项纯内存状态机与边界回归单测全部通过。
- `cargo test --locked -p english-app --test suite_core_flows recall_session_unified`：8 项端到端集成测试（热身/引导口语 ASR 与录音隔离、热身失败回滚与 Again 策略、8 卡热身与独立队列独立性、独立复习双击与快捷键防重、独立复习落库失败保留作答与重试、双入口 FSRS 序列与 0.80 保持率一致性）全部通过。
- `cargo test --workspace --locked`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py` 与 Agent Notes 三线门禁脚本全部通过。
