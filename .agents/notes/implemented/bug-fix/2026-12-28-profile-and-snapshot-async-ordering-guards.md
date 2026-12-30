# Agent Note: 画像保存与后台列表快照的单调水位线防乱序回滚守卫

Status: implemented

## Problem

在第四批收尾做高并发稳定性验证（把单个测试二进制以 12 路并行跑 60 次进程级压力）时，原本在常规负载下「偶尔跑几百次才遇到一次」的测试失败被稳定复现出来。逐个加追踪打印后发现这不是测试本身 flaky，而是应用里两个真实的**跨后台任务完成顺序乱序**竞态：

1. **画像字段被旧保存完成事件或旧快照回滚**：用户连续快速修改 4 个画像设置（如本地音色 → 引擎模式 OpenAi → 在线音色 nova → 在线模型 `tts-1-hd`）时，4 个 `save_learner_profile_opts` 异步写库任务在后台并发执行。`save_learner_profile_opts` 给每个写库对象分配了严格递增时间戳 T1<T2<T3<T4 并更新 `profile_updated_seq_ms`，但**没有把 T4 同步写回 `self.profile`**（内存 `self.profile` 的 `updated_at` 仍停留在旧值 T0，而各 setter 是逐个改 `self.profile` 单字段的）。同时 SQLite 里 `WHERE updated_at <= excluded.updated_at` 挡住旧写入后，`upsert_learner_profile` 返回 `Ok` 仍照常发出 `ProfileSaved` 事件。于是当测试（或真实 UI 调用方）观察到 DB 已是 T4 值就继续往下执行时，队列里晚到的 T1 `ProfileSaved`（其快照还是 `openai_tts_model = "tts-1"`）只凭 `T1 >= self.profile.updated_at (T0)` 就通过了守卫，把内存 `self.profile` 整体覆盖回 T1 旧结构；另一路早先启动的后台 `refresh_all` 在 T4 提交前读取了旧画像、在 T4 提交后才发回 `SnapshotLoaded`，而 `SnapshotLoaded` 原先**无条件**执行 `self.profile = prof`，同样会把模型回滚成 `"tts-1"`，下一次 `speak_english` 就用旧模型名 `"tts-1"` 发出了 HTTP 请求。
2. **已删除卡片在复习队列里“复活”**：`SnapshotLoaded`、`CardsAndStatsRefreshed`、`MistakesRefreshed` 三个后台快照处理分支都没有任何请求序号过滤，谁后到谁覆盖 `self.cards`/`self.plan`/`self.items`。一次删除卡片操作前发出的后台刷新如果在删除完成、复习队列已修剪（`review_queue.retain` 并令 `current_review = None`）之后才返回，就会用删除前查到的旧 `cards`/`plan` 覆盖内存；紧接着 `rebuild_review_queue_if_idle()` 看到 `current_review == None` 就用旧 `plan`/`cards` 把已删除卡片重建进 `review_queue`。而测试/界面随后看到更新的快照把 `self.cards` 修正干净了，**已经重建进 `review_queue` 的旧卡片却永远不会再被剔除**。

## Decision

1. **画像单调时间戳水位线 + 乐观同步镜像 + 双入口时间戳围栏**：
   - `save_learner_profile_opts`（`crates/app/src/settings/mod.rs`）在计算 `ts = max(now_utc_ms(), profile_updated_seq_ms + 1)` 后，立即 `self.profile = profile.clone()` 把带该单调时间戳的最新画像镜像到内存（所有偏好 setter 本就同步改单字段，这一行让 `self.profile` 与在途最新写库对象完全一致，也把 `self.profile.updated_at` 同步推到 T4；`go_learn` 只负责切路由，不受影响）。
   - `ProfileSaved` 守卫恢复使用单比较 `profile.updated_at >= self.profile.updated_at`：由于 `self.profile.updated_at` 已在派发时推进到 T4，任何旧 T1–T3 的 `ProfileSaved` 都只跳过**画像字段覆盖**（`self.profile`/`onboarding_completed`/`roadmap_cefr_filter`/`v1_upgrade_banner` 不动），而其 `toast_keyed("profile-saved", ...)` 原地更新同 key toast（绝不堆叠）与 `if refresh { self.refresh_all(); }` **照常执行**——保持既有「快速连续切 CEFR 也完成两次刷新且 toast 只有一条」的契约。
   - `SnapshotLoaded` 中的画像块加外层条件 `prof.updated_at >= self.profile_updated_seq_ms && prof.updated_at >= self.profile.updated_at`：只有快照里读出的画像不比任何已派发保存或内存画像旧时才覆盖画像与联动引擎参数；若快照是旧的就保留内存新画像，且不回退 `profile_updated_seq_ms`（材料、卡片等其他非画像快照字段照常刷新）。
2. **三个后台列表刷新通道各自独立单调 `refresh_id`**：
   - 在 `AppSnapshot`、`CardsAndStatsSnapshot`、`MistakesSnapshot`（`crates/app/src/events.rs`）各加 `pub refresh_id: u64` 字段；`AppState` 持有三对计数器 `next_full_refresh_id`/`last_applied_full_refresh_id`、`next_cards_refresh_id`/`last_applied_cards_refresh_id`、`next_mistakes_refresh_id`/`last_applied_mistakes_refresh_id`（三个请求函数各自在 UI 线程派发时递增分配对应通道的 `next_*`）。
   - 三个接收分支处理开始时比较 `snap.refresh_id < self.last_applied_*_refresh_id`：旧序号说明比当前已应用的刷新更陈旧——**绝不写入字段**。其中 `SnapshotLoaded` 在提前返回前仍执行 `self.snapshot_seq = self.snapshot_seq.saturating_add(1)`（把 `snapshot_seq` 明确定义为「已交付完成的快照事件计数」，让按完成次数等待的调用方不超时，同时字段不回滚），并推进 `last_applied_full_refresh_id` 只在新事件时做。三个通道相互独立所以卡片刷新不会顶掉 `refresh_all` 的序号，保证 `common::refresh_and_wait` 语义稳定。
3. **复习队列（`review.recall` 与引导热身 `guided.recall`）引用一致性不变量修剪与空闲重建收拢**：
   - `ReviewDomainState::sync_after_cards_snapshot`（由 `AppState::sync_review_queue_after_cards_snapshot` 在 `SnapshotLoaded` 与 `CardsAndStatsRefreshed` 两个更新 `self.cards`/`self.plan` 的分支统一调用）把「空闲时从 `plan` 重建队列（条件：`route != NavRoute::ReviewQueue && current.is_none() && pending_ratings.is_empty()`）」与「按当前 `self.cards` 剔除已删卡（`prune_to_existing_cards`）」收拢为一个显式领域方法，并由 `prune_review_queue_to_existing_cards`（删除回调）与 `prune_guided_recall_to_existing_cards`（快照与删除回调）同步守卫引导热身队列；自 2026-12-29 快照字段归属收窄起，`MistakesRefreshed` 仅写入 `mistakes` 与 `stats.unresolved_mistakes_by_error_type`，不覆盖 `cards`/`plan`/回忆作答草稿也不重建或修剪队列（独立 `refresh_id` 保证同通道单调有序，收窄写集消除跨通道覆盖，详见互链 [错题与卡片快照字段归属契约](2026-12-29-mistakes-and-cards-snapshot-field-ownership.md)）。结合 [统一回忆状态机 RecallSession 与独立复习接入](../architecture/2026-12-29-unified-recall-session-and-domain-state.md) 的同卡未决防重（`pending_ratings`）与乐观失败已删卡检查，即使本地评分、删除与快照存在时序交叉，独立复习与引导热身也绝不展示或复活已删除的幽灵卡片。
4. **统计字段按数据归属分管道，三套快照互补而不交叉回滚**：
   - `MistakesSnapshot` 只含 `refresh_id`、`mistakes`、`unresolved_mistakes_by_error_type: BTreeMap<String, usize>`；`MistakesRefreshed` 分支仅写入 `self.mistakes` 与 `self.stats.unresolved_mistakes_by_error_type`。
   - `CardsAndStatsRefreshed` 分支写入 `items/cards/card_counts_by_item/reviews/speaking_sessions/plan` 与 `stats` 后，保留进入分支前的 `self.stats.unresolved_mistakes_by_error_type`（该字段专由错题管道维护，现行 `refresh_cards_and_stats` 已不再克隆 `self.mistakes` 且以 SQL 聚合与 12 周窗口加载复习统计，详见 [SQL 复习聚合、热刷新零 UI 克隆放锁与迁移只读快路径/备份保留](2026-12-29-sql-review-aggregates-lock-free-refresh-and-migration-hardening.md)）。`SnapshotLoaded` 来自单次 `refresh_all` 同锁一致读取，继续全量写回所有字段。
   - 不翻转任何既有产品语义：非阻塞 `spawn_blocking` + `AppEvent` 架构不变、时间戳单调写入守卫不变、keyed toast 与 `refresh` 触发规则不变；只补齐完成端乱序裁决。相关单调保存基础见 [在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移](2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md)，异步测试等待策略关系见 [基于条件轮询的异步测试等待与 GStreamer 运行时说明](../testing/2026-12-26-condition-based-async-test-waits.md)。

## Alternatives considered

- **用互斥锁把 `upsert_learner_profile` 后台写入串行排队执行（保证按派发顺序落库与发事件）** — 最强论据是从根上保证写库任务严格 FIFO 完成，调用方看到的事件顺序天然有序；但要求所有画像写入共享一把排队锁，且不同 `refresh_all` 后台读任务依然可能与写任务交叉读到中间态（旧快照 `SnapshotLoaded` 晚到的问题仍会发生），排队锁还会让慢磁盘拖住后续轻量设置保存。状态消费端按单调时间戳/序号做最后一线裁决，无论后台任务如何并行乱序都收敛到最新状态，更本质且零锁争用。
- **忽略乱序快照时完全不递增 `snapshot_seq`（连计数也不加）** — 最强论据是语义上「只有真正应用了新数据才算一次新快照」更纯粹；但既有测试与 `refresh_and_wait` 等调用方把 `snapshot_seq` 当作刷新完成信号来 await 两次快速 `refresh_all` 各完成一次（`before_seq + 2`），漏计一次会直接超时。选择「旧快照不覆盖字段但计入交付完成计数」，用注释明确区分「数据应用水位线 `last_applied_full_refresh_id`」与「完成交付计数 `snapshot_seq`」两个职责。
- **只在测试里把等待条件改成同时等内存字段与队列字段，不改应用状态机** — 最强论据是不改生产代码、零回归面；但压力测试复现出的画像回滚与复习队列复活是真实用户可遇到的交互 bug（用户在 1 秒内连改两个设置，旧保存晚到覆盖新设置在内存里的显示和下一次朗读行为；或删除卡片后复习时遇到幽灵卡）。修状态机本体并写确定性回归测试才是真正闭环。

## Consequences

- **收益**：画像快速连改后再也不会被旧完成事件或旧快照回滚内存字段（模型/音色/语速/保持率等保持一致，下一次 `speak_english` 必定使用最新模型与音色）；后台多路刷新并发完成时状态永远收敛到最新发起的刷新结果，旧快照不覆盖新列表；任何快照或删除时序交叉后 `review_queue` 与 `current_review` 都不含已删除卡片；保持既有 keyed toast 不叠加与刷新完成计数兼容。
- **代价与已知上限**：增加 6 个轻量 `u64` 计数字段与每载荷一个 `u64` 字段（内存与运行开销可忽略）；`SnapshotLoaded` 收到过期快照时仍递增 `snapshot_seq`（明确约定它是交付完成计数而非应用计数）；旧快照跳过画像应用时，若该旧快照恰携带了其他来源对 `onboarding_completed` 的外部修改，画像相关字段以较新的本地/DB 画像为准（画像保存入口统一走 `save_learner_profile_opts` 时该限制自然一致）。**重访信号**：当未来支持插件或多窗口并发修改画像时引入按字段版本向量或修改来源 ID 的合并规则；当出现新的后台列表快照事件类型时统一复用同一套 `refresh_id` 派发/丢弃辅助函数和 `prune_review_queue_to_existing_cards` 不变量检查。背词书批次、查词 popover、AI 解读/拆句、TTS 播放代次与角色扮演会话/回合/转写等请求级迟到守卫已按同一「过滤写入但保留 `drain_events` 到达计数」原则在 [异步竞态守卫与 `LatestRequestGuard` 笔记](../../implemented/bug-fix/2026-12-29-async-race-guards-and-latest-request-guard.md) 中统一落地（本笔记的 `snapshot_seq` 交付计数约定与之完全一致）。

## Verification

- **确定性回归测试（不靠随机时序）**：新增 `crates/app/tests/v12_state_consistency_races.rs` 的 `stale_profile_saved_and_stale_snapshots_cannot_roll_back_newer_in_memory_state`——先保存基线旧画像并调用 `set_openai_tts_model_preference("tts-1-hd")` 推进水位线，再手动注入携带旧模型 `tts-1` 与旧时间戳的 `AppEvent::ProfileSaved` 验证内存模型不回滚；随后构造复习队列含 `ghost_card` 而最新 `CardsAndStatsRefreshed`（`refresh_id=100`）`cards` 为空的场景验证幽灵卡从队列与 `current_review` 同步移除，再注入携带该幽灵卡的低序号 `refresh_id=1` 旧快照验证事件被完全忽略、卡片不复活。全部通过。
- **极限并发压力验证**：修复前在 60 个并发进程跑 `v6` 测试二进制时稳定捕获到 `online_tts_neutral_speed_isolated_voices_and_single_cache` 失败（`reqs[0]["model"]` 为 `"tts-1"` 而非 `"tts-1-hd"`）及另一个复习队列幽灵卡失败；修复后连续 **80 个并发进程（12 进程同时跑）0 失败**，并连续 **2 轮全工作区 `cargo test --workspace --locked` 均 223 passed / 0 failed / 1 ignored / 0 warnings**。
- 既有回归全过：`v2_settings_and_export` 的 `tts_slider_drag_does_not_spam_toasts_and_profile_toasts_deduplicate`（验证快速两次切 CEFR 完成两次刷新且 `profile-saved` toast 仅 1 条）、`v6_tts_and_deletion` 全部 8 个测试、`cargo clippy --workspace --all-targets --locked -- -D warnings`（0 警告）与 `cargo fmt --all -- --check` 均通过。
