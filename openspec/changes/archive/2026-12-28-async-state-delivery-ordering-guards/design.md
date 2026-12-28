## Context

UI 状态在单线程 `apply_event` 中串行消费，但数据源（后台 SQLite 读取快照、后台 SQLite 写入完成事件）来自多线程并发任务，完成顺序可与派发顺序不同。因此必须按「派发时分配的单调序号/时间戳」裁决，而不能按「到岸顺序」覆盖内存。

## Decisions

- 画像水位线：在 `save_learner_profile_opts` 内生成 `ts = max(now_utc_ms(), seq + 1)` 后同步 `self.profile = profile.clone()` 并更新 `profile_updated_seq_ms = ts`；`SnapshotLoaded` 的画像块外层加 `prof.updated_at >= profile_updated_seq_ms && prof.updated_at >= self.profile.updated_at` 条件（不满足时不应用画像字段也不回写 `profile_updated_seq_ms`，其他材料/卡片数据照常处理）。
- 三通道独立 `refresh_id`：`full`、`cards`、`mistakes` 三个通道各自维护自己的 `next_*_refresh_id` 与 `last_applied_*_refresh_id`，互不干扰，保证 `refresh_all` 的最新一次请求始终能应用（`common::refresh_and_wait` 的 `snapshot_seq > before` 语义稳定成立）。`SnapshotLoaded` 收到旧序号时递增 `snapshot_seq` 后提前返回；`CardsAndStatsRefreshed`/`MistakesRefreshed` 直接忽略旧序号事件。
- 队列不变量：`prune_review_queue_to_existing_cards` 在三个快照处理分支完成 `rebuild_review_queue_if_idle()` 后调用，以 `self.cards` 的 ID 集合 `retain` 队列；若 `current_review` 被剔除则指向队首（无则清空并清理 challenge）。

## Risks / Trade-offs

- 旧序号 `SnapshotLoaded` 仍递增 `snapshot_seq`（计数语义为已交付完成次数而非已应用快照数）：文档注释明确说明，确保原有按完成次数等待的调用方不超时，同时字段永不回滚。
