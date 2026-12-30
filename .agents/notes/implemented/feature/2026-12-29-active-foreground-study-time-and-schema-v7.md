# Agent Note: 真实前台活跃学习时长计时与 SQLite Schema v7

Status: implemented

## Problem

首页每日目标卡片此前把「今日学习时长」建立在事后启发式估算上（`reviews.elapsed_ms` 累加 + 口语 45 秒/次 + 跟读 30 秒/次 + 单元 300/120 秒），既无法反映用户在分级精读、词典查词、音标钻研、引导课等无卡片提交环节投入的真实专注时间，也会在用户刚打开应用做少量复习或反复点词时与真实体验脱节；同时直接按窗口打开时长裸计时又会把挂机、切后台、最小化或锁屏休眠算作有效学习时间。需要一套精确、跨日口径一致、零阻塞 UI 且兼容历史数据迁移与跨机备份合并的真实前台活跃计时方案。

## Decision

1. **纯前台计时状态机（`english-core`）与每日目标真实活跃分钟**：
   - 新增 `crates/core/src/study_time.rs`（纯 Rust，不依赖 `rune`、不读系统时钟、无 `unsafe`）：导出 `STUDY_IDLE_TIMEOUT_MS = 180_000`（3 分钟空闲阈值）、`STUDY_FLUSH_INTERVAL_MS = 30_000`（30 秒落盘节流）、`StudyInputKind { KeyPress, MousePress, Wheel, Touch, Ime }`、`StudyActiveDay { study_day, active_ms, updated_at }`、`is_valid_study_day_key` 与 `ForegroundStudyTracker`。
   - `accrue(now_ms, boundary, out)` 先以 `t_eff = now_ms.max(last_tick_ms)` 防系统时钟回拨；仅当 `focused && visible` 且 `last_tick_ms < active_until_ms` 时结算 `[last_tick_ms, min(t_eff, active_until_ms))` 区间，按 `DayBoundary` 逐本地学习日切分进 `BTreeMap<String, i64>`，从而天然把系统休眠/长时阻塞后的单段结算封顶在剩余空闲窗口（≤ 180 秒）内。
   - 仅离散有效输入（键盘按下/连发、鼠标按键按下、滚轮、触控、IME 组合）重置 `active_until_ms = last_tick_ms + STUDY_IDLE_TIMEOUT_MS`；纯鼠标移动、进出窗口、修饰键变化与按键抬起不重置空闲计时器；焦点/可见性切换先结算再更新标志且不延长空闲窗口。
   - `crates/core/src/stats.rs` 将 `DailyGoalProgress.estimated_minutes_today` 重命名为 `active_minutes_today`，`compute_daily_goal_progress` 与 `compute_daily_goal_progress_with_boundary` 显式接收 `active_ms_today_ms: i64` 并以 `active_ms_today_ms.max(0) as f32 / 60_000.0` 计算分钟数与达成率，删除旧启发式分钟权重；`reviews_today`/`speaking_today`/`words_practiced_today`/`units_touched_today` 辅助计数维持原口径。此举取代 [全局快速查词抽屉、12 周活跃热力图与桌面体验精修](2026-12-26-quick-dictionary-heatmap-and-polish.md) 当时的启发式今日时长口径（热力图与跟读统计仍复用既有表）。

2. **SQLite Schema v7（21 张表）与备份 `MAX` 合并（`english-storage`）**：
   - `SCHEMA_VERSION` 升至 `7`（`learner_profile` 18 列保持不动，衔接 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)），`MIGRATION_SQL_V7` 新增独立表 `study_active_days (study_day TEXT PRIMARY KEY, active_ms INTEGER NOT NULL DEFAULT 0 CHECK (active_ms >= 0), updated_at INTEGER NOT NULL)`。
   - 真实 v6 数据库升级前通过 `create_migration_backup_if_missing` 生成一次性 `<db>.v6.bak`（v1–v5 直接升级仍只生成各自源版本 `.vN.bak`，全新库不生成 `.v6.bak`），只读快路径同时核验 `study_active_days` 表存在性。
   - 新增 `crates/storage/src/study_time.rs` 提供 `Storage::add_study_active_batch`（校验严格 `YYYY-MM-DD` 键、过滤非正增量、单事务 `active_ms = study_active_days.active_ms + excluded.active_ms` 累加 UPSERT 并查回提交后总额）、`get_study_active_ms` 与 `list_study_active_days`。
   - `DatabaseExport` 新增 `#[serde(default)] pub study_active_days: Vec<StudyActiveDay>`，`export_all` 与 `export_user_data`（含 JSON 与 ZIP `backup.json`）均包含该表；`import_rows_in_tx` 采用 `MAX(existing, excluded)` 幂等合并（跳过非法日期键或负值，重复导入不翻倍、旧备份不回滚本机更高时长，缺字段 v1–v6 备份不清空本机记录）；`ImportBackupReport` 新增 `study_active_days` 计数并计入 `total_records()` 与 `summary_zh()`。

3. **桌面壳事件捕获、键控唤醒、30 秒节流非阻塞落盘与退出兜底（`english-app`）**：
   - 新增 `crates/app/src/state_study_time.rs`，挂载 `AppState.active_study: ActiveStudyRuntime`。展示总时长恒等式为 `persisted_by_day[k] + pending_deltas[k] + inflight_deltas[k]`：派发写库时将 `pending_deltas` 搬入 `inflight_deltas`，单在途锁（`flush_in_flight` + `pending_force_flush`）阻止重叠写入；成功后按 `MAX` 合入 `persisted_by_day` 并扣减 `inflight_deltas`，失败则把 `flushed_deltas` 退回 `pending_deltas` 静默记日志供下次重试。
   - `crates/app/src/lib.rs` 通过 `App::on_window_event` 预观测离散输入并恒返回 `false`（不拦截控件路由），`views/mod.rs` 在 `AntApp` 根元素挂 `.on_window_focus` 驱动失焦立即派发，`state.rs::poll` 同步 `tx.window_visible()`、按 6 秒（`0.1` 分钟显示桶）或跨日键变化决定 `dirty`、在前台且可见时请求 `WakeKey` 1 秒键控唤醒、切后台或隐藏时立即 `tx.cancel_wake(ACTIVE_STUDY_WAKE_KEY)` 避免空转耗电。
   - `App::on_quit_cleanup(Duration::from_secs(2), ...)` 结算最终 `pending_deltas` 后在独立 `std::thread::spawn`（不依赖正在关闭的 Tokio runtime）完成最后一次 `add_study_active_batch` 并始终调用 `cleanup.finish()`。
   - `views/learn.rs` 展示 `goal.active_minutes_today` 与说明文案 `learn-active-time-hint`（`前台活跃计时：切后台或超 3 分钟无输入/点击不计时`），`views/stats.rs` 导出提示同步为 `21 张表`。

### 关键不变量

- **三桶恒等式、在途快照缓冲与单调基线**：任意时刻内存展示值等于 `persisted_by_day + pending_deltas + inflight_deltas`。`SnapshotLoaded` 对不在 `inflight_deltas` 中的学习日立即 `MAX` 合并，对正处于 `inflight_deltas` 的学习日暂存至 `deferred_snapshot_persisted`（同样按 `MAX` 聚合），待 `StudyActiveTimeFlushed` 扣减 `inflight_deltas` 后（成功与失败分支均执行）统一合入 `persisted_by_day`，消除并发写库提交与快照到达窗口内的瞬时双算和展示倒退，同时保留并发备份导入写入的更高时长；旧快照绝不回退已有活跃基线，落盘期间新产生的 `pending_deltas` 绝不被清空。
- **渲染零写库、后台零唤醒与退出等待在途批次**：`views/learn.rs` 仅读取 `today_active_study_ms(now_ms)`；`on_window_focus` 直接用 `tx` 在失焦时立即 `cancel_wake(ACTIVE_STUDY_WAKE_KEY)`、复焦可见时立即恢复 1 秒键控唤醒，禁止后台每秒唤醒渲染循环；`flush_active_study_on_quit` 通过 `ActiveStudyRuntime::inflight_done`（`Arc<(Mutex<bool>, Condvar)>` + RAII 守卫）在独立 `std::thread` 中对已在途的 `spawn_blocking` 批次做有界等待（≤ 1.5s），再落库尾批并 `cleanup.finish()`，确保失焦后或周期落库后立即退出不丢时长。
- **全量与备份语义隔离**：运行期写入使用增量加法（`active_ms + excluded.active_ms`），跨机备份导入使用 `MAX` 幂等覆盖（`MAX(active_ms, excluded.active_ms)`），保证多次导入同一备份绝不翻倍时长；`export_user_data_with_external_refs` 在同一读事务内同时输出 `study_active_days` 与可选外部音频清单。

## Alternatives considered

- **纯内存统计不落库（不升 Schema v7）** — 最强理由是零数据库迁移、零 `.v6.bak` 与零备份格式变动，实现极简。但桌面学习软件常在一天内被多次开关（午休/晚间分段学习），重启后今日时长归零会直接破坏每日目标闭环，也无法随 JSON/ZIP 备份跨设备保留，因此否定。
- **将「今日日期 + 今日毫秒」塞进 `learner_profile` 新增两列** — 最强理由是维持 20 张表不变，且复用现有单行画像表读写。但单行结构一旦跨学习日就丢失历史日活跃数据，无法支持多日跨切日增量同时落盘，也无法为未来多日活跃时长趋势图或跨机按日 `MAX` 合并留出扩展基础，因此改为独立的 `study_active_days` 表。
- **在现有 `handle_global_key` 与按钮回调中手工埋点采集输入** — 最强理由是不需要接入 `App::on_window_event` 原始事件钩子。但应用内输入框编辑、长文阅读滚轮、词典抽屉与弹窗交互会绕过全局快捷键或漏掉滚轮/点击，维护成本高且容易漏计；在 `App::on_window_event` 统一只读观测并返回 `false` 可零侵入覆盖全窗口交互。

## Consequences

- **收益**：首页「今日学习时长」与每日目标达成率精确反映用户在全功能页面的真实前台专注时长；切后台、最小化、挂机发呆或电脑休眠不再虚增时长；跨凌晨切日（默认 04:00）自动将连续学习精确拆分到前后两个学习日；关闭重启与 JSON/ZIP 备份恢复均可完整保留且支持跨机安全合并。
- **代价与已知上限**：前台开启窗口后用户直接离开电脑但不切窗口，最多会多计入一个空闲窗口（`180` 秒）；进程被系统强杀（`SIGKILL` / 断电）时最多丢失最近一个未到落盘周期的 `pending_deltas`（约 `30` 秒）；仅晃动鼠标而不点击/滚动/按键不刷新空闲窗口（防桌面误碰或防休眠软件刷时长）。**重访信号**：当用户需要查看历史每日活跃时长折线图或按模块拆分学习时长（听力/阅读/复习/口语）时，可基于 `study_active_days` 直接查询或扩展按模块维度的明细表；若用户反馈长篇无滚动精读超过 3 分钟被判空闲，再评估开放可配置的空闲阈值。

## Verification

- `cargo test -p english-core study_time` & `stats` & `--test day_boundary_stats`：覆盖输入累加、180s 空闲封顶与纯移动不重置、失焦/隐藏暂停恢复与幂等、时钟回拨与 8 小时休眠封顶、UTC+8 04:00 与 00:00 跨日切分、以及每日目标脱离启发式权重。
- `cargo test -p english-storage --test suite_storage_core` & `--test suite_storage_safety`：覆盖 21 表结构、v6→v7 `.v6.bak` 生成与幂等、v1→v7 仅生成 `.v1.bak`、增量累加与非法日期键拒绝、JSON/ZIP 往返与重复导入 `MAX` 合并、v1–v6 缺字段备份兼容。
- `cargo test -p english-app --test suite_safety_and_state v16_active_foreground_time` & `state_study_time`：覆盖 `Runtime::window_focus` 驱动、`30s` 节流与失败退回重试、重启恢复、过期快照不回退、无 Tokio 退出线程落库、首页浅/深色渲染（`3.0 / 20 分钟`、辅助次数、`learn-active-time-hint` 无越界与渲染零写库）及 v7 21 表导出提示。
- 全仓门禁：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`python3 scripts/verify-workspace-boundaries.py`、Agent Notes 三线门禁与 `cargo test --workspace --locked --no-fail-fast`。
