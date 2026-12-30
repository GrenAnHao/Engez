# Agent Note: 错题与卡片后台快照按字段归属分管道与跨域一致读契约

Status: implemented

## Problem

优化报告 RACE-2 指出：项目虽有 `refresh_id` 单调水位线（`CardsAndStatsRefreshed` 比对 `last_applied_cards_refresh_id`，`MistakesRefreshed` 比对 `last_applied_mistakes_refresh_id`，见 [画像与快照防乱序守卫笔记](2026-12-28-profile-and-snapshot-async-ordering-guards.md)），但 `MistakesRefreshed` 与 `CardsAndStatsRefreshed` 用的是两套**互相独立**的序号，却写同一批共享字段：

- `refresh_mistakes_and_cards` 后台读 `mistakes/items/cards`，而 `stats` 是用**派发时在 UI 线程克隆的旧 `self.reviews` 与旧 `self.mistakes`**（还有 `speaking_sessions`）算出来的，并还在 UI 线程同步 clone 了全部材料的 `segments`。一次 `Again` 评分会同时触发 `capture_mistake_async`（→ 错题刷新）与评分后 `CardRated`（→ `refresh_cards_and_stats`）两套并发刷新；任一套晚到都会把 `self.cards`、`self.plan`、`self.items`、`self.stats`（今日复习数、连续天数等）刷回旧值造成界面分数/计划闪回。
- 反向也存在：普通 `refresh_cards_and_stats` 里 `stats.unresolved_mistakes_by_error_type` 由克隆的 `self.mistakes` 计算，若晚到同样可能用旧错题覆盖刚更新的错题分类统计。
- 切分字段后还要面对真实跨域写入：`MistakesSaved { card_created: true }`（口语错保存建卡 `save_speaking_issues_to_mistakes`、角色扮演问题保存并建口语卡 `save_roleplay_issue_to_mistake`）确实会同时插入新 `Item` + `Card` + `mistakes` 行。如果单纯让 `MistakesRefreshed` 不再更新 `cards` 并在 `MistakesSaved` 里并发各发一次 `refresh_mistakes()` 与 `refresh_cards_and_stats()`，轻量错题任务几乎总是先回：既有测试（`phase3_speaking`、`v2_practice_modes` 等 `wait_for_events(2)` 后断言 `cards`/`stats`）会只收到半套状态提前退出，UI 一帧内若事件未一起抽干也会短暂看到半套状态。

## Decision

1. **按统计项的数据依赖划分唯一权威快照通道**：
   - `MistakesSnapshot`（`crates/app/src/events.rs`）收窄为 `{ refresh_id: u64, mistakes: Vec<Mistake>, unresolved_mistakes_by_error_type: BTreeMap<String, usize> }`。
   - `AppState` 错题刷新方法更名为 `refresh_mistakes()`（原 `refresh_mistakes_and_cards` 全仓 0 残留）：不在 UI 线程 clone `segments`/`reviews`/`speaking_sessions`，后台 `spawn_blocking` 内只在短作用域持 `storage.lock()` 执行 `st.list_mistakes()`，锁外按与 `core::stats::compute_study_stats_with_boundary` 完全一致的规则（`!m.resolved` 的 `error_type` 经 `trim`、空则 `"unspecified"` 归入 `BTreeMap`）计算 `unresolved_mistakes_by_error_type`。
   - `MistakesRefreshed`（现 `MistakeEvent::Refreshed`）分支保留 `refresh_id < last_applied_mistakes_refresh_id` 旧序号早退守卫，然后**只写** `self.mistakes.items = snap.mistakes` 与 `self.stats.unresolved_mistakes_by_error_type = snap.unresolved_mistakes_by_error_type`，不再触碰 `items`/`cards`/`card_counts_by_item`/`plan`/`reviews`，也不调用 `AppState::sync_review_queue_after_cards_snapshot()` / `ReviewDomainState::sync_after_cards_snapshot()` 或 `prune_review_queue_to_existing_cards()`（卡片集合未变，无修剪必要）。
   - `CardsAndStatsRefreshed` 分支覆盖 `self.stats = snap.stats` 时，先用 `std::mem::take(&mut self.stats.unresolved_mistakes_by_error_type)` 暂存当前错题分类计数并在赋值后写回，保证普通卡片统计刷新绝不回滚错题管道已维护的 `unresolved_mistakes_by_error_type`；其余卡片、复习、口语统计与 `plan` 照常扇出写回并执行统一收拢的 `AppState::sync_review_queue_after_cards_snapshot()`（内部调用 `ReviewDomainState::sync_after_cards_snapshot`，同时涵盖空闲队列重建与已删卡修剪）。
   - `SnapshotLoaded`（`refresh_all`）在同一把 `storage.lock()` 内读取 `mistakes` 与计算 `stats` 的全部输入，属于单次一致读全量快照，继续全量写回所有字段并递增 `snapshot_seq`。上述归属契约已同步进 [画像与快照防乱序守卫笔记](2026-12-28-profile-and-snapshot-async-ordering-guards.md)。
2. **跨域写入（建卡 + 写错题）走单锁一致读 + 背靠背成对事件**：
   - 新增 `AppState::refresh_cards_and_stats_with_mistakes()`：在**同一个后台任务、同一次 `storage.lock()` 持锁区间**内依次读 `mistakes` 与卡片/复习/口语数据，用这份最新 `mistakes` 计算完整 `stats`，在内存构建好 `CardsAndStatsSnapshot`（`cards_refresh_id`）与 `MistakesSnapshot`（`mistakes_refresh_id`）后，按固定顺序背靠背 `tx.send(CardsAndStatsRefreshed)` 再 `tx.send(MistakesRefreshed)`，最后一次 `waker()` 唤醒 UI。
   - 由于 UI `poll` 每帧抽干事件队列一次，这一对事件在同一次 `drain_events` 中被连续应用：先落卡片与复习统计、紧接由 `MistakesRefreshed` 落最新错题与错题分类计数，消费者看到完整一致结果；现有 `wait_for_events(2)` 类测试无需修改且全绿。
3. **错题各写路径刷新范围按实际表写入核对**：
   - `MistakesSaved`：`card_created == true` 调 `refresh_cards_and_stats_with_mistakes()`，`card_created == false` 调 `refresh_mistakes()`；`MistakeResolved`、`MistakeCaptured`、`MistakeUpdated`（经 `apply_mistake_saved`/`apply_mistake_updated` 等）统一走 `refresh_mistakes()`。已核对 `crates/storage/src/mistakes_v4.rs` 中捕获/标签/回炉路径只写 `mistakes` 表，不写 `cards`/`items`，因此无需为它们补全量卡片刷新。
   - 快照载荷与查询抽取中，`refresh.rs` 抽出私有 `build_cards_and_stats_snapshot` / `ordered_material_segments` / `count_unresolved_mistakes_by_error_type` 供普通卡片刷新与成对刷新共用，SQL 查询集、plan 参数与原 `refresh_cards_and_stats` 逐项一致（未顺手改动评分/复习事务语义，那属于报告第二批 BUG-3 范围）。

## Alternatives considered

- **只改 `MistakesRefreshed` 合并字段，在 `MistakesSaved` 并发调用 `refresh_mistakes()` 与 `refresh_cards_and_stats()` 两次独立刷新** — 最强论据是改动最小、完全复用现有两个方法、不新增刷新函数；但被明确否定：一是两个独立后台任务耗时差异大（错题只读一表 vs 卡片读 5 表 + 读 WAV 时长），轻任务先回会让 `wait_for_events(2)` 测试与外部监听者在卡片未就绪时提前观察状态；二是普通 `refresh_cards_and_stats` 用派发时克隆的旧 `self.mistakes` 算错题统计，即便保留字段归属也增加了一次无意义的 `mistakes` 旧快照计算。单锁一致读 + 背靠背发送彻底消除这两个窗口，代价仅是多一个内部薄封装函数。
- **把三类快照合并成单一共享 `revision` 计数器或干脆每次错题变动都 `refresh_all()`** — 最强论据是只有一套序号永不交叉，且 `refresh_all` 本来就是一致读；但合并计数器会让一个无关字段的轻量刷新被另一条通道的并发刷新用 `refresh_id` 比较顶掉（违反既有三通道独立语义），而每次错题捕获/打标签/标已解决都跑 `refresh_all()` 会重读词书、单元、词态、剧本等二十余张表并重挂载/检查词典，比收窄后的 `list_mistakes()` 慢一个数量级，明显拖慢高频错题回炉操作。
- **`MistakesRefreshed` 只写 `self.mistakes` 连 `unresolved_mistakes_by_error_type` 也不更新** — 最强论据是归属划分更纯粹（`MistakesRefreshed` 只管 `mistakes` Vec）；但界面错题分布直接读 `stats.unresolved_mistakes_by_error_type`，若不随同更新，用户解决/新增错题后该分布图要等下一次完整卡片统计刷新才变，出现可见滞后。让错题管道同时负责 `mistakes` 与「纯由 `mistakes` 决定的 `stats.unresolved_mistakes_by_error_type`」是最小且自洽的所有权单元。

## Consequences

- **收益**：晚到的错题刷新或晚到的普通卡片统计刷新都不会再把另一域刚提交的复习卡片、今日计划、今日复习数/连续天数或错题分类计数回滚（根治 `Again` 双路并发刷新闪回）；`refresh_mistakes` 去掉了 UI 线程 `segments`/`reviews`/`speaking_sessions` 深拷贝和后台 `items`/`cards`/`reviews` 全表查询，错题路径内存与 DB 开销显著下降；新建卡片的错题保存仍用一致读一次拿到完整状态，现有测试零改动通过（`crates/app/tests/v16_batch1_optimizations.rs` 另补了确定性晚到注入与守卫测试）。
- **代价与已知上限**：开发者以后往 `StudyStats` 或快照结构新增「跨卡片+错题共同决定」的字段时，必须明确指定归属哪条快照管道（当前新增跨域派生统计不应默认塞进 `refresh_cards_and_stats` 随意覆盖另一域字段）；`refresh_cards_and_stats_with_mistakes` 会对 `mistakes` 做一次 `Vec` clone 供 `compute_study_stats_with_boundary` 使用（与现有普通卡片刷新做法一致，单用户错题量级为数百至数千条，代价为毫秒以下内存拷贝）。**重访信号**：若后续在 `StudyStats` 中增加更多纯错题派生字段（如错题解决率、各来源分布），把「错题专属统计子结构」整体从 `StudyStats` 中拆出或封装 `MistakesStats` 辅助计算函数以消除两处规则重复维护（当前 `count_unresolved_mistakes_by_error_type` 与 `core::stats.rs` 的分组 key 规则需保持同步，已用注释和测试对齐）。
