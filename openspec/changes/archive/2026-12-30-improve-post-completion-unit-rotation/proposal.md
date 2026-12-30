# Proposal

## Why

内置 26 个 A1–C1 微课单元全部完成后，现有 `select_next_recommended_unit` 的非完成候选过滤器返回空，随后落入固定回退 `units.iter().find(|u| u.cefr == profile.cefr_level).or_else(|| units.first())`，永远把画像同级（或列表第一门）的同一个单元摆在「今日推荐」和引导结算页，「温故知新」变成机械重复第一课。公开审计 Issue [GrenAnHao/Engez#2](https://github.com/GrenAnHao/Engez/issues/2) 已把「课程推荐去重轮换」列为产品体验演进方向，现有推荐笔记也把「同 `ord` 多单元轮转单调」的最近学习去重窗口列为重访信号；用现有 `UnitProgress` 中的分数与时间戳即可在不升级数据库、不改动任何进度记录的前提下做可复现的确定性轮换。

## What Changes

- **未完成候选排序与进行中课程保护完全不变**：只要候选单元集合中还存在任何未 `Completed`（`NotStarted` 或 `InProgress`）单元，就继续严格使用现有未完成分支过滤与 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)` 五元组最小值排序（其中 `far_band` 保持 `level_dist <= 1` 容差带优先、`goal_rank` 目标匹配优先、`in_progress_rank` 在同目标容差内优先续学进行中课程），一个已完成单元也不会在还有未完成课程时被回退轮换选中。`InProgress` 课程绝不被轮换逻辑打断或绕过。
- **全部完成回退改为容差池内确定性轮换（默认拍板，无需中途询问）**：仅当输入候选非空且所有单元进度均为 `Completed` 时进入回退分支：
  - 候选池先取画像 CEFR 容差带内（`level_dist <= 1`）的已完成单元；仅当容差池为空（如外部传入非典型课程子集）才退到全部已完成单元，保证只要非空输入全部完成就必返回一个推荐（空输入仍返回 `None`）。
  - 最近学习参照时间取 `max(completed_at.unwrap_or(0), updated_at)` 并夹取非负：因为实测 SQL 与内存合并对 `completed_at` 采用 `COALESCE` 只保留首次完成时间、对 `updated_at` 采用 `MAX` 记录最近一次学习/完成时间，用 `updated_at` 参与取大才能让刚重学完的课正确沉到队尾；无有效时间戳（0/负值/缺失）统一按 `0` 处理并靠后续稳定键排序。
  - 选择键（全部升序取最小）：`(recent_rank, unmastered_rank, last_activity_ms, goal_rank, level_dist, u.ord, u.id)`——先选**不在最近 N 课窗口**内的单元（`recent_rank = 0` 优于窗口内 `1`），再优先**未熟练重练目标**（`best_score` 为空或 `< 80` 记 `0`，`>= 80` 记 `1`；80 分为熟练线常量），再按「距上次完成/学习最久」（`last_activity_ms` 最旧优先）排序，随后按目标匹配优先、级别距离升序、`u.ord` 升序与唯一 `u.id` 升序确定性打破平局。不使用随机数、不读当前系统时间。
  - **最近窗口默认 N = 3 且绝不硬过滤为空**：窗口成员按池内最近学习参照时间从新到旧（时间相同按 `u.ord` 升序、再按 `u.id` 升序）取前 `min(N, 池大小)` 个不同单元 ID；窗口只作为排序键 `recent_rank` 生效，因此当池大小 `<= N`（窗口覆盖整个池）或 `N = 0` 时自然退化为池内全量按后续键排序，绝不把结果过滤为空。拍板 `N = 3` 的理由：`N = 1` 只避免紧邻重复、挡不住 `A → B → A` 来回震荡，`N = 3` 能排除最近三课使最小 4 课池也能顺畅 `A → B → C → D` 轮转；同时最小级别容差带（如 A1 的 A1+A2 内置约 10 课）仍有约 7 门非窗口课可供未熟练与最久未学规则择优，`N = 5` 以上会吞掉小容差池近半候选。
  - **纯只读与输入排列无关**：因最终平局键包含唯一 `u.id`，对 `units` 切片顺序与 `progress` 切片顺序做任意重排，返回的推荐单元完全不变；调用函数不修改 `unit_progress`、不写 SQLite、不升 `SCHEMA_VERSION`、不改变任何学习进度。用户真实重学某已完成课时，沿用既有 `persist_unit_progress` 行为（`updated_at` 推进、`stage` 保持 `Completed`、`best_score` 取更高分），下一次推荐自然轮转到下一门久未学习或未熟练课；当某课最高分重练达到 `>= 80` 后自动退出「未熟练优先」组。
- **纯函数签名与现有调用方零破坏**：全仓实测当前 `crates/core/src/session.rs` 只有 `select_next_recommended_unit`（并不存在 `select_next_recommended_unit_by`），且 `crates/app/src/state_v2.rs:627` 的 `recommended_unit()` 已经把完整 `UnitProgress` 收集成 `Vec` 传入（并非只查 `stage` 的 `HashMap` 闭包），故**公开签名无需任何变更**：保留 `select_next_recommended_unit(units, progress, profile) -> Option<&CurriculumUnit>` 原签名并委托到带窗口大小参数的新纯函数（默认传 `N = 3` 常量），核心内部可把逐次 `.iter().find()` 换成临时 `HashMap` 索引以降低查找开销；`learn.rs` 首页与 `guided_session.rs` 结算页等全部调用点自动生效、无需改签名。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `graded-curriculum-and-guided-session`: 新增全部内置/候选单元完成后的确定性轮换回退行为契约（轮换触发边界与容差池范围、不打扰进行中课程与不改进度/不升 schema、窗口排除与未熟练优先及最久未学的排序与平局规则、默认 N=3 窗口的放宽与排列不变性）。主 spec 既有 `Goal-first curriculum recommendation within one CEFR level tolerance` 只写「除非全部单元都已完成时走既有回退逻辑」，并未写「返回同级首单元」，故本能力用 ADDED 定义该回退的具体外部行为而不改写原标题。

## Impact

- **`crates/core`**（纯逻辑，零依赖变更、零 `rune` 依赖）：`crates/core/src/session.rs` 保留 `select_next_recommended_unit` 原签名与未完成排序键不变，新增默认窗口常量 `POST_COMPLETION_RECENT_WINDOW = 3`、熟练分数线常量 `UNIT_MASTERY_SCORE = 80` 及带窗口大小参数的可测纯函数 `select_next_recommended_unit_with_recent_window`（从 `crates/core/src/lib.rs` 导出）；把原 `.or_else` 返回同级首单元的两段回退替换为确定性轮换选择，内部构建 `HashMap<&str, &UnitProgress>` 做 O(1) 进度查找；新增核心单元测试覆盖优先级元组、窗口边界、缺失时间戳、`best_score` 阈值（79/80/None）、输入排列不变性与旧排序回归（不修改既有核心测试语义）。
- **`crates/storage`**：无代码改动（不新增表、不改列、`SCHEMA_VERSION` 保持原值不变）；仅新增/扩展针对真实 SQLite 数据的集成测试，验证「只读推荐不改库、重学已完成课后 `updated_at` 更新且 `completed_at` 首次时间保留、`best_score` 按原 `MAX` 规则更新」的数据链路支撑轮换推进。
- **`crates/app`**：`state_v2.rs` 的 `recommended_unit()` 保持调用原函数签名不变（已传完整 `UnitProgress`）；`learn.rs` 首页与 `guided_session.rs` 结算页因继续消费 `recommended_unit()` 自动获得轮换结果；新增应用层测试验证 26 门内置课全部完成后首页推荐与结算下一课随重学推进轮换、进行中课存在时不触发回退、只读调用不改变数据库进度，并回归 `v2_guided_session` 与 `v10_lexicon_and_curriculum` 既有推荐断言。
- **文档与规格笔记**：同步 `.agents/notes/implemented/feature/2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md` 中关于回退与「轮转单调重访信号」的非 Decision 现状指针（保持原未完成排序 Decision 方向不翻转，新开互链的 `implemented/feature` 笔记记录全部完成后的轮换决策与随机抽取/AI 无限微课的取舍）及 README 推荐说明；完成后同步 `openspec/specs/graded-curriculum-and-guided-session/spec.md` 主规格并归档。
