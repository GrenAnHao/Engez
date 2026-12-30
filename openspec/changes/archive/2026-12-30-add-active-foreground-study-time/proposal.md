# Proposal

## Why

当前「学习」首页「今日学习目标」中的「今日学习时长」并非真实计时：核心聚合函数按当日复习耗时（缺省 15 秒、夹在 3–120 秒）加口语 45 秒/次、跟读 30 秒/次、已完成单元 300 秒/课、进行中单元 120 秒/课拼出启发式估算分钟数，导致纯阅读/精听/查词等真实前台学习时间被漏记，而零星点击几张复习卡反而虚增时长。公开审计 Issue [GrenAnHao/Engez#2](https://github.com/GrenAnHao/Engez/issues/2) 已把「精确前台学习时长」列为产品体验演进方向；原有「零新增表 + 启发式估算」决策笔记也明确写明当用户需要精确前台计时器时重访。现在升级为持久化、可恢复、非阻塞的真实前台活跃计时，且口径透明、跨本地学习日准确切分。

## What Changes

- **前台真实活跃计时口径（默认拍板，无需中途询问）**：仅当应用窗口处于前台（有窗口焦点且未最小化/隐藏）且距最后一次有效用户输入不超过 **180 秒（3 分钟）** 时计为活跃；有效输入包括键盘按下（含输入法组合输入）、鼠标按键按下、滚轮滚动与触摸接触，**不含**纯鼠标悬停移动与按键释放。窗口失焦、最小化或隐藏立即停止累计；超过 180 秒无有效输入后在第 180 秒处精确停止累计，多出的等待时长不计入。采用区间精确结算，睡眠/系统时钟前跳最多只结算空闲窗口内剩余部分（单段不超过 180 秒），时钟回拨产生 0 增量绝不重复计时。
- **跨学习日切分**：按当前学习日切日规则（本机时区偏移 + 学习画像的切日小时偏好，默认凌晨 4 点、`0..=23` 可配）把活跃时段切分到本地学习日（`YYYY-MM-DD`），跨切日点的单段按时长比例切分到前后两个学习日；若用户在设置页修改切日小时，新的归属从修改后累计的时段生效，已落库的日活跃行不追溯重算。
- **Schema v7 轻量日活跃表（业务表 20 → 21）**：新增 `study_active_days` 表（`study_day TEXT PRIMARY KEY` 本地学习日字符串、`active_ms INTEGER NOT NULL DEFAULT 0 CHECK (active_ms >= 0)` 累计活跃毫秒、`updated_at INTEGER NOT NULL` 最近更新时间戳，不建外键、无 `AUTOINCREMENT`）。数据库结构版本从 `6` 升至 `7`：当 `user_version = 6` 且含画像表时，按既有 `.v5.bak` 同款机制先 `PRAGMA wal_checkpoint(PASSIVE)` 再在不存在时复制生成 `<db>.v6.bak`，随后在单个事务内 `CREATE TABLE IF NOT EXISTS` 建表并写入 `PRAGMA user_version = 7`；重复迁移幂等、不覆盖已有 `.v6.bak`。v1–v5 旧库直升 v7 沿用各自源版本的 `.v1.bak`–`.v5.bak` 惯例，不额外生成 `.v6.bak`，原有 20 张表数据逐行保留。
- **备份导出/导入与合并兼容**：备份导出结构新增带 `#[serde(default)]` 的 `study_active_days` 数组；个人用户备份 JSON（含完整 ZIP 内的 `backup.json`）与内部全表导出 `export_all` 均包含日活跃记录（`export_all` 覆盖全部 21 张业务表）。兼容导入 `schema_version` 为 1–6 的旧 JSON 备份：缺少该数组时按空数组默认处理且**绝不清空目标机已有日活跃记录**；导入合并按学习日主键对 `active_ms` 取 `MAX`（幂等、重复导入不累加翻倍、旧备份绝不回滚本机更长的活跃时长），仍在导入前 `.pre-import.bak` 快照与单事务合并保护内执行，不含 API Key 或机器路径。导入报告补充日活跃天数统计。
- **非阻塞节流持久化与退出兜底**：UI 线程只做纯内存区间累计；窗口前台可见时用可替换的键控定时唤醒（`wake_after_key`）保持约 1 秒低频心跳并在失焦/隐藏时取消唤醒，保证被动阅读不操作也能按 30 秒周期结算。每 **30 秒且存在未落库增量（dirty）** 时在 `tokio::task::spawn_blocking` 中执行按日增量的原子加和 UPSERT（`active_ms = active_ms + delta`），带 `in_flight` 防重入；派发时取走当前待写增量，落库失败把该批次合并回待写表下轮重试、成功不回滚期间新产生的增量。窗口失焦/隐藏及退出清理（`on_quit_cleanup`，独立线程执行、预算 2 秒）立即做最佳努力后台落库。渲染闭包与 UI 事件回调中严禁同步执行 SQLite。
- **每日目标时长指标替换启发式估算**：每日目标进度中的今日分钟分子与分钟完成百分比改用该学习日真实前台活跃毫秒（负值夹为 0），综合完成度仍按「分钟进度与词态进度各占 50%」计算、双项均达 100% 判达标；今日复习次数、今日开口/跟读次数、今日词态词数等辅助指标仍按同一本地学习日从既有复习/口语/跟读/词态记录统计，口径互不混淆。升级前没有活跃记录的历史时段不回填伪造时长（升级后从 0 起真实计时，历史日无活跃记录按 0 处理）；连续学习天数、12 周热力图与 `DailyPlan` 非持久化生成规则均保持不变，今日计划页的「口语时长」（音频会话实测时长）也保持不变。
- **UI 展示与文档/笔记同步**：「学习」首页「今日学习目标」卡继续展示「今日学习时长」与「当前 / 目标 分钟」进度条及「今日复习 X 次 · 开口/跟读 Y 次」辅助行，数值改取实时前台活跃分钟（含尚未落库的内存增量），并新增明确口径说明文案（标明前台活跃计时、超过 3 分钟无输入/点击或切后台不计时）与可选的字数/长度稳定样式；导出成功提示中的写死「20 张表」改为「21 张表」。同步更新 README 的 SQLite 版本、20 表、`.v5.bak`、表数断言相关说明，并按 Agent Notes 契约新开互链的 `implemented/feature` 笔记替代旧「零新增表 + 启发式估算」边界（不翻转改写旧笔记的 `## Decision`），当场审计相关活跃笔记。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `sqlite-v4-migration-and-storage`: 新增 SQLite v6→v7 无损迁移（`.v6.bak` 检查点备份、`study_active_days` 建表、业务表 20→21、单事务与幂等）与日活跃增量写入/查询持久化 API 要求；更新个人 JSON 备份导出导入契约到当前版本 7、兼容 v1–v6 缺字段备份并定义日活跃记录 `MAX` 非回滚合并。
- `srs-core-and-daily-plan`: 新增前台活跃时长定义（前台可见 + 180 秒输入空闲阈值、有效输入边界、时钟跳变防护）与按 `DayBoundary` 本地学习日切分的区间归属契约；新增每日目标分钟进度改用真实前台活跃时长、辅助次数指标保持同一学习日口径的要求（主 spec 原无启发式估算条款，故用 ADDED）。
- `v2-desktop-ux-and-navigation`: 新增「学习」首页每日目标卡展示真实前台活跃时长、明确口径说明、与同学习日复习/口语辅助次数一致以及非阻塞后台落库更新的外部可观察要求。
- `workspace-and-storage`: 更新内部 `export_all` 全表导出条款，使其覆盖新增日活跃表后的全部 21 张业务表（原「其余 13 张共 20 张」表述需同步，MODIFIED 原标题）。

## Impact

- **`crates/core`**（纯逻辑、零 UI/rune 依赖、不加 `Cargo` 依赖）：新增前台活跃计时纯状态机模块（如 `study_time.rs`：`ForegroundStudyTracker` 与按 `DayBoundary` 切分的增量累计结构，导出 180 秒空闲阈值与 30 秒落库周期常量）；`stats.rs` 的 `DailyGoalProgress` 分钟字段改为 `active_minutes_today` 并由传入的当日活跃毫秒驱动，`compute_daily_goal_progress` / `compute_daily_goal_progress_with_boundary` 增加 `active_ms_today_ms: i64` 参数（保持 `boundary` 最后并保留单行理由的 `too_many_arguments` allow），删除启发式拼分钟公式；同步更新核心既有单测并新增纯计时测试文件。
- **`crates/storage`**（无 `rune` 依赖、`#![forbid(unsafe_code)]` 不变）：`schema.rs` 的 `SCHEMA_VERSION = 7`、新增 v7 建表 SQL 常量与注释更新；`lib.rs` 新增 `.v6.bak` 路径助手与 `current_ver == 6` 备份分支、`DatabaseExport.study_active_days`（`#[serde(default)]`）、`export_all` / `export_user_data` 导出、日活跃写入/读取公开方法与新领域行结构；`backup.rs` 的 `import_rows_in_tx` 增加按学习日 `MAX` 合并；`v2.rs` 的 `ImportBackupReport` 增加日活跃计数字段并纳入总数与中文摘要；同步修正 `storage_integration.rs` 表集合、`storage_v4_mistakes_shadowing.rs`、`storage_v5_tts_and_deletion.rs`、`storage_v6_preferences.rs` 中写死的 `SCHEMA_VERSION = 6` / `6` / `20` 断言并新增 v7 迁移与备份合并集成测试。
- **`crates/app`**：新增 `state_study_time.rs`（或在 `state.rs` 中实现）承载 `AppState` 内存跟踪器、持久化基线/待写增量映射、30 秒节流派发与 `AppEvent` 回传合并；`lib.rs` 的 `build_app()` 链接 `App::on_window_event`（观察有效输入，恒返回 `false` 透传）、`App::on_quit_cleanup` 等钩子；`views/mod.rs` 根元素挂 `on_window_focus`（支持原生与无头 `Runtime::window_focus`）；`state.rs` 的 `poll` 接入可见性同步、1 秒键控唤醒与节流落库检查，启动快照/刷新加载日活跃基线并传入 `refresh_all` 的 `spawn_blocking`；`views/learn.rs` 改用 `active_minutes_today` 并加口径说明，更新 `views/stats.rs` 导出文案「21 张表」；`crates/app/Cargo.toml` 不改普通依赖（测试可使用既有 dev-dependency `rusqlite`/`tempfile` 校验原始库文件）。
- **测试、文档与治理**：新增 `english-storage` v7 集成测试与 `english-app` 前台计时/节流/焦点/UI 测试（注意本仓 Linux 容器可跑 `english-core`/`english-storage`，`english-app` 全量测试仍在 Windows CI 或配置 GStreamer sysroot 的本环境验证，任务中写明对应验证命令）；同步 README 第 77、165、168 行附近的 v6/20 表/v1–v5/`.v5.bak` 表述与相关 Agent Notes（新建互链笔记 + 原地同步现行 schema/版本事实 + 当场审计重叠笔记并通过三线校验脚本）；实施完成后同步 `openspec/specs/` 主规格并归档。
