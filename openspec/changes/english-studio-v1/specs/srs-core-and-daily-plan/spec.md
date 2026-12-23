# Spec Delta

## Purpose

定义 `english-core` 的核心领域模型、基于 FSRS v6 的间隔重复调度规则、非持久化的每日学习计划生成算法、SRT/VTT 字幕解析、听写差异比对以及复习统计与连续学习天数计算契约。

## ADDED Requirements

### Requirement: Core domain types and enum mappings
系统 SHALL 定义统一的核心领域类型：`CardType`（`Word`、`Sentence`、`Listening`、`Speaking`）、`Rating`（`Again = 1`、`Hard = 2`、`Good = 3`、`Easy = 4`）、`Skill`（`Listening`、`Speaking`、`Reading`、`Vocabulary`）、`ReviewOutcome`（包含 `card_id`、`rating`、`next_due_ms`、`stability`、`difficulty`，并支持更新 `reps`/`lapses`/`last_review`），以及与 7 张表一一对应的领域结构体。

#### Scenario: Rating values match database CHECK constraint
- **WHEN** 将 `Rating::Again`、`Hard`、`Good`、`Easy` 转换为持久化整数并反向解析
- **THEN** 映射结果严格为 `1`、`2`、`3`、`4`
- **AND** 对 `1..=4` 之外的整数解析返回显式错误

### Requirement: FSRS v6 scheduling without parameter training
系统 SHALL 使用 `fsrs = "6"` 默认参数（`FSRS::new(&[])` 或等价默认构造，不做参数训练或优化器调用）计算复习调度。`desired_retention` 第一版默认固定为 `0.90` 并允许作为设置项覆盖。新卡 MUST 按无前序记忆状态和 `elapsed_days = 0` 调度；复习卡 MUST 使用现有 `(stability, difficulty)` 与自 `last_review` 起算的 `elapsed_days` 调度；评分为 `Again` 时在复习卡上增加 `lapses` 计数。

#### Scenario: New card initial scheduling matches fsrs-rs reference
- **WHEN** 对 `reps = 0` 且无 `last_review` 的新卡分别以 `Again`、`Hard`、`Good`、`Easy` 评分，`desired_retention = 0.90`
- **THEN** 计算出的 `stability`、`difficulty` 与间隔天数与 `fsrs-rs` v6 默认参数下 `next_states(None, 0.90, 0)` 输出一致
- **AND** `next_due_ms` 大于当前评分时间戳且 `reps` 递增为 `1`

#### Scenario: Review card after 1-day interval matches fsrs-rs reference
- **WHEN** 对已有记忆状态且 `elapsed_days = 1` 的复习卡进行评分
- **THEN** 调度结果与 `fsrs-rs` v6 `next_states(Some(memory_state), 0.90, 1)` 输出一致
- **AND** `last_review` 更新为当前复习时间戳，`reps` 递增 1

#### Scenario: Lapse and relearning sequence updates stability and lapses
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

### Requirement: Statistics aggregation and study streak computation
系统 SHALL 纯基于 `reviews`、`mistakes` 与 `speaking_sessions` 计算：今日/本周复习量、按 `card_type` 的复习分布、未解决 `mistakes` 按 `error_type` 的分布、今日口语时长以及连续学习天数（streak），不得新增统计表。

#### Scenario: Consecutive study days across UTC midnight boundaries
- **WHEN** 存在连续 3 天（今天、昨天、前天）以及更早之前（隔断一天）的复习或口语会话时间戳
- **THEN** 连续学习天数返回 `3`
- **AND** 按 `card_type` 和 `error_type` 的聚合计数与原始记录完全一致
