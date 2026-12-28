# Delta Spec: sqlite-v4-migration-and-storage

## MODIFIED Requirements

### Requirement: Backward-compatible full JSON backup export and import
系统 SHALL 导出 `schema_version` 等于当前 `SCHEMA_VERSION`（当前为 6）的个人用户数据备份 JSON（`BackupScope::UserData`），包含当前扩展错题字段与 `shadowing_attempts` 等用户表数组；SHALL 兼容导入旧版 v1–v5 的 JSON 备份并用合理默认值补全缺失字段和表；导入在用户数据合并语义下保留目标设备已挂载的本地词典路径，UI 导出/导入状态显示对应的表/记录数量与文件路径。

#### Scenario: Importing a legacy v2 or v3 backup succeeds with defaults
- **WHEN** a user imports a JSON backup exported from schema version 2 or 3 that omits v4 mistake columns and `shadowing_attempts`
- **THEN** the system restores all prior records intact, defaults omitted mistake metadata (`occurrence_count = 1`, `correct_streak = 3` if resolved else `0`), initializes an empty shadowing history, and passes validation

#### Scenario:  Exporting a v4 database round-trips all v4 fields
- **WHEN** 从 schema version 4 数据库无损迁移至当前 schema 后导出备份 JSON 并合并恢复到全新数据库
- **THEN** 导出的 JSON 报告 `schema_version` 等于当前 `SCHEMA_VERSION`（6，而非停留在 4），完整保留 v4 扩展错题归因/连对字段和 `shadowing_attempts` 记录并可在恢复后完整读取

### Requirement: Persistence APIs for mistake remediation and shadowing attempts
存储层 SHALL 暴露零 UI 依赖的错题去重写入（`record_or_bump_mistake`）、错误标签更新（`update_mistake_error_tag`）、跨学习日回炉结果记录（`record_mistake_remediation` 以及接受显式 `DayBoundary` 的 `record_mistake_remediation_with_boundary`）与跟读记录管理方法。App 调用回炉持久化时 MUST 传入本机当前日界配置 `DayBoundary`，使内存预览与落库结果使用同一本地学习日。

#### Scenario: Storage APIs round-trip mistakes and shadowing attempts accurately
- **WHEN** 调用方写入或累加错题、更新错误标签、在不同学习日（由 `DayBoundary` 确定）记录回炉结果并增查删跟读记录
- **THEN** 所有字段与归属学习日 `last_practiced_day` 按传入日界持久化并原样读回，连对与解决状态符合跨日 3 次规则

## ADDED Requirements

### Requirement: Lossless SQLite v5-to-v6 migration adding three preference columns with v5 checkpoint backup
存储层 `SCHEMA_VERSION` SHALL 为 `6`（业务表总数保持 `20` 不变）。从 `user_version = 5` 迁移到 `6` 前 SHALL 在 `wal_checkpoint` 后生成自包含的 `.v5.bak` 文件；迁移幂等检查并按需 `ALTER TABLE learner_profile` 添加 `desired_retention REAL NOT NULL DEFAULT 0.90`、`day_rollover_hour INTEGER NOT NULL DEFAULT 4` 与 `listening_material_rate REAL NOT NULL DEFAULT 1.0`，且 SQLite `user_version` 更新与列迁移在同一事务内完成。从 v1–v4 直接升至 v6 同样幂等成功。

#### Scenario: Fresh v6 database has all three columns with defaults
- **WHEN** 在全新 SQLite 文件上打开并执行 `migrate()`，查询 `PRAGMA user_version` 与 `PRAGMA table_info(learner_profile)`
- **THEN** `user_version` 为 `6`、业务表总数为 `20`，`learner_profile` 包含三个新列且非空默认值分别为 `0.90`、`4`、`1.0`
- **AND** 再次调用 `migrate()` 无报错、无重复列且不生成多余 `.v5.bak`

#### Scenario: Existing v5 database backs up to .v5.bak and upgrades without data loss
- **WHEN** 先写入 v5 画像与错题/跟读数据的数据库执行 `migrate()` 升级到 v6
- **THEN** 同目录生成 `<db>.v5.bak` 且备份 `user_version = 5`，迁移后原数据保留且三个新列取默认值 `0.90`、`4`、`1.0`
