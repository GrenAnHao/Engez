# Agent Note: UI 帧重建去深拷贝与材料名查找索引化（纯内部性能收敛，不改行为）

Status: implemented

## Problem

播放音频、录音或在线 TTS 期间 `AppState::poll` 每 50ms（约 20 FPS）置脏触发当前路由整棵视图树重建。优化报告 PERF-4 指出部分视图/状态辅助函数在每次重建时做与结果无关的全量深拷贝和 O(N×M) 查找：

- `views/mod.rs` 侧栏每帧调 `AppState::estimated_vocab()`，原实现把 `self.word_states.values().cloned().collect::<Vec<UserWordState>>()` 深拷贝成 `Vec`（每个 `UserWordState` 含多个 `String`），只为交给 `estimate_vocab_size` 统计 `Known`/`Learning` 个数。1 万词态 × 20 FPS ≈ 每秒 60 万次 String 堆分配。
- `AppState::recommended_unit()` 每次把 `self.unit_progress.values().cloned().collect::<Vec<UnitProgress>>()` 深拷贝出来交给 `select_next_recommended_unit`（内部还对该 `Vec` 按单元线性 `find`），而 `views/learn.rs:16` 与 `views/guided_session.rs:1028` 紧接着又对返回的 `&CurriculumUnit` 调 `.cloned()` 深拷贝整课 payload。
- `views/vocabulary.rs` 每帧调 `s.filtered_vocab_items()`（原返回 `Vec<Item>`，`.cloned()` 深拷贝全部匹配词条）后，对每条 item 执行 `s.materials.iter().find(|m| m.id == mid)` 线性查材料名（O(N×M)），即使下方用 `VirtualDataGrid` 虚拟化行渲染也提前物化所有行的 `Item` 字符串。

## Decision

1. **计数结果不变、去掉中间集合分配（`crates/core/src/lexicon.rs`）**：
   - 新增 `pub fn estimate_vocab_from_counts(known: i32, learning: i32, placement_est: Option<i32>) -> i32`，公式与 `estimate_vocab_size` 完全一致（`tracked_gain = known + learning / 2`；`Some(base)` 时 `base.max(0) + tracked_gain`，`None` 时 `tracked_gain`）。
   - 原 `estimate_vocab_size(states: &[UserWordState], placement_est: Option<i32>)` **签名不变**，内部统计 `known`/`learning` 后委托给新函数；两者均从 `english_core` 根导出。
   - `AppState::estimated_vocab()`（`state_v2.rs`）改为直接遍历 `self.word_states.values()` 累计 `Known`/`Learning` 两个计数（零 `Vec`、零 `String` clone），取原 baseline 表达式后调 `estimate_vocab_from_counts`。
2. **推荐单元查找改用闭包 `stage_of` 零分配 O(1) 查询，签名向后兼容（`crates/core/src/session.rs`）**：
   - 新增 `pub fn select_next_recommended_unit_by<'a, F: Fn(&str) -> UnitStage>(units: &'a [CurriculumUnit], stage_of: F, profile: &LearnerProfile) -> Option<&'a CurriculumUnit>`，承载原 `select_next_recommended_unit` 的排序元组 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)` 与 `.or_else` 回退链（排序规则本身不变，继续遵守 [目标优先推荐笔记](../feature/2026-12-28-goal-first-recommendation-and-full-cefr-goal-units.md)）。
   - 原 `select_next_recommended_unit(units, progress, profile)` 签名不变，委托 `select_next_recommended_unit_by` 并传基于切片 `progress.iter().find` 的闭包，因此既有 core 测试无需改动。
   - `AppState::recommended_unit()` 传闭包 `|id| self.unit_progress.get(id)`（现升级为调用 `select_next_recommended_unit_by_progress` 以在零分配前提下支持全完成重练轮换，见 [全部课程完成后的确定性重练轮换推荐](../feature/2026-12-30-post-completion-unit-deterministic-rotation.md)）——直接查 `HashMap<String, UnitProgress>`，不再构造 `Vec<UnitProgress>`，也不再做 O(单元数) 线性 `find`。`views/learn.rs` 与 `views/guided_session.rs` 去掉 `recommended_unit().cloned()` 改为借用引用（后续字段使用随借用类型微调，渲染内容不变）。`learn.rs` 中给 `compute_daily_goal_progress_with_boundary` 传参的 `unit_progress_vec`/`word_states_vec` 本次刻意不动（保持改动聚焦在报告点名的位置，避免无谓扩大 `core` 签名面）。
3. **词条列表过滤返回借用切片视图项、材料名预建 `HashMap` 索引（`state.rs` 与 `views/vocabulary.rs`）**：
   - `AppState::filtered_vocab_items(&self)` 返回类型由 `Vec<Item>` 改为 `Vec<&Item>`（`self.items.iter().filter(...)` 去掉 `.cloned()`，过滤谓词逐字不变）。唯一调用方 `views/vocabulary.rs` 与 `tests/phase1_loop.rs` 的 `.len()` 断言对借用引用完全兼容（未改任何已有测试文件）。
   - `views/vocabulary.rs` 在构造 `VocabRow` 前一次性建 `HashMap<uuid::Uuid, &str>`（`s.materials` 的 `id -> title.as_str()` 引用映射，不复制 title 字符串），循环里用 `material_titles.get(&mid)` 做 O(1) 查找生成与原实现完全一致的 `VocabRow` 字段值。

## Alternatives considered

- **给 `AppState` 新增 `vocab_estimate_cache: Cell<i32>` / 词态变更时维护缓存字段，或给材料维护持久 `HashMap<Uuid, String>` 索引字段** — 最强论据是每次视图重建连 O(词态数) 遍历都能省掉变成 O(1) 读缓存；但 `AppState` 已有 164 个字段，维护缓存字段需要在所有写 `word_states`/`materials` 的路径（十余处异步事件分支与测试直接改字段）同步失效，一旦漏更新就会显示陈旧数字/材料名。先做纯借用的零克隆遍历（1 万词态内存扫描本身只需微秒级，远低于深拷贝的毫秒级与分配抖动）零失效一致性风险。若未来实测词态规模突破十万导致遍历可见开销，再引入基于 `revision` 计数失效的派生缓存。
- **直接把 `estimate_vocab_size` 和 `select_next_recommended_unit` 的原签名改成泛型迭代器/闭包，不留旧签名包装** — 最强论据是 API 只有一套不留两个名字；但 `core` 现有十余处纯算法单测与外部调用方签名都要跟着改，违反本仓「新增 `_by`/`from_counts` 变体、旧签名薄包装委托」的既有兼容惯例（与 `DayBoundary` `_with_boundary` 系列同一取舍，见 [Schema v6 笔记](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)）。薄包装成本为零（编译器内联），收益是既有测试一行不动。
- **把 `VocabRow` 改成持有 `&str` 生命周期引用喂给 `VirtualDataGrid`** — 最强论据是连 `VocabRow` 里的 `text`/`tags`/`source` 字符串 clone 也能省掉；但 `VirtualDataGrid` 泛型与 `GridColumn` 闭包签名按 `T: Clone + 'static` 等约束设计（持有借用的行结构需要改组件 API 或引入生命周期参数，超出本批小改范围），所以本次只消除 `Item` 深拷贝与 O(N×M) 查找，保留 `VocabRow` 自身的显示字符串构造不变。

## Consequences

- **收益**：侧栏词汇估算、推荐课查找在播放/录音 20 FPS 重建期间不再产生任何 `UserWordState`/`UnitProgress`/`CurriculumUnit` 深拷贝堆分配；`recommended_unit` 进度查询从 O(单元数×查找次数) 降为 O(1) HashMap 查询；词库页不再深拷贝匹配 `Item` 列表且材料名查找从 O(N×M) 降为 O(N+M)。行为与返回值逐项等价（`v16_batch1_optimizations.rs` 用原 `select_next_recommended_unit` 向量版与 `estimate_vocab_size` 公式当 oracle 断言一致，core 既有单测全过）。
- **代价与已知上限**：`english_core` 公共 API 面各增 1 个函数（`estimate_vocab_from_counts`、`select_next_recommended_unit_by`），原函数保留薄包装委托；`filtered_vocab_items` 返回类型改为 `Vec<&Item>` 属源码级破坏性类型变更（已确认全仓仅视图与 `.len()` 测试两处使用，均直接兼容；外部 crate 若依赖 `english-app` 的该方法需注意）。`VirtualDataGrid` 的 `VocabRow` 字符串物化与 `learn.rs` 每日目标入参 Vec 仍在每次渲染时构造（已明确列为本轮不做的边界）。**重访信号**：当个人库词态达十万级或材料/词条达十万级使视图重建仍掉帧时，先上带失效 revision 的派生计数缓存、把 `compute_daily_goal_progress` 入参泛型化为迭代器，并评估 `VirtualDataGrid` 对借用/索引行引用的支持。
