# Agent Note: 全部课程完成后的确定性重练轮换推荐

Status: implemented

## Problem

在 [容差带内目标优先的课程推荐与 5×5 全组合内置课程扩充](2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md) 之后，当学习者把内置 26 个 A1–C1 微课单元全部学完（全部为 `UnitStage::Completed`）时，`select_next_recommended_unit` 的未完成过滤器返回空，继而落入固定回退 `units.iter().find(|u| u.cefr == profile.cefr_level).or_else(|| units.first())`，导致首页「今日推荐」与引导结算页永远机械推荐画像同级的同一门首课，无法形成持续复习闭环。同时 `AppState::recommended_unit()` 在 [UI 帧内分配与过滤降开销](../simplification/2026-12-29-ui-frame-allocation-and-filtering-reduction.md) 中已改为无拷贝闭包查询 `self.unit_progress`，轮换逻辑必须既利用 `best_score`/`completed_at`/`updated_at` 又继续保持零 `Vec<UnitProgress>` 克隆。

## Decision

1. **未完成分支零改动，仅在全完成回退时触发确定性轮换**：
   - `crates/core/src/session.rs` 保留 `select_next_recommended_unit(units, progress, profile)` 原公开签名不变（以及 `select_next_recommended_unit_by` 向后兼容），新增常量 `POST_COMPLETION_RECENT_WINDOW = 3`、`UNIT_MASTERY_SCORE = 80`、可配窗口切片版 `select_next_recommended_unit_with_recent_window`，以及零分配进度查询版 `select_next_recommended_unit_by_progress` / `select_next_recommended_unit_by_progress_with_recent_window`。`AppState::recommended_unit()` 切到 `select_next_recommended_unit_by_progress(&self.curriculum_units, |id| self.unit_progress.get(id), &self.profile)`，在首页与引导结算页同时获得轮换且保持 UI 帧零堆分配。
   - 只要候选单元中存在任意 `NotStarted` 或 `InProgress` 单元，仍严格沿用 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)` 五元组，绝不触发已完成轮换或打断进行中课程。
2. **全完成回退池与七元组确定性选择**：
   - 仅当输入非空且全部单元均为 `Completed` 时进入轮换：先取距离画像 CEFR 不超过 1 级（`level_dist <= 1`）的容差池；若容差池为空则退到全部已完成单元，确保非空全完成输入永不返回 `None`。
   - 最近学习参照时间取 `max(completed_at.unwrap_or(0), updated_at).max(0)`：因为 SQLite `upsert_unit_progress` 对 `completed_at` 用 `COALESCE` 保留首次完成时间、对 `updated_at` 用 `MAX` 记录最近重学时间，取二者较大值才能让刚重学完的课自然沉到队尾；缺失或负值夹到 `0`。
   - 窗口成员按 `(Reverse(last_activity_ms), u.ord, u.id)` 升序取池内前 `min(recent_window, pool.len())` 个不同单元 ID 记为 `recent_ids`（默认 `N = 3`，`N = 0` 时为空）。
   - 最终在候选池上按升序七元组取最小：`(recent_rank, unmastered_rank, last_activity_ms, goal_rank, level_dist, u.ord, u.id)`：
     - `recent_rank`：不在 `recent_ids` 为 `0`，在为 `1`（软降权而非硬过滤，故当 `pool.len() <= N` 时自然退化为全池按后续键择优，绝不为空）；
     - `unmastered_rank`：`best_score` 为空或 `< 80` 为 `0`，`>= 80` 为 `1`；
     - `last_activity_ms`：越久未学（数值越小）越优先；
     - 依次按目标匹配优先、CEFR 级别距离升序、`u.ord` 升序、唯一 `u.id` 升序打破平局——完全不读系统时钟、不用随机数、严格与输入切片排列无关。
3. **纯只读与零 schema 变更**：
   - 推荐计算不写 SQLite、不改 `UnitProgress`、不升 `SCHEMA_VERSION`；重学推荐课时沿用既有 `persist_unit_progress` 推进 `updated_at`（并保持 `stage = Completed`、`completed_at` 首次值不变、`best_score` 取 `MAX`），下次推荐自动轮转到新课。

## Alternatives considered

- **全部完成后随机抽取一门已完成课** — 最强理由：实现最简且每次看起来不重复。—— **被否**：违背可复现与无副作用渲染原则（UI 每帧重算会导致推荐卡片闪烁跳变），且无法优先重练低分未熟练或最久未学的课。
- **全部完成后直接上线 AI 无限微课自动替代内置推荐** — 最强理由：彻底突破 26 课内容上限。—— **被否**：离线优先应用在无 API Key/断网环境下必须开箱可用，且自动触发 LLM 会产生不可控费用与延迟；AI 定制微课已作为主动入口存在，闭环演进留作后续独立提案。
- **把最近 N 课窗口做成硬 `.filter(!recent_ids.contains(...))`** — 最强理由：逻辑直白。—— **被否**：当容差池或自定义课程子集大小 `<= N` 时会把候选清空返回 `None`，造成结算页或首页无课可推；作为第一排序键 `recent_rank` 既在大池中严格避开最近 3 课，又在小池中平滑退化。
- **只按同级（`level_dist == 0`）池轮换或改动 `select_next_recommended_unit` 原签名** — 最强理由：只推精确本级、无需新函数名。—— **被否**：每级仅 5–6 课，固定本级缩小了重练池并偏离现有 `level_dist <= 1` 目标容差体系；改原签名会破坏既有核心测试与外部调用方，新增 `_with_recent_window` 与 `_by_progress` 保持 100% 兼容。

## Consequences

- **收益**：26 门内置微课全部完成后，首页与引导结算页自动按「避开最近 3 课 → 未熟练优先 → 最久未学 → 目标匹配」确定性轮换重练课；严格纯只读、输入重排不变、不改表结构不升 schema，同时保留 UI 帧零克隆开销。
- **代价与已知上限**：熟练判定依赖 `UnitProgress.best_score`（历史最高分 `MAX` 聚合），若用户曾经考过 `>= 80` 但本次重练退步到 `60`，该课仍位于已熟练组（仍会随最久未学时间轮换到）；`select_next_recommended_unit_by`（仅接收 `UnitStage` 的旧便捷签名）因不含分数/时间戳仍保留原静态回退，业务调用方已统一走 `select_next_recommended_unit` 或 `select_next_recommended_unit_by_progress`。**重访信号**：若未来需要按“最近一次得分”动态重降为未熟练，则需扩展 `unit_progress` 新增 `last_score` 列并走 schema 迁移；若未来引入错题驱动 AI 无限微课，应作为独立可选入口而非替换离线轮换。

## Verification

- `cargo test -p english-core session::tests`：新增 7 组单元测试覆盖空输入与未完成规则不变、容差池与空容差兜底、窗口/未熟练/最久排序、`None`/`79`/`80`/`95` 阈值与负/缺失时间戳、`max(completed_at, updated_at)` 重学语义、小池放宽与 `N = 0`、默认 `N = 3` 连续 12 轮无短周期重复及输入切片逆序/旋转不变性。
- `cargo test -p english-storage --test suite_storage_core storage_unit_rotation_persistence`：真实 SQLite 验证 `COALESCE(completed_at)` + `MAX(updated_at)` + `MAX(best_score)` 语义支撑重学轮换，且只读调用不改表行与 `SCHEMA_VERSION`。
- `cargo test -p english-app --test suite_learning_v2 v16_unit_rotation` 与 `v16_batch1_optimizations` / `v2_guided_session` / `v10_lexicon_and_curriculum`：端到端验证 26 课全完成下真实 `AppState::recommended_unit()` 轮换、`start_guided_session` 推进后自动切课、`InProgress` 立即恢复非完成排序，以及 UI 帧零分配结果与切片版 oracle 一致。

## Related notes

- 与 [容差带内目标优先的课程推荐与 5×5 全组合内置课程扩充](2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md) 互链：保持其未完成排序五元组不变，仅升级其全部完成后的回退逻辑并兑现其“最近学习去重窗口”重访信号。
- 与 [UI 帧内分配与过滤降开销](../simplification/2026-12-29-ui-frame-allocation-and-filtering-reduction.md) 互链：将 `AppState::recommended_unit()` 从仅查 `UnitStage` 的 `select_next_recommended_unit_by` 升级为零克隆查 `Option<&UnitProgress>` 的 `select_next_recommended_unit_by_progress`，兼顾零分配与全量轮换字段访问。
