# Agent Note: SQL 复习聚合、热刷新零 UI 克隆放锁与迁移只读快路径/备份保留（PERF-2/3）

Status: implemented

## Problem

1. **热刷新全表物化、UI 线程深拷贝、持锁磁盘 IO 与 N+1 查询（PERF-2）**：
   - `refresh_cards_and_stats`（`crates/app/src/refresh.rs`）与 `refresh_all`（`crates/app/src/state.rs`）每次都调用 `list_all_reviews()` 将历史全部 `reviews` 拉入内存并送回 UI，尽管 UI 仅在热力图（近 12 周）与今日目标读取 `self.reviews`，`StudyStats` 也只需今日/近 7 日计数、按卡型聚合和活跃学习日集合。
   - `refresh_cards_and_stats` 在 UI 线程 `spawn` 前同步深拷贝 `ordered_material_segments()` 和整个 `self.mistakes`（而 `CardsAndStatsRefreshed` 分支根本不使用后者的分类统计）；`refresh_all` 对每个材料循环调用 `st.segments_by_material(m.id)` 造成 N+1 查询；两者都在持有 `storage.lock()` 期间同步调用 `wav_duration_ms` 打开今日录音文件读头。
   - 复习页点 `Again` 时并行派发 `capture_mistake_async` 与 `record_card_review_tx` 两条后台任务，分别触发 `refresh_mistakes` 与 `refresh_cards_and_stats`（且评分写库失败时错题已被独立写入）；删除记录时的 `unreferenced_candidates` 逐条循环调用 `is_audio_path_referenced`（含每条一次 `cards` 全表子串扫，删 K 个候选最多触发 `5×K` 次查询）。
2. **启动每次跑 `migrate()` 写事务、迁移备份漏 WAL 且历史 `.v*.bak` 永不清理（PERF-3）**：
   - `Storage::migrate()`（`crates/storage/src/lib.rs`）无「已是当前版本且索引/路径齐全」的只读快路径，每次启动主线程都开写事务重跑 DDL 并调用 `normalize_paths_in_tx` 扫全表。
   - v1–v5 升级前备份使用 `PRAGMA wal_checkpoint(PASSIVE)`（有并发读者时会跳过未刷盘 WAL 帧且 `let _ =` 忽略结果）加非原子 `std::fs::copy`，可能丢失已提交的 WAL 事务或留下半写 `.bak`；历次升级累积的 `.v1.bak`–`.v5.bak` 从未清理。

## Decision

1. **SQL 复习聚合与 12 周窗口化热刷新（`crates/core/src/{day_boundary.rs,stats.rs}`、`crates/storage/src/lib.rs`、`crates/app/src/{refresh.rs,state.rs}`）**：
   - `DayBoundary` 新增 `shift_ms()`、`date_from_epoch_day(i64)`、`stats_window_bounds_ms(now_ms)` 与 `heatmap_window_start_ms(now_ms, weeks)`；`english_core` 新增 `ReviewStatsAggregate`、`compute_study_stats_from_aggregates` 与公共辅助函数 `count_unresolved_mistakes_by_error_type`。
   - `Storage::review_stats_aggregate(now_ms, boundary)` 在 SQLite 内直接完成三项聚合：使用 `idx_reviews_reviewed_at` 范围扫描统计 `reviews_today` 与 `reviews_this_week`；`INNER JOIN cards GROUP BY card_type` 统计全历史 `reviews_by_card_type`；按与 `DayBoundary::date_from_ms` 数学等价的欧几里得整除公式 `SELECT DISTINCT` 导出全部活跃学习日以计算精确全历史 `streak_days`。另提供 `unresolved_mistake_counts_by_error_type()` 与单次查询全部字幕段的 `list_all_segments()`。
   - `refresh_cards_and_stats` 与 `refresh_all` 改用 `list_reviews_since(heatmap_window_start_ms(now_ms, 12))` + `review_stats_aggregate`（`has_v1_history` 同时检查 `!review_agg.active_review_dates.is_empty()` 保证仅含 12 周前旧复习的用户仍被正确识别）；`refresh_all` 改用单次 `list_all_segments()` 消除 N+1。`list_all_reviews()` 保持公开不变，供全量导出与单测使用。
2. **UI 线程零深拷贝、放锁后再做磁盘 IO 与批量删除引用校验（`crates/app/src/{refresh.rs,state.rs,state_deletion.rs,events.rs}`、`crates/storage/src/lib.rs`）**：
   - `AppState` 维护内部缓存 `ordered_segments_cache: Arc<[(Uuid, Vec<Segment>)]>`（仅在材料/字幕变化事件中重建），`refresh_cards_and_stats` 与 `refresh_cards_and_stats_with_mistakes` 在 UI 线程仅做 O(1) `Arc::clone` 且不再克隆 `self.mistakes`。
   - `refresh.rs` 与 `refresh_all` 在完成 SQLite 读取后立即释放 `storage.lock()`，随后在锁外执行 `wav_duration_ms` 磁盘读头、`HashMap` O(I+C) 关联、每日计划构建与统计收尾。
   - `rate_current_card` 评分 `Again` 时，将 `record_card_review_tx` 与 `record_or_bump_mistake` 合并进同一 `spawn_blocking` 与单次锁获取（评分写库失败不再写入幽灵错题；错题写失败不回滚已提交评分，单独上报 `MistakePersistenceFailed`）；`AppEvent::CardRated` 携带 `captured_mistake: Option<Mistake>`，收到后仅触发一次 `refresh_cards_and_stats_with_mistakes()`。
   - `Storage::filter_unreferenced_audio_paths(&[String])` 对 4 张带索引音频表使用分块 `IN (...)`（每批 400）命中 `idx_*_audio_path`，仅当仍有剩余候选时对 `cards.front` 做**至多一次**单趟扫描（JSON `ListeningCardFront` 走 O(1) `HashSet`）；`state_deletion.rs` 切换至该批量接口。
3. **`migrate()` 只读快路径、`VACUUM INTO` 原子迁移快照与 `.v*.bak` 保留策略（`crates/storage/src/{lib.rs,backup.rs}`、`crates/app/src/{paths.rs,state.rs}`）**：
   - `Storage::migrate()` 在 `current_ver == SCHEMA_VERSION` 时先执行纯只读检测 `is_up_to_date_without_migration`：校验 10 个二级索引齐全、`learner_profile` 无遗留 `'edge'`、4 张带索引音频列无 `<user_dir>/audio/` 前缀的旧绝对路径（利用 `idx_*_audio_path` 的 B-tree 范围探针 `>= prefix/` 且 `< prefix0` / `\` 与 `]`），全部满足时直接 `return Ok(())`，零写事务、零 DDL、零全表扫描；缺索引或含遗留路径时仍自动落入完整迁移事务。
   - 抽取共用 `Storage::vacuum_into_atomic` 供 `create_pre_import_backup` 与全部 v1–v5 迁移前备份复用：通过 `VACUUM INTO` 将含已提交 WAL 帧的一致性快照写入隐藏临时文件（`.migrate-bak-<uuid>.tmp`），校验非空后经 `atomic_replace_file` 原子落位，彻底消除 `wal_checkpoint(PASSIVE)` 漏 WAL 页与半写备份。
   - 新增 `MAX_RETAINED_MIGRATION_BACKUPS = 2` 与 `prune_old_migration_backups(db_path, keep_latest)`：仅按版本号降序保留最新 2 份 `<db>.v<N>.bak`（绝不触碰 `.pre-import.bak` 或 WAL/SHM），在 `migrate()` 提交后与启动后台 `AppPaths::cleanup_stale_temp_files`（记录于 `StaleTempCleanupReport::migration_backups_removed`）同时执行，确保存量已升至 v6 的用户也能自动回收历史 `.v1.bak`–`.v3.bak`。

## Alternatives considered

- **将 `AppState.reviews` 完全移除，改由 SQLite 异步驱动热力图与每日目标** — 最强理由是内存里彻底不存 `Review` 结构体；但 `views/learn.rs`、`views/growth_settings.rs` 及既有单测直接读取 `&s.reviews` 与纯函数 `compute_activity_heatmap_with_boundary` / `compute_daily_goal_progress_with_boundary`，改签名会波及视图与测试接口。保留近 12 周窗口切片（一般数百至数千条）配合 SQL 全历史聚合，既把内存与查询严格封顶为常数时间窗，又 100% 保持公共字段与纯函数兼容。
- **在 `migrate()` 只判断 `current_ver == SCHEMA_VERSION` 就无条件直接返回** — 最强理由是实现只有两行、最快；但会破坏存量 v6 数据库（在 PR #3 补 10 个二级索引前已升到 v6）的自动补建索引以及 `storage_backup_safety` 测试锁定的旧绝对路径自动归一化契约。增加 6 条极轻只读探针（`sqlite_master` + 单行 `learner_profile` + 4 次 B-tree 范围索引探针）在保持零写事务的同时 100% 守住兼容底线。
- **迁移前备份改用 `PRAGMA wal_checkpoint(TRUNCATE)` 再 `std::fs::copy`** — 最强理由是不走 `VACUUM INTO`；但一旦存在活跃读事务，`TRUNCATE` 同样会返回 `busy` 而无法将 WAL 帧全部合并进主库，且 `std::fs::copy` 仍非原子。`VACUUM INTO` 原生以一致事务快照输出独立单文件数据库，配合 `atomic_replace_file` 既防漏 WAL 又防半写。

## Consequences

- **收益**：复习/保存热路径彻底告别 `list_all_reviews()` 全表扫描与 UI 线程深拷贝，刷新 `storage.lock()` 不再被磁盘 `wav_duration_ms` 拖长，`refresh_all` 消除 `segments_by_material` N+1，`Again` 评分合并为单任务单刷新且杜绝评分失败时的幽灵错题，批量删除引用检查从 `5×K` 次查询收敛至 4 次分块 `IN` 索引查 + 至多 1 次 `cards` 扫描；常规启动 `migrate()` 走纯只读快路径零写事务，迁移快照包含全部已提交 WAL 帧，历史 `.v*.bak` 磁盘占用上限收敛为最近 2 份。
- **代价与已知上限**：`AppState.reviews` 仅包含最近 12 周（加 1 天缓冲）的复习记录，若未来 UI 新增「查看一年前单条复习明细」视图需直接调用 `Storage::list_reviews_since` 或分页查询而非读 `self.reviews`；`migrate()` 的只读探针仅检查 4 张带索引音频列，若有人通过外部工具用裸 SQL 把绝对路径写进已处于 v6 的 `cards.front`（非正常应用路径），不会触发快路径回落（首次迁移与正常写路径均已规范化）。**重访信号**：当用户需要跨年复习明细浏览器或超过 12 周热力图时新增按区间分页 SQL 查询；当单用户 `speaking_sessions` 增长到数万条且成为刷新热点时，同样为 `speaking_sessions` 增加 SQL 窗口化/时长持久化字段。

## Verification

- 本轮核对命令与结果（独立 `base: main` worktree）：
  - `cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py --self-test`、`python3 scripts/verify-workspace-boundaries.py`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 全部通过。
  - `crates/storage/tests/storage_lookup_perf_and_indexes.rs`：新增 3 个测试——`review_stats_aggregate_matches_full_in_memory_computation_across_boundaries_and_uses_index`（跨 UTC/+08:00(04:00)/-05:00(03:00)、负时间戳/切日毫秒边界/>1 年历史验证与纯内存结果逐字段一致且 `EXPLAIN QUERY PLAN` 命中 `idx_reviews_reviewed_at`）、`list_all_segments_and_batched_audio_reference_filter_match_single_queries`、`migrate_fast_path_vacuum_into_wal_backup_and_retention_pruning`（验证活跃 WAL 读者阻塞 `PASSIVE` 时 `VACUUM INTO` 仍完整捕获 WAL 行、`.v1.bak`–`.v3.bak` 自动裁剪且保留 `.v4.bak`/`.v5.bak`/`.pre-import.bak`、二次 `migrate()` 不推进 `PRAGMA data_version`）。
  - `crates/app/tests/v23_stale_temp_cleanup_and_tts_cooldown.rs`：新增 2 个测试——验证启动清理裁剪多余 `.v*.bak` 并上报 `migration_backups_removed`；验证 400 天前旧复习不进入 `state.reviews` 窗口但精确计入 `stats.reviews_by_card_type`，以及 `Rating::Again` 单流程合并落库复习与错题。
  - 全工作区 `cargo test --workspace --locked --no-fail-fast` 与 Agent Notes 三线门禁全部通过。

## Related notes

- 与 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md) 部分重叠（在其 10 个二级索引与 `DayBoundary` 基础上，将 `migrate()` 升级为只读快路径、`VACUUM INTO` 迁移快照与 `.v*.bak` 保留 2 份）。
- 与 [画像与快照异步乱序守卫](2026-12-28-profile-and-snapshot-async-ordering-guards.md) 部分重叠（`refresh_cards_and_stats` 不再在 UI 线程克隆 `self.mistakes`，仍保持 `CardsAndStatsRefreshed` 保留 `unresolved_mistakes_by_error_type` 的归属契约）。
- 与 [错题与卡片快照字段归属契约](2026-12-29-mistakes-and-cards-snapshot-field-ownership.md) 部分重叠（`Again` 评分改为单任务落库并走单次 `refresh_cards_and_stats_with_mistakes()`）。
- 与 [启动初始化失败全屏保护页、高版本库拒降级与异步恢复（BUG-7）](2026-12-30-startup-fatal-error-screen-and-safe-recovery.md) 协同（在 `Storage::migrate()` 入口补充高版本 `current_ver > SCHEMA_VERSION` 拒迁守卫，防止旧版二进制静默降级高版本库）。
