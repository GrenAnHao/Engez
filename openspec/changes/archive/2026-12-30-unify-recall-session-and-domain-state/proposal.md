# Proposal

## Why

公开优化报告 [Issue #2](https://github.com/GrenAnHao/Engez/issues/2) 的 ARCH-1 第 2、3 步（第四批中期结构演进）指出：状态层按版本而非领域切分，导致独立复习与引导热身形成平行双胞胎实现（字段、评分、转写、快捷键成对复制），防重与乐观出队等修复只落一边；同时 `AppState` 已达 164 个字段、`AppEvent` 64 个变体、`apply_event` 约 984 行，多路快照与事件在单函数内交叉读写共享字段。现在合并复习双胞胎并按领域小步归拢状态，可在不改变用户行为与数据格式的前提下消除后续迭代的结构性分叉源。

## What Changes

- 抽取共享回忆会话状态机 `RecallSession`（位于 `english-app` 的 `review` 领域模块内）：统一承载会话队列与当前卡、四模式挑战与作答状态（选项/拼写/语音/模式偏好/提示等级/作答结果/看答案标记/听写差异/语音录音路径与转写状态）、卡片计时、已完成计数与在途评分防重表；会话状态转移为纯逻辑并返回副作用意图（朗读、播放片段、录音控制、评分落库、错题捕获、课程步骤推进、提示消息），由 `AppState` 域处理器执行非阻塞副作用。
- 以显式策略参数 `RecallPolicy` 隔离独立复习与引导热身的差异并分步迁移（兼容性：不改变数据库 schema、JSON/ZIP 备份格式、FSRS v6 调度参数与既有页面/快捷键契约；不标 BREAKING）：
  - 错题捕获策略：迁移期独立复习与错题专项复习队列 `Again` 仍按卡片类型归因捕获错题，引导热身 `Again` 默认不触发错题捕获。
  - 队列来源与上限策略：引导热身沿用每日引导计划去重后最多 `8` 张（空热身直接跳过步骤）；独立复习沿用 `DailyPlan` 到期/新卡去重（`50`/`20` 上限）、空队列回退与错题专项队列入口。
  - 队列推进与防重语义统一：非 `Again` 出队并增加已完成计数，`Again` 将更新 FSRS 字段后的卡片放回队尾且不增加已完成计数；同一张卡在上一笔评分尚未完成持久化时 MUST 拒绝重复评分（按钮连点、键盘连按均只落一条 `reviews` 并推进一次）。
  - 推进时机与乐观回滚策略：策略参数支持「乐观出队 + 失败快照回滚」与「落库确认后出队」。迁移期引导热身默认保持乐观出队（并补齐当前缺失的持久化失败回滚与可重试错误事件，消除静默丢分），独立复习默认保持落库确认后出队（保持现有 `CardRated` 推进时序与外部测试时序兼容，同时用在途防重表堵住双击重复评分）；乐观回滚能力在同状态机内实现并测试，后续仅需改策略默认值即可切换。
  - 课程进度副作用策略：独立复习评分后仅刷新卡片/统计；引导热身队列清空（最后一张非 `Again` 卡完成）后推进引导下一步并持久化单元进度，沿用既有「跳过空热身」规则。
- 统一选项/拼写/提示/揭示/重试与语音交互语义中已一致的规则：已出选项结果后忽略再次选择、空拼写输入提示且不判题、提示等级上限 `2`、重试保留提示等级与录音路径并清空输入/选项/作答结果；保留独立复习拼写差异面板所需数据（放入统一会话状态，热身视图按既有展示策略使用）；两套快捷键处理合并为单一接受会话与宿主上下文的处理函数，键位映射不变；过渡期保留 `review_*` / `guided_warmup_*` 方法薄委托，视图与测试分批切到新接口。
- 录音与转写状态归域：引导热身语音录音状态从共享的口语步骤录音标志（`speaking_is_recording` / `speaking_recording_elapsed_ms`）中拆出，由会话自身持有录音标志/计时（回放仍共享 `AudioController` 录音与文件播放设施但状态不互相串写）；语音转写复用 `TranscribeSlot` 序号/取消模式并绑定会话实例标识与目标 `card_id`，杜绝切会话/重开后旧转写或旧错误改写新会话状态。
- 按领域逐步归拢 `AppState` 字段、方法与 `AppEvent`（ARCH-1 第 3 步，严禁一次性大爆炸重写）：先在 `crates/app/src/review/`、`wordbook/`、`roleplay/`、`backup/`、`settings/`（随后按同样模式覆盖 `curriculum/`、`listening/`、`phonetics/`、`shadowing/`、`lexicon/` 等）建立领域子模块与内聚子状态结构体、领域子事件枚举；先切断跨领域快照共享字段覆盖（如错题快照刷新不再覆盖复习卡片/计划/统计字段，与 RACE-2 方向一致），再按领域小 PR 将字段与方法迁入对应子状态、拆分 `apply_event` 为按领域分发的小函数；`AppEvent` 过渡期保留现有平铺变体并一行转发给领域子事件/分发函数，调用方逐步切换到领域子事件后再删除旧变体。最终收敛目标为约 8–10 个领域子事件分组与简短顶层分发函数。
- Context 边界说明：请求序号守卫原语 `LatestRequestGuard` 已由优化报告第二批竞态守卫 PR 先行落地，本提案不重复发明通用 seq 守卫；会话内只保存与 `RecallSession` 自身队列/会话生命周期绑定的评分在途与转写槽状态，跨网络/后台请求守卫复用既有原语。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `srs-core-and-daily-plan`: 新增独立复习与引导热身共享回忆状态机的 FSRS 调度一致性、同卡在途评分防重、`Again` 回排与失败处理（含乐观回滚）行为契约。
- `graded-curriculum-and-guided-session`: 新增引导热身与独立复习共用回忆交互规则、按策略保持队列上限与错题捕获/课程进度差异，以及领域化状态迁移期间录音/快照/快捷键与持久化格式不串扰的契约。

## Impact

- 复习与引导代码（`crates/app`）：
  - 新增 `crates/app/src/review/mod.rs` 与 `crates/app/src/review/recall.rs`（`RecallSession`、`RecallPolicy`、副作用意图与在途评分记录），`lib.rs` 声明 `pub mod review;`。
  - 重构 `crates/app/src/review_engine.rs`（`ActiveRecallState` 9 字段、16 个 `impl AppState` 方法，61–366 行）与 `crates/app/src/state_v2.rs`（`GuidedSessionState` 的 12 个 `warmup_*` 字段位于 198–209 行，其中 9 个与 `ActiveRecallState` 一一对应，另 3 个（`warmup_queue`、`warmup_answer_shown`、`warmup_done`）分别对应独立复习散在 `AppState` 上的队列/当前卡（`review_queue`/`current_review`）、看答案标记（`review_answer_shown`）与完成计数（`review_session_done`）；热身方法区 1551–2002 共 19 个函数约 452 行；`guided_rate_warmup_card` 1909–2002；`start_guided_session` 1205–1257）。
  - 重构 `crates/app/src/state.rs`：`AppState`（200–410 行，164 字段/156 `pub`）中的复习队列与听写/录音字段、`apply_event`（977–1960 行，64 个顶层分支）中 `CardRated`（1244–1268）、错题/快照刷新（`SnapshotLoaded`/`CardsAndStatsRefreshed`/`MistakesRefreshed`）、语音转写/错误分支、`rate_current_card`（2704–2864）、`start_review_queue`（2659–2687）、`prune_review_queue_to_existing_cards`（940–965）等。
  - 合并 `crates/app/src/shortcuts.rs`（61–120 `handle_review_shortcut` 与 122–189 `handle_guided_warmup_shortcut`）；简化 `crates/app/src/views/active_recall.rs`（已用 `RecallHost` 区分宿主但内部 40 余处二选一字段/方法分支）及 `views/review.rs`、`views/guided_session.rs`、`views/today.rs` 中的字段访问。
  - 同步 `crates/app/src/state_deletion.rs`（卡片/条目删除后的复习队列与会话修剪、ASR 取消状态复位）与 `crates/app/src/events.rs`（过渡期新增评分持久化失败/领域子事件变体，保持 `CardRated` 兼容）。
- 领域子模块新增与调用点迁移（按小 PR 分组推进）：`crates/app/src/review/`、`wordbook/`、`roleplay/`、`backup/`、`settings/` 等领域模块与 `AppState` 对应子状态字段；`AppEvent` 64 变体逐步收拢为约 8–10 个领域子事件枚举（旧变体过渡转发）。
- 测试与笔记：新增 `crates/app` 纯状态机单测与集成测试（防连点、失败回滚、跨入口 FSRS 一致性、领域快照不互写、录音状态隔离），更新 `v2_guided_session`、`phase1_loop`、`v4_mistakes_and_shadowing`、`v12_state_consistency_races`、`v6_tts_and_deletion` 等现有测试（保持原场景断言或按兼容时序适配）。同步画像/快照守卫笔记（`.agents/notes/implemented/bug-fix/2026-12-28-profile-and-snapshot-async-ordering-guards.md` 的复习队列修剪事实），新增架构决策笔记并通过三个 Agent Notes 校验脚本。
- 外部依赖与 crate 边界：不新增 Cargo 依赖、不改 `Cargo.toml`/`Cargo.lock`、不改 SQLite schema；`english-core`/`english-storage` 不引入 `rune`/`antd-rune`（因使用 `rune::TextEdit` 与 `rune::FakeMicrophone` 类型，`RecallSession` 放在 `english-app` 而非 `english-core`），`english-app` 保持 `#![forbid(unsafe_code)]` 与 UI 线程非阻塞（SQLite 写入继续经 `spawn_blocking` + 事件回传）。
