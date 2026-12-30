# Design

## Context

当前代码事实（已逐行核对源码与依赖 checkout）：

- 今日时长启发式来源在 `crates/core/src/stats.rs:430-510`：`compute_daily_goal_progress_with_boundary(now_ms, profile, reviews, speaking_sessions, shadowing_attempts, unit_progress, word_states, boundary)` 用 `review.elapsed_ms.unwrap_or(15_000).clamp(3_000, 120_000)` 累加复习耗时，再加口语会话 45,000ms/次、跟读 30,000ms/次、今日完成单元 300,000ms/课、进行中单元 120,000ms/课，得到 `DailyGoalProgress.estimated_minutes_today`（`stats.rs:391-403`），并据此算 `minutes_pct`、`overall_pct = (minutes_pct + words_pct) * 0.5` 与 `goal_reached`。全工作区该函数的非测试调用方只有 `crates/app/src/views/learn.rs:23`（`compute_daily_goal_progress` 非测试调用方为 0，`stats.rs:908` 单测调用一次）；`estimated_minutes_today` 只在 `stats.rs` 构造与 `learn.rs:303` 展示处使用。`.agents/notes/implemented/feature/2026-12-26-quick-dictionary-heatmap-and-polish.md:34` 明确记录该时长为启发式估算并把「要求精确前台学习时长计时器」列为重访信号。
- 本地学习日 API 在 `crates/core/src/day_boundary.rs`：`DayBoundary { tz_offset_secs: i32, rollover_hour: u32 }`，`DayBoundary::new` 把 `rollover_hour` 夹到 `0..=23`；`date_from_ms(ts_ms)`、`day_start_ms(date)`（`date` 本地 `rollover_hour:00` 对应的 UTC epoch 毫秒）、`day_start_ms_for_ts`、`date_key_from_ms`（`YYYY-MM-DD` 字符串）均为纯函数。固定偏移下相邻两学习日起始毫秒差恒为 `86_400_000`ms。App 统一来源为 `AppState::current_day_boundary()`（`state.rs:3203`：`chrono::Local::now().offset().local_minus_utc()` + `profile.effective_day_rollover_hour()`）。
- `AppState`（`crates/app/src/state.rs`）持有 `Arc<Mutex<Storage>> storage`、`Arc<tokio::runtime::Runtime> runtime`、`mpsc::Sender<AppEvent> event_tx`、`Option<Waker> waker`。`poll(&mut self, now: f64, tx: &mut Tx) -> bool`（`state.rs:754-900`）目前只在音频播放/录音/TTS/跟读活跃时调 `tx.wake_after(Duration::from_millis(50))`，空闲窗口不自行唤醒；`poll` 内已有调用 `now_utc_ms()` 的先例（880、894 行）。当前代码**不存在** `last_user_interaction_ms` 字段，也没有窗口焦点状态字段。
- `rune`（rev `2f12e32`）真实可用钩子（已核对 `rune-host` 与 `rune-el` 源码，非仅文档猜测）：
  - `rune::App` 有 `.on_window_event(fn(&mut S, &WindowEvent, &mut Tx) -> bool)`（`input/window_event.rs:322`）：在控件路由前于 UI 线程收到全部原生窗口事件，返回 `false` 表示不消费、完全透传给 Rune 控件；`WindowEvent` 变体含 `Key(RawKeyEvent)`（`k.pressed: bool`、`k.repeat: bool`）、`PointerButton { button, pressed, .. }`、`Wheel { .. }`、`Touch { .. }`、`Ime(_)`、`PointerMoved { .. }`、`Focused(bool)` 等，并从 `rune` 根重导出（`rune/src/lib.rs:597`，`full-runtime` feature 已由 `antd-rune` 的 `native-host` 统一启用）。
  - `App` 另有 `.on_focus(fn(&mut S, bool, &mut Tx))`、`.on_visibility(fn(&mut S, bool, &mut Tx))` 与 `.on_quit_cleanup(Duration, fn(&mut S, QuitCleanup, &mut Tx))`；`QuitCleanup::finish(self)` 可从任意线程调用，超时或 drop 也会自动结束等待。
  - 独立无头 `rune::Runtime`（本仓 `crates/app/tests` 统一用 `rune::Runtime::new(state, root_fn, size, rune::Env::default())` 驱动）不经过 `App` 构建器钩子，但支持 `rt.window_focus(bool)` 触发根元素 `El::on_window_focus`（`rune-el/src/el/handlers.rs:412` 文档明确写明「Headless hosts may call `Runtime::window_focus`」），`tx.window_visible()`（`el/tx/window.rs:667`）在帧锁存时由 `live_visible()` 填充（`runtime/frame/latch.rs:655`），`Tx::wake_after_key` / `cancel_wake` 按键去重替换而不累积多个定时器（`el/tx/wake.rs`）。
  - `AppState` 的直接测试习惯（如 `shortcuts.rs` 测试与 `v5_quick_dict_heatmap_polish.rs`）是直接调用 `AppState` 方法并传 `&mut Tx::default()` 或显式时间戳。
- 存储迁移现状（`crates/storage/src/lib.rs`）：`SCHEMA_VERSION` 在 `crates/storage/src/schema.rs:4` 为 `6`（`schema.rs:1-3` 文档注释还残留写着 v5）；`DatabaseExport`（`lib.rs:53-91`）现有 20 张业务表对应字段，多数扩展字段带 `#[serde(default)]`，无 `deny_unknown_fields`。`migrate()`（`lib.rs:135-292`）在事务前依次判断 `current_ver < 2`、`== 2`、`== 3`、`== 4`、`== 5`（均需对应表已存在、`db_path` 是文件、目标备份不存在，先 `PRAGMA wal_checkpoint(PASSIVE)` 再 `std::fs::copy`；`backup_v5_path` 给文件名追加 `.v5.bak`，即 `user-data.db.v5.bak`），随后所有建表/幂等 `ALTER`/`UPDATE`/`normalize_paths_in_tx` 与 `PRAGMA user_version = {SCHEMA_VERSION}` 都在同一个 `unchecked_transaction()` 内提交。注意 `PRAGMA user_version` 是无条件写成当前编译版本常量（旧版本二进制打开新版本库会把它改写回旧版本号，但不会删新表）。
- 备份合并现状：`export_all`（`lib.rs:903`）与 `export_user_data`（`lib.rs:961`）在同一读事务内逐表查询，后者经 `sanitize_user_export` 剥离机器路径并置空 `lexicon_entries`/`wordbooks`/`wordbook_words` 等内置静态表；`export_user_data_zip`（`backup.rs:386`）直接序列化 `export_user_data` 为 `backup.json`。导入经 `import_rows_in_tx`（`backup.rs:681-1005`）在单事务内合并，词态/单元进度等按时间戳裁决且计数取 `MAX`；`ImportBackupReport`（`v2.rs:46`）带 `total_records()` 与 `summary_zh()`。
- 表数 20 的硬编码点（`rg` 实测清单）：测试 `storage_integration.rs:92-128`（`schema_has_v2_tables_index_and_idempotent_migrate` 的精确表名集合 `expected`）、`storage_v4_mistakes_shadowing.rs:46,51,65`（测试名含 `20_tables`、`assert_eq!(SCHEMA_VERSION, 6)`、`assert_eq!(tables.len(), 20)`）、`storage_v5_tts_and_deletion.rs:12,17-30,76,107`（`table_count == 20` 与多处 `schema_version == 6`）、`storage_v6_preferences.rs:12-25,119,166`（`SCHEMA_VERSION == 6`、`tables == 20`、`user_version == 6` 与 `export.schema_version == 6`；`:58` 断言全新安装无 `.v5.bak` 对 v7 仍成立，另需补无 `.v6.bak` 断言）；UI 文案 `crates/app/src/views/stats.rs:18` 写死 `已成功导出完整 v{} JSON 备份（20 张表）：{}`（`crates/app/tests` 中 `rg "张表"` 为 0 匹配）；`README.md` 第 77、165、168 行。`openspec/specs/` 中写死 20 表的既有版本专属历史迁移条款（v3→v4、v4→v5、v5→v6）按仓库历史惯例不逐条改写，当前版本契约由新增 v6→v7 条款承载；`workspace-and-storage` 的 `Full-database JSON export` 与 `sqlite-v4-migration-and-storage` 的 `Backward-compatible full JSON backup export and import` 描述的是「当前导出」通用契约，需 MODIFIED。
- 相邻能力边界：`desktop-ui-workflows` 的 `Today's Plan view` 中的「口语时长」来自 `speaking_duration_ms_today`（`stats.rs:20,118` 按音频 WAV 实测时长汇总），与「学习」首页「今日学习目标」卡的「今日学习时长」不是同一指标，本次不改；`Non-persisted DailyPlan generation` 只管每日学习计划表不落库，`study_active_days` 是学习时长事实表，不违反该条款。CI 门禁要求 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`python3 scripts/verify-workspace-boundaries.py`（禁 `english-core`/`english-storage` 依赖 `rune`，禁 `english-app` 普通依赖或 `src/` 出现 `rusqlite`/`reqwest`/`zip::`）与 Agent Notes 三线脚本通过。

## Goals / Non-Goals

**Goals:**
- 把「学习」首页每日目标的今日时长分子从启发式拼分钟改为可落库、可恢复、跨重启累计的真实前台活跃时间，窗口失焦/最小化/隐藏与超过 180 秒无有效输入的时段严格不计。
- 按 `DayBoundary`（本机时区偏移 + 画像切日小时）精确切分本地学习日，跨切日点区间分段归属，与复习次数等辅助指标共用同一学习日定义。
- 非阻塞与低写放大：UI 线程与渲染闭包零 SQLite、零磁盘写；增量按 30 秒节流且仅 dirty 时批量写库，单事务 UPSERT 防丢增量，失败可重试，退出/失焦尽力落盘。
- SQLite v7 迁移单事务、幂等、自动 `.v6.bak` 备份、老库数据零丢失；JSON/ZIP 备份向后兼容 v1–v6 并按 `MAX` 非回滚合并日活跃数据。
- 公开核心计时逻辑保持纯函数、显式注入 `now_ms` 与 `DayBoundary`，不读系统时钟、不做 `unsafe`、不依赖 `rune`，Windows 与 Linux/macOS 均可直接单测。

**Non-Goals:**
- 不修改连续学习天数（streak）、12 周活跃热力图、今日/本周复习量或 `DailyPlan` 非持久化生成算法（它们继续基于既有行为表聚合，不因为 `study_active_days` 有记录就改变连续天数）。
- 不改今日计划页的「口语时长」或跟读音频时长统计，不做应用级全局键鼠钩子（不监听其他应用或操作系统全局输入），不做屏幕截图/应用名审计等隐私敏感采集。
- 不为升级前的历史日期回填估算的「前台时长」，不追溯改写已落库的历史日 `study_active_days` 行（修改切日小时也不重算历史桶）。
- 不改 `learner_profile` 表结构（仍为 18 列），不改 `DailyGoalProgress` 的词态目标 50% 权重与达标判定结构，不引入新的 Cargo 第三方依赖或修改 `Cargo.toml`/`Cargo.lock`。

## Decisions

### D1：新增独立日活跃表 `study_active_days` 并升 Schema v7（拒绝纯内存与复用画像字段）

- **表结构（`schema.rs` 新增 `pub const MIGRATION_SQL_V7: &str`）**：
  ```sql
  CREATE TABLE IF NOT EXISTS study_active_days (
    study_day TEXT PRIMARY KEY,
    active_ms INTEGER NOT NULL DEFAULT 0 CHECK (active_ms >= 0),
    updated_at INTEGER NOT NULL
  );
  ```
  - `study_day` 存本地学习日 `YYYY-MM-DD` 字符串主键（与 `DayBoundary::date_key_from_ms` 一致），天然去重、按主键 O(log N) 点查/UPSERT；`active_ms` 存整数毫秒（避免浮点累加误差，UI 转分钟时再 `/ 60_000.0`），带非负 `CHECK`；`updated_at` 为 UTC epoch 毫秒。不建任何外键（日桶独立存在，即使导入只有部分日期的备份也不会产生外键冲突），不用 `AUTOINCREMENT`（不产生 `sqlite_sequence` 内部表干扰表数统计），不建冗余二级索引（主键即聚簇查询路径，全表导出按 `study_day ASC` 排序即可）。业务表数从 20 变为 21。
- **对手方案 A「纯内存不落库、每次启动从 0 计时」**：
  - 最强理由：完全满足 2026-12-26 笔记当初的「零新增表」约束，没有任何迁移、备份兼容或表数断言改动，代码量最小、绝无 SQLite 写库失败风险。
  - 否定理由：学习时长目标的核心场景正是「一天内多次打开应用累计达到 20 分钟」——纯内存在每次重启后把已完成时长清零，用户会看到「今日学习时长」倒退、目标永远无法跨重启达成，违背持久化学习指标的基本预期，也不满足跨机备份恢复后当日/历史活跃时长不丢的要求。
- **对手方案 B「复用 `learner_profile` 加一列 JSON 或加一列当日累计字段」**：
  - 最强理由：不增加业务表数量，仍是 20 张表，不需要给新表写备份导出循环，迁移只是 `ALTER TABLE ADD COLUMN`。
  - 否定理由：① 若只加「当日累计 + 当日日期」两个标量列，跨学习日切分时要么丢掉前一日刚积累的时长、要么在跨切日瞬间强行清零，无法保留每日历史供备份合并；② 若加 JSON map 列存所有日期，则每 30 秒都要整行 UPSERT `learner_profile` 并推进/比较其 `updated_at`。实测画像 4 处 SQL 与 `upsert_learner_profile` 有 `WHERE learner_profile.updated_at <= excluded.updated_at` 单调守卫及 `updated_at` 冲突裁决（见 v6 架构笔记）：后台计时写库与用户在设置页改语速/切日并发时，计时写会抬高画像 `updated_at` 导致用户刚改的偏好因时间戳较旧而被拒，或计时闭包持旧画像快照把新偏好覆盖回旧值。日活跃是时序事实数据，必须与配置型单行画像物理分离。
- **对手方案 C「不新增表，继续从既有 `reviews`/`speaking_sessions` 等表聚合更精确的时长」**：
  - 最强理由：连迁移都不需要，所有历史日期立刻有数，零磁盘写入。
  - 否定理由：被动阅读、查词、听示范音等前台学习行为本身不产生 `reviews` 或 `speaking_sessions` 行，聚合逻辑改不出不存在的数据；若为了计时往 `reviews` 或新会话表写「伪学习记录」，会直接污染 FSRS 复习统计、今日复习次数、口语会话计数与错题/连续天数判定。独立日活跃表是唯一能既精确计时又不污染行为记录的方案。

### D2：`migrate()` v6→v7 备份与单事务规则（完全对齐现有 `.v5.bak` 实现）

- 在 `lib.rs` 新增 `fn backup_v6_path(db_path: &Path) -> PathBuf`（复用现有模式：取 `db_path.file_name()` 追加 `.v6.bak` 后 `with_file_name`；对 `user-data.db` 生成的是同目录 `user-data.db.v6.bak`，与测试现有 `dir.path().join("user-data.db.v5.bak")` 命名完全一致）。
- 在现有 `if current_ver == 5 ...` 块后新增：
  `if current_ver == 6 && has_v2_profile && let Some(ref db_path) = self.db_path && db_path.is_file()` 且 `!backup_path.exists()` 时，先 `let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");`（保持现有分支忽略 checkpoint 返回值的写法，或显式 `?`——统一沿用现有 `let _ =` 以免 checkpoint 忙时阻塞升级，随后文件复制 `?` 失败则中止迁移），再 `std::fs::copy(db_path, &backup_path)?`。已存在 `.v6.bak` 时绝不覆盖（保证重跑 `migrate()` 或回滚再升级后备份仍是首次升级前的原始 v6 快照）。
- 在事务内 `MIGRATION_SQL_V4` 等执行之后、`PRAGMA user_version = {SCHEMA_VERSION};` 之前加入 `tx.execute_batch(schema::MIGRATION_SQL_V7)?;`，表创建与版本号写入同一事务提交；全新安装（`current_ver = 0`）直接在一次 `migrate()` 内建齐 21 张表并写 `user_version = 7`，不生成任何 `.v6.bak`。
- `current_ver` 为 `1..=4` 或 `5` 的库直升 v7：沿用既有 `== 2`/`== 3`/`== 4`/`== 5` 分支生成各自源版本 `.vN.bak`（例如 v5 库直升 v7 只生成 `.v5.bak`，不生成 `.v6.bak`），随后统一走末尾事务到 v7。`schema.rs` 顶部过时的 v5 注释同步更新为 v7 说明。新增公开测试辅助不需要写 SQL 在 app 里——测试内直接 `Connection::open` 校验 `PRAGMA user_version`、`PRAGMA table_info(study_active_days)` 与 `sqlite_master` 表数。
- 版本常量与既有测试更新清单（写进 `tasks.md` 逐条勾选）：`SCHEMA_VERSION` 改 `7`；同步 `storage_integration.rs` 精确表集合加入 `"study_active_days"`（21 个表名）、`storage_v4_mistakes_shadowing.rs`（`SCHEMA_VERSION == 7`、表数 21，测试函数名可改为 `fresh_v4_has_21_tables_and_idempotent_migrate` 或保留原名改断言——改为更准确的新名字并更新引用）、`storage_v5_tts_and_deletion.rs`、`storage_v6_preferences.rs` 中全部硬编码 `6`/`20` 断言。注意保留「模拟 v5 库升级」测试夹具中手动重建 v5 列后设 `PRAGMA user_version = 5` 的逻辑不变（它应断言升级到 `SCHEMA_VERSION` 7 且只生成 `.v5.bak` 不生成 `.v6.bak`）。

### D3：前台活跃判定规则与输入事件采集（180 秒阈值 + 预分发 `on_window_event`）

- **常量与状态（放在 `english-core` 新模块 `crates/core/src/study_time.rs`，纯 Rust 无 `rune` 依赖）**：
  - `pub const STUDY_IDLE_TIMEOUT_MS: i64 = 180_000;`（180 秒 = 3 分钟）
  - `pub const STUDY_FLUSH_INTERVAL_MS: i64 = 30_000;`（30 秒节流周期）
  - 跟踪器 `ForegroundStudyTracker` 字段：`focused: bool`（初始 `true`，应用启动默认窗口获得焦点）、`visible: bool`（初始 `true`）、`last_input_ms: i64`（初始化为创建时的 `now_ms`）、`last_tick_ms: i64`（初始化为 `now_ms`）、`active_until_ms: i64`（初始化为 `now_ms + STUDY_IDLE_TIMEOUT_MS`）。
  - 判活跃条件：`self.focused && self.visible` 且当前时刻 `t < self.active_until_ms`（即距最后一次有效输入严格小于 180 秒，180 秒整点恰好截止、不再向后延伸）。
- **有效输入事件集合（外部输入 → 纯信号的映射放 core，接收布尔/枚举信号，不引用 `rune` 类型）**：
  - core 定义轻量枚举 `StudyInputKind { KeyPress, MousePress, Wheel, Touch, Ime }` 与纯映射说明；App 侧薄适配函数把 `rune::WindowEvent` 匹配为 `Option<StudyInputKind>`：
    - `WindowEvent::Key(k) if k.pressed` → `KeyPress`（按键释放 `k.pressed == false` 忽略；自动重复 `repeat` 也算用户按键输入）；
    - `WindowEvent::PointerButton { pressed: true, .. }` → `MousePress`（释放忽略）；
    - `WindowEvent::Wheel { .. }` → `Wheel`（滚动翻页阅读是典型活跃学习行为）；
    - `WindowEvent::Touch { .. }` → `Touch`；
    - `WindowEvent::Ime(_)` → `Ime`（中文/日文输入法选词组合过程也算有效输入）；
    - `PointerMoved`、`PointerEntered`、`PointerLeft`、`ModifiersChanged`、其余手势与生命周期事件 → `None`（不计为新输入）。
  - 显式不把纯 `PointerMoved` 算作有效输入：否则鼠标指针停在触控板/鼠标微抖或用户把鼠标放在桌面上不动只被光标抖动触发，会让 180 秒空闲检测永久失效；键盘、点击、滚轮已覆盖复习、阅读翻页、听写、查词等核心学习动作。
- **180 秒空闲阈值的取舍理由（拍板）**：60 秒对精读一段长文、听一段 1–2 分钟原声或默想答案过于敏感（正常默读 1–2 分钟不动键盘就会频繁断计）；300 秒在用户离开座位而窗口仍留在前台时每次离开最多多算 5 分钟虚增。180 秒与桌面系统常见 3–5 分钟空闲分级一致，兼顾默读/听音频节奏与空闲上限。明确写进规格与 UI 提示：「窗口在前台可见且最后输入/点击后 3 分钟内计为活跃；离开且不切后台时最多把最后输入之后的 3 分钟计入」。所有参数（`180_000`、`30_000`）在代码中为常量，不新增设置页配置项，避免本批再扩画像列。
- **对手方案 A「复用 `handle_global_key`（`AppSpec::on_key`）记录键盘输入」**：
  - 最强理由：只需在现有 `shortcuts.rs` 一行加时间戳、无需研究新钩子，现有测试已直接调用它验证 `Ctrl+K` 等快捷键。
  - 否定理由：`AppSpec` 的 `on_key` 文档明确是「Keys unhandled by the focused control, or every key while nothing has focus」。在听写输入框、AI 定制课输入框、查词输入框里打字时，字符键被 `TextEdit` 正常消费，`handle_global_key` 根本收不到，用户最认真学习听写的时段反而被判为空闲；鼠标点击按钮、滑块拖动也完全不经过该回调。必须换到预分发层。
- **对手方案 B「在根视图各控件分别包一层鼠标/键盘回调」**：
  - 最强理由：只用 `rune::Runtime` 无头测试就能覆盖元素事件树，不碰 `App` 构建器。
  - 否定理由：`AntApp`/`Popover`/`Drawer`/`Modal` 浮层渲染在覆盖层作用域，根容器内部不一定冒泡覆盖所有浮层点击；给几十个视图逐个加回调维护成本极高且漏一处就漏计。`App::on_window_event` 在 `rune` 原生事件循环最前置统一分发前拿到 `Key`/`PointerButton`/`Wheel`/`Touch`/`Ime`，返回 `false` 对控件路由零影响（已核对 `window/host/events/window/mod.rs:414` 对全部窗口事件统一调用钩子）。
- **接线位置（生产零 UI 阻塞，测试直接调纯方法）**：
  - `crates/app/src/lib.rs` `build_app()` 的 `rune::App::new(AppSpec { ... })` 链上追加 `.on_window_event(...)`（观察 `ev` 调 `st.handle_active_study_window_event(ev, now_utc_ms(), &mut ...)`，**恒返回 `false`** 绝不消费事件）与 `.on_quit_cleanup(Duration::from_secs(2), ...)`；窗口焦点用根视图 `El::on_window_focus`（见 D5）而非仅 `App::on_focus`，使 `rune::Runtime::new(state, views::root_view, ...)` 无头测试中的 `rt.window_focus(...)` 与生产共用同一条代码路径。

### D4：区间精确结算、跨 `DayBoundary` 切分与时钟跳变防护算法

不采用「每次 tick 如果当前活跃就把 `now - last_tick` 全部加给今天」的朴素点采样（那样在用户已经空闲 2 分钟后才来 tick 时会把最后 2 分钟空闲误算进去，或在 04:00 切日时把 03:59–04:01 的 2 分钟全塞给新学习日）。改为区间精确结算，纯函数方法（不读系统时钟）：

- `accrue(&mut self, now_ms: i64, boundary: DayBoundary, out: &mut BTreeMap<String, i64>) -> i64`（`out` 为调用方持有的「学习日字符串 → 活跃毫秒增量」累加 map，返回本次新增总毫秒）：
  1. `let t_eff = now_ms.max(self.last_tick_ms);`（时钟回拨时 `t_eff == last_tick_ms`，本步时间差为 0，绝不产生负增量或重复计时）。
  2. 若 `self.focused && self.visible`：`let end = t_eff.min(self.active_until_ms); let seg_end = end.max(self.last_tick_ms);` 否则 `seg_end = self.last_tick_ms`。
  3. 对半开区间 `[self.last_tick_ms, seg_end)` 按学习日循环切分（通常只有 1 段；跨切日点恰好 2 段）：
     - `let cur_day = boundary.date_or_epoch_from_ms(cur);`
     - `let next_start = boundary.day_start_ms(cur_day + chrono::Duration::days(1));`
     - `let piece_end = seg_end.min(next_start);`
     - 若 `piece_end > cur`，把 `piece_end - cur` 累加到 `out[boundary.date_key_from_ms(cur)]`（`date_key_from_ms` 为 `YYYY-MM-DD`）；`cur = piece_end` 继续循环直到 `cur >= seg_end`。
  4. 更新 `self.last_tick_ms = t_eff`；返回本次累加的毫秒总和 `delta_ms`（≥ 0）。
- `record_input(&mut self, now_ms: i64, boundary: DayBoundary, out: &mut BTreeMap<String, i64>)`：先调 `self.accrue(now_ms, boundary, out)` 把「上一次输入到本次输入之间」仍处于空闲窗口内的时长结清，再令 `t_eff = now_ms.max(self.last_tick_ms)`（注意 `accrue` 后 `last_tick_ms` 已是 `t_eff`），设置 `self.last_input_ms = t_eff`、`self.active_until_ms = t_eff.saturating_add(STUDY_IDLE_TIMEOUT_MS)`。不变量：任意时刻 `active_until_ms - last_tick_ms <= 180_000`（输入时刚好等于 180,000，之后 `last_tick_ms` 单调不减而 `active_until_ms` 不变），因此**单段未结算累计上限恒为 180,000ms（3 分钟）**。
- `set_focus(&mut self, focused: bool, now_ms: i64, boundary: DayBoundary, out: &mut BTreeMap<String, i64>)` 与 `set_visible(&mut self, visible: bool, ...)`：先 `accrue(now_ms, ...)`（用旧的前台/可见标志结算切换前时段），再更新标志（失焦/隐藏不重置 `last_input_ms` 也无妨，因为重新聚焦时若距最后输入早已超 180 秒仍按原 `active_until_ms` 判定；重新聚焦本身若伴随点击/按键会触发 `record_input`）。**重新获得窗口焦点不算一次输入事件**（焦点事件只切状态，不重置空闲计时器，避免切窗口来回扫一眼也白得 3 分钟；只有真实键鼠输入才重置）。
- 睡眠/挂起场景自然受控：笔记本合盖睡眠 8 小时后唤醒，`now_ms` 远大于 `active_until_ms` 而 `active_until_ms` 最晚为睡眠前最后一次输入 + 180s，故 `min(now_ms, active_until_ms) - last_tick_ms` 最多补计睡眠前尚未结算的 ≤180 秒空闲窗口，绝不会把 8 小时睡眠算成学习时长。若机器时区偏移改变导致 `boundary.tz_offset_secs` 变化，切分用调用时传入的最新 `boundary`（与 v6 既有统计函数的固定当前偏移约定一致，已知限制写入 Risks）。

### D5：App 侧内存模型、30 秒 dirty 节流落库与事件一致性

- `AppState` 新增字段（可集中在 `crates/app/src/state_study_time.rs` 的 `ActiveStudyRuntime` 子结构体中，`AppState` 持 `pub active_study: ActiveStudyRuntime` 保持 `state.rs` 整洁）：
  - `tracker: ForegroundStudyTracker`（`build` 中以 `now_utc_ms()` 初始化，初始 `focused = true, visible = true`）；
  - `pending_deltas: BTreeMap<String, i64>`（已结算但**尚未派发落库**的各学习日增量，>0 即 dirty）；
  - `persisted_by_day: HashMap<String, i64>`（已确认落库/来自快照的各学习日活跃毫秒基线，只增不减）；
  - `last_flush_attempt_ms: i64`（上次派发周期落库的 `now_ms`）、`flush_in_flight: bool`（周期落库防重入标志）、`last_rendered_bucket: i64`（上次驱动 UI 重绘的 `active_ms_today / 6_000` 桶值）；
  - `is_focused_window: bool`（与 `tracker.focused` 同步的便捷读取或直接用 `tracker.focused`）。
- **今日实时活跃毫秒（UI 读取，纯内存无锁 SQLite）**：
  `today_key = s.current_day_boundary().date_key_from_ms(now_utc_ms)`；`active_ms_today = persisted_by_day.get(&today_key).copied().unwrap_or(0) + pending_by_day.get(&today_key).copied().unwrap_or(0)`，外加未派发但已由 `tracker` 在 `poll` 结算进 `pending_deltas` 的部分——因为 `poll` 每次心跳（1 秒）都会先 `tracker.accrue` 进 `pending_deltas`，UI 在任意一帧读取的数值最多落后一次 `poll`（约 1 秒或下一次输入事件）。派发到后台的批次在收到成功 `AppEvent` 前，**从 `pending_deltas` 取走但尚未确认的部分仍计入内存可见总量**：为此维护 `inflight_deltas: BTreeMap<String, i64>`，今日展示值 = `persisted + pending + inflight` 三项之和（实现时用 `BTreeMap<String, i64>` 三个小 map 求和，每个 map 通常只有 1 个键，成本为纳秒级）。这样派发落库瞬间 UI 数字绝不闪回 0。
- **节流结算与落库流程（`poll` 末尾统一调用 `tick_active_study(now_ms, tx.window_visible(), tx)`）**：
  1. 可见性同步：若 `tx.window_visible() != tracker.visible`，调 `tracker.set_visible(...)` 并累加进 `pending_deltas`（若切为不可见同时派发立即落库，见下）。
  2. 调 `tracker.accrue(now_ms, boundary, &mut self.pending_deltas)` 累加内存增量。
  3. 定时唤醒管理：若当前 `tracker.focused && tracker.visible`，调用 `tx.wake_after_key(ACTIVE_STUDY_WAKE_KEY, Duration::from_millis(1_000))`（常量键如 `WakeKey::new(0xA57E_2026_0001)`；rune 对同 key 去重替换 deadline，不会累积定时器）；否则调用 `tx.cancel_wake(ACTIVE_STUDY_WAKE_KEY)`，保证切后台后 0 唤醒、0 CPU 空转。`dirty` 仅当 `active_ms_today / 6_000` 相对 `last_rendered_bucket` 变化、或跨学习日导致 `today_key` 变化时置 `true`（即 UI 进度数字约每 6 秒最多刷新一次，不触发 60fps 重绘；6 秒恰好是 `{:.1}` 分钟一位小数的最小步进）。
  4. 周期落库条件：`now_ms.saturating_sub(last_flush_attempt_ms) >= STUDY_FLUSH_INTERVAL_MS && !flush_in_flight && !pending_deltas.is_empty()` 时调用 `dispatch_active_study_flush(false)`；启动后首次 `last_flush_attempt_ms` 初始化为启动 `now_ms`，避免启动第 0 秒就触发空写。
- **派发热路径 `dispatch_active_study_flush`（UI 线程只做 O(1) map swap，零 SQL）**：
  - 周期路径若 `flush_in_flight || pending_deltas.is_empty()` 直接返回；立即路径（失焦/隐藏）同样若 `pending_deltas.is_empty()` 直接返回。
  - 用 `std::mem::take(&mut self.pending_deltas)` 把当前待写批次取出放入局部变量，把其克隆存入 `inflight_deltas`（与已有 inflight 同键相加），`flush_in_flight = true`，更新 `last_flush_attempt_ms = now_ms`。
  - 克隆 `Arc::clone(&self.storage)`、`self.event_tx.clone()`、`self.waker.clone()`，在 `self.runtime.spawn` 中执行 `tokio::task::spawn_blocking(move || -> Result<HashMap<String, i64>, String> { ... })`：闭包内 `let st = storage.lock().map_err(|e| e.to_string())?;` 循环对每个 `(day_key, delta_ms)` 调 `st.add_study_active_ms(&day_key, delta_ms, now_utc_ms())`（多键写入可在 Storage 内提供批量接口 `add_study_active_batch(&self, deltas: &[(String, i64)], updated_at_ms: i64) -> Result<HashMap<String, i64>>`，用**同一个 SQLite 事务**一次提交并返回每个写入日的最新 `active_ms` 总值，进一步减少锁持有与 fsync 次数——设计拍板采用这个批量事务 API，避免 2 个学习日各开一事务），事务内 `ON CONFLICT(study_day) DO UPDATE SET active_ms = study_active_days.active_ms + excluded.active_ms, updated_at = MAX(study_active_days.updated_at, excluded.updated_at)`（注意 `DO UPDATE` 中左侧 `study_active_days.active_ms` 指表中旧值，标准 SQLite UPSERT 写法）。随后查询写入涉及的日期的最新行返回 `day -> (active_ms, updated_at)`。
  - 回传 `AppEvent::StudyActiveTimeFlushed { result: Result<Vec<(String, i64, i64)>, String>, flushed_deltas: Vec<(String, i64)> }`（或在事件内携带 `flushed_deltas` 与 `new_totals`；失败时也把 `flushed_deltas` 带回 UI 以便归还），发事件后调用 `waker()` 唤醒 UI 立即消费事件（与 `state.rs` 既有后台任务回传模式一致）。
  - `apply_event` 收到 `StudyActiveTimeFlushed`：
    - 从 `inflight_deltas` 中按 `flushed_deltas` 逐键减去对应数值（减到 0 移除键）并置 `flush_in_flight = false`；
    - 成功时把返回的 `new_totals` 按 `entry(day).and_modify(|cur| *cur = (*cur).max(total)).or_insert(total)` 合并进 `persisted_by_day`（因 DB 端对同一学习日只做正增量累加，`MAX` 合并天然防旧响应回滚）；UI 展示值 `persisted + pending + inflight` 在减去 inflight 前后数学恒等（不跳变）；
    - 失败时（SQL 错误或 `JoinError`）把失败的 `flushed_deltas` 逐项加回 `pending_deltas` 以便下一个 30 秒周期重试，并通过 `self.logger.error(...)` 记录错误；不在 UI 弹频繁打断学习的错误横幅（计时后台落库有重试自愈能力，仅日志告警，符合安静的本地统计定位）。
- **启动与刷新加载基线（不在渲染中查库）**：
  - `AppState::build` 已经在窗口创建前同步执行了 `Storage::open_with_user_dir` + `migrate()`，允许在同一处顺带读一次 `get_study_active_ms(today_key)` 初始化 `persisted_by_day`（与 `build` 已同步读 `input_device_id`、加载种子 JSON 同级，无新增 UI 线程运行期 SQL）。
  - `refresh_all` 的 `spawn_blocking` 快照闭包（`state.rs:1976` 起）增加读取 `st.list_study_active_days()`（或最近 366 天，全量日记录量极小：一年仅 365 行，直接全量读取按主键排序返回 `Vec<StudyActiveDay>`），放入 `AppSnapshot.study_active_days`；`apply_event` 处理 `SnapshotLoaded` 时对每个非当前 inflight 冲突项用 `MAX` 合并进 `persisted_by_day`（若快照值小于当前 `persisted_by_day` 视为旧快照忽略；由于快照可能包含本次会话刚写入的最新值而本地 inflight 尚未确认，合并公式安全保证 `persisted` 只前进不倒退）。备份导入成功后的 `refresh_all` 也会自动把合并后的更大日活跃值带回内存。
- **焦点、可见性与退出兜底**：
  - 根视图 `views/mod.rs` 的 `root_view` 在返回的根 `El` 上挂 `.on_window_focus(|st: &mut AppState, focused: bool, _tx: &mut rune::Tx| { st.set_active_study_focus(focused, now_utc_ms()); })`。`set_active_study_focus` 幂等（若 `focused == tracker.focused` 直接返回），切换时先按旧状态 `accrue` 再改 `tracker.focused`；当变为 `false`（失焦）且 `!pending_deltas.is_empty()` 时立即调用 `dispatch_active_study_flush`（置 `in_flight` 逻辑同上，不阻塞 UI）。可见性变化（最小化/隐藏）由 `poll` 内 `tx.window_visible()` 驱动，检测到变为 `false` 时同样立即派发落库。
  - 退出清理在 `lib.rs` `.on_quit_cleanup(Duration::from_secs(2), |st, cleanup, _| { st.flush_active_study_on_quit(cleanup); })`：`flush_active_study_on_quit` 先在 UI 线程调 `tracker.accrue(now_utc_ms(), ...)` 把最后一小段累计进 `pending_deltas`（若当前仍 focused 且未超 180s 空闲），合并任何在途 `inflight` 信息无需特殊处理（在途批次由 SQLite `Mutex` 串行保护，退出线程拿同一把 `storage` 锁时一定排在在途写之后执行，增量加和不会互相覆盖），用 `std::mem::take` 取走全部 `pending_deltas`，克隆 `Arc<Mutex<Storage>>`，`std::thread::spawn(move || { if !batch.is_empty() { if let Ok(st) = storage.lock() { let _ = st.add_study_active_batch(&batch, now_utc_ms()); } } cleanup.finish(); })`——直接用普通 `std::thread` 而非 tokio，避免退出阶段 tokio runtime 关闭导致任务不再调度；2 秒超时兜底保证任何极端 SQLite 锁占用都不会卡死 Windows 关机/退出（`QuitCleanup` 超时自动完成）。
- **对手方案「每次输入事件或每 1 秒心跳都直接 `spawn_blocking` 写 SQLite」**：
  - 最强理由：内存与 DB 几乎实时一致，崩溃丢数据窗口最小，不需要维护 `pending`/`inflight` 双表和失败回并逻辑。
  - 否定理由：键盘打字一秒可达 5–10 次、鼠标连续点击更密，每次都起后台线程抢 `Arc<Mutex<Storage>>` 会与复习评分、词态保存、快照加载争抢同一把全局存储锁，造成后台任务排队与 UI 状态刷新延迟；SQLite WAL 每秒多次小事务 fsync 也不必要（30 秒 + dirty + 失焦/退出兜底已经把最大丢失窗口限制在约 30–60 秒，对「每日目标学习分钟数」精度绰绰有余，崩溃最多损失不到 1 分钟进度）。

### D6：`DailyGoalProgress` 与「学习」首页口径一致性

- `DailyGoalProgress`（`stats.rs:390`）把 `estimated_minutes_today: f32` 改名为 `active_minutes_today: f32`（其余字段名 `reviews_today`、`speaking_today`、`units_touched_today`、`target_minutes`、`minutes_pct`、`words_practiced_today`、`target_new_words`、`words_pct`、`overall_pct`、`goal_reached` 保持不变；`minutes_pct` 名字保留，语义明确为「今日时长分钟进度百分比」）。
- 函数签名演进（全仓只有 `learn.rs:23` 和 `stats.rs` 单测两处非定义调用点，改动面极小，直接更新调用方比保留一套「继续算启发式」的旧签名更清晰，避免未来误调回旧估算）：
  - `compute_daily_goal_progress(now_ms, profile, reviews, speaking_sessions, shadowing_attempts, unit_progress, word_states, active_ms_today_ms: i64)` 委托 `compute_daily_goal_progress_with_boundary(..., active_ms_today_ms, DayBoundary::UTC)`（新加参数放在 `boundary` 前，保持 v6 笔记约定「`boundary` 固定作为最后一个参数」；给 `compute_daily_goal_progress` 加单行理由注释的 `#[allow(clippy::too_many_arguments)]`，`compute_daily_goal_progress_with_boundary` 沿用现有 allow）。
  - `compute_daily_goal_progress_with_boundary(..., word_states, active_ms_today_ms: i64, boundary: DayBoundary)` 内部：
    - `let active_minutes_today = (active_ms_today_ms.max(0) as f32) / 60_000.0;`
    - `minutes_pct = (active_minutes_today / target_minutes as f32 * 100.0).clamp(0.0, 100.0)`；
    - `overall_pct = ((minutes_pct + words_pct) * 0.5).clamp(0.0, 100.0)`、`goal_reached = minutes_pct >= 100.0 && words_pct >= 100.0` 公式不变；
    - **彻底删除** `review_ms_sum`、`45_000`、`30_000`、`300_000`、`120_000` 启发式加权计算（可保留 `units_touched_today` 字段计算供路线图/摘要使用，但它不再参与分钟估算——确认 `units_touched_today` 现有单测断言 `== 1` 保留该字段计算逻辑不变）；
    - `reviews_today`、`speaking_today`（`speaking_sessions_today + shadowing_attempts_today`）、`words_practiced_today` 全部保留原有基于各自记录时间戳与同一 `boundary.date_from_ms(...) == today` 的统计逻辑不变。
- 既有单测 `shadowing_summary_and_daily_goal_progress_compute_accurately`（`stats.rs:908` 断言 `minutes_pct == 100.0`）改造为显式传入达到目标的 `active_ms_today_ms` 验证新公式，并新增反向断言：复习/单元/口语记录齐全但 `active_ms_today_ms = 0` 时 `minutes_pct == 0.0` 且 `goal_reached == false`、`reviews_today` 等辅助计数不变。
- UI（`crates/app/src/views/learn.rs`）：
  - `goal` 计算传入 `s.today_active_study_ms(now_utc_ms())`（`&self` 纯内存读取）；显示 `{:.1} / {} 分钟`（`goal.active_minutes_today`、`goal.target_minutes`）与 `Progress::new(goal.minutes_pct)`；保留 `"今日复习 {} 次 · 开口/跟读 {} 次"` 文本与数值来源不变。
  - 在左半列（`learn.rs:290-324` 的 `Col` 内）辅助行下方新增一行小号说明 `text("前台活跃计时：切后台或超 3 分钟无输入/点击不计时")`，挂固定 key `"learn-active-time-hint"`、`.font(theme.font_sm())`、`.color(theme.color_text_tertiary)`、`.w_full()`（遵守笔记中 `col` 内文本 `.w_full()` 防横向撑破的不变量），放在 `.col()` 纵向布局内不挤占右侧按钮宽度。
  - 不在视图渲染闭包里调用 `storage.lock()`（视图只读 `AppState` 内存字段，遵守 `desktop-ui-workflows` 非阻塞契约）。
- 历史日期口径：升级前没有 `study_active_days` 行的日期查出来 `active_ms` 为 0；升级当天的计数从本次运行开始累计（不回填）。因为每日目标只展示「今日」，用户升级后会看到真实的 0 起步实时增长，而不是由点几下复习虚增出来的分钟数。

### D7：备份兼容、合并 SQL 与 `export_all` 21 表契约

- 新增领域行类型放 `english-core`（`src/study_time.rs`）：`#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] pub struct StudyActiveDay { pub study_day: String, pub active_ms: i64, pub updated_at: i64 }`（`Serialize`/`Deserialize` 用现有 serde 依赖；不含 `chrono` 类型以便 JSON 直接可读）。放在 core 而非 storage 可避免 `english-core` 反向依赖 storage，符合分层方向（`storage` 已依赖 `core`）。
- `DatabaseExport` 末尾新增：
  `#[serde(default)] pub study_active_days: Vec<StudyActiveDay>`。
  - `export_all` 与 `export_user_data` 在各自只读事务内调 `query_all_study_active_days(&tx)?` 填充并按 `study_day ASC` 排序；`export_user_data` 的 `study_active_days` 属于用户个人学习数据，**保留导出**（不像静态词书那样置空），且内容只有日期字符串与整数，不含任何机器路径或凭据。
  - `export_user_data_zip` 与 `import_backup_zip` 因复用 `export_user_data` 与 `DatabaseExport` 反序列化自动携带/读取该数组，无需改 ZIP 条目白名单（ZIP 内仍只有 `backup.json` 与 `audio/...`，不会触发 `add-external-audio-backup-option` 关心的 ZIP 条目结构变动）。
- 存储公开方法（`english-storage` 实现，放 `lib.rs` 或新 `src/study_time.rs` 模块挂 `impl Storage`）：
  - `pub fn add_study_active_batch(&self, deltas: &[(String, i64)], now_ms: i64) -> Result<HashMap<String, i64>>`：过滤 `delta_ms > 0` 的项，用 `NaiveDate::parse_from_str(day, "%Y-%m-%d")` 严格校验日期格式合法（非法键返回 `StorageError::Invalid...` 或参数错误，不写入脏键），在单个 `unchecked_transaction()` 内执行 `INSERT INTO study_active_days (study_day, active_ms, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(study_day) DO UPDATE SET active_ms = study_active_days.active_ms + excluded.active_ms, updated_at = MAX(study_active_days.updated_at, excluded.updated_at)`，随后在同一事务查出这些天的最新 `(study_day, active_ms)` 返回后提交；全部 `delta_ms <= 0` 时直接返回空 map 不开写事务。
  - `pub fn get_study_active_ms(&self, study_day: &str) -> Result<i64>`：无主键行返回 `Ok(0)`，有行返回非负 `active_ms`。
  - `pub fn list_study_active_days(&self) -> Result<Vec<StudyActiveDay>>`：按 `study_day ASC` 返回全部行（导出、快照与测试共用）。
  - 备份导入合并（在 `backup.rs::import_rows_in_tx` 末尾与其他 upsert 同事务调用）：对 `export.study_active_days` 中的行先校验 `study_day` 合法且 `active_ms >= 0`（非法行跳过或报错——拍板跳过非法日期/负值行以免破坏整包合并事务，并在测试覆盖），执行 `INSERT INTO study_active_days (...) VALUES (...) ON CONFLICT(study_day) DO UPDATE SET active_ms = MAX(study_active_days.active_ms, excluded.active_ms), updated_at = MAX(study_active_days.updated_at, excluded.updated_at)`（**禁止** `INSERT OR REPLACE`、禁止求和累加——备份行是累计快照，求和会在重复导入时翻倍）。`ImportBackupReport` 新增 `pub study_active_days: usize`（默认 0），累加本次处理的有效行数（与现有报告计数语义一致，代表处理的记录条目数），纳入 `total_records()`，并在 `summary_zh()` 非空时追加 `format!("{} 天活跃时长", self.study_active_days)`（放在「学习画像已恢复」之前）。
  - `BackupScope::UserData` 与 `Full` 的 JSON 都 `schema_version = SCHEMA_VERSION = 7`；`backup.rs::validate_export_version` 的 `schema_version > SCHEMA_VERSION` 上限检查不变，v1–v6 自然通过版本检查。

## Risks / Trade-offs

- [窗口留在前台但用户离开电脑时最多多计最后输入后的 180 秒空闲窗口，或纯被动阅读超过 3 分钟不点不滚导致计时暂停] → 在首页口径文案中如实写明「超 3 分钟无输入/点击不计时」，同时把滚轮滚动与触摸也列为有效输入覆盖阅读翻页场景；180 秒把单次离开虚增严格封顶在 3 分钟内，优于无限挂起计时。
- [纯鼠标悬停移动不计活跃导致用户仅晃鼠标翻视线不点击的极端阅读姿势被暂停] → 刻意取舍并写进 Decision D3 与 Risks：防止光标抖动让离开电脑时的计时永远不停；用户正常阅读伴随滚轮或点击即恢复连续计时（恢复后中间停顿 ≤180s 部分按区间自然连续，不会重复加）。
- [崩溃或强制结束进程丢失最近最多约 30 秒（外加尚未触发 `poll` 的几秒）未落库增量] → 用 `in_flight` + 失焦/隐藏立即落库 + `on_quit_cleanup` 线程同步落库把正常退出/切后台丢失降为 0；崩溃残余上限约 30 秒，且 DB 采用按日加和 UPSERT 不会写坏已有值。
- [旧版 v6 二进制打开 v7 数据库会把 `PRAGMA user_version` 写回 6（现有 `migrate()` 末尾无条件写当前常量所致），`study_active_days` 表虽不被删除但处于「版本号 6 含额外表」状态] → 写入回滚说明与风险文档：回滚后 `study_active_days` 数据原样保留在库中，重新升级回 v7 二进制时 `CREATE TABLE IF NOT EXISTS` 幂等且 `.v6.bak` 已存在不覆盖，历史日活跃记录完整恢复；若需完整回退到无额外表状态，使用首次升级自动生成的 `user-data.db.v6.bak`（注意备份点之后的其他新学习记录也不在 `.v6.bak` 中，需先自行导出备份）。
- [`compute_daily_goal_progress*` 增加参数并改名 `estimated_minutes_today` 字段导致外部/测试编译错误] → 已核实全工作区调用点仅 `learn.rs` 与 `stats.rs` 单测，任务清单中明确 `rg` 全仓校验无残留旧字段名/旧签名调用，并跑 `cargo clippy --workspace --all-targets --locked -- -D warnings`。
- [晚到快照或并发后台任务把内存中较新的当日活跃基线覆盖回旧值，或失败重试造成重复加和] → `persisted_by_day` 与快照一律按 `MAX` 合并；运行时增量用「派发时 take、成功仅更新基线、失败才把同批 `flushed_deltas` 原样归还 `pending_deltas`」，重试只补未成功落库的增量；批量 UPSERT 在单事务内执行，失败整批回滚所以不会出现半批成功却重试整批的重复计数。
- [修改 `day_rollover_hour` 或夏令时切换后历史桶与新时段切分标准不一致] → 明确「切日配置只对修改后新结算的时段生效，不回算已落库行」，与既有 v6 笔记中 DST 固定偏移限制的已知边界一致并互链记录。

## Migration Plan

1. **分阶段实施（按依赖顺序，每步带测试）**：
   - 第一步：`english-core` 新增 `study_time.rs` 纯计时器与 `StudyActiveDay` 类型、`lib.rs` 导出，改造 `stats.rs` 的 `DailyGoalProgress` 与 `compute_daily_goal_progress*`，配齐纯函数单测（180s 截止、三种输入重置、鼠标移动不重置、失焦/隐藏暂停、跨 04:00 与 00:00 切日精确切分、时钟回拨/睡眠前跳防护）。
   - 第二步：`english-storage` 升 `SCHEMA_VERSION = 7`、新增 v7 SQL 与 `.v6.bak` 迁移分支、`DatabaseExport`/`export_all`/`export_user_data` 新数组、`add_study_active_batch`/`get_study_active_ms`/`list_study_active_days`、`import_rows_in_tx` 的 `MAX` 合并与 `ImportBackupReport` 字段；同步更新所有写死 `6`/`20` 的旧测试并新增 v7 迁移/备份测试。
   - 第三步：`english-app` 接入 `AppState` 跟踪器与三个 map、`on_window_event`/根 `on_window_focus`/`on_quit_cleanup` 钩子、`poll` 1 秒键控唤醒与 30 秒节流 `spawn_blocking`、快照基线合并、`learn.rs` 展示与口径提示、`stats.rs` 导出文案 21 张表；配齐直接方法单测、`rune::Runtime` 无头焦点/渲染测试与节流泵事件集成测试。
   - 第四步：更新 README 第 77、165、168 行及相关版本/表数表述；按 Agent Notes 契约新开互链 `implemented/feature` 笔记说明从「零新增表 + 启发式估算」转向「v7 日活跃表 + 前台真实计时」的决策翻转（旧笔记 `## Decision` 不改写成反面，仅原地更新现行 schema 版本指针或加互链说明），同步 `2026-12-28-local-day-boundary-rate-split-and-profile-v6.md` 的现行 schema 事实（如适用）并当场审计重叠笔记，跑三线笔记脚本。
   - 第五步：全仓 `fmt`/`clippy`/`boundaries`/`cargo test` 与 OpenSpec 严格校验通过后，按项目归档规则同步 `openspec/specs/` 并归档变更。
2. **升级执行路径（用户侧零操作）**：应用启动 `AppState::build` 调 `Storage::migrate()` 自动完成：若当前库为 `user_version = 6` 且 `study_active_days` 尚不存在，先在事务外 `PRAGMA wal_checkpoint(PASSIVE)` 并复制生成 `user-data.db.v6.bak`（已存在则不覆盖），再在单个事务内创建 `study_active_days` 表并写 `user_version = 7`。迁移失败则事务回滚，`user_version` 与数据保持原状，`.v6.bak` 可用于手工恢复。随后 `on_setup` 的 `refresh_all` 在后台加载日活跃基线到内存，首页立即从实时计时值开始展示。
3. **回滚策略**：
   - **代码级回滚到 v6 二进制（保留学习数据优先）**：直接用旧 v6 二进制打开原库——它忽略 `study_active_days` 表，其余 20 张表照常读写；注意既有 `migrate()` 会把 `user_version` 写回 6，但 `study_active_days` 表及行不会被删除。日后再换回 v7 二进制时 `CREATE TABLE IF NOT EXISTS` 不丢行、已有 `.v6.bak` 不被覆盖，所有已记录的前台时长自动恢复可见；唯一代价是运行在旧 v6 二进制期间不记录前台时长。提醒用户如需回滚后保持数据库「严格 20 表 / `user_version` 语义纯净」，可在回滚前先用 v7 导出个人 JSON 备份留存（注意旧 v6 代码的 `validate_export_version` 会拒绝 `schema_version = 7` 的 JSON，所以跨版本回滚恢复以 `.v6.bak` 文件快照为准）。
   - **文件级回滚到升级前状态（接受丢弃升级后写入数据）**：关闭应用后用同目录 `user-data.db.v6.bak` 覆盖回 `user-data.db`（并清理旧 `-wal`/`-shm` 文件），即可回到升级前的 v6 20 表状态。
