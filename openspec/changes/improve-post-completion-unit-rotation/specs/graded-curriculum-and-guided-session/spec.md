# Spec Delta

## ADDED Requirements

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
