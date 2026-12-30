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

### Requirement: Foreground active study time accounting with idle and background exclusion
系统 SHALL 仅在应用窗口处于前台（有窗口焦点且未最小化或隐藏）且距最后一次有效用户输入不超过 180 秒（3 分钟）时累计前台活跃时长。有效用户输入包括键盘按下、输入法输入事件、鼠标按键按下、滚轮滚动与触摸接触；鼠标纯移动、鼠标进入/离开与按键释放不计为有效输入。窗口失焦、最小化或隐藏期间累计为 0；重新获得焦点本身不重置最后输入时间。系统时钟回拨不得产生负增量或重复计时，长时间休眠/时钟前跳不得把超过空闲窗口上限的时间计入活跃时长。

#### Scenario: Continuous active input accumulates real elapsed duration
- **WHEN** 窗口在前台可见，用户在 `t = 0` 秒有一次键盘输入，此后每 30 秒各有一次点击输入直到 `t = 90` 秒，随后在 `t = 120` 秒读取累计活跃时长（期间采样结算）
- **THEN** `0` 到 `120` 秒之间每次间隔均小于 180 秒空闲阈值，累计活跃时长等于 120 秒（120000 毫秒），不因采样间隔被截断

#### Scenario: Idle timeout stops accrual exactly at 180 seconds after last input
- **WHEN** 窗口保持前台可见，最后一次有效输入发生在 `t = 0` 秒，用户在 `t = 30` 秒纯移动鼠标未点击（不产生有效输入），之后在 `t = 600` 秒结算
- **THEN** 只累计 `0` 到 `180` 秒的 180000 毫秒，`180` 秒之后的空闲时间（含 30 秒处的纯鼠标移动与 600 秒处的结算时刻）不计入，从 `t = 600` 秒前再结算多次也不增加总量

#### Scenario: Blur, minimize and visibility loss pause accrual immediately
- **WHEN** 窗口在前台可见，最后一次输入在 `t = 0` 秒，`t = 50` 秒窗口失去焦点，`t = 120` 秒重新获得焦点（无新键鼠输入），`t = 130` 秒被最小化或隐藏，再于 `t = 400` 秒恢复可见且期间无新输入
- **THEN** 失焦前只累计 `0`–`50` 秒的 50 秒活跃时长，失焦期间（`50`–`120` 秒）不计；`120` 秒恢复焦点因距最后输入未超 180 秒恢复累计 `120`–`130` 秒共 10 秒，隐藏期间（`130`–`400` 秒）与超过 180 秒空闲窗口后的复焦均不计，总计 60 秒

#### Scenario: Clock rollback and long sleep never inflate or duplicate active time
- **WHEN** 窗口前台可见、最后输入在墙钟 `100000` 毫秒，跟踪器在墙钟 `120000` 毫秒结算后遇到时钟回拨到 `110000` 毫秒再前进到 `130000` 毫秒，或模拟休眠使墙钟从 `150000` 毫秒直接跳到 8 小时后
- **THEN** 时钟回拨步进产生 0 增量且不重复计入已结算区间，8 小时前跳只补计不超过距最后输入 180 秒空闲窗口内的剩余毫秒（单段结算增量不超过 180000 毫秒）

### Requirement: Active study intervals split by local study day boundary
前台活跃时段 SHALL 按当前学习日切日规则（本机时区偏移与学习画像的切日小时偏好）切分到对应的本地学习日 `YYYY-MM-DD`，跨切日时刻的区间 MUST 按切日点前后的实际时长拆分到两个学习日。纯核心累计函数 MUST 显式接收时间戳与学习日切日参数以保持无系统时钟依赖的纯函数确定性。修改切日小时偏好只影响修改后新结算的时段，不追溯改写已持久化的历史学习日记录。

#### Scenario: Interval crossing 4 AM rollover splits exactly between two study days
- **WHEN** 时区偏移为 UTC+8（偏移秒数 28800）、切日小时为 `4`，窗口保持前台可见且有持续有效输入使时段连续活跃，从本地时间周一 `03:58`（周一 `03:58` 属于周日学习日）累计到周一 `04:03`
- **THEN** 周一 `03:58`–`04:00` 的 2 分钟计入周日学习日（`YYYY-MM-DD` 为周日日期）的活跃毫秒，周一 `04:00`–`04:03` 的 3 分钟计入周一学习日，两者之和精确等于该时段累计的 5 分钟

#### Scenario: Rollover zero and non-UTC offset respect local midnight boundary
- **WHEN** 时区偏移为 UTC+8、切日小时为 `0`（本地午夜切日），连续活跃时段跨越北京时间周二 `00:00` 前后各 1 分钟
- **THEN** 周二 `00:00` 前的 1 分钟归入周一学习日、之后的 1 分钟归入周二学习日，同一时段内各学习日活跃毫秒之和等于总活跃毫秒且互不重算

### Requirement: Daily goal minutes progress uses foreground active time
每日目标进度中的今日学习时长分钟值、分钟完成百分比、综合完成百分比与目标达成判定 SHALL 使用当前学习日的前台活跃毫秒换算的分钟数（负输入夹为 0）与画像每日目标分钟数计算：分钟完成百分比为实际分钟占目标分钟比例并夹取在 `0..=100`，综合完成百分比为分钟进度与词态进度各占 50% 并夹取在 `0..=100`，仅当两者均达到 100% 时判为达成。分钟分子 MUST NOT 再由复习耗时或单次学习行为固定权重估算；今日复习次数、今日开口/跟读次数与今日词态词数 SHALL 继续按同一学习日切日规则从各自真实记录统计。升级前无活跃记录的历史时段不得回填估算时长。

#### Scenario: Reviews and units without foreground active time yield zero minutes progress
- **WHEN** 某学习日已有多次复习记录、一次口语会话和已更新单元进度，但传入的前台活跃毫秒为 `0` 或负数，画像每日分钟目标为 `20`
- **THEN** 今日学习时长为 0 分钟、分钟完成百分比为 0、目标达成判定为假，而今日复习次数与开口/跟读次数仍按真实记录与同一学习日规则准确返回

#### Scenario: Real active minutes drive percentages while auxiliary counts stay consistent
- **WHEN** 画像每日分钟目标为 `20`、每日新词目标为 `10`，当前学习日传入前台活跃毫秒为 `600000`（10 分钟），当日有 4 次复习、2 次开口/跟读行为，且前一日学习日另有 5 次复习与 600000 毫秒活跃记录
- **THEN** 今日学习时长为 10.0 分钟、分钟完成百分比为 50%，分钟进度不受前一日活跃记录影响；今日复习次数为 4、开口/跟读次数为 2（均不含前一日记录），若今日词态进度为 50% 则综合完成百分比为 50% 且未判达标，两项均达 100% 时判达标

### Requirement: Consistent FSRS scheduling across recall entry points
独立复习与引导热身对同一初始卡片记忆状态、相同评分与相同画像期望保持率，SHALL 计算出一致的 FSRS 调度结果并持久化相同的记忆状态字段（下次到期时间、稳定性、难度、复习次数、遗忘次数与最后复习时间）；调度 MUST 使用当前画像的期望保持率而非写死常量，成功持久化后均触发复习卡片与今日统计刷新。

#### Scenario: Same rating sequence produces identical FSRS outcomes
- **WHEN** 两张初始记忆状态相同的卡片分别在独立复习与引导热身入口按同一组时间戳依次评 `Good`、`Again`、`Hard`、`Easy`，且画像期望保持率均为 `0.90`
- **THEN** 每一步计算出的稳定性、难度、复习次数、遗忘次数、下次到期时间与最后复习时间完全一致
- **AND** 每次有效评分在数据库中恰好写入一条复习记录

#### Scenario: Profile desired retention drives scheduling in both entry points
- **WHEN** 用户把画像期望保持率改为 `0.80` 后，对已复习过的卡片分别在独立复习和引导热身中评 `Good`
- **THEN** 两处均按 `0.80` 期望保持率计算下次间隔与记忆状态，而不是固定 `0.90`
- **AND** 已复习卡评 `Again` 时两处遗忘次数均按相同规则增加

### Requirement: Duplicate rating prevention and policy-driven Again requeue
同一卡片存在尚未完成的评分持久化请求时，系统 MUST 忽略对该卡的重复评分触发（包括连点评分按钮或连按数字与回车快捷键），确保至多写入一条复习日志且队列至多推进或回排一次；`Again` 评分统一将携带新记忆状态的卡片放回当前会话队列尾部且不增加已完成计数，非 `Again` 评分将卡片移出当前队列并增加已完成计数；`Again` 是否自动捕获错题 MUST 由入口策略决定并在迁移期保持既有行为。

#### Scenario: Rapid repeated rating on one card persists only once
- **WHEN** 学习者对当前卡点击一次 `Good` 后，在评分尚未完成出队或后台落库未完成前连续再次点击 `Good`、按 `1`–`4` 数字键或回车
- **THEN** 后续重复触发被忽略，后台只收到一次该卡的评分写入请求
- **AND** 数据库只新增一条该卡复习记录，已完成计数不重复增加

#### Scenario: Again requeues updated card to tail without bumping done count
- **WHEN** 会话队列中依次有卡片 A 和卡片 B，学习者对队首卡片 A 评 `Again`
- **THEN** 卡片 A 携带更新后的到期时间与记忆状态被放回队列尾部，卡片 B 成为队首
- **AND** 会话队列长度不变且已完成计数保持不变

#### Scenario: Again mistake capture follows explicit entry policy
- **WHEN** 先在独立复习（或错题专项复习队列）中对一张单词卡评 `Again`，再在引导热身中按当前热身策略对一张单词卡评 `Again`
- **THEN** 独立复习按卡片类型归因触发一次错题捕获，而引导热身按迁移期策略不自动新增错题捕获

### Requirement: Recall persistence failure handling and optimistic rollback
评分持久化失败（数据库写入错误、事务失败或后台写任务异常）时系统 MUST 发出明确归属复习域且标记可重试的错误通知，不得静默丢弃：确认后出队模式下 MUST 保持原队列、已完成计数与当前作答状态并解除防重占用；乐观出队模式下若对应会话实例仍在且未开启新会话，MUST 回滚恢复原队列位置、已完成计数与评分前作答快照，并解除该卡防重占用以便重试。

#### Scenario: Confirm-then-advance failure keeps queue intact and allows retry
- **WHEN** 采用确认后出队的独立复习对当前卡评分，后台写库返回错误
- **THEN** 当前卡仍留在原队列位置、已完成计数不变、原有作答展示状态保留，并出现可重试的错误提示
- **AND** 该卡的防重占用被释放，故障恢复后再次评分可正常写入并出队

#### Scenario: Optimistic failure restores pre-rating queue position and answer snapshot
- **WHEN** 采用乐观出队的引导热身对队首卡评分后界面已推进到下一题，随后该笔持久化失败返回且当前仍是同一引导会话实例
- **THEN** 失败卡片被插回评分前的队列位置（队首），已完成计数恢复为评分前值
- **AND** 恢复到该卡评分前的作答与输入展示状态，并给出可重试的错误提示

#### Scenario: Late failure from an exited session cannot overwrite a new session
- **WHEN** 旧复习会话发出的乐观评分在用户退出并重新开始新复习会话后才返回持久化失败
- **THEN** 系统丢弃旧会话的回滚快照写入，不向新会话队列插入旧卡也不覆盖新会话当前作答状态
- **AND** 旧请求的防重记录被清理，仅保留非致命错误日志或提示
