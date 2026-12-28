# sqlite-v4-migration-and-storage Specification

## Purpose
Upgrades the local SQLite database losslessly from schema version 3 to 4 with automatic pre-migration backups, a widened 7-source `mistakes` table, a new `shadowing_attempts` table, repository CRUD APIs, and backward-compatible full JSON backup export and import.

## Requirements

### Requirement: Lossless SQLite v3-to-v4 migration with automatic backup and table rebuild
The system SHALL upgrade existing SQLite databases to schema version 4 without data loss, creating an automatic `<db>.v3.bak` checkpoint backup before migrating from version 3 (while preserving `.v1.bak` and `.v2.bak` backups for older versions), rebuilding `mistakes` in a single transaction to widen its `source` check constraint to 7 values and add the 8 attribution/remediation columns, creating `shadowing_attempts`, and supporting idempotent re-execution of migration.

#### Scenario: Existing v3 database migrates to v4 preserving all rows
- **WHEN** a user opens an existing schema version 3 database containing mistakes (both unresolved and resolved), cards, reviews, and phonetics records
- **THEN** the system creates a `.v3.bak` backup file before migrating, upgrades `PRAGMA user_version` to `4`, preserves every prior row, initializes existing `resolved = 1` mistakes with `correct_streak = 3` and `occurrence_count = 1`, initializes unresolved rows with `correct_streak = 0` and `occurrence_count = 1`, and creates the `shadowing_attempts` table (20 tables total)

#### Scenario: Upgrading directly from v1 or v2 reaches v4 cleanly
- **WHEN** a user opens an existing schema version 1 or 2 database
- **THEN** the system creates the corresponding `.v1.bak` or `.v2.bak` backup, applies all schema upgrades cleanly to version 4 without losing prior records, and re-running migration afterward produces no errors or duplicate columns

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

### Requirement: Lossless SQLite v4-to-v5 migration for TTS preferences with v4 checkpoint backup
存储层 SHALL 将 `SCHEMA_VERSION` 提升至 `5`，保持业务表数量为 20 张不变，并在从 v4 直接升级到 v5 前自动创建一次 `<db>.v4.bak` 检查点备份（若尚不存在；更早版本直接升级沿用各自版本 `.v2.bak` / `.v3.bak` 备份惯例）。迁移 SHALL 幂等添加 `learner_profile.openai_tts_voice`（默认 `'alloy'`）与 `learner_profile.openai_tts_model`（默认 `'tts-1'`）两列，并将存量 `tts_mode = 'edge'` 行归一更新为 `'local'`，同时不改动任何个人学习记录、复习记录或音频文件。

#### Scenario: Fresh v5 database has 20 tables and new profile columns
- **WHEN** 在全新 SQLite 文件上执行 `Storage::open` 与 `migrate()`
- **THEN** `PRAGMA user_version` 为 `5`，业务表总数保持 20 张，`learner_profile` 含 `openai_tts_voice` 与 `openai_tts_model` 列

#### Scenario: v4 database upgrades to v5 with .v4.bak and preserves voice
- **WHEN** 对一个 `user_version = 4` 且 `tts_mode = 'edge'`、`tts_voice = 'Microsoft David'` 的数据库执行迁移
- **THEN** 数据库旁生成非空 `.v4.bak` 备份文件，`user_version` 变为 `5`，读取出的画像为 `tts_mode = Local`、`local_tts_voice = Some("Microsoft David")`、`openai_tts_voice = "alloy"`、`openai_tts_model = "tts-1"`，重复执行迁移不产生错误也不重复复制备份

#### Scenario: v5 profile JSON round-trips and imports legacy v4 profile JSON
- **WHEN** 导出 `schema_version = 5` 的用户数据 JSON 再导入，或导入 `schema_version = 4` 且 `tts_voice` 含本地音色的旧 JSON
- **THEN** 两种导入都成功，`local_tts_voice` 正确保留/承接，且不会把本机外部词典路径写入导出备份

### Requirement: Portable user-audio relative paths in SQLite and resolved display paths on read
位于 `<user_dir>/audio/` 内的个人音频路径（含 `materials`、`speaking_sessions`、`shadowing_attempts`、`dialogue_turns` 的音频列及 `cards.front` JSON 内的 `audio_path`），写入 SQLite 时 MUST 存为 `"audio/..."` 相对路径，公开查询方法返回时 MUST 解析回当前 `user_dir` 绝对路径（满足双射还原）。`migrate()` MUST 在事务内幂等把存量 `user_dir/audio` 绝对路径规范化为相对路径。

#### Scenario: Insert absolute user audio path stores relative and reads back identical absolute
- **WHEN** 调用 `insert_material` / `insert_card` / `insert_shadowing_attempt` 写入指向 `<user_dir>/audio/<uuid>.wav` 的绝对路径
- **THEN** 直接用 SQL 查看数据库列/JSON 文本存储的是 `"audio/<uuid>.wav"` 相对形式（不含盘符或用户目录绝对前缀），而通过 `get_material` / `list_materials` / `list_cards` / `list_recent_shadowing_attempts` 读回的 `audio_path`（及 `front` 内 `audio_path`）等于插入时的 `<user_dir>/audio/<uuid>.wav` 绝对路径

#### Scenario: Legacy absolute user-audio rows migrate once to relative idempotently
- **WHEN** 数据库内已存在以绝对路径写入的 `<user_dir>/audio/...` 记录（含 `cards.front` JSON 中的绝对路径）后执行 `migrate()`
- **THEN** 库内对应字符串被原地转换为 `"audio/..."` 相对形式，公开查询方法仍返回原绝对路径，再次执行 `migrate()` 不报错且值不变

#### Scenario: Moving user_dir keeps audio references valid after rebinding
- **WHEN** 含相对路径记录的数据库和个人音频文件夹整体复制/移动到另一个 `user_dir2`，并用 `open_with_user_dir(db2, user_dir2)` 打开后查询
- **THEN** 读回的音频绝对路径指向新目录 `user_dir2/audio/<file>` 下的文件，不残留旧 `user_dir1` 前缀

### Requirement: Backup export strips machine absolute paths and non-portable references
个人数据备份导出（`export_user_data`、JSON 与 ZIP 内 `backup.json`）中的用户音频引用 MUST 为相对 `"audio/..."`；不可移植的外部文件或缓存绝对引用 MUST 置 `None`（非空字符串列置 `""`），`source_uri` 与 `external_ecdict_path` 等本机绝对路径字段 MUST 清空。导出内容 MUST NOT 含 AI Key 或任何机器绝对路径。

#### Scenario: Export JSON contains relative audio refs and zero machine paths
- **WHEN** 用户拥有位于 `<user_dir>/audio` 的个人录音、位于外部的原始导入音频路径、TTS 缓存参考路径、本地 `source_uri` 文件路径和已设置的外部词典路径，执行 `export_user_data_json`
- **THEN** JSON 中个人录音引用均为 `"audio/<file>"`，外部文件/缓存引用与 `source_uri` 绝对路径和 `external_ecdict_path` 均为 `None` 或 `""`，且整个 JSON 字符串不包含当前 `user_dir` 或 `data_dir` 的绝对路径前缀，也不含 `api_key`

### Requirement: Pre-import snapshot and timestamp/local-file-preserving merge
JSON 或 ZIP 备份导入在修改数据库前 MUST 用 `VACUUM INTO` 生成并替换 `<db>.pre-import.bak` 快照（失败则中止且不写库）。合并 MUST 在单个事务内完成（禁用 `INSERT OR REPLACE`），按最后复习/更新时间戳裁决冲突（较旧备份不得回滚较新本地记录，`state` 按时间戳取值而计数字段取 `MAX` 合并），并在「本机音频文件存在而备份指向文件不存在」时保留本机音频路径与本机已挂载外部词典路径。

#### Scenario: Importing older backup never rolls back newer SRS, word state, progress, profile, or mistakes
- **WHEN** 本机在导出后又进行了新复习（`cards.last_review`/`due`/`reps` 更新）、LingQ 状态改为 Known、单元进度与错题 `updated_at` 推进、画像 `updated_at` 更新，然后导入导出之后的旧 JSON 备份
- **THEN** 导入成功且本机较新的卡片调度字段、词态 `state`（同时合并更高的 `seen_count`）、单元进度、错题进度与画像字段均保持本机新值不被回退

#### Scenario: Import creates pre-import snapshot before merging and snapshot failure aborts
- **WHEN** 对已有数据的 `<user_dir>/user-data.db` 导入 JSON 或 ZIP 备份
- **THEN** 数据库目录生成有效的 `<db>.pre-import.bak` SQLite 文件（可用 `Storage::open` 打开且包含导入前的原行版本）；若通过只读/占用场景使快照目录不可写导致快照失败，导入返回错误且目标库数据完全未变

#### Scenario: Broken incoming audio path never replaces working local audio path
- **WHEN** 本机某材料当前 `audio_path` 指向 `<user_dir>/audio/keep.wav`（文件真实存在），而导入的较新备份同一材料携带指向不存在文件的绝对路径或非空失效值（较新 `updated_at`）
- **THEN** 导入完成后该材料的查询结果 `audio_path` 仍解析为存在的 `keep.wav`，同时其他允许更新的文本字段按规则更新

### Requirement: Full ZIP backup with personal audio and safe non-overwriting restore
系统 SHALL 提供含音频的 `export_user_data_zip` 与 `import_backup_zip`：ZIP 仅含净化后的 `backup.json` 与扁平 `audio/<filename>` 普通文件条目。恢复前 MUST 审查全部条目路径拒绝 zip-slip、嵌套与符号链接，校验字节预算与 `schema_version`，并在写库前做一次 `.pre-import.bak` 快照。同名本地音频文件 MUST 跳过不覆盖，新音频经临时文件 `rename` 落盘后再单事务合并数据库。

#### Scenario: Full ZIP round-trip restores both records and audio files on another directory
- **WHEN** 在机器目录 A 导出含个人录音的完整 ZIP 备份，并在一个没有这些音频文件的全新目录 B（指向其自身 `user_dir`）导入该 ZIP
- **THEN** 目录 B 的 `<user_dir_B>/audio/` 出现对应的录音/音频文件，导出的相对引用在新目录下解析为真实存在的绝对文件且能播放，个人记录、错题、进度与跟读历史一并恢复

#### Scenario: Restore ZIP never overwrites existing local audio and skips zip-slip archives
- **WHEN** 目标目录 `audio/<name>` 已存在一个本地同名文件（内容与 ZIP 内不同），导入包含该条目的 ZIP；另有一个包含 `../escape.txt` 条目的恶意 ZIP 尝试导入
- **THEN** 第一个导入完成后本地同名原文件字节内容保持不变且报告了跳过数量；第二个恶意 ZIP 被直接拒绝，数据库与 `user_dir` 父目录外均未产生或修改任何文件

### Requirement: Lossless SQLite v5-to-v6 migration adding three preference columns with v5 checkpoint backup
存储层 `SCHEMA_VERSION` SHALL 为 `6`（业务表总数保持 `20` 不变）。从 `user_version = 5` 迁移到 `6` 前 SHALL 在 `wal_checkpoint` 后生成自包含的 `.v5.bak` 文件；迁移幂等检查并按需 `ALTER TABLE learner_profile` 添加 `desired_retention REAL NOT NULL DEFAULT 0.90`、`day_rollover_hour INTEGER NOT NULL DEFAULT 4` 与 `listening_material_rate REAL NOT NULL DEFAULT 1.0`，且 SQLite `user_version` 更新与列迁移在同一事务内完成。从 v1–v4 直接升至 v6 同样幂等成功。

#### Scenario: Fresh v6 database has all three columns with defaults
- **WHEN** 在全新 SQLite 文件上打开并执行 `migrate()`，查询 `PRAGMA user_version` 与 `PRAGMA table_info(learner_profile)`
- **THEN** `user_version` 为 `6`、业务表总数为 `20`，`learner_profile` 包含三个新列且非空默认值分别为 `0.90`、`4`、`1.0`
- **AND** 再次调用 `migrate()` 无报错、无重复列且不生成多余 `.v5.bak`

#### Scenario: Existing v5 database backs up to .v5.bak and upgrades without data loss
- **WHEN** 先写入 v5 画像与错题/跟读数据的数据库执行 `migrate()` 升级到 v6
- **THEN** 同目录生成 `<db>.v5.bak` 且备份 `user_version = 5`，迁移后原数据保留且三个新列取默认值 `0.90`、`4`、`1.0`
