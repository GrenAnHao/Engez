# Spec Delta

## MODIFIED Requirements

### Requirement: Backward-compatible full JSON backup export and import
系统 SHALL 导出 `schema_version` 等于当前数据库结构版本（当前为 7）的个人用户数据备份 JSON（个人数据备份范围），包含扩展错题字段、跟读记录与按本地学习日记录的日活跃时长数组 `study_active_days` 等用户表数组；完整 ZIP 备份内的 `backup.json` 使用同一导出内容。系统 SHALL 兼容导入 `schema_version` 为 1–6 的旧 JSON 备份，用合理默认值补全缺失字段与数组；日活跃记录导入按本地学习日主键对活跃毫秒取 `MAX` 合并且绝不覆盖为更小值。导入保留目标机已挂载的外部词典路径并遵守导入前快照契约，UI 导出状态显示当前结构版本、21 张表或对应记录数量与文件路径，导出内容不含凭据或机器路径。

#### Scenario: Importing a legacy v2 or v3 backup succeeds with defaults
- **WHEN** a user imports a JSON backup exported from schema version 2 or 3 that omits v4 mistake columns and `shadowing_attempts`
- **THEN** the system restores all prior records intact, defaults omitted mistake metadata (`occurrence_count = 1`, `correct_streak = 3` if resolved else `0`), initializes an empty shadowing history, and passes validation

#### Scenario:  Exporting a v4 database round-trips all v4 fields
- **WHEN** 从 schema version 4 数据库无损迁移至当前 schema 后导出备份 JSON 并合并恢复到全新数据库
- **THEN** 导出的 JSON 报告 `schema_version` 等于当前数据库结构版本（7，而非停留在 4），完整保留 v4 扩展错题归因/连对字段和 `shadowing_attempts` 记录并可在恢复后完整读取

#### Scenario: Importing v5 or v6 backups without active-day array keeps local active days
- **WHEN** 目标机已有本地学习日为 `2026-12-28`、活跃毫秒为 120000 的日活跃记录，用户导入一份 `schema_version` 为 6（或 1–5）且不含 `study_active_days` 字段的 JSON 备份
- **THEN** 导入成功且不为该缺失字段报错，目标机原有的 `2026-12-28` 日活跃记录保持 120000 毫秒不被清空，导出的新备份重新包含 `study_active_days` 数组

#### Scenario: Active-day import merges by maximum and never double-counts or rolls back
- **WHEN** 本机 `study_active_days` 中 `2026-12-28` 的活跃毫秒为 3600000、`2026-12-29` 尚无记录，连续两次导入同一份含 `2026-12-28` 活跃毫秒 1200000 与 `2026-12-29` 活跃毫秒 600000 的 v7 JSON 备份
- **THEN** 两次导入都成功，最终 `2026-12-28` 的活跃毫秒仍为 3600000（不回退也不累加翻倍）、`2026-12-29` 为 600000，且导入前的 `.pre-import.bak` 快照与无机器绝对路径约束保持有效

## ADDED Requirements

### Requirement: Lossless SQLite v6-to-v7 migration adding study active days table with v6 checkpoint backup
数据库结构版本 SHALL 升至 `7`（`PRAGMA user_version` 为 `7`），业务表总数为 21 张。从 `user_version = 6` 且含学习画像表的库迁移前 SHALL 在 WAL checkpoint 后生成一次非空 `<db>.v6.bak` 备份（文件名形如 `user-data.db.v6.bak`，已存在则不覆盖）。建表与版本号写入 SHALL 在同一事务内完成且可幂等重跑：日活跃表以本地学习日 `YYYY-MM-DD` 字符串为主键，含非负活跃毫秒列与更新毫秒时间戳列，不建外键。旧表数据不得丢失。

#### Scenario: Fresh v7 database has 21 tables and study active days schema
- **WHEN** 在全新 SQLite 文件上打开数据库并执行结构迁移，随后查询 `PRAGMA user_version` 与 `sqlite_master` 中排除内部前缀的业务表数量及日活跃表结构
- **THEN** `PRAGMA user_version` 为 `7`，业务表总数为 21，日活跃表含主键学习日字符串列、默认 0 且非负约束的活跃毫秒列和更新时间戳列
- **AND** 同目录不生成 `.v6.bak`，再次执行迁移无报错、不生成备份副本

#### Scenario: Existing v6 database backs up to .v6.bak and upgrades atomically
- **WHEN** 对一个 `user_version = 6`、已写入复习记录与用户词态的数据库执行迁移升级到 v7
- **THEN** 同目录生成非空 `user-data.db.v6.bak` 且其 `PRAGMA user_version` 为 6，迁移后数据库 `user_version` 为 7、业务表为 21 张、原有复习记录与词态完整保留，重复迁移不覆盖 `.v6.bak` 字节内容

#### Scenario: Older v1-v5 databases migrate directly to v7 with source-version backups
- **WHEN** 分别打开 `user_version` 为 1、3、5 的有效旧数据库执行迁移
- **THEN** 均升级到 `user_version = 7`、包含 21 张业务表且原有记录保留，并按源版本生成对应 `.v1.bak`/`.v3.bak`/`.v5.bak` 而不生成 `.v6.bak`

### Requirement: Study active day incremental persistence APIs
存储层 SHALL 提供零 UI 依赖的日活跃批量增量写入与读取能力：按本地学习日键对活跃毫秒做加法累加（单日增量非正时不写入），批量写入在同一事务内提交并返回相关学习日累加后的最新值；按学习日查询无记录时返回 0，全量列表按学习日升序返回。非法日期格式键或负增量 MUST 被拒绝且不产生写入。各公开方法均有基于临时文件数据库的集成测试。

#### Scenario: Incremental upserts accumulate across batches without overwriting
- **WHEN** 依次对同一学习日 `2026-12-28` 写入增量 90000 毫秒与 60000 毫秒、对学习日 `2026-12-29` 写入 30000 毫秒，并查询这两日及一个不存在日期的活跃毫秒
- **THEN** `2026-12-28` 返回 150000 毫秒、`2026-12-29` 返回 30000 毫秒、不存在的日期返回 0，全量列表按日期升序排列且每项含非负更新时间戳

#### Scenario: Invalid day keys or negative increments are rejected safely
- **WHEN** 调用批量增量写入传入非 `YYYY-MM-DD` 的日期键（如 `not-a-date`）或仅含 `0`/负毫秒增量，随后读取日活跃全量列表
- **THEN** 非法日期键调用返回错误且日活跃表无任何新行，全零或负增量批次不写库并返回不增加现有计数的结果，原有行保持不变
