## Why

在 60–80 进程并发压力测试下复现出两个真实的应用状态竞态（非测试假 flaky）：① 连续触发多个异步画像保存时，`save_learner_profile_opts` 只把单调时间戳存到后台写入对象而内存 `profile.updated_at` 滞后，导致晚到的旧 `ProfileSaved` 完成事件或读取早于保存提交的快照（`SnapshotLoaded` 原先无条件覆盖 `self.profile`）把刚更新的在线 TTS 模型/音色等画像字段回滚成旧值；② 删除卡片前发起的后台快照若晚于删除完成到达，会用旧快照覆盖 `cards`/`plan`，并由 `rebuild_review_queue_if_idle` 把已删除卡片重新塞回 `review_queue`，即使后续新快照修正了 `cards` 也不会自动清理。

## What Changes

- `save_learner_profile_opts` 在派发异步写入时将带单调时间戳 `ts` 的画像同步乐观镜像到 `self.profile`；`ProfileSaved` 仅在该完成事件不早于当前内存 `updated_at` 时覆盖画像字段（keyed toast 去重与 `refresh` 行为保持兼容），`SnapshotLoaded` 应用画像前校验 `prof.updated_at >= profile_updated_seq_ms` 且不低于当前内存 `updated_at`。
- 为 `refresh_all`、`refresh_cards_and_stats`、错题快照刷新三个后台通道分别分配单调递增 `refresh_id` 并在载荷中携带；接收端忽略早于已应用最大 `refresh_id` 的载荷字段（`SnapshotLoaded` 旧交付仍计入 `snapshot_seq` 完成计数以免破坏等待语义）。
- 新增 `review_queue` 不变量修剪：快照卡片列表更新后剔除已不在 `cards` 中的卡片并同步修正失效的 `current_review`。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `desktop-ui-workflows`: 在非阻塞异步交互契约下补充过期画像完成事件与乱序快照不得回滚更新状态、复习队列不含已删卡片的不变量要求。
