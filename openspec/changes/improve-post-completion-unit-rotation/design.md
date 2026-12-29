# Design

## Context

当前代码事实（已逐行核对真实仓库源码，部分与早期设想不同，按实测为准）：

- `crates/core/src/session.rs:215-244` 现有唯一公开推荐函数为：
  `pub fn select_next_recommended_unit<'a>(units: &'a [CurriculumUnit], progress: &[UnitProgress], profile: &LearnerProfile) -> Option<&'a CurriculumUnit>`。**当前代码中不存在 `select_next_recommended_unit_by`**（全仓 `rg` 无匹配）。函数体在 `units.is_empty()` 时提前返回 `None`；`stage_of` 闭包用 `progress.iter().find(|p| p.unit_id == id).map(|p| p.stage).unwrap_or(UnitStage::NotStarted)` 查阶段；未完成候选为 `.filter(|u| stage_of(&u.id) != UnitStage::Completed).min_by_key(|u| (far_band, goal_rank, in_progress_rank, level_dist, u.ord))`，其中 `level_dist = (u.cefr.index() as i32 - profile.cefr_level.index() as i32).abs()`（`CefrLevel::index()` 在 `profile.rs:41` 返回 `usize`，A1=0..C1=4），`far_band = i32::from(level_dist > 1)`，`goal_rank = i32::from(!goal_match(&u.goal_tag))`（`profile.goals.iter().any(|g| g.as_str() == tag)`），`in_progress_rank = i32::from(stage_of(&u.id) != UnitStage::InProgress)`。
- 回退链为 `.or_else(|| units.iter().find(|u| u.cefr == profile.cefr_level)).or_else(|| units.first())`（`session.rs:242-243`）。由于非完成过滤只排除 `Completed`，**只有当非空 `units` 中所有单元都是 `Completed` 时才进入该回退**，并固定返回 `units` 切片中第一门 `u.cefr == profile.cefr_level` 的单元。在 `AppState` 中 `curriculum_units` 来自 `list_curriculum_units`（按 CEFR、`ord` 排序，`v2.rs:710` 附近），因此首页与引导结算永远推荐画像同级 `ord` 最小（首门）的那一课。
- `crates/app/src/state_v2.rs:627-630` 的 `recommended_unit` 实测代码为：
  `let progress_list: Vec<UnitProgress> = self.unit_progress.values().cloned().collect(); select_next_recommended_unit(&self.curriculum_units, &progress_list, &self.profile)`。
  它**已经把完整的 `UnitProgress`（含 `stage`、`best_score`、`completed_at`、`updated_at` 全部字段）收集为 `Vec` 传入**，并不存在「用 `HashMap` 只查 `stage` 的闭包」。因此扩展闭包参数或改 `state_v2.rs` 调用签名均无必要。`state.unit_progress` 是 `HashMap<String, UnitProgress>`，每次 `.values()` 迭代顺序随机，但核心按 `unit_id` 匹配且不依赖 `progress` 切片顺序即可保证结果与 `HashMap` 随机种子无关。
- `UnitProgress` 真实定义（`crates/core/src/curriculum.rs:202-209`）：`unit_id: String`、`stage: UnitStage`（`NotStarted` 默认 / `InProgress` / `Completed`）、`best_score: Option<i32>`、`last_step_idx: i32`、`completed_at: Option<i64>`、`updated_at: i64`。`CurriculumUnit` 的 `id: String`、`ord: i32`、`cefr: CefrLevel`、`goal_tag: String`（`curriculum.rs:175-187`），数据库 `curriculum_units.id` 为 `TEXT PRIMARY KEY`。
- **关键持久化语义（决定重练后能否继续轮转）**：
  - `crates/storage/src/v2.rs:790-813` 的 `upsert_unit_progress`：`stage` 一旦为 `'completed'` 就恒保持 `'completed'`；`best_score` 取非空较大值（`MAX` 语义，低分重考不降低历史最高）；`completed_at = COALESCE(unit_progress.completed_at, excluded.completed_at)`（**首次完成时间一旦写入永不再变**）；`updated_at = MAX(unit_progress.updated_at, excluded.updated_at)`（**每次学习进度保存都会推进到最新时间**）。
  - `AppState::merge_unit_progress`（`state_v2.rs:2118-2144`）与 `persist_unit_progress`（`state_v2.rs:2146-2160`）遵循同样规则，且每次保存 `updated_at = now_utc_ms()`。`start_guided_session` 在打开课程时调用 `persist_unit_progress(unit.id, UnitStage::InProgress, None, 0, None)`（`state_v2.rs:1256`）——对已完成课重学打开时 `updated_at` 立即推进而 `stage` 仍为 `Completed`；完成 Summary 且 `score >= 60` 时再次以 `Completed` 保存并传 `Some(now_ms)`（`state_v2.rs:1286-1294`）。
  - 结论：如果回退轮换只按 `completed_at` 排最旧优先，用户重学一门课也不会改变它的 `completed_at`，必须把 `updated_at` 纳入最近学习参照时间才能反映「距上次完成/学习最久」。同时 `best_score` 取历史最高意味着重练拿到 `>= 80` 后该课历史最高分会升到 `>= 80`，自然脱离未熟练组——这正好契合重练提分闭环，且无需改动任何进度合并规则。
- UI 消费点（均读取同一个 `s.recommended_unit()`）：`views/learn.rs:16,145-152` 首页 `今日推荐：{title}`（仅当 `recommended_unit()` 为 `None` 才显示 `"全部推荐单元已完成"`，而旧 `.or_else` 在非空 26 课下从不返回 `None`，这句兜底文案实际上不可达）；`views/guided_session.rs:1028,1049` 结算页 `开启下一课：{title}`（仅当 `next.id != gs.unit.id` 时显示按钮）；以及 `state_quick_dict.rs:145`、`shortcuts.rs:267`、`state_shadowing.rs:144`、`graded_reader.rs:16`、`graded_listening.rs:25`、`word_lookup.rs:291`、`state.rs:1071` 等默认单元入口，全部零签名耦合地消费该函数。
- 主 spec `openspec/specs/graded-curriculum-and-guided-session/spec.md:45-54` 的 `Goal-first curriculum recommendation within one CEFR level tolerance` 写的是「已 `Completed` 单元 MUST 被跳过（除非全部单元都已完成时走既有回退逻辑）」，并未出现「全部完成后返回同级首单元」字样；按任务要求走 ADDED 新条款定义回退分支的具体行为。既有笔记 `.agents/notes/implemented/feature/2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md:38` 记录了当前回退返回同级首个单元的事实与「同 `ord` 多单元轮转单调时加入最近学习去重窗口」的重访信号。既有测试（`session.rs` 的 `recommended_unit_prefers_level_and_skips_completed`、`goal_match_beats_level_dist_within_one_level_tolerance_both_directions`、`far_band_prevents_jumping_two_levels_and_in_progress_breaks_goal_ties`，以及 app 的 `v2_guided_session` / `v10_lexicon_and_curriculum`）都只覆盖「存在未完成候选」分支，回退改动不会破坏它们的预期。

## Goals / Non-Goals

**Goals:**
- 保留未完成候选的 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)` 排序与目标/CEFR 容差带优先级 100% 不变，存在任何 `InProgress` 或 `NotStarted` 课程时绝不进入全部完成轮换。
- 当全部候选均 `Completed` 时，在画像 CEFR ±1 级容差池内（池空兜底全池）按「不在最近 N=3 课窗口 → 未熟练优先 → 距上次完成/学习最久 → 目标/级别距离 → `ord`/`id`」确定性轮换，纯函数可复现且与输入切片顺序无关。
- 重学一门已完成课后能凭既有 `updated_at` 推进自然让位给后续候选，重练最高分达到 80 分后自动退出未熟练优先组；只读推荐本身绝不写进度、不写库、不升 schema。
- 保持 `select_next_recommended_unit` 公开签名不变，所有 `AppState` 与视图调用方零改动获得新行为。

**Non-Goals:**
- 不立即实现「AI 无限生成新微课 → 学完再生成」的无限课程闭环（列为后续独立提案的方向）；不在本提案中自动生成新课程或扩充 `units.json`。
- 不修改 `UnitProgress` 字段、`upsert_unit_progress` SQL 或 `merge_unit_progress` 合并规则（不改 `best_score` 取 MAX、`completed_at` 首次保留、`stage` 保持 Completed 等既有持久化契约），不升级 SQLite schema，不新增表或列。
- 不重排未完成候选优先级（例如不强行把 `in_progress_rank` 提到 `goal_rank` 前面），不引入按用户手点「换一换」的会话内状态机或随机种子状态表。
- 不改变 `best_score` 分数字段的产品含义（只在轮换选择时以 80 分为未熟练/已熟练分界读取它）。

## Decisions

### D1：保持 `select_next_recommended_unit` 原签名不变，内部纯委托到带窗口参数的函数

- 公开 API：
  - 保留 `pub fn select_next_recommended_unit<'a>(units: &'a [CurriculumUnit], progress: &[UnitProgress], profile: &LearnerProfile) -> Option<&'a CurriculumUnit>`，直接委托 `select_next_recommended_unit_with_recent_window(units, progress, profile, POST_COMPLETION_RECENT_WINDOW)`。
  - 新增常量（从 `lib.rs` 导出）：`pub const POST_COMPLETION_RECENT_WINDOW: usize = 3;`、`pub const UNIT_MASTERY_SCORE: i32 = 80;`。
  - 新增 `pub fn select_next_recommended_unit_with_recent_window<'a>(units: &'a [CurriculumUnit], progress: &[UnitProgress], profile: &LearnerProfile, recent_window: usize) -> Option<&'a CurriculumUnit>`，供核心测试显式传 `N = 0/1/3/10` 等边界值，生产默认走 `POST_COMPLETION_RECENT_WINDOW = 3`。
  - 函数内部开始处构建一次 `let progress_by_id: HashMap<&str, &UnitProgress> = progress.iter().map(|p| (p.unit_id.as_str(), p)).collect();`（若极端情况下同一 `unit_id` 重复出现在测试输入切片中，按排序后或最后一条统一取——正常 `AppState` 的 `HashMap` 与 DB 主键保证 `unit_id` 唯一；为保证即便重复键也与切片顺序无关，可在 collect 前对重复键按 `(updated_at, ...)` 归一，或简单文档声明输入按 `unit_id` 唯一——生产数据源唯一，测试按唯一构造即可）。`stage_of` 改为 `progress_by_id.get(id).map(|p| p.stage).unwrap_or(UnitStage::NotStarted)`，消除原 O(U×P) 线性扫描。所有闭包捕获 `&progress_by_id`、`profile`，不修改 `units`/`progress` 内容。
- **对手方案 A「修改 `select_next_recommended_unit` 签名，新增 `best_score`/`updated_at` 的 `HashMap` 查询闭包参数，并在 `state_v2.rs` 扩展输入结构」**：
  - 最强理由：若调用方原本只传 `stage` 映射，扩展闭包输入能显式把进度查询依赖注入纯函数，理论上更通用。
  - 否定理由：实测 `select_next_recommended_unit` 本来就接收完整 `progress: &[UnitProgress]` 切片，所需字段一个不缺；`state_v2.rs` 也已在传完整 `UnitProgress`。改签名只会无谓破坏 `session.rs` 既有单测和潜在外部库调用，还要额外维护两套签名委托，纯属增加噪音。
- **对手方案 B「把轮换窗口 N 和熟练线做成 `LearnerProfile` 持久化设置项」**：
  - 最强理由：高级用户可在设置里调窗口大小或分数阈值。
  - 否定理由：需要扩展画像列或配置文件与迁移/备份契约，超出「全部完成后推荐轮换」最小闭环；默认 N=3 与 80 分熟练线已能覆盖绝大多数学习者的重练需求，未来确有个性化需求再单独提案开放设置。

### D2：轮换触发边界与候选池（容差池优先、全完成池兜底、绝不空返回）

- 触发条件：非完成候选 `.filter(|u| progress_by_id.get(u.id.as_str()).map(|p| p.stage).unwrap_or(UnitStage::NotStarted) != UnitStage::Completed).min_by_key(...)` 的键与 `.filter` 条件**逐字符保持不变**；只有当该 `min_by_key` 结果为 `None` 时才调用内部 `select_completed_rotation(pool_source)`（此时由集合关系保证：非空 `units` 中不存在非 `Completed` 单元，即全部 `stage_of == Completed`）。若 `units.is_empty()` 函数最开头已返回 `None`。
- 候选池：
  - `tolerance_pool` = `units` 中满足 `level_dist <= 1`（等价 `far_band == 0`，即画像 CEFR ±1 级内）的全部已完成单元。
  - 若 `tolerance_pool` 非空，轮换池为 `tolerance_pool`；若为空（例如外部测试只传了全部远离当前级别的已完成子集），轮换池退为全部 `units`（因已证明全是 `Completed`）。不在池内硬过滤 `goal_tag`：容差带内跨目标的老课也属于用户级别适合的重练范围，避免只死磕单一目标那两三门课；目标匹配放在后续平局键中体现偏好。
- 轮换池非空且最终 `.min_by_key(...)` 必为 `Some`（排序键全部为全序值，无浮点 `NaN`），故非空全完成输入永不返回 `None`。由于 `u.id` 在合法输入中唯一且作为键的最后分量，最终结果不受 `units` 切片先后顺序影响。
- **对手方案「全部完成时只在完全同 CEFR 同级的单元里轮换，同级没有才跨级」**：
  - 最强理由：与原回退 `u.cefr == profile.cefr_level` 最贴近，重练永远留在当前水平。
  - 否定理由：相邻一级（±1 级）本就在产品既定学习容差带内，若某用户当前级别内置对口课只有 3–5 门（例如某特定目标组合），只在严格同级几门课里转会很快枯竭；用与未完成分支一致的 ±1 级容差池做轮换范围更符合既有产品学习路径定义。

### D3：最近学习参照时间、熟练度阈值与确定性排序元组

- **最近学习参照时间** `last_activity_ms(p: &UnitProgress) -> i64`：
  `p.completed_at.unwrap_or(0).max(p.updated_at).max(0)`（即 `completed_at` 缺失按 0、`completed_at` 与 `updated_at` 取较大、负值夹为 0）。
  - 选 `max` 的理由：正常完成课 `updated_at >= completed_at` 且首次完成时二者相等；重学/打开进度保存后 `updated_at` 变大而 `completed_at` 被 SQL `COALESCE` 固定为首次完成时间，因此 `max` 就是「最近一次完成或学习的时间」。对老数据若 `completed_at` 非空而 `updated_at` 异常为 0，`max` 自动采用 `completed_at` 而不会误用 0。两者都缺失/非正时结果为 `0`，落入同一组由后续 `goal_rank`/`level_dist`/`u.ord`/`u.id` 稳定排序。
- **熟练度优先键** `unmastered_rank`：
  `i32::from(!p.best_score.is_some_and(|score| score >= UNIT_MASTERY_SCORE))`（`best_score` 为 `None` 或 `< 80` 时得 `0` 优先；`>= 80` 时得 `1`）。
  - 为什么 80 分而非 60 分：60 分只是产品现有的「引导课通过结算」最低门槛（`state_v2.rs:1285` 的 `score >= 60` 判定 `passed_mastery`），刚及格就归为已掌握会漏掉大量半生不熟需巩固的课；80 分是通行「扎实掌握」分数线，且现有内置练习满分 100（每课 4 题约 25 分/题），80 分恰好对应「最多错不到 1 题/基本全对」的熟练档，足以把需要重练的薄弱课从仅及格课中筛出。无分数（老数据 `best_score = NULL` 但标记已完成）按未熟练处理优先重练一次以校准水平。
- **完整排序元组**（`pool.iter().min_by_key` 的 key，全部升序）：
  `(recent_rank, unmastered_rank, last_activity_ms, goal_rank, level_dist, u.ord, u.id.as_str())`
  各分量定义：
  1. `recent_rank = i32::from(recent_ids.contains(u.id.as_str()))`（不在最近窗口 `0` 优先于在窗口 `1`）；
  2. `unmastered_rank`（未熟练 `0` 优先于已熟练 `1`）；
  3. `last_activity_ms`（最旧/最小优先，实现「距上次完成/学习最久」）；
  4. `goal_rank = i32::from(!goal_match(&u.goal_tag))`（前三项完全同分时目标匹配优先，与非完成分支目标导向一致）；
  5. `level_dist`（级别距离越小越贴近当前水平，容差兜底全池时优先拉回近级）；
  6. `u.ord`（课程顺序号升序，满足无时间戳兜底稳定顺序号）；
  7. `u.id.as_str()`（唯一标识字典序兜底，保证即使两门课 `ord` 相同——如跨级别同 `ord=1`——结果也与切片顺序无关）。
- **为什么把 `recent_rank` 放在 `unmastered_rank` 之前**：
  - 用户刚做完的 3 门课中可能有一门只得 70 分（未熟练），若 `unmastered_rank` 在 `recent_rank` 前面，在「未熟练课总数 ≤ N」或薄弱课集中在前几天时系统会把用户**刚刚合上不到一分钟的同一节课**又推回首页。先避开最近 N 课，再在未避开的老课里优先未熟练，符合人类复习直觉；极端情况下候选池里所有未熟练课都恰好在最近 3 课内、而窗口外还有已熟练课，则本次先推一门久未练的已熟练课，下一轮时间推进后薄弱课自动浮出水面。
  - 把这一顺序写进 spec 的场景固定下来（窗口外已熟练课 vs 窗口内未熟练课 → 选窗口外已熟练课），消除歧义。

### D4：最近 N 课窗口的定义、默认 N=3 的定量理由与零空集放宽

- 窗口集合构造（纯确定性）：
  - 把候选池元素按 `(std::cmp::Reverse(last_activity_ms(p)), u.ord, u.id.as_str())` 升序排序（`Reverse` 使时间最大者排最前表示「最近学过」；时间相同由 `u.ord` 再 `u.id` 打破平局，不依赖原始 `units` 顺序）。
  - 取排序后前 `min(recent_window, pool.len())` 项的 `u.id` 放入 `HashSet<&str>` 作为 `recent_ids`。
  - `recent_window = 0` 时 `recent_ids` 为空，全部 `recent_rank = 0`，窗口自然失效。
- 放宽机制：不在前置 `.filter` 中硬排除 `recent_ids`，而是把 `recent_rank` 作为排序键首项。这带来两个免费保证：
  - 池大小 `<= N` 时，所有池元素的 `recent_rank` 都是 `1`（窗口包含全池），首键对池内所有元素取值相同，直接由后续未熟练/时间/顺序号键择优，结果非空且确定；
  - 任何情况下都不会因为「最近窗口过滤后为空」而跌入二次 fallback 分支，逻辑只有一个 `.min_by_key` 出口，易推理、易测试。
- 默认 `N = 3` 的定量理由：
  - 内置 26 课在 5 个 CEFR × 5 个目标上交叉分布（A1 约 5–6 课，A2/B1 约 5–6 课，B2/C1 约 4–5 课）。画像级别容差带（±1 级）内已完成的内置课规模通常为：A1 学习者约 10–11 课，A2/B1 学习者约 14–16 课，B2/C1 学习者约 9–11 课。
  - `N = 1` 只能避免「刚学完立刻又是它」，允许 `A → B → A → B` 两门交替死循环；`N = 3` 排除最近 3 课，使最少 4 课的池也能严格循环 `A → B → C → D → A`，消除 2 课对跳。
  - `N = 3` 对最小容差池（约 10 课）只排除 30%，剩余约 7 课足够让未熟练优先与最久未学排序发挥区分度；若 `N = 5` 以上则排除小容差池一半左右，且「未熟练但较久」的课容易大量落进窗口而失去优先重练意义。
  - 默认用户一天学习 20–30 分钟约完成 1–3 节微课，`N = 3` 也恰好对应「大约最近一天的课次」不与今天刚学内容重复。
- **对手方案 A「硬 `.filter(|u| !recent_ids.contains(...))` 后若为空再回退全池」**：
  - 最强理由：读代码直观，「排除窗口」一眼看出是过滤操作。
  - 否定理由：两层分支需要额外证明回退层不再做二次过滤，且当窗口覆盖全池时 fallback 又会失去非空保障或需要再写一次全池兜底；用 `recent_rank` 排序键把「优先排除、极端同窗口自然放宽」统一进单个 `.min_by_key` 无分支收敛，不变量更强。

### D5：只读纯度与「不打断进行中课程 / 不改进度」的保证方式

- `select_next_recommended_unit*` 内部只构建局部 `HashMap`/`Vec`/`HashSet`，不接收 `&mut AppState`、不接触 `Storage`、不读取 `now_utc_ms()`（输入里没有任何「当前时间」需求，因为「最久未学」只比较各课时间戳的相对大小，与时间零点无关）。纯函数可离线单测、跨平台 CI（Linux/macOS/Windows）结果一致。
- 不重设已完成课的 `stage` 为 `InProgress`、不清零 `completed_at`、不改 `best_score`——用户重学时的进度更新完全交给既有 `persist_unit_progress` / `upsert_unit_progress` 逻辑。
- 保证「轮换推进」的闭环链路（用真实既有代码语义验证）：
  1. 初始全完成，各课 `last_activity_ms` 不同 → 推荐最久未学（或非窗口中最久）的课 X。
  2. 用户在首页点「继续今日学习」或引导入口进入 X → `start_guided_session` 立即调 `persist_unit_progress(X, InProgress, ...)`，`updated_at` 更新为当前时间并同步写库；因 `merge_unit_progress` 的 `stage_rank(Completed)=2 > stage_rank(InProgress)=1`，X 的 `stage` 在内存与数据库均保持 `Completed`（见 `state_v2.rs:2120-2127` 与 `v2.rs:795-798`）。因此**不会**因重学打开 X 把 X 变成 `InProgress` 从而触发非完成分支锁定 X（已核对 `stage` 合并 CASE 语句，这是本方案最关键的闭环事实！）。
  3. X 的 `updated_at` 已推进到最新，下一次调用 `recommended_unit()` 时 X 的 `last_activity_ms` 也变成最新（或进入最近窗口），自然轮到下一门久未学习/未熟练课 Y；即便用户还没学完 X 就退出引导课，因为 X 仍是 `Completed` 且 `updated_at` 刚更新，推荐会轮到别的课而不是卡死在 X 上。
- **对手方案「只把未完成分支改成也允许轮回已完成课（全部完成前也混着重练）」**：
  - 最强理由：薄弱课无需等到 26 门全学完才开始重练。
  - 否定理由：违背产品「先完成主线微课、后温故重练」的既定进度契约与主 spec「已 `Completed` 单元 MUST 被跳过（除全部完成外）」，也会挤占用户尚未开始的新课学习，更可能打断 `InProgress` 课程。本提案严格限定只替换全部完成后的回退分支。

### D6：明确否定对手方案（随机抽取与 AI 无限微课立即上线）

- **对手方案 1：全部完成后用随机数抽取一门同级/容差课（或随机洗牌队列）**：
  - 最强理由：代码只需几行 `rng.gen_range(0..pool.len())` 或 `choose`，天然每次不同、绝不单调，连时间戳和排序键都不用写。
  - 否定理由：① 破坏核心纯函数契约与可测试性——`english-core` 领域函数一旦引入随机性，同一个输入在不同时刻返回不同结果，无法写确定性单测，也与现有「同输入可复现」推荐风格冲突；② 纯随机不懂学习优先级——可能连着抽中用户已经 100 分滚瓜烂熟的课、或刚做完的课，完全做不到「优先未熟练 + 避开最近 N 课 + 最久未学」；③ 随机洗牌需要额外把队列持久化（又引回 schema/状态存储）或存会话内存（重启即乱序重洗）。确定性键排序无需任何随机种子就能稳定轮换。
- **对手方案 2：本提案立即上线「AI 生成无限新课闭环」（完成 26 课后自动调用在线 AI 无限生成新主题微课作为后续推荐）**：
  - 最强理由：彻底解决「26 门内置课学完没新内容」的天花板，不仅重练旧课，还能源源不断供给与用户目标精准匹配的新课，长期天花板最高。
  - 否定理由：① 需要联网、API Key 与额外付费/额度消耗，离线或没配 AI Key 的用户依然无路可走；② 现有 `AI 一句话定制课` 是用户显式输入需求触发的按需生成流程，自动无限生成涉及内容质量审核、题目答案正确性校验、重复主题去重、失败重试与成本控制，是一套独立的大型产品闭环（对应公开 Issue 中的 AI 闭环方向，适合后续独立提案）；③ 若把「全学完后的确定性轮换」和「AI 生成新课」绑在同一变更里，离线默认路径会被阻塞。因此把 AI 无限微课闭环明确列入 Non-Goals 与后续提案，本提案先把**所有用户（含纯离线、零 API Key）**都能立即受益的内置课确定性重练轮换做扎实。

## Risks / Trade-offs

- [主 spec 原文「走既有回退逻辑」未逐字点明旧回退是同级首课，采用纯 ADDED 后需确保阅读者把两处条款关联起来] → 在 ADDED 条款标题与描述中明确「全部候选完成时的回退分支」，归档同步主 spec 后两处文字自然共同描述该回退行为；不改动既有 `Goal-first...` 的原标题与既有场景，降低 MODIFIED 冲突风险。
- [`best_score` 取历史最高导致重练一次低分不能立刻把高分课降级为未熟练] → 遵循既有持久化契约不篡改分数规则；文档与笔记中明确熟练度读取的是历史最高练习分（鼓励学习者重练冲高分毕业），若未来产品希望按「最近一次分数」评估需单独立项修改进度模型。
- [池大小刚好 `N + 1`（如 4 课、N=3）时非窗口候选每轮只有 1 门，优先未熟练只在极窄范围内生效] → 用 `recent_rank` 优先保证不重复刚学的 3 课，下一轮重学后窗口滚动，4 课池会严格 `A→B→C→D` 轮转；且该极端情况只出现在自定义极小输入切片，内置 ±1 级容差池规模约 10–16 课，非窗口候选充足。
- [重学一门已完成课中途退出导致它的 `updated_at` 提前刷新，而该课用户其实没学完] → 因 `stage` 保持 `Completed`（有 `completed_at` 首次完成记录），该课依然属于已完成课程不会被锁定；`updated_at` 反映「最近一次学习接触时间」，把它视为刚学习过而暂缓重推符合「最近学过先放一放」的直觉。
- [对 `progress` 切片中存在同一 `unit_id` 多行且 `stage` 不同的非标准输入定义不严格] → 生产数据 `unit_progress` 以 `unit_id` 为主键且 `AppState` 为 `HashMap` 保证唯一；在代码注释中写明要求 `progress` 内 `unit_id` 唯一（与 DB 主键一致），`stage_of` 与原函数一致取匹配行即可保持既有语义。

## Migration Plan

1. **实施步骤（纯代码、无数据迁移）**：
   - 在 `crates/core/src/session.rs` 新增常量与 `select_next_recommended_unit_with_recent_window`，把 `select_next_recommended_unit` 改为薄委托；未完成分支的 `filter` 与 `min_by_key` 元组原样保留（仅将内部查找索引从每次线性 `.find` 改为预建 `HashMap` 以优化速度），替换 `.or_else` 回退为 D2–D4 的确定性轮换函数；`crates/core/src/lib.rs` 导出新常量与带窗口参数的函数。
   - 在 `session.rs` 单元测试中新增全部完成轮换测试用例（保留全部既有核心测试不改断言，验证旧未完成排序未受影响），运行 `cargo test -p english-core`。
   - 在 `crates/storage/tests/` 新增集成测试（如 `storage_unit_rotation_persistence.rs`）验证只读推荐不写库、重学已完成课后 SQL 中 `updated_at` 推进而 `completed_at` 与 `stage='completed'` 不变；在 `crates/app/tests/` 新增测试验证真实 26 课全完成下 `AppState::recommended_unit()` 随重学推进轮换、存在 `InProgress` 时不触发轮换、内存 `unit_progress` 不被推荐调用修改。
   - 原地同步 Agent Note `2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md` 中 `Consequences` 末尾关于当前回退和重访信号的现状说明并互链新笔记（不改动其未完成排序 Decision），新建互链的 `implemented/feature` 笔记记录全部完成轮换决策与随机抽取、AI 无限微课的取舍，更新 README 推荐句说明，跑三线笔记校验脚本。
2. **部署与兼容**：本变更不包含数据库迁移，`SCHEMA_VERSION`、表结构、`unit_progress` 行数据在升级前后完全一致；用户首次启动新版本无需备份文件或迁移等待，已有进度原样参与轮换排序。若某用户当前正好 26 门全完成，升级后首页推荐立即从「固定同级第一课」变为「容差池内非最近窗口的未熟练/最久未学课」。
3. **回滚策略**：回滚代码到旧版本即可恢复旧回退行为；因为本变更不写任何额外状态、不修改进度表结构与行内容、不写入轮换游标到数据库，回滚后数据库无任何残留需清理。若用户在运行新版期间真实重学过某些课，那些课按正常产品行为留下的 `unit_progress` 学习记录属于用户真实学习历史，回滚后原样保留并继续被旧版正常读取，无需也不应回滚这些真实进度。
