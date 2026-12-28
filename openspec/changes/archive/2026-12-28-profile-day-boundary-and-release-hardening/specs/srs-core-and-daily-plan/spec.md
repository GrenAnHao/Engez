# Delta Spec: srs-core-and-daily-plan

## MODIFIED Requirements

### Requirement: FSRS v6 scheduling without parameter training
系统 SHALL 使用 `fsrs = "6"` 默认参数（`FSRS::new(&[])`，不做参数训练）计算复习调度。`desired_retention` 默认为 `0.90` 并允许通过设置滑块覆盖并持久化到画像 `learner_profile.desired_retention`（读取时若为非有限值或超出 `0.5..=0.99` 安全区间则夹取回有效范围），App 评分调度 MUST 使用当前画像中的该值而非写死常量。新卡按无前序记忆状态调度，复习卡使用现有记忆状态与自 `last_review` 起算的 `elapsed_days`，`Again` 在复习卡上增加 `lapses`。

#### Scenario: New card initial scheduling matches fsrs-rs reference
- **WHEN** 对 `reps = 0` 且无 `last_review` 的新卡分别以 `Again`、`Hard`、`Good`、`Easy` 评分，`desired_retention = 0.90`
- **THEN** 计算出的 `stability`、`difficulty` 与间隔天数与 `fsrs-rs` v6 默认参数下 `next_states(None, 0.90, 0)` 输出一致
- **AND** `next_due_ms` 大于当前评分时间戳且 `reps` 递增为 `1`

#### Scenario:  Review card after 1-day interval matches fsrs-rs reference
- **WHEN** 对已有记忆状态且 `elapsed_days = 1` 的复习卡进行评分
- **THEN** 调度结果与 `fsrs-rs` v6 `next_states(Some(memory_state), 0.90, 1)` 输出一致
- **AND** `last_review` 更新为当前复习时间戳，`reps` 递增 1

#### Scenario:  Lapse and relearning sequence updates stability and lapses
- **WHEN** 一张已成功复习过的复习卡在到期后被评为 `Again`，随后再次复习
- **THEN** 首次 `Again` 评分使 `lapses` 增加 1，并生成与 `fsrs-rs` 一致的较短重学间隔及更新后的记忆状态
- **AND** 后续重学评分基于该记忆状态继续推进调度

## REMOVED Requirements

### Requirement: Statistics aggregation and study streak computation
- **Reason**: 旧条款隐含固定 UTC 日界且不含可配置切日小时；由下方支持本地时区偏移与可配切日小时的统计/连续天数需求取代。
- **Migration**: 统计纯函数新增接受 `DayBoundary` 的重载，App 传入本机时区偏移与画像 `day_rollover_hour`；纯核心原 `compute_study_stats` 保留 UTC 行为委托旧测试。

## ADDED Requirements

### Requirement: Local study-day boundaries and configurable rollover hour for study day metrics
面向学习者的“今日/本周复习与口语量、连续学习天数、12 周热力图、每日目标进度与跟读近 7 日统计”SHALL 基于学习者的本地时区偏移与画像 `day_rollover_hour`（默认 `4` 点，可配置 `0..=23`）计算学习日归属：时间戳对应的学习日为本地时钟减去 `day_rollover_hour` 小时后的日历日期；学习日起始毫秒为该学习日本地 `day_rollover_hour:00` 对应的时刻。`day_rollover_hour = 0` 时学习日等价于本地午夜切日。纯 `english-core` 聚合函数 SHALL 接受显式 `DayBoundary` 参数以保持无系统时钟依赖的纯函数特性。

#### Scenario: Late-night session before rollover counts toward previous local study day
- **WHEN** 本机时区偏移为 UTC+8（`tz_offset_secs = 28800`）且 `day_rollover_hour = 4`，在周一北京时间 `02:30` 有一次复习、周一 `01:00` 有一次口语会话，周一 `04:30` 有一次复习
- **THEN** `02:30` 的复习与 `01:00` 的口语会话都归入前一个学习日（周日），不计入周一的 `reviews_today`、`speaking_sessions_today` 或今日目标进度
- **AND** `04:30` 的复习归入周一学习日，且周日学习日的起始毫秒精确等于北京周日 `04:00` 对应的时间戳

#### Scenario: Multiple passes within one local study day and streak continuity follow local days
- **WHEN** 在 UTC+8、`day_rollover_hour = 4` 下，学习者在周一 `03:30`（周日学习日）与周一 `23:30`（周一学习日）分别学习，并在周二 `02:00`（仍属周一学习日）再次学习，且周六、周日、周一三个连续本地学习日均活跃
- **THEN** 周二 `02:00` 的活动与周一 `23:30` 属于同一个学习日，不产生额外连续天数
- **AND** 系统计算得到的连续学习天数为 `3`，而非按 UTC 午夜切出的不同天数

#### Scenario: Rollover hour zero with local offset follows local midnight
- **WHEN** 时区偏移为 UTC+8 且 `day_rollover_hour = 0`，时间戳对应本地时间周一 `00:30`
- **THEN** 该时间戳归入本地周一学习日（北京时间零点切日），与 `rollover_hour = 0` 且偏移为 `0` 时的 UTC 午夜切日语义同构
