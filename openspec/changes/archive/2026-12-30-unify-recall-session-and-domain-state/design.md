# Design

## Context

行为契约见 `proposal.md` 的 Why 与两份 `specs/*/spec.md` delta（`srs-core-and-daily-plan` 3 条、`graded-curriculum-and-guided-session` 3 条）。以下为已对照当前 worktree 源码核实的现状与硬约束：

- **复习双胞胎真实结构（与报告行号一致、细节更精确）**：
  - `crates/app/src/review_engine.rs:16-26` 的 `ActiveRecallState` 有 **9 个字段**（`mode_pref`、`challenge`、`input_edit`、`selected_choice`、`hint_level`、`attempt`、`voice_audio_path`、`voice_status`、`card_started_at_ms`），由 `AppState.review_recall`（`state.rs:357`）持有；独立复习另有 **9 个散在 `AppState` 上的字段**：`current_review`（`:207`）、`review_queue`（`:352`）、`review_answer_shown`（`:353`）、`review_session_done`（`:354`）、`review_dictation_edit`/`review_dictation_diff`（`:355-356`）、`review_is_recording`/`review_recording_elapsed_ms`/`review_last_recording_path`（`:403-405`）。`review_engine.rs:60-366` 共 **16 个 `impl AppState` 方法**（307 行），另有 `state.rs` 的 `rate_current_card`（2704–2864）、`start_review_queue`（2659–2687）、`prune_review_queue_to_existing_cards`（940–965）、`rebuild_review_queue_if_idle`（2689–2702）、`play_review_listening_card`（3378–3402）、`check_review_dictation`（3404–3410，当前无外部调用点）。
  - `GuidedSessionState`（`state_v2.rs:195-225`）共 27 个字段，其中 **`warmup_*` 字段共 12 个**（`:198-209`）：9 个与 `ActiveRecallState` 逐字段同名后缀一一重复（即 Issue #2 所说“9 个一一重复”），另 3 个（`warmup_queue`、`warmup_answer_shown`、`warmup_done`）对应独立复习散在 `AppState` 上的队列/当前卡、看答案标记与完成计数。`state_v2.rs:1551-2002` 共 **19 个热身相关函数（约 452 行）**，`shortcuts.rs` 的 `handle_review_shortcut`（61–120）与 `handle_guided_warmup_shortcut`（122–189）也是成对复制。视图层 `views/active_recall.rs` 已经统一为 `render_active_recall_body(s, ui, host: RecallHost)`，但函数内部仍有 40 余处 `if is_guided` / `match host` 的二选一字段或方法分支（如 `:554-564` 分别取 `gs.warmup_input_edit` 与 `s.review_recall.input_edit`）。
- **双胞胎的现存行为差异（源码核实，决定策略默认值）**：
  - `guided_rate_warmup_card`（`:1909-2002`）同步乐观出队、`Again` 立即 `retain`+`push` 回队尾且不增 `warmup_done`，队列空则立刻 `guided_next_step()` 推进课程步骤并持久化 `UnitProgress`（`InProgress`/`Completed` 与 `step_idx` 在 `guided_next_step` `:1266-1318` 中按 `Summary` 分数门槛 60 分判定，热身推进到非 `Summary` 步骤只写 `InProgress`）；但**落库失败被静默吞掉**（`:1990` 只写 `if let Ok(Ok(next_due_ms)) = res`，失败无回滚、无 `Error` 事件），且不捕获 `Again` 错题。`Review.elapsed_ms` 恒为 `Some((now - started).max(0))`。
  - `rate_current_card`（`state.rs:2704-2864`）**非乐观**：先发 `spawn_blocking` 串行执行 `update_card_schedule_full` + `insert_review`（两条独立 SQL 未包事务），等 `AppEvent::CardRated { from_review_queue: true, requeue_card }` 回来后才在 `apply_event`（`:1244-1268`）出队/回队尾、`review_session_done + 1` 并 `refresh_review_challenge`；期间 `review_answer_shown` 仍为 `true`，评分按钮（`views/active_recall.rs:916-938`）无 `.disabled(...)` 也没有状态锁，`review_choose_option`（`review_engine.rs:133-146`）也不检查已作答标记——连点会重复写 `reviews`、重复触发 `Again` 的 `capture_mistake_async`（`:2779`）。持久化失败发 `AppEvent::Error { scope: ErrorScope::Review, retryable: true }`，队列不动所以天然不需回滚；`Review.elapsed_ms` 在 `card_started_at_ms > 0` 时为 `Some`，否则 `None`。
  - 两边 `Again` 回排算法相同（都放回队尾、`done` 不变、保留队列长度），非 `Again` 出队算法也相同；`FSRS` 调度都调用同一个纯函数 `english_core::schedule(&card, rating, now_ms, self.profile.effective_desired_retention())`（`crates/core/src/scheduler.rs:99`，内存计算，`MIN_INTERVAL_MS = 60_000`）。
  - 选项核对：`guided_warmup_choose_option`（`state_v2.rs:1665-1682`）检查 `warmup_attempt.is_some()` 与 `option_idx >= options.len()` 越界保护；`review_choose_option` 两者都不检查。拼写核对：两者都在空输入时发 `"请先输入你的答案后再核对"` warning 并返回；`review_submit_typing` 额外写 `review_dictation_edit`/`review_dictation_diff`（该 diff 在 `rate_current_card` `:2720` 用于把 `Again` 错题归为 `MistakeSource::Spelling` 而非 `Vocab`）。`retry_current` 两边都不清 `hint_level`、都保留 `voice_audio_path`、清空 `input_edit`/`selected_choice`/`attempt` 并置 `answer_shown = false`、重置 `voice_status = Idle`；`review` 额外清 `dictation_diff`。转写回传都按 `card_id` 与当前队首/当前卡比对（`apply_warmup_voice_transcript` 用 `warmup_queue.first()`，`apply_review_voice_transcript` 用 `current_review`）。
  - 挑战选项干扰句来源不同：`refresh_review_challenge`（`review_engine.rs:75-86`）从全部 `curriculum_units` 前 12 句取 `distractor_lines`；`refresh_guided_warmup_challenge`（`state_v2.rs:1587-1605`）先取当前单元 `unit.payload.lines`，不足 4 句才从其他单元补到最多 12 句；`build_warmup_challenge` 的 `progress_idx` 参数分别传 `review_session_done` 与 `warmup_done`。播放音频也不同：独立复习听力卡优先 `play_review_listening_card`（按 `ListeningCardFront` 音频片段区间+`listening_material_rate` 播放，失败 `ErrorScope::Review`），热身则看 `challenge.meta.listening_front` 音频路径存在才播片段，否则 `speak_english(target)`。以上差异属于各宿主可观察行为，本提案保留并参数化，不在合并时顺手改掉。
- **跨域共享状态串扰实证（本 worktree 仍存在）**：
  - 引导热身录音借用口语步骤的全局字段 `speaking_is_recording` / `speaking_recording_elapsed_ms`（`state_v2.rs:1556,1764,1782`），而 `poll`（`state.rs:814-834`）按 `shadowing.phase` 与 `self.route == NavRoute::ReviewQueue` 决定把录音机状态写进哪组字段——热身页面位于 `NavRoute::GuidedSession` 时会落入最后的 `else` 分支写 `speaking_is_recording`，与引导口语步骤互相污染。
  - 热身 ASR 与引导口语 ASR 共用同一个 `AppState.asr_guided: TranscribeSlot`（`state_v2.rs:1456` 与 `:1804` 都调 `self.asr_guided.begin()`），两边都会使对方的取消标志失效并顶掉 `seq`；`AsrCancelled`（`state_deletion.rs:274-284`）一次复位同域下所有 `is_loading()` 的状态。`Error` 分支（`state.rs:1878-1958`）对 `ErrorScope::Guided` 同时检查 `warmup_voice_status`/`speaking_asr_status`/`speaking_ai_status` 的 `is_loading()` 猜来源；`ErrorScope::Settings` 靠 `import_status.is_loading()` 猜是导入失败还是连接测试失败。
  - 快照跨域覆盖：三个刷新通道各用独立的 `next_*_refresh_id` / `last_applied_*_refresh_id` 水位线，但 `MistakesRefreshed`（`state.rs:1150-1163`）当前仍写 `self.items`、`self.cards`、`self.plan`、`self.stats` 并调用 `rebuild_review_queue_if_idle()`；独立水位线不能阻止 `MistakesRefreshed(5)` 覆盖更新的 `CardsAndStatsRefreshed(3)` 写入的 `cards/plan`（RACE-2 模式在本基线仍存在，第一批 RACE-2 修复合入情况以实现时 main 为准）。
- **宏观量化（实测统计）**：`AppState` 位于 `state.rs:200-410`，共 **164 个字段（156 `pub`、8 私有）**；`crates/app/src` 下 13 个文件含 `impl AppState` 块合计 **292 个方法**（`state.rs` 73、`state_v2.rs` 95、`state_phonetics.rs` 25、`state_shadowing.rs` 21、`review_engine.rs` 16、`ecdict_manager.rs` 14、`state_mistakes.rs` 13、`state_quick_dict.rs` 11、`shortcuts.rs` 7、`state_deletion.rs` 7、`wordbook_study.rs` 5、`asr_manager.rs` 3、`refresh.rs` 2）；`AppEvent` 位于 `events.rs:102-345` 共 **64 个变体**，`apply_event` 位于 `state.rs:977-1960`（含首尾 **984 行**）恰有 **64 个缩进 12 空格的顶层 `AppEvent::` 分支**。`TranscribeSlot`（`state.rs:177-198`）提供 `begin()/cancel()/is_current(seq)` 的现成 seq+取消标志模式。
- **守卫原语与并行 PR 边界**：`LatestRequestGuard` 请求序号守卫原语已由优化报告第二批竞态守卫 PR 先行落地（本 worktree 基线尚未包含该符号，实施合并时以 main 已合入为准）。本提案**不重复实现**通用 `LatestRequestGuard`、不重复做 BUG-3 的 `Storage` SQL 事务封装（`record_card_review_tx` 等），只复用这些原语或在领域层使用自带的会话内 `pending`/`TranscribeSlot` 状态完成会话级防重与回滚。
- **硬约束**：`english-app`（`lib.rs:1`）与 `english-audio` 均 `#![forbid(unsafe_code)]`；`english-core` 与 `english-storage` 禁止依赖 `rune`/`antd-rune`；`english-app` 不直接依赖 `rusqlite`/`reqwest`；UI 线程渲染与回调禁止同步 SQLite/磁盘重 IO/子进程阻塞/DSP，SQLite 读写必须走 `spawn_blocking` + `AppEvent` 回传；外部集成测试（`crates/app/tests/`）直接读写 `AppState` 的大量 `pub` 字段（如 `state.review_queue`、`state.current_review`、`gs.warmup_*`）。Rust 类型系统不支持一个类型对多个不同结构体同时 `Deref` 以透明转发字段访问。

## Goals / Non-Goals

**Goals:**
- 用一个共享的纯逻辑 `RecallSession` 状态机承载独立复习（含错题专项队列）与引导热身的队列、当前卡、四模式挑战/拼写/语音作答、进度、计时、在途评分防重与失败恢复逻辑；所有行为差异收敛到显式 `RecallPolicy` 参数。
- 对同一初始卡片记忆状态、相同评分序列、相同画像期望保持率与评分时间戳，两种入口产出完全一致的 FSRS 调度结果；同一张卡在上一次评分未落库完成前绝不会被重复提交两次（UI 按钮禁用、快捷键忽略与状态机内拒绝三道防线同源）。
- `Again` 回排队尾与 `done` 不变、非 `Again` 出队且 `done + 1` 的语义两边统一；乐观出队失败可精确回滚且绝不污染重启后的新会话；确认后出队失败保持队列原样并释放防重占用。
- 会话录音标志/计时与 `TranscribeSlot` 归属各自 `RecallSession`，切断热身与引导口语步骤之间在录音标志与 ASR 序号上的串扰；评分与语音错误按明确会话/目标标识路由，不再靠 `is_loading()` 跨字段猜测。
- 建立按领域组织的子模块与内聚子状态，给出覆盖全部 64 个既有 `AppEvent` 变体与 164 个 `AppState` 字段的分域清单与可编译、可独立回滚的小 PR 迁移序列，把顶层 `apply_event` 收敛为按领域分发的小函数，且全程不破坏用户可观察行为、DB schema 与备份格式。

**Non-Goals:**
- 不实现或替代 `LatestRequestGuard` 通用请求序号守卫库（属第二批竞态守卫 PR）；本提案只在会话状态内保存绑定会话实例的 `pending_ratings`、`session_epoch` 与自有 `TranscribeSlot`。
- 不在本变更内改 SQLite schema、不加表/列/索引、不实现 `Storage::record_card_review_tx` 事务封装或 `synchronous = NORMAL`（属 BUG-3 数据层 PR）；会话持久化任务仍调用现有 `Storage` 公开方法（若实施时 main 已提供 `record_card_review_tx` 则在持久化执行器中优先调用它，这属于收益性替换、不改变本契约）。
- 不改变 FSRS 默认参数、保持率计算规则、`Again` 内存回排回队尾的产品策略（即不把 `Again` 改成“到期前绝不再出现”或按 10 分钟延迟才回队）、不改引导 60 分掌握门槛与单元解锁规则。
- 不在本变更内强切独立复习 UI 默认推进时机为乐观模式（默认保持确认后出队以零扰动迁移；状态机已实现并测试乐观模式，后续只改策略默认值即可启用）。
- 不在本变更内合并词书背词（`wordbook_study.rs`）、错题 remediate 会话（`MistakeRemediationSession`）或口语练习为同一种状态机——它们有不同掌握/连对模型；它们只随所属领域迁入对应子模块。
- 不要求一次性删除所有 `AppEvent` 旧变体或在单个 PR 内把 164 个字段、292 个方法全部搬完。

## Decisions

### 1. `RecallSession` 放在 `english-app` 的 `src/review/recall.rs`，采用纯状态转移 + `RecallEffect` 副作用描述

`RecallSession` 依赖 `rune::TextEdit`（输入框光标/文本状态）和 `rune::FakeMicrophone` 测试入口返回类型，放进 `english-core` 会违反 `english-core` 不得依赖 `rune` 的红线；放进 `english-app` 新建的领域模块 `src/review/recall.rs`（`lib.rs` 暴露 `pub mod review;`，`src/review/mod.rs` 声明 `pub mod recall;`）既符合领域归属，又能用纯 Rust 值在 headless 单测中直接驱动。

状态机方法（如 `start_queue`、`set_current_card`、`set_mode`、`choose_option`、`submit_typing`、`request_hint`、`reveal_answer`、`retry`、`begin_voice_recording`、`apply_voice_recording_stopped`、`apply_voice_transcript`、`apply_voice_failed`、`cancel_voice_loading`、`request_rate`、`apply_rating_persisted`、`apply_rating_failed`、`prune_to_cards`、`refresh_challenge`）只读写会话自身字段、调用 `english_core` 纯函数，并返回 `Vec<RecallEffect>`。副作用意图枚举包括：

- 音频与录音：`SpeakTarget { text: String }`、`PlayListeningCard { card: Card }`（独立复习既有听力片段分支，由 `AppState` 层调 `play_review_listening_card` 等价逻辑）、`PlaySegmentOrSpeak { front: ListeningCardFront 对应路径区间, fallback_text: String }`（热身既有片段优先分支，内部继续用 `listening_material_rate`）、`StopRecording`、`ReplayRecording { path: PathBuf }`。
- 异步后台：`StartVoiceTranscribe { path: PathBuf, card_id: Uuid, seq: u64, cancel: Arc<AtomicBool> }`（`AppState` 执行器调 `self.ai.transcribe_with_cancel`，只把 `ai`/`event_tx`/`waker`/`runtime` 克隆进任务）。
- 持久化与跨域：`PersistRating(RatingPersistJob)`（包含 `card: Card`、`outcome: ReviewOutcome`、`review: Review`、最新 `updated_card_for_requeue: Option<Card>`、`session_epoch: u64`、`host: RecallHost`、`attempt_id: u64`）、`CaptureMistake(Mistake)`（由执行器调 `self.capture_mistake_async`）、`AdvanceGuidedStep`、`RefreshCardsAndStats`。
- 即时反馈：`ToastInfo(String)`、`ToastWarning(String)`、`ToastError { scope: ErrorScope, message: String, retryable: bool }`（写 `last_error` 并发 `messages.error`，保持既有错误横幅契约）。

`AppState` 侧只保留薄包装方法（`review_*`、`guided_warmup_*`、`rate_current_card`、`guided_rate_warmup_card`、`apply_*_voice_transcript` 等），职责仅为：从 `self.review.recall` 或 `self.guided.as_mut().map(|g| &mut g.recall)` 借出目标 `RecallSession`、把 `&self` 中只读上下文（`items`、`cards`、`builtin_lexicon`、`curriculum_units`、`profile.effective_desired_retention()`、干扰句构建上下文）打包成 `RecallContext` 引用结构传入状态机、执行返回的 `Vec<RecallEffect>`。注意借用检查：`RecallContext` 只借用与 `recall` 字段不相交的 `AppState` 字段（或先克隆极小的 `Vec<String>` 干扰句行、必要 ID 列表后再 `&mut` 借用 `recall`），执行副作用时再自由使用 `&mut self`，避免 `self.guided.as_mut()` 与 `self.hybrid_audio`/`self.runtime` 同时借用冲突。

字段布局与单一事实源：
- `RecallSession` 同时保留 `queue: Vec<Card>` 与 `current: Option<Card>`（不强行只用 `queue.first()` 替代 `current`）。原因：现有 `current_review` 允许不依赖 `review_queue` 单独设置（`v4_mistakes_and_shadowing.rs:231`、`v14_ui_polish_and_example_lookup.rs:340,405` 等测试直接 `state.current_review = Some(card)` 后调 `refresh_review_challenge`/`rate_current_card`），热身则始终以 `queue.first()` 为当前卡。`RecallPolicy.sync_current_from_queue_head: bool` 取 `true`（热身：任何队列变更后 `current = queue.first().cloned()`）与 `false`（独立复习：按队列入口/出队规则显式同步 `current`，并允许 `set_current_card` 单独指定当前卡）。
- 会话实例标识 `session_epoch: u64` 与评分尝试序号 `attempt_id: u64`：每次新建/重置一个会话队列（`start_review_queue`、`MistakeQueueReady` 覆盖、`start_guided_session`）递增 `AppState` 上的全局 `next_recall_session_epoch` 分配新 `session_epoch`（同一会话内卡片推进不改变 `session_epoch`；乐观回滚还要求该 `pending` 项仍在 `pending_ratings` 内才生效）。

- **Alternatives considered**：
  - **把 `RecallSession` 放进 `english-core` 做成跨 crate 纯领域类型** — 最强理由：纯逻辑放 `english-core` 可享最轻 crate 测试、与 `FSRS`/`build_warmup_challenge` 同层；但 `TextEdit` 与 `FakeMicrophone` 来自 `rune`，放入 `english-core` 直接打破 `AGENTS.md` 和 `config.yaml` 的 `english-core` 禁依赖 `rune` 红线（若去掉 `TextEdit` 只存 `String` 又会破坏与 `rune` 输入组件的光标/输入法绑定）。因此放 `english-app` 但保持纯内存状态机。
  - **`RecallSession` 方法内部直接拿 `Arc<Mutex<Storage>>` 和 `tokio::runtime::Handle` 发 `spawn_blocking` 写库** — 最强理由：省去 `RecallEffect` 枚举与 `AppState` 执行器样板代码，调用一行搞定；但把 IO 藏进状态机内部后，单测必须真开 SQLite 并 sleep/轮询等待异步完成，失败回滚难以确定性注入（要 mock 磁盘错误），也容易把 IO 写进 UI 线程同步路径。纯转移 + 副作用描述让 95% 行为可用无 IO 单测毫秒级覆盖。

### 2. `RecallPolicy` 策略参数与显式默认值（无开放问题，按兼容性拍板）

```rust
pub enum RecallHost { StandaloneReview, GuidedWarmup }

pub enum RatingAdvanceTiming {
    /// 评分提交即出队/回排，失败时按快照回滚
    Optimistic,
    /// 等待落库确认事件再出队/回排；在途期间防重
    AfterPersistAck,
}

pub struct RecallPolicy {
    pub host: RecallHost,
    pub queue_cap: Option<usize>,             // 仅作用于初始构建提示；热身传 Some(8)，独立复习 None（实际队列由调用方按来源构建）
    pub sync_current_from_queue_head: bool,   // 热身 true；独立复习 false
    pub capture_mistake_on_again: bool,       // 独立复习/错题专项 true；热身 false（迁移期保持现状）
    pub write_unit_progress_on_finish: bool,  // 热身 true（队列清空发 AdvanceGuidedStep）；独立复习 false
    pub advance_timing: RatingAdvanceTiming,  // 热身 Optimistic（迁移期默认）；独立复习 AfterPersistAck（迁移期默认）
    pub again_toast: &'static str,            // 独立复习 "已放回本轮队尾，稍后再巩固一次"；热身 "已放回热身队尾，稍后再巩固一次"
    pub empty_queue_fallback_to_due_or_new: bool, // 独立复习 true（start_review_queue 空计划时回退 due<=now||reps==0）；热身 false（空热身直接跳过）
    pub warmup_cap_for_builder: usize,        // 8（仅热身构建器使用）
    pub challenge_distractors: DistractorPolicy, // StandaloneFirstTwelveCurriculumLines vs CurrentUnitLinesThenFillOthers
    pub error_scope: ErrorScope,              // 独立复习 ErrorScope::Review；热身 ErrorScope::Guided
    pub replay_falls_back_to_last_recording: bool, // 独立复习 true（保持 review_engine.rs:319-323）；热身 false
    pub compute_typing_dictation_diff: bool,  // 两者 true：统一写 dictation_edit/dictation_diff（驱动独立复习 Spelling 归因；热身视图仍按现有方式展示实时 diff）
}
```

- **为什么选这些默认值**：`specs` 契约要求“热身与独立复习对同一评分序列产生一致 FSRS 调度与防重语义”且“迁移期外部行为不变”。FSRS `schedule` 计算、`ReviewOutcome` 字段、`Again` 回排 `done` 不变、非 `Again` 出队 `done+1`、选项核对规则、拼写判分、提示 `0..=2`、揭示/重试/语音自查/转写比对由同一 `RecallSession` 代码路径保证一致；而队列初始来源/上限（热身 8 张 vs 独立复习 DailyPlan 50/20 与错题队列）、`Again` 错题捕获（独立复习开、热身为保现状关）、课程进度写入（热身开、独立复习关）和推进时机（热身乐观、独立复习确认后）属于产品层入口差异，用策略参数保留。唯一对失败路径的有意收敛是：**引导热身乐观出队持久化失败不再静默丢卡**（新增回滚 + 可重试错误事件），这是规格明确要求的一致性修复，不改变成功路径行为。
- **关于 `Again` 错题归因与 `dictation_diff`**：统一会话在 `submit_typing` 非空提交时都写 `dictation_edit`/`dictation_diff`（与当前 `review_submit_typing` 一致），重试/下一题/切模式/队列重置时清空；`request_rate(Again)` 的错题构造直接复用当前 `rate_current_card:2710-2779` 的四类卡片映射（`Word` 区分 `Spelling`（有 `dictation_diff` 且 `typed` 非空，`classify_spelling_error`）与 `Vocab`、`Listening`→`MistakeSource::Listening`、`Speaking`→`MistakeSource::Speaking`、`Sentence`→`MistakeSource::Grammar`），仅在 `capture_mistake_on_again == true` 时返回 `CaptureMistake` effect。迁移期若要把热身 `Again` 也改为捕获错题，只需把该策略布尔改为 `true`（不在本变更默认改动）。
- **关于 `Review.elapsed_ms` 微差**：统一按 `(card_started_at_ms > 0).then(|| (now_ms - card_started_at_ms).max(0))` 计算（独立复习现状）；热身正常初始化 `card_started_at_ms = now_utc_ms() > 0`，因此热身的 `elapsed_ms` 在实际运行中同样恒为 `Some`，唯一变化是 `started_at_ms == 0` 的人工构造边界从 `Some(now)` 变为 `None`（更符合字段语义，不影响真实会话）。
- **Alternatives considered**：
  - **合并时立刻让两边全部统一为乐观出队 + 热身 `Again` 也捕获错题** — 最强理由：行为完全归一、代码路径最简单、独立复习连点问题一并解决；但会同时改变独立复习出队时序与热身的错题库写入量，冲击 `phase1_loop`、`v2_guided_session`、`v4_mistakes_and_shadowing` 等现有测试依赖的时序与错题计数语义，违背“分步迁移保持外部可观察行为兼容”。用策略参数先合并代码、默认保持原外部行为，防重与回滚逻辑仍同时落地。
  - **两边都强制确认后出队（去掉热身乐观出队）** — 最强理由：两边时序一致、回滚逻辑无需启用；但这是明显的产品体验倒退（引导热身每次评分要等 SQLite 往返才切卡，快速背诵卡顿），否定。

### 3. 评分防重、队列推进、落库确认与乐观回滚协议

`RecallSession` 持有 `pending_ratings: HashMap<Uuid, PendingRating>`（键为 `card_id`）与单调 `next_attempt_id: u64`：

```rust
struct PendingRating {
    pub attempt_id: u64,
    pub session_epoch: u64,
    pub host: RecallHost,
    pub prev_queue_index: usize,       // 原队列下标（乐观模式通常 0；找不到原下标回退到 0）
    pub prev_done: usize,
    pub prev_current: Option<Card>,    // 评分前当前卡快照
    pub snapshot: PromptSnapshot,      // input_edit、selected_choice、hint_level、attempt、answer_shown、dictation_edit、dictation_diff、voice_audio_path、voice_status、card_started_at_ms
    pub updated_card: Card,            // 本次 FSRS 更新后的卡片（非 Again 成功 ack 时也可用于局部合并）
}
```

- **发起评分 `request_rate(rating, now_ms, desired_retention, ctx)`**：
  1. 取目标卡：`current`（独立复习允许独立 `current`）或 `queue.first()`（热身/同步模式）；无目标卡返回空 effects（同时停止该会话进行中的录音）。
  2. 若 `pending_ratings.contains_key(&card.id)`（该卡上一笔评分还在后台落库未确认）或（`AfterPersistAck` 模式下当前目标卡已有未决评分），直接返回空 effects——**状态机层面拒绝任何重复提交**，不依赖按钮 disabled 或快捷键判断。
  3. 调 `english_core::schedule(&card, rating, now_ms, desired_retention)`；若 Err，不插入 `pending`、不动队列，返回 `ToastError { scope: policy.error_scope, message, retryable: false }`（与当前两处 `schedule` 失败不发库、弹错误提示一致）。
  4. 生成 `Review { id: Uuid::new_v4(), card_id, rating, reviewed_at: now_ms, elapsed_ms }`；计算 `updated_card`（写入 `due/stability/difficulty/reps/lapses/last_review`）。构造 `PendingRating`（先记录快照）并插入 `pending_ratings[card.id]`。
  5. 按 `policy.advance_timing`：
     - `Optimistic`：立即在本地应用队列转移——从 `queue` 移除该 `card.id`；若 `rating == Again`，把 `updated_card` `push` 到队尾（不增 `done`），`sync_current_from_queue_head` 为 true 时更新 `current` 并调 `refresh_challenge`；若非 `Again`，`done = done.saturating_add(1)` 并刷新下一题 challenge（或队列空时清 `challenge`）。热身若 `queue.is_empty()` 则置内部标记 `awaiting_advance_step = true` 并发 `AdvanceGuidedStep` effect（**只发一次**，防止确认事件重复推进课程步骤！），不立即重复刷新空 challenge。非乐观回队尾 Toast 用 `policy.again_toast`。
     - `AfterPersistAck`：不改动 `queue`/`done`/`current`/`challenge`（当前作答展示保留，UI 评分按钮在 `pending` 时禁用或忽略点击），发 `PersistRating` effect。
  6. 若 `policy.capture_mistake_on_again && rating == Again`，追加 `CaptureMistake` effect（注意：若希望只在持久化成功后才捕获错题以避免落库失败多出错题，可让执行器在确认成功后捕获；但当前 `rate_current_card` 现状是派发评分时即调用 `capture_mistake_async`。**迁移期保持派发时捕获**，与现状完全一致；若落库失败后续重试，因失败已释放 `pending`，重试成功仍按既有错题 `occurrence_count`/去重机制走——在 Risks 中记录此边界）。返回 `PersistRating` + 其余 effects。
- **持久化执行器（`AppState` 侧统一函数 `run_persist_rating(job: RatingPersistJob)`）**：
  - 在一个 `spawn_blocking` 闭包内依次执行 `update_card_schedule_full` 与 `insert_review`（若实施时 main 已合入 `record_card_review_tx` 则改调单个事务方法），与现状相同的存储 API 调用边界，不引入 `english-app` 对 `rusqlite` 的依赖。
  - **结算事件协议（拍板，已核实 `refresh.rs`）**：不改 `AppEvent::CardRated { card_id, next_due_ms, requeue_card, from_review_queue }` 的既有字段（外部测试若手工构造它仍能编译），新增 `AppEvent::RatingSettled { card_id: Uuid, session_epoch: u64, attempt_id: u64, applied_optimistically: bool, result: Result<i64, String> }`。统一持久化执行器 `run_persist_rating` 只发送 `RatingSettled`（成功与失败都走它），不再重复发 `CardRated`；`AppState` 的旧 `CardRated` 分支保留并转发到同一个领域结算函数（把旧 `CardRated` 视作当前会话 `session_epoch`、`applied_optimistically = false` 的兼容确认，沿用现状 `from_review_queue` 守卫）。每次成功落库后依次产生 `RatingSettled`（1 个事件）与 `refresh_cards_and_stats()` 发出的 `AppEvent::CardsAndStatsRefreshed`（已在 `crates/app/src/refresh.rs:122` 核实就是该变体，1 个事件）共 2 个事件，而 `phase1_loop.rs:166` 的 `wait_for_events(state, 2)` 按 `state.drain_events()` 返回的事件总数计数，因此原测试无需修改即可通过。失败时发 `RatingSettled { result: Err(message) }`，不触发 `refresh_cards_and_stats`（与现状失败不刷新统计一致），只执行回滚/解锁与错误通知。
- **结算与失败处理 `apply_rating_settled(...)`（纯状态转移）**：
  - 先从 `pending_ratings.remove(&card_id)` 取出 `PendingRating`（没有则视为已处理或过期重复确认，只做必要的幂等忽略，不重复推进队列！）。
  - 校验 `session_epoch == self.session_epoch && attempt_id == pending.attempt_id`；若会话已重置（`session_epoch` 不等）：**不回滚、不改队列**，只返回空效果（防重记录已随 `remove` 清理）。
  - `Ok(next_due_ms)`：
    - 若 `applied_optimistically`（或策略为 `Optimistic`）：本地队列早已应用，**绝不再次 `retain`/`push`/`done+1`/`advance`**，只返回 `RefreshCardsAndStats`（消除现有 `CardRated` 对乐观回排卡重复 `retain+push` 并二次弹 toast 的风险）。
    - 若 `!applied_optimistically`（`AfterPersistAck` 路径）：按当前 `queue`/`current` 应用与现状 `CardRated` 完全相同的转移（`retain(|c| c.id != card_id)`；`Again` 用 `updated_card` push 队尾并弹 `again_toast`、`done` 不变；非 `Again` `done + 1`；重置 `answer_shown`/`dictation_*`/录音字段，`current = queue.first().cloned()`（同步模式下）并 `refresh_challenge`），返回 `[RefreshCardsAndStats]`。
  - `Err(message)`：
    - `AfterPersistAck`：因本地队列从未改动，只需确认 `pending` 已移除（防重占用已释放），返回 `ToastError { scope: policy.error_scope, message, retryable: true }` + `RefreshCardsAndStats`（或不刷新由现有行为定——现状失败不 `refresh_cards_and_stats`，这里也不刷新，只弹错误提示）。
    - `Optimistic`：回滚到评分前状态——从 `queue` 移除该 `card.id` 的任何现有副本，按 `prev_queue_index.min(queue.len())` 插回**评分前的原始 `card`**（用 `prev_card` 快照，把 `prev_card` 也存进 `PendingRating`，因为 `prev_queue_index` 位置的卡可能已被后续操作改动；用 `prev_card` 精确恢复 FSRS 与卡片内容），恢复 `done = prev_done`，若该会话队列/当前卡未被用户进一步改动（或按策略直接恢复当前焦点为该失败卡并 `refresh_challenge`——默认恢复 `current = prev_current`、恢复 `snapshot` 作答状态，使用户可直接重试失败的那道题），清空 `awaiting_advance_step` 标记（若失败导致热身曾提前 `AdvanceGuidedStep`：为防止步骤被多推，见下），返回 `ToastError { scope: policy.error_scope, message, retryable: true }`。
  - **乐观模式与 `guided_next_step` 提前推进的协调（关键细节，必须消除多推步骤风险）**：现状 `guided_rate_warmup_card` 在最后一张卡非 `Again` 评分时立刻调 `guided_next_step()`，使引导离开热身步骤；若随后写库失败，仅把卡片塞回 `warmup_queue` 而引导步骤已进入 `UnitListenRead`，卡片就“找不到了”。因此在本设计中：
    - `Optimistic` 下非最后一张卡立即切下一题并乐观更新 `done`；**最后一张卡的步骤推进放在成功确认后执行，或者失败回滚时若已离开热身步骤则回退步骤**。两者相比，把「队列清空时的 `AdvanceGuidedStep`」放在持久化确认成功后触发最简单可靠：热身前 `N-1` 张卡立即乐观出队（用户可感知 0 延迟切题，保留 `warmup_done` 即时增长），最后一张卡立即出队并在收到成功 `RatingSettled` 且 `self.queue.is_empty() && !self.awaiting_advance_step_fired` 时发一次 `AdvanceGuidedStep`（清空 `guided` 前的热身标记），失败时因为尚未推进引导步骤，只需把最后一张卡插回 `warmup_queue` 原位置（队首）并恢复作答快照、留在热身页即可直接重试！这同时保证 `v2_guided_session.rs:845-851`（连续 3 次 `guided_rate_warmup_card` 后立刻断言 `current_step() == UnitListenRead` 和 `warmup_done == 2`）——**注意**：`:845-851` 那三句是**不 drain 事件、同步连续调用后立刻断言步骤已变成 `UnitListenRead`**！如果把最后一张的 `AdvanceGuidedStep` 延迟到落库确认后，这三句现有断言在确认前会失败！
    - 解决该测试冲突的正确做法（不破坏现有同步步骤推进断言、也不让失败丢卡）：保留热身最后一张卡**同步立即推进引导步骤**（`gs.recall` 置 `completed_pending_confirm: Option<PendingAdvance>`，调用 `AdvanceGuidedStep` 推进到 `UnitListenRead`），同时把引导推进前的 `GuidedStep`/步骤索引快照记入 `PendingRating`；失败回滚时若当前仍处同一会话实例且引导步骤仍等于刚推进到的那一步（未被用户再手动前进/后退/做题），执行 `guided_prev_step()` 等价回退到热身步骤（或直接把 `GuidedSession` 步骤索引退回 `WarmupReview` 且不写 `InProgress` 倒退库，采用复用现有步骤回退方法并持久化修正），再把失败卡插回 `warmup_queue` 队首并恢复作答快照。若用户已继续作答后续单元步骤（状态已推进），则不强行把用户拽回热身，只记录 `needs_review_retry` 并把失败写库事实以可重试 toast/错误事件告知用户（下次复习仍会按 DB 实际未写状态调度该卡，不会产生虚假 `reviews` 行）。同时单测覆盖「未继续操作时失败完整回滚回热身页」和「已继续操作时不错误拽回用户、队列/记录一致」两种场景。这兼顾了 `v2_guided_session.rs:845-851` 的同步步骤断言、spec 的失败回滚契约与真实用户体验。

- **UI 防重配合**：`views/active_recall.rs` 的 `make_rate_btn` 增加 `.disabled(pending_for_current)`（从统一会话的 `is_current_rating_pending()` 读取，仅禁用非乐观未决期间的重复提交按钮；乐观模式下 `pending` 不阻塞下一张新卡评分），`shortcuts.rs` 合并后的快捷键函数在评分前先调 `session.can_rate_current()`（内部同样查 `pending_ratings`），把快捷键双保险与按钮状态统一到一个判断函数。
- **Alternatives considered**：
  - **只加一个全局 `bool review_rating_pending` 锁住整个会话直到写库返回** — 最强理由：实现最简单、天然防连点；但乐观模式下会阻塞用户连续快速评下一张卡（写库慢时 200ms 才能评下一题），且无法区分旧会话与新会话请求，失败后也无法找回是哪个快照要回滚。按 `card_id` 键控的 `pending_ratings` 表既挡同卡并发重复写，又允许乐观模式下连续评不同卡，并携带精确回滚所需信息。
  - **用 `Uuid` 评分 ID 做幂等键但允许同卡多次入队** — 最强理由：审计更细；但当前 `Storage` 无该幂等列（要改 SQLite schema，违反本提案不改 schema 的边界），且 UI 防重本身就能消除同卡并发重复请求，无需数据库改表。

### 4. 会话录音/转写状态内聚与录音归属标记

`RecallSession` 内新增自持字段：`is_recording: bool`、`recording_elapsed_ms: u64`、`last_recording_path: Option<PathBuf>`、`voice_slot: TranscribeSlot`（把 `state.rs:177-198` 的 `TranscribeSlot` 移到 `src/review/` 或公共模块并从原路径 `pub use` 再导出以兼容引用）。`AppState.asr_review` 在独立复习会话切换完成后移除（由 `review.recall.voice_slot` 取代），`AppState.asr_guided` 只保留给引导口语步骤（热身改用 `guided.recall.voice_slot`，彻底拆开 `state_v2.rs:1456` 与 `:1804` 共用同一槽互相取消的问题）。

- **录音机物理资源仍由 `AudioController` 独占**：会话 `begin_voice_recording` / `apply_voice_recording_stopped` 返回副作用描述（或由 `AppState` 域方法在状态机外执行 `hybrid.lock().audio_mut().start_recording.../stop_recording()`，成功后调 `session` 的状态更新方法并带 `FakeMicrophone` 可选参数）。为保持现有 `review_voice_start_recording_with_fake` / `guided_warmup_start_recording_with_fake` 测试入口行为，保留同名薄包装执行物理录音并把结果交给会话纯状态方法。
- **录音归属枚举解决 `poll` 与 `navigate` 串写**：`AppState` 增加单一内部字段 `recording_owner: Option<RecordingOwner>`（`enum RecordingOwner { Recall(RecallHost), Speaking, Shadowing, GuidedSpeaking }`，取代靠 `route == ReviewQueue` 或 `shadowing.phase` 反推录音归属的逻辑）。任何开始录音的入口在 `AudioController` 启动成功后设置 `recording_owner`；`poll` 中读取 `audio.is_recording()`/`recorder_starting`/`recording_elapsed_ms()` 时：
  - 只把 `is_recording` 与 `recording_elapsed_ms` 同步给 `recording_owner` 指向的那一个会话/域字段（`Recall(StandaloneReview)` → `review.recall`；`Recall(GuidedWarmup)` → `guided.recall`；其余走各自既有字段），电平 `recording_level` 保持全局共享只写当前录音电平；
  - 录音结束/失败/中断时清理对应会话的 `is_recording`/`recording_elapsed_ms` 并把 `recording_owner` 置 `None`；
  - `navigate` 切路由时（`state.rs:2633-2657`）取消进行中的录音、`recording_owner` 置 `None`，并把相关会话的录音标志复位（保留现有路由切换取消录音的外部行为）。
- **转写事件与错误显式路由到目标会话**：新增统一会话事件（过渡期保留旧变体作兼容包装）：
  - `RecallVoiceTranscribed { host: RecallHost, session_epoch: u64, seq: u64, card_id: Uuid, audio_path: PathBuf, transcript: String }`
  - `RecallAsrCancelled { host: RecallHost, session_epoch: u64, seq: u64 }`
  - 转写任务内 `Err(err)` 且非取消时发送新的 `RecallVoiceTranscribeFailed { host, session_epoch, seq, message, retryable }`（替代笼统 `AppEvent::Error { scope: Guided/Review }` 靠 `is_loading()` 猜测）。会话处理时同时检查：`session_epoch` 匹配、`session.voice_slot.is_current(seq)`、`current` 目标卡 `id == card_id`、`voice_status.is_loading()`——四项全满足才写入 `voice_audio_path`/`voice_status`/`attempt`/`answer_shown`（或错误 `voice_status`）。旧事件变体（`WarmupVoiceTranscribed`、`ReviewVoiceTranscribed`、`AsrCancelled`）在 `apply_event` 中转为对应的会话调用（旧外部手工注入测试仍可工作；异步真实派发全部走带 `session_epoch` 与 `seq` 的新事件）。`state_deletion.rs` 删除卡片时清理对应会话队列/当前卡并取消对应 `voice_slot`。
- **Alternatives considered**：
  - **继续沿用 `AppState.asr_guided` 但通过不同 `ErrorScope` 区分热身与口语** — 最强理由：不用给 `RecallSession` 加字段、不改 `TranscribeSlot` 存放位置；但热身开始录音转写调 `asr_guided.begin()` 时仍会把口语步骤正在进行的 ASR `cancel` 标志置 true 并推进 `seq`，口头报错和转写互相取消的物理根因没消除，否定。
  - **所有转写仍发 `AppEvent::Error`，只在 `Error` 分支多加几个字段存最后请求的 `card_id`** — 最强理由：不增加事件变体；但 `Error` 还会被同一个 scope 下的其它后台任务（AI 反馈、保存等）触发，继续按 scope 猜来源正是 RACE/ARCH-1 反复出 bug 的模式，改为专用事件载荷携带 `(session_epoch, seq, card_id)` 才彻底。

### 5. 统一回忆交互、干扰句/音频构建策略与快捷键合并

- `RecallSession` 的 `choose_option(option_idx)` 采用较严格且更安全的统一语义：无 `challenge` 或无选项时忽略；`attempt.is_some()`（已出结果）忽略重复选择；`option_idx >= choice.options.len()` 忽略（采用 `guided_warmup_choose_option` 的检查，补掉 `review_choose_option` 缺防覆盖与越界检查的隐患——对正常单次作答流程外部行为不变，只拦截重复点击）。核对后写 `selected_choice`、`attempt`、`answer_shown = true`。
- `submit_typing`：空文本 `trim().is_empty()` 返回 `ToastWarning("请先输入你的答案后再核对")` 且不置 `answer_shown`；非空调 `check_warmup_typing`，写 `attempt`/`answer_shown = true`，并按 `policy.compute_typing_dictation_diff` 写 `dictation_edit`/`dictation_diff`。
- `request_hint`：`hint_level = hint_level.saturating_add(1).min(2)`（保留现状）。
- `reveal_answer`：停止该会话录音（返回副作用），写 `attempt = Some(GaveUp)`、`answer_shown = true`。
- `retry`：停止录音（保持现状 `review_retry_current`/`guided_warmup_retry_current` 都调 `stop_*_recording_if_active`），保留 `hint_level` 和 `voice_audio_path`，清空 `input_edit`/`selected_choice`/`attempt`/`dictation_diff`，`voice_status = Idle`、`answer_shown = false`。
- `refresh_challenge`（重置当前题输入状态）：清空 `input_edit`/`selected_choice`/`hint_level`/`attempt`/`answer_shown`/`dictation_diff`/`voice_audio_path`/`voice_status = Idle`，`card_started_at_ms = now_ms`；干扰句列表由调用方按 `policy.challenge_distractors` 传入 `RecallContext`（独立复习：全课程前 12 句 `curriculum_units` 句子；热身：当前单元全部行文本，若不足 4 句再从其它单元补到最多 12 句——精确复刻 `state_v2.rs:1587-1605` 循环，包括「当前单元超过 12 句时不截断前 12 而是保留当前单元全部行」的细节：看 `:1587-1605`，`gs.unit.payload.lines.iter().map(...).collect()` 先收集当前单元**全部**行，只有 `unit_lines.len() < 4` 时才补其它单元直到 `>= 12`！实现时原样保留这段逻辑到 `DistractorPolicy` 构造函数中，不要在重构时顺手改成截断 12 句，以免热身选项顺序变化影响既有测试）。`progress_idx` 传会话 `done`；继续调用 `enrich_warmup_challenge_lexicon`。
- **快捷键合并**：`shortcuts.rs` 将 `handle_review_shortcut` 与 `handle_guided_warmup_shortcut` 合并为一个方法 `handle_recall_shortcut(&mut self, host: RecallHost, key: &Key) -> bool`（内部读会话 `(has_card_or_challenge, drill_kind, evaluated, is_incorrect, suggested_rating)` 快照，不持有跨 `&mut self` 调用借用）：
  - `Space` → 按 `host` 分发播放音频（保留独立复习 `review_play_audio` 与热身 `guided_warmup_play_audio` 各自的片段/朗读分支）；
  - 未核对且 `Choice` → `parse_choice_key` 后 `choose_option`（合并后都带已作答与越界保护）；
  - 未核对且 `Typing` 且按 `h` → `request_hint`；
  - 未核对且 `Enter` → `reveal_answer`；
  - 已核对且 `r` 且 `attempt` 为 `Incorrect` → `retry`（保留两边现有快捷键对 `drill_kind` 不加限制的行为——视图按钮仍按现状只对 `Typing | Voice` 显示重试按钮，避免顺手改键位行为导致 `v2_guided_session` 快捷键测试变化）；
  - 已核对且 `parse_rating_key` 成功 → `request_rate`（若当前卡已有在途未决评分则忽略且不拦截后续无关键事件——返回值仍按现有 `true` 消费掉评分快捷键，避免连按触发其它控件）；
  - 已核对且 `Enter` → 按 `attempt.suggested_rating(hint_level > 0).unwrap_or(Rating::Good)` 调 `request_rate`（注意现状独立复习在 `handle_review_shortcut:62` 额外检查 `current_review.is_none()` 返回 `false`；合并后统一检查会话 `current`/`queue` 是否有卡与 `challenge` 是否存在，热身原逻辑要求 `challenge` 为 `Some`——统一为「当前目标卡存在且 `challenge` 存在」才消费快捷键，与独立复习有卡时正常构建 challenge 一致）。
  - `handle_global_key` 的路由匹配（`shortcuts.rs:35-58`：`NavRoute::ReviewQueue` 走 `StandaloneReview`；`NavRoute::GuidedSession` 且 `guided.session.current_step() == Some(&GuidedStep::WarmupReview)` 走 `GuidedWarmup`；错题 remediate 与词书/听力快捷键分支不变）保持不变，因此不会串页。
- **视图统一**：`views/active_recall.rs` 保留 `RecallHost` 与组件 key 前缀（`guided-warmup` / 独立复习现有前缀、`guided-rate` / `rate` 评分按钮 key 保持不变，防重复 key 与现有 UI 测试定位继续有效），但从一个统一的会话只读视图结构 `RecallViewState<'a>`（`from_session(&RecallSession, &AppState, RecallHost)`）取数，去掉 40 余处散落的 `gs.warmup_*` / `s.review_*` 二选一。标题文案（「热身复习」等）、key 前缀、`can_retry` 展示条件（`Incorrect && Typing | Voice`）保持现状。

- **Alternatives considered**：
  - **把独立复习与热身所有微小差异（包括干扰句来源、音频片段回退、重播回退路径）全部强行统一成一种** — 最强理由：最彻底消除分支；但热身使用当前单元句子做干扰项符合语境教学意图，独立复习混合全课程句子符合泛化复习意图，强行统一会改变出题内容可观察行为并导致快照/测试内容变化。差异用 `DistractorPolicy` 等策略保留，共享判定与状态流转代码。
  - **视图不动，只在 `review_*` 与 `guided_warmup_*` 方法内部各自转调 `RecallSession` 但继续保留双份字段** — 最强理由：视图和测试一行都不用改；但双份存储需要双向同步（一旦视图改了 `input_edit` 字段或测试直接写 `gs.warmup_input_edit` 就失步），仍是双胞胎温床，否定。

### 6. 领域子模块与字段归拢方案（ARCH-1 第 3 步，先切写集再搬字段）

在 `crates/app/src/` 下按领域创建目录模块（优先 ARCH-1 点名与复习/设置紧相关域，逐步扩展），每个模块导出该域的内聚状态结构体与领域子事件枚举。`AppState` 以命名子结构体字段挂载它们（字段名即域名，如 `pub review: ReviewDomainState`、`pub wordbook: WordbookDomainState`、`pub roleplay: RoleplayState`（注意：`AppState` 已有 `pub roleplay: RoleplayState`（`state.rs:301`）和 `pub wordbook_study: WordbookStudyState`（`:358`）和 `pub settings_draft: SettingsDraft`（`:310`）！命名要避免冲突：已有的 `roleplay: RoleplayState` 保留作为角色扮演子状态容器，把散落的 `dialogue_sessions` 等并入或同模块管理；`wordbook` 子状态命名为 `pub wordbooks_state: WordbookDomainState` 或直接把 `wordbooks`/`active_wordbook_*`/`word_states` 收进一个不与 `wordbook_study` 混淆的 `pub wordbook_domain: WordbookDomainState`；`settings` 域命名 `pub settings: SettingsDomainState`（容纳 `settings_draft`、`ai_config`、`ai_config_sources`、`export_status`/`import_status` 或 backup 状态、`tts_state` 等，`settings_draft` 原字段迁入 `settings.draft` 并按机械映射更新引用点）——实施时在 `design` 命名表基础上以「避免与现有 `roleplay`/`wordbook_study`/`settings_draft` 重名」为准一次定名并全量机械替换）。

各领域字段归属（基于 `state.rs:200-410` 的 164 字段清单归组；跨域共享的上下文数据只由属主域写入，其他域只读借用）：

| 领域模块与建议子状态字段 | 归拢的主要 `AppState` 字段（现状名称）与既有子状态 |
| --- | --- |
| `review/` → `pub review: ReviewDomainState`（内含 `RecallSession`） | 独立复习会话（原 `current_review`、`review_queue`、`review_answer_shown`、`review_session_done`、`review_dictation_edit`、`review_dictation_diff`、`review_recall`、`review_is_recording`、`review_recording_elapsed_ms`、`review_last_recording_path` 全部收进 `review.recall` 字段）+ 与复习直接相关的 `asr_review`（改为 `review.recall.voice_slot`）；`plan`（`DailyPlan`）与 `stats`/`reviews` 明确归属：建议 `plan`/`stats`/`reviews` 由刷新写集属主统一写（见下「快照写集边界」），`review` 域只持有会话与队列，不另存第二份 `plan`。 |
| `curriculum/` → `pub curriculum: CurriculumDomainState`（或沿用 `guided` + 课程集合分组） | `curriculum_units`、`unit_progress`、`roadmap_cefr_filter`、`custom_unit_prompt_edit`、`custom_unit_status`、`guided`（其中 `GuidedSessionState` 内 12 个 `warmup_*` 字段替换为单个 `pub recall: RecallSession`，其余 `session`、`unit`、`show_translation`、`exercise_*`、`vocab_marked`、`speaking_*`、`lookup_popover`、`words_added_count`、`final_score` 保留） |
| `wordbook/` → 词书域子状态（避免与 `wordbook_study` 同名） | `wordbooks`、`active_wordbook_progress`、`active_wordbook_batch`、`word_states`（画像学词状态若与词书批次/查词共用则指定唯一写域）、`word_state_filter`、`word_state_search_edit`、`word_state_visible_limit` 及现有 `wordbook_study` |
| `roleplay/` → 复用扩展 `pub roleplay: RoleplayState` | 现有 `roleplay`（`RoleplayState`）+ `dialogue_sessions` + `roleplay_scenarios`（只读种子目录可留在共享只读缓存） |
| `backup/` → `pub backup: BackupDomainState` | `export_status`、`import_status`、`pending_deletions`（及 `state_deletion.rs` 相关删除确认/进行中状态），负责 `DataExported`/`BackupImported`/`ZipBackup*`/用户记录删除事件的字段与处理函数 |
| `settings/` → `pub settings: SettingsDomainState` | `ai_config`、`ai_config_sources`、`settings_draft`、`tts_state`、`tts_cache_clearing`、`openai_tts_cooldown_until_ms`、`ecdict_attached`、`ecdict_entry_count`、`ecdict_cancel_flag`、`lexicon_count`（或词典域）、`asr_installing`/`asr_install_pct`/`asr_install_stage`/`asr_install_notice`/`asr_cancel_flag`、`audio_input_devices`、`selected_input_device_id`（TTS 播放状态亦可独立 `audio` 子域，但先归设置与设备域） |
| `practice/`（`listening/`、`speaking`/`shadowing`/`phonetics` 子模块） | `materials`、`segments_by_material`、`active_material_id`、`material_title_edit`、`material_paste_edit`、`listening_*`（12 个字段）、`selected_text`/`selected_context`/`selection_popover_open`、`vocab_kind_filter`/`vocab_tag_edit`/`selected_vocab_item_id`/`vocab_translation_edit`/`vocab_note_edit`/`vocab_manual_card_type`（也可放 `lexicon` 域，边界一次定清）、`speaking_*` 练习组、`phonetics`、`shadowing`、`shadowing_attempts`、`mistakes_ui`（或 `mistakes/` 域） |
| `lexicon/`（词句/查词/AI 草稿） | `items`、`cards`、`card_counts_by_item`、`ai_status`、`pending_ai_retry`、`draft_front_edit`/`draft_back_edit`/`draft_translation_edit`/`draft_note_edit`/`draft_card_type`/`draft_source_material_id`、`ai_draft_open`、`quick_dict`、`reader_lookup_popover`、`lookup_return_to`、`resolved_lemmas`、`builtin_lexicon`、`placement_bank`、`graded_reader_unit_id`/`graded_reader_show_translation`、`graded_listening` 等（按域内聚分小结构） |
| 壳层与共享基础设施（留在 `AppState` 顶层或小 `ShellState`） | `storage`、`logger`、`ai`、`hybrid_audio`、`runtime`、`paths`、`event_tx`/`event_rx`、`waker`、`host`/`native_host`、`store`、`locale`、`messages`、`notifications`、`seeded_once`、`route`/`library_tab`/`growth_tab`/`my_materials_tab`/`initial_route_resolved`/`loading_hint`/`last_error`、壳层/导航浮层开关（`reader_import_open`/`listening_import_open`/`speaking_source_open`/`speaking_seed_attempted`/`show_resolved_mistakes` 等按页面归属就近收敛）、`onboarding`/`onboarding_completed`/`v1_upgrade_banner`/`profile`（画像字段与 `profile_updated_seq_ms` 及快照 `next_*_refresh_id`/`last_applied_*_refresh_id` 水位线保留在 profile/快照刷新管理器，配合 `snapshot_seq` 完成计数）、`recording_owner`、会话 epoch 计数器、`phrase`/共享快照缓存（`cards`/`reviews`/`stats`/`mistakes` 等有明确写域后移入对应域或共享只读快照 `Arc`——见下） |

**快照与共享列表写集边界（先切断跨域覆盖再做字段搬迁的前提）**：
- 像 `cards`、`items`、`plan`、`stats`、`reviews` 这样被多个页面和复习会话读取的数据，不要为了「塞进领域」复制成多份副本（那会制造多份真相不同步）。它们归为一个明确的**学习快照属主（如 `library`/`snapshot` 模块或 `review` 数据缓存域）**，由 `refresh_all`/`refresh_cards_and_stats` 的载荷写；**错题快照 `MistakesRefreshed` 只写错题列表（`mistakes`）与错题过滤/展示字段，不再写 `cards`/`plan`/`stats`/`items` 和 `card_counts_by_item`**（若需要未解决错题关联卡列表，由错题快照单独命名字段携带或在错题属主方法内只读引用最新 `cards`）。这与 Issue #2 第一批 RACE-2「`MistakesRefreshed` 不再覆盖 `cards/plan/stats`」完全对齐；若实施时 main 已先合入该 RACE-2 修复，此步直接核验保持并在其之上归模块，不重复造冲突。
- `rebuild_review_queue_if_idle` 与 `prune_review_queue_to_existing_cards` 改为 `review` 域上的方法：只有在**独立复习会话允许随数据刷新**（未开始活跃作答/不在复习作答中，保持现有 `route != ReviewQueue && current_review.is_none()` 条件语义——注意现有条件只看路由和当前卡，迁移期保持同一触发条件以避免重建时机变化）时才更新队列，随后一律按 `cards` ID 集合 `retain` 修剪队列并同步修正 `current` 与 `challenge`（复用现有 `prune_review_queue_to_existing_cards` 不变量并扩展到同时清理已删除卡的 `pending_ratings` 中的无效悬挂展示，但已在途写库失败回滚仍遵守 `session_epoch` 与卡片存在性检查：若失败卡已被用户显式删除，回滚时检查 `ctx.existing_card_ids.contains(&card.id)`，已删卡不复活插入队列！——这是把 `profile-and-snapshot-async-ordering-guards` 笔记「绝不复活幽灵卡」不变量延伸到乐观回滚路径的关键补充）。
- `prune_review_queue_to_existing_cards` 在 `Optimistic` 模式回滚前也要校验失败卡仍存在于最新 `self.cards`（`ctx.existing_card_ids` 传入状态机），若已被删除则跳过插回队列（只释放 `pending`、恢复安全的当前作答状态并提示错误）。这一条直接让 spec 的「已删除卡片不被复活」和「失败回滚」两条契约无冲突共存。

- **Alternatives considered**：
  - **用 `#[derive(Deref)]` 或手写多个 `Deref` 让 `s.review_queue` 在字段搬到子结构后仍能原样编译** — 最强理由：听起来能免去改几百处字段引用与测试代码；但 Rust 每个类型只能有一个 `Deref` 目标类型，多个子状态不可能同时通过字段语法 `s.foo` 透明转发（字段访问不按方法自动寻址多层 `Deref` 到不同目标），根本不可行。放弃。
  - **一次性大爆炸重写：一个 PR 内重命名全部文件、搬空 164 字段、重写全部 64 个 `AppEvent` 变体和所有测试** — 最强理由：没有过渡兼容代码、一次到位；但单 PR 上万行 diff 无法有效评审，与并行落地的竞态守卫/BUG-3/RACE 修复 PR 全量冲突，回滚困难。明确否定，采用下述分域小 PR。
  - **保留 `state.rs`/`state_v2.rs` 文件只改文件名** — 最强理由：只改文件名 diff 最小；但只把 `state_v2.rs` 改名不拆字段和方法，仍是按版本/批次切割的 164 字段大对象与 64 分支大函数，没解决 ARCH-1 根因，否定。

### 7. `AppEvent` 收拢与 `apply_event` 领域分发结构（64 个既有变体全量映射）

设计 9 个领域子事件枚举 + 顶层壳层路由（合计符合 Issue #2「约 8–10 个领域子事件枚举/分组」的目标）：

| 子事件枚举（所在模块） | 承接的现有 64 个 `AppEvent` 变体（一个不漏，已用脚本核对 64/64 无遗漏无重复） |
| --- | --- |
| `ReviewEvent`（`src/review/`） | `CardRated`、`MistakeQueueReady`、`ReviewVoiceTranscribed`；本提案新增 `RatingSettled`、`RecallVoiceTranscribed`、`RecallAsrCancelled`、`RecallVoiceTranscribeFailed`（后 3 个也可归入 `ReviewEvent` 或共享 `recall` 事件类型被 `ReviewEvent`/`CurriculumEvent` 包装，二选一在迁移 PR 定稿） |
| `CurriculumEvent`（`src/curriculum/`） | `UnitProgressSaved`、`CustomUnitGenerated`、`WarmupVoiceTranscribed`、`GuidedSpeakingTranscribed`、`GuidedSpeakingFeedbackReady` |
| `MistakeEvent`（`src/mistakes/`） | `MistakesRefreshed`（收窄写集只写错题域）、`MistakesSaved`、`MistakeResolved`、`MistakeCaptured`、`MistakeUpdated` |
| `WordbookEvent`（`src/wordbook/`） | `WordbookBatchLoaded`、`WordStateUpdated`、`WordAddedToReview`、`UnitKeyVocabEnrolled` |
| `LexiconEvent`（`src/lexicon/`） | `ItemSaved`、`CardSaved`、`VocabUpdated`、`LexiconLookupReady`、`QuickDictReady`、`AiWordExplained`、`AiSentenceSplit` |
| `RoleplayEvent`（`src/roleplay/`） | `RoleplaySessionStarted`、`RoleplayReplyReady`、`RoleplayTranscribed` |
| `PracticeEvent`（`src/practice/`，内部再分 `listening`/`speaking`/`phonetics`/`shadowing` 小处理函数） | `MaterialCreated`、`SegmentsLoaded`、`ListeningImported`、`DictationCardCreated`、`SpeakingPromptsSeeded`、`SpeakingTargetReady`、`SpeakingTranscribed`、`SpeakingFeedbackReady`、`PhoneticsAudioReady`、`PhoneticsProgressUpdated`、`PhoneticsDiagnosticSaved`、`ShadowingAnalysisReady`、`ShadowingTranscribed`、`ShadowingAttemptSaved`、`ShadowingAsrSoftFallback`、`ShadowingAsrFailed` |
| `BackupEvent`（`src/backup/`） | `DataExported`、`BackupImported`、`ZipBackupExported`、`ZipBackupImported`、`UserRecordsDeleted`、`UserRecordDeleteFailed` |
| `SettingsEvent`（`src/settings/`，内部再分 `ai_tts`/`offline_assets`/`profile_prefs` 小处理函数） | `ProfileSaved`、`AiConfigSaved`、`AiConnectionTested`、`TtsAudioCached`、`TtsFallbackLocal`、`TtsCacheCleared`、`EcdictDownloadProgress`、`EcdictStatusChanged`、`AsrInstallProgress`、`AsrInstallFinished`、`AudioInputDevicesLoaded` |
| 顶层壳层保留（不伪造领域枚举，留在 `AppState` 小方法 `apply_shell_event`） | `SnapshotLoaded`、`CardsAndStatsRefreshed`（跨域快照扇出：按字段切片调各属主域的 `apply_snapshot_slice` 方法，每个域校验自身刷新水位线并只写自己的字段；`snapshot_seq` 交付完成计数语义保留——即使旧快照跳过字段覆盖也照常递增，保住 `refresh_and_wait` 语义）、`AsrCancelled`（按 `ErrorScope` 显式路由到对应 `TranscribeSlot.is_current(seq)` 所属域处理函数）、`Error`（按 `scope` 显式调领域错误小处理函数；`ErrorScope::Settings` 与 `ErrorScope::Ai` 内不再用 `import_status.is_loading()` / `ai_status.is_loading()` 盲猜，改由派发方发送本提案/并行 PR 的显式目标事件，`Error` 兜底只写 `last_error` 和 `messages.error` 横幅日志） |

- **`apply_event` 过渡期与最终形态**：
  - 过渡期：保留 `pub enum AppEvent` 中上述平铺变体（外部测试与 `state_v2.rs` 等直接 `tx.send(AppEvent::...)` 的地方无需一次改完），`AppEvent` 增加 9 个包装变体（如 `AppEvent::Review(ReviewEvent)`、`AppEvent::Curriculum(CurriculumEvent)` 等）。`apply_event(&mut self, ev: AppEvent)` 只做短 `match`：`AppEvent::Review(e) => self.review.handle(e, ...)` 或 `AppEvent::Curriculum(e) => ...`；对尚未迁移的旧平铺变体，一行委托给对应的旧处理小函数 `self.handle_legacy_snapshot_loaded(snap)` 或直接映射为领域子事件 `self.apply_event(AppEvent::Review(ReviewEvent::from_legacy(...)))`（注意防无限递归：映射函数把旧变体转换成不同变体，或直接调用非递归的领域 handler 函数，不用同名再发回 `apply_event` 自身造成栈溢出）。
  - 从 `apply_event` 抽分支方法时，把每个领域（或 `SnapshotLoaded` 内聚块、AI 解读块、错题块等）先原样剪到对应模块的 `impl AppState` 或领域结构体方法中（纯剪切粘贴、不改逻辑），使 `apply_event` 行数从 984 行下降到 < 150 行的分派函数，同时每个领域 handler 函数控制在数十行（过大再在模块内按子域拆私有方法）。
  - 收敛后期：后台任务派发点按域逐批从 `AppEvent::CardRated {...}` 切到 `AppEvent::Review(ReviewEvent::...)`；当一个域内所有发送点与测试都切换完毕，单独一个小 PR 删除该域对应的旧平铺变体及兼容臂（每次删 1–2 个域的旧变体，保证每步 diff 可审、编译器兜底验证无漏改发送点）。
  - 方法归拢：原 `impl AppState` 的 292 个方法随所属字段迁入对应领域子状态的固有方法（纯计算/纯字段读写）或保留为 `AppState` 薄委托（需要访问多个域的服务/协调方法，如 `speak_english_opt`、`refresh_all` 顶层编排）。每个小 PR 内迁移的方法保持签名或保留同名薄委托一个迭代周期，防止跨域调用点大面积连锁改动。

- **Alternatives considered**：
  - **顶层只保留 `AppEvent` 一个事件类型，不分子事件枚举，只把 `apply_event` 各分支剪成私有函数** — 最强理由：不动 64 个变体的类型结构，外部测试和异步发送端零改动；但 `AppEvent` 仍是 64 变体的扁平上帝枚举，新增领域事件继续往全局枚举塞，领域边界在类型层面没有表达力。采用子事件枚举 + 过渡期旧变体委托，既获得类型级领域边界又不用一次改全仓发送点。
  - **把 `Error` 事件也加 `Option<Uuid>` 目标字段靠 `None` 兼容** — 部分采纳：本提案对新增的复习评分/语音失败事件直接使用强类型专用事件（不带含糊 `Option`），不对全仓 64 个 `Error` 发送点一次性强改签名（那会与第二批 `ErrorScope` 拆分 PR 冲突），而是让域内新代码不再发泛化 `Error` 做状态回滚信号。

## Risks / Trade-offs

- [`AfterPersistAck` 与 `Optimistic` 双推进路径在过渡期同处一个状态机，分支理解成本上升] → 把推进差异封装在会话内两个短私有方法 `apply_queue_advance(&mut self, ...)`（纯队列转移，两条路径复用同一函数！区别只在调用时机：乐观在 `request_rate` 里立即调，确认后模式在成功 `RatingSettled` 里调），用共享私有函数保证出队/回队尾/`done`/challenge 逻辑只有一份，测试对同一 `apply_queue_advance` 结果做参数化断言。
- [乐观模式最后一张热身卡提前推进引导步骤后落库失败，用户已开始做后续练习时不应被强行拽回热身页] → 回滚仅在会话 epoch 未变、失败卡未被删除且引导步骤仍等于刚推进到的下一步（用户未继续操作）时回退步骤并恢复作答快照；若用户已继续后续步骤则不强拽页面，只清理 `pending`、保持数据库未写入该 `review` 的真实状态、给出带可重试说明的错误通知（原卡片到期状态未推进，后续每日复习仍会自然再次出现）。
- [乐观回滚把已被用户在后台删除的卡片重新插回队列，重演「幽灵卡复活」] → 回滚 `RecallContext` 必须携带当前 `cards` 有效 ID 集合检查（或传入 `existing_card_ids: &HashSet<Uuid>`），且回滚后统一再跑一次 `prune_to_existing_cards` 逻辑；新增专门回归测试「乐观评分在途 → 删除该卡 → 收到写失败 → 卡不复活」。
- [`RecallContext` 传入引用与 `&mut self.recall` 在 Rust 借用检查器下冲突（尤其 `curriculum_units`/`items` 与 `guided` 同 struct 不同字段）] → 先在借用会话前从 `AppState` 克隆小型只读辅助列表（干扰句 `Vec<String>` 最多几十行、`existing_card_ids: HashSet<Uuid>` 只在回滚构建上下文时按需收集或先收集一次）或把字段拆分借用限定在无交集路径，保证 `impl AppState` 薄包装函数内无跨 `&mut`/`&` 借用冲突，不为图省事把整个 `AppState` 不可变借用传进 `&mut` 方法。
- [外部集成测试直接读写 `review_queue`、`current_review`、`warmup_*` 等字段，字段迁入子结构后测试编译失败或被误以为行为回归] → 采用「字段路径纯机械映射表 + 单域单 PR 内同步更新源码与测试字段访问」策略；为测试提供 `AppState` 上的清晰辅助方法（如 `review_session(&self) -> &RecallSession`、`standalone_recall_mut(&mut self) -> &mut RecallSession`），在迁移 PR 内把直接字段赋值（如 `state.review_queue = ...; state.current_review = ...`）改为等价 `set_queue_for_test`/显式字段路径写入并调 `refresh_challenge`，同时保留原有测试断言的业务含义。
- [既有测试依赖固定事件个数或顺序（`phase1_loop.rs:166` `wait_for_events(2)`、`phase1_loop`/`v2_guided_session` 对 `CardRated`/`SnapshotLoaded`/`CardsAndStatsRefreshed` 的期待）] → 已核实 `refresh_cards_and_stats`（`refresh.rs:122`）发 `CardsAndStatsRefreshed`：每次成功评分固定发出 `RatingSettled` + `CardsAndStatsRefreshed` 共 2 个事件，满足 `drain_events()` 计数 >= 2；`RatingSettled` 与兼容 `CardRated` 分支共用幂等结算函数，手动注入 `CardRated` 的旧测试行为不变；`v2_guided_session.rs:845-851` 连续三次 `guided_rate_warmup_card` 不等待即断言步骤已推进的断言，由热身 `Optimistic` 同步出队 + 同步 `AdvanceGuidedStep` 保证原样通过。
- [领域搬迁期间与其他并行 PR（竞态守卫、BUG-2/BUG-3 评分事务、RACE-2 快照写集、新增后台 TTS 队列）修改同一批 `state.rs`/`state_v2.rs` 代码产生合并冲突] → 把 `RecallSession` 抽取放在新文件 `src/review/recall.rs` 先行合入；状态字段迁移排在第二批核心 PR 合入之后或在其间按域小步 rebase；本提案实施时先 `git log`/`rg` 检查 main 是否已含 `LatestRequestGuard`、`review_rating_pending`、`record_card_review_tx`、RACE-2 修复或新的 `local_tts` 字段，若已有防重或 seq 守卫则直接复用其入口（如已在途标记存在则不叠加第二套互相打架的锁，保留本状态机的会话级幂等保护），不在 PR 里重造同名概念；TTS 后台队列落地后本提案的音频 `RecallEffect` 执行器自然调用新的非阻塞 TTS 入口，避免在合并时冲突。
- [分领域子模块数量较多、跨域协调方法归属争议导致反复搬动] → 明确规则：「字段写操作归唯一属主域；需要读写两个以上域的编排方法留在 `AppState` 或 `app_coordination` 模块，内部调用各域的公开小方法」；`practice` 与 `settings` 内部再大拆私有子函数而不是继续膨胀 `apply_event`。

## Migration Plan

分阶段、按可独立审查与回滚的小 PR 推进（PR-1..PR-8 在 tasks.md 中分别对应编号组 1–8，tasks 第 9 组为跨组集成门禁）。每个 PR 的硬门禁均为：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace` 通过，`english-core`/`english-storage` 依赖树无 `rune`/`antd-rune`，`english-app` 保持 `#![forbid(unsafe_code)]`，本组对应测试已随组落地，且涉及架构/跨文件契约事实变化的笔记已在该 PR 内同步。

1. **阶段 A（PR-1）：纯新增 `RecallSession` 核心模块与参数化单测，不接生产路径**
   - 新建 `crates/app/src/review/mod.rs` 与 `src/review/recall.rs`（`lib.rs` 加 `pub mod review;`），实现 `RecallSession`、`RecallPolicy`、`RecallHost`、`RecallContext`、`RecallEffect`、`PendingRating`、`PromptSnapshot`、`DistractorPolicy`；实现选项/拼写/提示/揭示/重试、语音状态应用、`Again`/非 `Again` 的 `apply_queue_advance` 共享私有推进函数、`pending_ratings` 防重、确认后/乐观两种模式的成功结算与失败回滚、`prune_to_existing_cards`。
   - 在此纯模块内附带完整单测（不依赖真实后台时序）；现有 `state.rs`/`state_v2.rs`/`review_engine.rs` 字段与行为零改动。回滚策略：删除新模块即可，无外部影响。

2. **阶段 B（PR-2）：引导热身接入 `RecallSession`，替换 12 个 `warmup_*` 字段**
   - `GuidedSessionState` 用单个 `pub recall: RecallSession` 替换 `state_v2.rs:198-209` 的 12 个 `warmup_*` 字段（`GuidedSessionState` 从 27 字段减为 16 字段）；把 `start_guided_session` 初始构建、`refresh_guided_warmup_challenge`（干扰句 `CurrentUnitLinesThenFillOthers` 策略）、`guided_set_warmup_mode`、`guided_warmup_*` 选择/拼写/提示/揭示/重试/录音/回放/自查/转写/`guided_rate_warmup_card`（默认 `Optimistic`、`capture_mistake_on_again = false`）改为薄包装 + 执行 `RecallEffect`。
   - 引导热身录音标志与计时改用 `gs.recall.is_recording`/`recording_elapsed_ms`，`voice_slot` 用 `gs.recall.voice_slot`（`AppState.asr_guided` 此后只服务引导口语步骤）；`poll`/`navigate` 引入 `recording_owner` 路由录音回写（同步覆盖独立复习现有录音字段直到 PR-3）。
   - 新事件 `RecallVoiceTranscribed`/`RecallAsrCancelled`/`RecallVoiceTranscribeFailed` 与 `RatingSettled` 接入 `apply_event` 的新小处理函数；旧 `WarmupVoiceTranscribed` 等变体保留委托兼容。
   - 同一 PR 内机械更新 `views/active_recall.rs`（guided 分支改读 `gs.recall` 统一视图结构）、`views/guided_session.rs`（若引用 `warmup_*`）、`shortcuts.rs`（`handle_guided_warmup_shortcut` 改为调用共享 `handle_recall_shortcut(RecallHost::GuidedWarmup, ...)`，快捷键行为不变）、`state_deletion.rs`（`gs.warmup_voice_status` 与删除清理逻辑改到 `gs.recall`），以及 `crates/app/tests/v2_guided_session.rs`、`v14_ui_polish_and_example_lookup.rs` 等所有 `gs.warmup_*` 字段访问点（机械映射：`warmup_queue`→`recall.queue`、`warmup_answer_shown`→`recall.answer_shown`、`warmup_done`→`recall.done`、其余 9 个去掉 `warmup_` 前缀即对应字段名）。
   - 新增引导热身持久化失败回滚集成测试（模拟存储写入失败或通过抽出可注入的持久化执行闭包/测试钩子触发失败分支——在 `run_persist_rating` 抽一个可测试的内部函数，测试传入返回 `Err` 的执行闭包直接发回 `RatingSettled(Err)`，不改生产 SQLite）。回滚策略：独立 PR revert 即可恢复旧 `warmup_*` 字段，不涉及数据库格式。

3. **阶段 C（PR-3）：独立复习接入同一 `RecallSession` 并合并快捷键与视图字段读取**
   - 在 `review` 域建立 `ReviewDomainState`（挂载于 `AppState.review`），内含 `pub recall: RecallSession`；迁移独立复习散字段（`review_queue`、`current_review`、`review_answer_shown`、`review_session_done`、`review_dictation_edit`、`review_dictation_diff`、`review_recall`、`review_is_recording`、`review_recording_elapsed_ms`、`review_last_recording_path`、`asr_review`）进入 `review.recall`，移除顶层散字段与 `ActiveRecallState`（`review_engine.rs` 保留 `enrich_warmup_challenge_lexicon` 并 `pub use` 兼容或迁移引用；`review_engine.rs` 的 `impl AppState` 16 方法改为薄包装）。
   - `rate_current_card` 调 `review.recall.request_rate`（策略 `AfterPersistAck`、`capture_mistake_on_again = true`、`write_unit_progress_on_finish = false`），成功后经统一结算执行与现状完全相同的队列出队/`Again` 回队尾/`done+1` 并 `refresh_cards_and_stats()`，同时 `pending_ratings` 在落库未决期间拒绝同卡重复评分。`CardRated` 旧变体处理臂保留为兼容包装。
   - `shortcuts.rs` 删除两份重复 match，统一走 `handle_recall_shortcut(StandaloneReview, ...)`；`views/active_recall.rs` 改为从统一 `RecallViewState` 取数并给评分按钮加未决禁用逻辑；`views/review.rs`、`views/today.rs`、`views/library.rs`、`state_deletion.rs`（216–228 行删除后修剪队列/当前卡改调 `review` 域修剪方法）同步字段路径。
   - 同一 PR 内机械更新集成测试中所有独立复习字段引用（`phase1_loop.rs`、`phase2_listening.rs`、`v4_mistakes_and_shadowing.rs`、`v2_guided_session.rs`、`v12_state_consistency_races.rs`、`v14_ui_polish_and_example_lookup.rs`、`v6_tts_and_deletion.rs`、`v2_practice_modes.rs`），为 `state.review_queue = ...; state.current_review = ...` 提供显式等价设置方法并保持测试语义。新增防连点集成测试（同卡连续两次评分只写一条 `reviews`）、失败保持队列与重试测试。
   - 回滚策略：独立 PR revert 恢复独立复习顶层字段；数据库无迁移。

4. **阶段 D（PR-4）：切断错题快照跨域写集与复习队列不变量收敛（RACE-2 方向对齐）**
   - 核对 main 是否已合入第一批 RACE-2 修复；若未合入，将 `MistakesRefreshed` 处理收窄为只写错题域字段（`mistakes` 及错题筛选/统计所需字段），不再覆盖 `items`/`cards`/`card_counts_by_item`/`plan`/`stats`，需要刷新卡片/计划时显式走 `CardsAndStatsRefreshed`/`refresh_cards_and_stats` 通道。把 `SnapshotLoaded`/`CardsAndStatsRefreshed` 共享写入逻辑抽成独立的快照应用小函数，各通道水位线保持独立，`snapshot_seq` 完成计数语义不变。
   - 将 `prune_review_queue_to_existing_cards` 与队列修剪逻辑收进 `review` 域（扩展为同时修剪会话中已不在 `cards` 的当前卡与作答状态），复习乐观回滚同样校验 `existing_card_ids`。新增「复习中收到错题刷新 + 删除卡片后旧快照迟到」交叉竞态回归测试。回滚策略：独立 PR 可单独 revert（不影响 `RecallSession` 主结构）。

5. **阶段 E（PR-5、PR-6、PR-7…）：按领域小步建立子模块并归拢字段与方法、`apply_event` 拆分与事件子枚举收敛**
   - 按领域优先级逐个 PR 迁移（每 PR 只做一个到两个领域，限制单 PR 源码改动规模，便于审查；不与同一文件的大功能 PR 并发硬冲）：
     - PR-5：`roleplay/`（现有 `roleplay` 子状态扩展 `dialogue_sessions` 等归属，抽出 `RoleplayEvent` 子事件枚举，`apply_event` 角色扮演分支委托给领域 handler）与 `backup/`（`BackupDomainState` + `BackupEvent`，迁移导出/导入/ZIP 备份/删除状态与事件；保留 `AppEvent` 旧变体一行转发）。
     - PR-6：`wordbook/`（词书、词态、词书批次字段与方法，保留与现有 `wordbook_study` 命名的清晰区分，`WordbookEvent`）与 `settings/`（`SettingsDomainState` + `SettingsEvent`，迁移 `settings_draft`、AI 配置、TTS 设置/缓存冷却、`asr_install*`、`ecdict*` 等；注意若 `add-background-local-tts-queue` 已先落地，`tts_state`/`local_tts` 字段一并归入 `settings` 或音频子模块且不改变其行为）。`Error` 与 `AsrCancelled` 在这些域接入按 scope 显式路由小函数，逐步消除 `is_loading()` 猜测。
     - PR-7：`curriculum/`（`curriculum_units`、`unit_progress`、`roadmap_cefr_filter`、自定义课程生成状态与非回忆部分的 `guided` 课程会话字段，`guided.recall` 继续保留在引导会话中，`CurriculumEvent`）与 `lexicon/`（`items`/`cards`/`card_counts_by_item`、词句编辑、快查、查词弹窗与 AI 解读/分句草稿字段与方法，`LexiconEvent`）。
     - PR-8：`practice/`（材料/片段/听力、口语练习、音素与跟读字段与方法，模块内再分 `listening`/`speaking`/`phonetics`/`shadowing` 私有子处理函数，`PracticeEvent`）以及跨域事件收尾（`SnapshotLoaded` 收敛为只把字段切片分发给各属主域方法的扇出器，`AsrCancelled`/`Error` 完成按 `scope` 显式路由，最后按域删除已无发送点的旧平铺 `AppEvent` 变体）。
   - 每个域迁移遵循同一固定机械步骤（保证小 PR 安全）：(a) 在目标模块定义子状态 struct 与领域子事件 enum；(b) 在 `AppState` 增加命名子状态字段并初始化；(c) 用 `rg` 列出该域字段引用清单并全仓（含 `views/`、`state_*.rs`、`shortcuts.rs`、`tests/`）机械替换字段路径；(d) 把纯该域字段读写的方法移入子状态 `impl` 或领域 `impl AppState` 模块（跨域方法留 `AppState` 薄协调）；(e) `AppEvent` 加领域包装变体，`apply_event` 旧分支改为一行调用领域 handler 或转发子事件；(f) 跑本域与全 workspace 测试。
   - 最后一个收敛小 PR：当所有发送点（`state*.rs` 内 `tx.send`/`event_tx.send` 与 `tests/`）都已切换到领域子事件后，按域删除 `AppEvent` 不再使用的旧平铺变体（留下 `SnapshotLoaded`/`CardsAndStatsRefreshed`/`AsrCancelled`/`Error` 4 个壳层变体或按 scope 进一步内联到壳函数），确认 `AppEvent` 顶层变体数收敛到约 10 个左右、`apply_event` 成为简短的领域路由函数。同步 `openspec` 主规格（归档前执行 `openspec sync-specs` 或手动同步两份 delta）与 README/架构说明中关于 `state_v2.rs`/`review_engine.rs` 划分的过时描述。
   - 回滚策略：每个领域 PR 都是纯代码结构迁移（无 schema、无持久化格式变更），任何一个领域发现问题都可单独 revert 该域 PR，不影响其它已完成领域。迁移不需要数据库数据迁移或用户操作变更。

### 关键迁移参数与假设汇总（已拍板，非开放问题）

- 热身 `warmup_cap = 8`、独立复习每日计划 `due` 上限 `50` / `new` 上限 `20`（沿用 `DailyPlan` 既有生成值）、空独立复习队列回退 `due <= now || reps == 0`（沿用 `start_review_queue:2676-2683`）均保持不变。
- 提示上限 `2`、引导掌握分数线 `60`、快捷键 `Space`/`1-4`/`Enter`/`h`/`r` 映射、按钮 key 前缀（`guided-rate`/`rate`）与 `set-local-tts-voice` 等无关组件 key 均保持不变。
- 乐观回滚时若失败卡已从最新 `cards` 中删除，则不插回队列（防幽灵卡优先于机械位置恢复，在 `srs-core-and-daily-plan` 既有幽灵卡不变量与本变更回滚契约之间按「不复活已删卡」统一）。
- 目标子事件分组按上文表定为 **9 个领域子事件枚举 + 4 个壳层事件**（符合报告「约 8–10 个」量级目标；后续若 `SnapshotLoaded` 也拆成领域刷新事件，壳层可再减至 2–3 个变体，不属于本变更阻塞项）。
