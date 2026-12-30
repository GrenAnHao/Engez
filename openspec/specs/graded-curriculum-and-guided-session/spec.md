# graded-curriculum-and-guided-session Specification

## Purpose
Delivers built-in A1–C1 thematic micro-lesson units, additive SQLite v2 persistence preserving v1 learning records, and a single-flow 15-minute guided daily session combining review, listening, reading, vocabulary, and speaking.

## Requirements

### Requirement: Bundled A1-C1 thematic curriculum pack
系统 SHALL 内置至少 `26` 个结构化离线微课单元并保证 A1–C1 五个级别与 `daily`/`travel`/`career`/`exam`/`immersion` 五个目标轨道交叉组合（5×5 共 `25` 种组合）**每种组合至少有 1 个内置单元**，外加至少 30 个角色扮演剧本；内置单元在启动时幂等种子入库。扩充新增单元 MUST 使用新的唯一 `slug`（作为 `curriculum_units.id`），对已有内置单元的原地更新只更新内容与标题而绝不删除重建行，确保老用户 `unit_progress` 完整保留。

#### Scenario: Clean startup populates full learning roadmap
- **WHEN** the application starts on a brand-new local database
- **THEN** all bundled wordbooks, curriculum units, and roleplay scenarios are populated automatically and repeated restarts do not duplicate rows or reset completion status

#### Scenario:  Unit contains multimodal learning assets
- **WHEN** a learner opens any bundled curriculum unit
- **THEN** the unit supplies bilingual dialogue or passage lines, key vocabulary/expressions, stage-adapted exercises, and guided speaking prompts usable fully offline

#### Scenario: All 25 CEFR-by-goal combinations have bundled offline units
- **WHEN** 遍历 5 个 CEFR 级别（A1–C1）与 5 个学习目标（daily、travel、career、exam、immersion）的全部 25 种组合查询内置 `units.json` 与种子入库后的 `curriculum_units`
- **THEN** 每一种组合都至少存在 1 个 `origin = 'builtin'` 的内置微课单元，且每个内置单元包含 7 句双语行、6 个重点词组、4 道练习与 2 个开口提示

### Requirement: Additive SQLite v2 schema and full export
The system SHALL migrate v1 databases additively to schema version `2`, retaining all seven v1 tables and existing records while adding tables for learner profile, lexicon, word states, wordbooks, curriculum units, unit progress, and multi-turn dialogue history.

#### Scenario: Upgrading an existing v1 database preserves all records
- **WHEN** a user opens an existing v1 database containing materials, items, cards, reviews, and mistakes
- **THEN** the migration preserves every v1 row and foreign key constraint, creates the v2 tables idempotently, and records schema version `2`

#### Scenario: Full JSON export includes v1 and v2 tables
- **WHEN** the learner exports data from Settings
- **THEN** the generated JSON archive contains schema version `2` alongside all v1 and v2 table records without including AI API keys

### Requirement: Guided 15-minute daily learning session
The system SHALL provide a distraction-free guided session flow that sequences FSRS warm-up reviews, the learner's active curriculum unit (listen/read, key phrases, stage-adapted drills, guided speaking), and a completion summary that unlocks the next unit.

#### Scenario: Starting the daily loop from the home screen
- **WHEN** a learner clicks "继续今日学习" on the home screen
- **THEN** the system enters the distraction-free guided session with step progress, completes each step in sequence, persists unit progress and review ratings, and shows a completion summary unlocking the next recommended unit

#### Scenario: Session adapts duration and drill steps to learner level
- **WHEN** a learner completes the guided session with `0` due FSRS cards on Day 1
- **THEN** the session skips the empty review warm-up gracefully and proceeds straight into the active unit's listening/reading, key words, stage drills, and speaking step

### Requirement: Goal-first curriculum recommendation within one CEFR level tolerance
`select_next_recommended_unit` SHALL 在所有未 `Completed` 的候选单元中，先在**距离画像 CEFR 不超过 1 级的容差带内**选择（容差带内排序依次为：学习目标 `goal_tag` 是否匹配 `profile.goals` → 是否进行中（`InProgress` 优先于 `NotStarted`）→ 级别距离 `level_dist` 升序 → `ord` 升序），只有当不存在任何容差带内未完成单元时才考虑距离超过 1 级的单元。已 `Completed` 单元 MUST 被跳过（除非全部单元都已完成时走既有回退逻辑）。

#### Scenario: Goal-matching unit one level away beats non-goal unit at exact level
- **WHEN** 学习者画像 CEFR 为 `B1`、目标仅为 `career`，候选未完成单元包含一个 `B1`（同级）但 `goal_tag = "daily"` 的单元，以及一个 `A2` 或 `B2`（相差 1 级）但 `goal_tag = "career"` 的单元
- **THEN** 推荐函数选择那个相差 1 级但目标为 `career` 的单元，而不是同级非目标单元

#### Scenario: Beyond one level away goal match does not jump three levels prematurely and in-progress breaks ties
- **WHEN** 画像 CEFR 为 `B1`、目标为 `career`，存在距离 2 级（如 `C1` 或 `A1` 相对某远级）的目标单元、距离 1 级或同级的非目标单元，同时存在两个同容差内且都匹配目标的单元（一个进行中、一个未开始）
- **THEN** 距离 2 级的目标单元不会优先于距离 1 级以内的非目标单元被推荐；而在两个同为容差内且目标匹配的单元之间优先推荐进行中的那个单元，且不返回已完成单元

### Requirement: All-completed fallback scope and progress non-interference
只要候选单元集合中存在任意未开始或进行中的非已完成单元，课程推荐 SHALL 只在非已完成候选中沿用既有排序规则选择，MUST NOT 从已完成单元中挑选回退轮换结果。仅当输入候选非空且所有单元课时进度状态均为已完成时，才进入全部完成后的轮换回退：优先在距离画像 CEFR 级别差不超过 1 级的容差池内轮换，容差池为空时才退到全部已完成单元；非空全完成输入 MUST 返回某个池内单元而不返回空（空候选输入仍返回无推荐）。推荐计算 MUST 为纯只读操作，不修改课时进度的状态、分数或时间字段，不写数据库，也不改变数据库结构版本或表结构。

#### Scenario: Any non-completed unit keeps original recommendation rules and never enters rotation
- **WHEN** 候选课程中既有大量已完成单元，又至少存在一门未开始或进行中的课程（无论其级别与目标是什么）
- **THEN** 推荐结果与仅对非已完成候选应用既有级别容差、目标匹配、进行中优先与课程顺序排序所得的结果完全一致，绝不返回已完成单元的轮换重练结果

#### Scenario: Tolerance pool preferred and safe fallback when pool lacks tolerance units
- **WHEN** 全部候选单元均为已完成状态且非空，其中既存在与画像 CEFR 级别差不超过 1 级的单元也存在级别差 2 级以上的单元
- **THEN** 推荐结果只来自级别差不超过 1 级的容差池；若另行构造一个全部已完成但容差池为空的非空子集，推荐仍从该集合的已完成单元中确定性返回一个单元而不返回空

#### Scenario: Recommendation never mutates progress rows or database schema
- **WHEN** 对一组全部已完成且带各自完成/学习时间的课时进度数据反复调用推荐，并将推荐前后的课时进度记录与内存映射逐字段比对
- **THEN** 所有课时进度行的阶段、最高得分、步骤位置、首次完成时间与最近更新时间完全不变，数据库结构版本与表集合不变，重复调用不产生任何写库操作

### Requirement: Post-completion rotation priority orders window, proficiency, and recency
进入全部完成轮换并确定候选池后，对每个候选单元的最近学习参照时间取首次完成时间与最近学习时间中的较大值（缺失、0 或负值按 0 处理），按升序元组选择最小值：① 窗口标记（不在最近 N 课窗口为 0，在为 1）；② 未熟练标记（历史最高练习得分为空或低于 80 分为 0，80 分及以上为 1）；③ 最近学习参照时间（越小越旧越优先）；④ 学习目标匹配标记（匹配优先）；⑤ 与画像 CEFR 级别距离升序；⑥ 课程顺序号升序；⑦ 课程唯一标识升序。同分 MUST 由顺序号与唯一标识确定性打破，不使用随机数或当前系统时间。

#### Scenario: Window priority beats unmastered and proficiency beats score
- **WHEN** 候选池中同时存在四类课程：A 为窗口内未熟练（60 分）、B 为窗口外已熟练（90 分）、C 为窗口外未熟练但参照时间最新、D 为窗口外未熟练且参照时间最旧（窗口大小至少为 1 且 A 确属最近窗口成员）
- **THEN** 同时存在 A、B、C、D 时系统选择 D；若候选池仅包含 A 与 B 两门，则系统选择 B（不在最近窗口内优先于未熟练优先）

#### Scenario: Recency reference follows latest study activity and handles missing timestamps
- **WHEN** 两门均未在窗口内且都未熟练的课中，课甲首次完成时间很早但最近刚被重学过（最近学习时间最新），课乙首次完成时间比甲晚但最近一次学习也很久以前；另有两课时间戳均缺失或为 0
- **THEN** 甲与乙之间优先选择很久未学的乙（因为取两者时间较大值反映最近一次学习，而非永不变的首次完成时间）；时间戳缺失或为 0 的课程参照时间记为 0 并按后续目标/距离/顺序号稳定排序

#### Scenario: Input slice permutations never change selected unit
- **WHEN** 对同一组全部已完成课程与进度数据，分别把候选课程切片逆序打乱、把进度切片按不同顺序重排后多次计算推荐
- **THEN** 每次返回的推荐课程唯一标识完全相同，不受哈希集合迭代顺序或输入切片排列顺序影响

### Requirement: Recent-unit exclusion window default and graceful relaxation
全部完成轮换的最近课窗口默认大小 N 为 3。窗口成员按候选池内的最近学习参照时间从新到旧排序取前 N 个不同课程（参照时间相同按课程顺序号升序、再按课程唯一标识升序排列），N 为 0 时窗口为空。窗口只通过首键优先级降低最近学过课程的优先级，MUST NOT 作为硬过滤把候选池清成空集：当候选池大小小于或等于 N 时，池内所有课程共享相同的窗口标记，仍按后续键从整个池内确定性选出一门课。用户真实重学某已完成课程并更新最近学习时间后，下次推荐 SHALL 自然轮向其他久未学习的候选课。

#### Scenario: Default window of three prevents short cycles in typical pools
- **WHEN** 一个含 6 门课程的容差池全部已完成，初始各课最近学习参照时间分别为 100、200、300、400、500、600，最近窗口大小为默认的 3，模拟每次选中某课后把该课最近学习参照时间推进到新的最大值
- **THEN** 第一次推荐参照时间为 100 的最久未学课；连续模拟选择推进时，每一步选中的课程都不属于「选择发生前最近学习过的 3 门课」窗口，不会出现刚学完 1 门立刻重复或 2 门来回交替

#### Scenario: Pool smaller than or equal to window relaxes without empty result
- **WHEN** 全部完成的容差池只有 2 门课程，分别使用默认窗口 N=3、更大窗口 N=10 或窗口 N=0 调用推荐
- **THEN** N=3 与 N=10 下窗口覆盖全池、选择退化为按未熟练与时间等后续键择优并始终返回这两门中的一门，推进最近学习时间后能在两门间轮换；N=0 下不排除任何课程且结果确定

#### Scenario: All 26 built-in units completed rotate review units in home and guided surfaces
- **WHEN** 学习者本地内置 26 个微课单元全部处于已完成状态（各课学习/完成时间存在差异），打开「学习」首页并查看引导课结算时的下一课推荐
- **THEN** 首页与结算处都返回非空推荐且两处共享同一个确定性推荐结果，该结果由轮换规则选出（不再是永远固定返回画像同级顺序最前的第一门课），在用户真实重学使所选课最近学习时间推进后，下一次推荐会切换到其他候选重练课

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
