# Spec Delta

## ADDED Requirements

### Requirement: Shared recall interaction rules across warm-up and standalone review
引导热身与独立复习的选项核对、拼写核对、提示、看答案、重试与语音自查/转写核对 SHALL 遵循同一套判定规则：选项核对在已出结果后忽略后续重复选择；空文本拼写不判题并提示先输入答案；非空拼写忽略首尾空白、大小写与常见标点差异判定并展示答案；提示等级上限为 `2`；看答案标记放弃并展示答案；重试保留提示等级与已录语音路径、清空输入文本/已选选项/作答结果并回到未核对状态；语音转写结果只在仍指向当前卡片且请求未过期时写入。听写差异面板的展示开关可由入口策略控制，但核对结论 MUST 一致。

#### Scenario: Option re-click is ignored once an attempt exists in both modes
- **WHEN** 同一选项题在引导热身与独立复习中已选择某选项并产生作答结果后，用户再次点击另一个选项
- **THEN** 两个入口都保持第一次的已选选项与作答结果不变，已展示的答案不被改写成另一选项的判定

#### Scenario: Typing, hint cap, reveal and retry follow identical rules
- **WHEN** 同一拼写题在两个入口分别执行连续 4 次请求提示、空字符串提交、非空等价拼写核对、看答案后重试
- **THEN** 提示等级停在 `2`，空输入仅给出输入警告且仍处未核对状态，非空核对结论一致并展示答案，看答案标记放弃，重试后保留提示等级但清空输入与作答结果回到未核对状态

#### Scenario: Stale voice transcript or ASR failure does not overwrite current card
- **WHEN** 语音卡片录音已发出转写后用户切到另一张卡或重试了当前题，随后旧转写文本或旧转写错误返回
- **THEN** 若卡片或请求序号已不再对应当前会话状态，旧结果与旧错误均不写入当前作答状态也不覆盖正在进行的语音加载状态

### Requirement: Warm-up caps and course progress side effects follow entry policy
引导热身的复习队列 SHALL 由每日引导计划从到期卡与新卡去重后按固定上限（默认 `8` 张）生成，无热身卡时跳过热身步骤；独立复习（每日计划复习或错题专项复习）队列 MUST 不受热身 `8` 张上限约束。引导热身最后一张非 `Again` 卡完成导致队列为空时，SHALL 自动推进引导流程到下一学习步骤并持久化当前单元的进行中进度与步骤位置；独立复习评分推进队列时 MUST NOT 写入课程单元进度。

#### Scenario: Warm-up respects eight-card cap while standalone keeps daily plan limits
- **WHEN** 当前每日计划包含 `12` 张去重后到期卡与 `10` 张新卡时，学习者分别启动引导今日学习与独立复习队列
- **THEN** 引导热身队列长度不超过 `8` 张，而独立复习队列按每日计划既有上限装入（不受 `8` 张限制）
- **AND** 启动引导热身不会覆盖或清空独立复习队列与独立复习完成计数

#### Scenario: Last non-Again warm-up rating advances step and persists unit progress
- **WHEN** 引导热身队列仅剩最后 `1` 张卡片且学习者评 `Good`（或 `Hard`/`Easy`）并等待持久化确认
- **THEN** 该复习记录写入数据库，引导会话自动离开热身进入下一学习步骤，并持久化该单元的进行中进度与当前步骤位置

#### Scenario: Standalone review completion never writes curriculum unit progress
- **WHEN** 学习者在独立复习中把队列卡片全部非 `Again` 评分至队列为空
- **THEN** 当前卡清空、已完成计数等于完成张数、今日复习统计刷新，且所有课程单元的完成阶段与步骤位置均不被改写

### Requirement: Domain-owned recall state and migration compatibility invariants
各回忆场景的录音与转写状态 MUST 归属各自会话，不得跨场景共用“正在录音”或转写状态标志；按领域归拢状态的迁移期间，任一领域后台快照刷新 MUST NOT 覆盖其他领域正在进行的回忆作答、未提交输入草稿或活跃会话字段，已删除卡片 MUST 从所有回忆队列与当前卡引用中剔除且不被旧快照复活；既有快捷键映射、页面入口、数据库 schema 版本与 JSON/ZIP 备份格式 SHALL 保持兼容。

#### Scenario: Warm-up recording state never leaks into guided speaking recording
- **WHEN** 学习者在引导热身语音模式中开始录音、停止并转写或退出热身步骤后进入同一引导会话的口语练习步骤
- **THEN** 口语练习步骤的录音标志与计时不因热身曾经的录音而显示为正在录音或残留计时时长，反之亦然

#### Scenario: Mistake snapshot refresh and stale snapshots do not clobber active review state
- **WHEN** 独立复习进行中用户作答到一半，后台到达一次错题列表刷新或早于当前队列状态的旧复习快照
- **THEN** 当前复习卡、队列进度与未提交输入草稿不被错题刷新覆盖，已删除卡片不被旧快照重新放回队列

#### Scenario: Keyboard shortcuts and persistence formats stay compatible in each migration stage
- **WHEN** 在迁移的任一阶段于独立复习和引导热身页面分别按空格、`1`–`4` 数字键、回车、`h` 与 `r`，并执行备份导出与恢复
- **THEN** 空格朗读、未核对时选项/提示/回车揭示、已核对时数字或回车按推荐/指定评分、`r` 重试行为与既有契约一致且互不串页，备份导出与恢复格式保持兼容
