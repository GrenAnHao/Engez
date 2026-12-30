# Spec Delta

## ADDED Requirements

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
