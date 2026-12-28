# srs-core-and-daily-plan Specification

## Purpose
定义 `english-core` 的核心领域模型、基于 FSRS v6 的间隔重复调度规则、非持久化的每日学习计划生成算法、SRT/VTT 字幕解析、听写差异比对以及复习统计、可配置本地学习日切日与连续学习天数计算契约。

## Requirements

### Requirement: Core domain types and enum mappings
系统 SHALL 定义统一的核心领域类型：`CardType`（`Word`、`Sentence`、`Listening`、`Speaking`）、`Rating`（`Again = 1`、`Hard = 2`、`Good = 3`、`Easy = 4`）、`Skill`（`Listening`、`Speaking`、`Reading`、`Vocabulary`）、`ReviewOutcome`（包含 `card_id`、`rating`、`next_due_ms`、`stability`、`difficulty`，并支持更新 `reps`/`lapses`/`last_review`），以及与核心持久化表对应的领域结构体。

#### Scenario: Rating values match database CHECK constraint
- **WHEN** 将 `Rating::Again`、`Hard`、`Good`、`Easy` 转换为持久化整数并反向解析
- **THEN** 映射结果严格为 `1`、`2`、`3`、`4`
- **AND** 对 `1..=4` 之外的整数解析返回显式错误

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

### Requirement: Non-persisted DailyPlan generation
系统 SHALL 在首次打开应用（或主动刷新）时基于当前数据库状态生成 `DailyPlan`（`due_cards`、`new_cards`、`listening_segments`、`speaking_prompts`），不向数据库写入计划表；完成状态 MUST 由 `reviews` 与 `speaking_sessions` 推断。

#### Scenario: DailyPlan applies caps, ordering, and grouping rules
- **WHEN** 存在超过 50 张到期卡、超过 20 张新卡、3 个含未完成片段的听力材料以及 5 个 `speaking_prompt` 条目
- **THEN** `due_cards` 最多 50 张且按 `due ASC` 排列（仅包含 `due <= now`）
- **AND** `new_cards` 最多 20 张且按 `created_at ASC` 排列（仅包含 `reps = 0`）
- **AND** `listening_segments` 取前 2 个含未完成片段的材料，每个材料最多 5 句
- **AND** `speaking_prompts` 随机抽取 3 个 `speaking_prompt` 条目

#### Scenario: Completed reviews and speaking sessions reduce pending suggestions
- **WHEN** 某张卡片在当天已被记录到 `reviews` 或某个 `speaking_prompt` 当天已完成 `speaking_sessions`
- **THEN** 系统据此将对应项目推断为今日已完成并反映在今日统计中

### Requirement: SRT and VTT subtitle parsing without automatic alignment
系统 SHALL 支持将已有 SRT 与 WebVTT（VTT）字幕文本解析为按 `idx` 递增的 `Segment` 序列（包含 `start_ms`、`end_ms`、`text`）。系统 MUST NOT 实现基于音频波形的自动字幕对齐。

#### Scenario: Valid SRT and VTT files parse into ordered segments
- **WHEN** 输入包含多条时间戳与多行字幕文本的合法 SRT 或 VTT 内容
- **THEN** 解析输出正确的 `start_ms`、`end_ms`（整数毫秒）与去除序号/时间轴后的文本
- **AND** `end_ms >= start_ms` 且 `idx` 从 0 连续递增

#### Scenario: Malformed subtitle returns structured parse error
- **WHEN** 输入缺少有效时间轴或时间戳格式非法的字幕文本
- **THEN** 解析返回包含错误原因（及行号）的结构化错误，而不崩溃或产生静音空片段

### Requirement: Dictation comparison and card-type inference
系统 SHALL 提供听写输入与目标 `segment.text` 的规范化比对逻辑（忽略首尾空白、大小写与常见标点差异），并返回是否通过及差异信息；同时提供根据选中文本推断卡片类型（单词倾向 `word`，多词/句子倾向 `sentence`）的规则。

#### Scenario: Minor punctuation or casing difference passes dictation
- **WHEN** 目标句为 `"Hello, world!"` 且用户输入 `"hello world"`
- **THEN** 比对结果判定为通过

#### Scenario: Missing or wrong word fails dictation and yields diff
- **WHEN** 目标句为 `"I took the early train"` 且用户输入 `"I took the train"`
- **THEN** 比对结果判定为未通过并返回具体缺失/错误词项，供上层自动生成 `listening` 卡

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
