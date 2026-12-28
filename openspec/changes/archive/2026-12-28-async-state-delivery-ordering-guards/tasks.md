## 1. 实现与验证

- [x] 1.1 `save_learner_profile_opts` 乐观同步镜像最新派发画像；`ProfileSaved` 字段覆盖时间戳守卫；`SnapshotLoaded` 画像时间戳围栏
- [x] 1.2 三个后台快照载荷携带 `refresh_id` 与接收端单调序号守卫；三处快照后调用 `prune_review_queue_to_existing_cards`
- [x] 1.3 新增确定性回归测试 `v12_state_consistency_races.rs`（直接注入过期 ProfileSaved、含幽灵卡片快照与低序号旧快照验证字段不回滚与队列修剪）；80 进程并发压力 `v6` 0 失败，连续两轮全工作区 `cargo test --workspace --locked` 223 passed / 0 failed / 0 warnings，clippy `-D warnings` 与 fmt 通过；同步互链 Agent Notes、README 说明并归档本变更
