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
个人数据备份导出（独立 JSON 导出，以及 ZIP 内 `backup.json`）中的用户音频引用 MUST 为相对 `"audio/..."`；未随包恢复映射的非便携外部文件或缓存绝对引用 MUST 在行内字段置 `None`（非空字符串列置 `""`），`source_uri` 与 `external_ecdict_path` 等本机绝对路径字段 MUST 清空。即使开启外部音频副本打包，对照清单也只记录 ZIP 内部条目名与记录 ID/字段标识，导出内容与清单 MUST NOT 含 AI Key 或任何原外部文件、用户目录或数据目录的机器绝对路径。

#### Scenario: Export JSON contains relative audio refs and zero machine paths
- **WHEN** 用户拥有位于 `<user_dir>/audio` 的个人录音、位于外部的原始导入音频路径、TTS 缓存参考路径、本地 `source_uri` 文件路径和已设置的外部词典路径，执行 `export_user_data_json`
- **THEN** JSON 中个人录音引用均为 `"audio/<file>"`，外部文件/缓存引用与 `source_uri` 绝对路径和 `external_ecdict_path` 均为 `None` 或 `""`，且整个 JSON 字符串不包含当前 `user_dir` 或 `data_dir` 的绝对路径前缀，也不含 `api_key`

#### Scenario: External-audio-enabled ZIP backup.json and manifest contain zero machine absolute paths
- **WHEN** 开启外部音频副本开关后导出含外部原始音频（路径含中文、空格或反斜杠目录）的完整 ZIP，读取 ZIP 内 `backup.json` 文本检查
- **THEN** `backup.json` 及其中的 `external_audio` 对照清单不包含外部原文件绝对路径、`<user_dir>` 或 `<data_dir>` 绝对路径前缀（原始字符串、转义反斜杠与正斜杠形式均不出现），不含 `api_key` 与 `external_ecdict_path` 值，且对应行内外部音频字段仍为 `None` 或 `""`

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
系统 SHALL 提供含音频的完整 ZIP 备份导出与恢复：默认关闭外部音频副本开关时，ZIP 仅含净化后的 `backup.json` 与扁平 `audio/<filename>` 普通文件条目，布局与旧版完全一致；开启开关且确有外部文件打包时，ZIP 额外允许含扁平 `external_audio/<单段安全文件名>` 普通文件条目及 `backup.json` 内的可选对照清单。恢复审查 MUST 拒绝 zip-slip、绝对路径、反斜杠、盘符冒号、`..`、非 UTF-8 名、`external_audio/` 下的子目录/嵌套或目录条目、符号链接、重名与 `backup.json` 以外的非白名单文件（延续 `zip 9` 条目一致性校验），校验 JSON、各音频单文件与总字节预算、外部音频独立预算与数量上限、清单版本与双向一致性，并在写库前做一次 `.pre-import.bak` 快照。同名本地音频与已存在的恢复目标 MUST 跳过不覆盖，新音频经 `.import-<uuid>.tmp` 临时文件 `rename` 落盘后再单事务合并数据库。

#### Scenario: Full ZIP round-trip restores both records and audio files on another directory
- **WHEN** 在机器目录 A 导出含个人录音的完整 ZIP 备份，并在一个没有这些音频文件的全新目录 B（指向其自身 `user_dir`）导入该 ZIP
- **THEN** 目录 B 的 `<user_dir_B>/audio/` 出现对应的录音/音频文件，导出的相对引用在新目录下解析为真实存在的绝对文件且能播放，个人记录、错题、进度与跟读历史一并恢复

#### Scenario: Restore ZIP never overwrites existing local audio and skips zip-slip archives
- **WHEN** 目标目录 `audio/<name>` 已存在一个本地同名文件（内容与 ZIP 内不同），导入包含该条目的 ZIP；另有一个包含 `../escape.txt` 条目的恶意 ZIP 尝试导入
- **THEN** 第一个导入完成后本地同名原文件字节内容保持不变且报告了跳过数量；第二个恶意 ZIP 被直接拒绝，数据库与 `user_dir` 父目录外均未产生或修改任何文件

#### Scenario: Default-off export layout is identical to legacy ZIP layout
- **WHEN** 数据库同时含有位于 `<user_dir>/audio` 的录音与位于外部目录的原始音频，在外部音频副本开关关闭（默认）时导出完整 ZIP
- **THEN** ZIP 内条目名集合只包含一个 `backup.json` 与扁平 `audio/<filename>`，不含任何 `external_audio` 条目，`backup.json` 顶层不含 `external_audio` 键且 `schema_version` 为当前版本 `6`

#### Scenario: Non-compliant external_audio entries or budgets are rejected before snapshot and writes
- **WHEN** 分别导入包含以下内容的 ZIP：`external_audio/sub/x.mp3`（嵌套）、`external_audio/../x.mp3`、`external_audio\evil.mp3`（反斜杠）、`external_audio/` 下的目录条目、Unix 模式构造的符号链接 `external_audio/link.mp3`、重名 `external_audio/a.mp3`、超过外部单文件/外部总量/外部数量/总音频预算的外部条目，或含未在 `backup.json` 清单声明的外部条目
- **THEN** 每个 ZIP 都在生成或替换 `.pre-import.bak` 之前返回备份无效错误，数据库内容不变、`<user_dir>/audio` 未新增或修改文件，也不残留 `.import-*.tmp` 临时文件

#### Scenario: Malformed or mismatched external manifest is rejected atomically
- **WHEN** 导入的 ZIP 含合规命名的 `external_audio/0001-a.mp3` 但 `backup.json` 缺少清单、`version` 不为 1、清单未列出该条目、清单指向 ZIP 中不存在的 `external_audio` 条目、`refs` 为空或引用了 `backup.json` 中不存在的记录 ID、或同一 `(field, id)` 被映射两次
- **THEN** 导入在写 `.pre-import.bak` 与落盘前整体拒绝并返回备份无效错误，数据库与磁盘均无任何变化

### Requirement: Optional external audio bundling is read-only and budgeted
开启「包含引用的外部音频副本」后导出完整 ZIP 时，系统 SHALL 只读复制数据库材料音频、口语会话音频、对话轮次音频、跟读个人录音与听力卡引用所指向但不在 `<user_dir>/audio` 直接目录下的外部普通文件到扁平 `external_audio/<序号>-<安全扁平名>` 条目：绝不移动、修改或删除原文件，不跟随或打包符号链接与特殊文件；同一源文件被多处引用只打包一次并绑定全部目标引用，同名不同内容文件以不同条目名共存。条目名 MUST 为安全单段 ASCII 名（不含 `/`、`\`、`:`、`..` 或控制字符）。导出侧 MUST 对超单文件/外部总预算/数量/总音频预算、缺失或不可读的外部文件跳过打包并在结果中报告跳过数量，不中断其余备份导出。

#### Scenario: Same basename external files never overwrite and shared file deduplicates
- **WHEN** 数据库引用外部目录 A 的 `lesson.mp3`（内容 X，同时被一条材料和一张听力卡引用）、外部目录 B 的同名 `lesson.mp3`（内容 Y）以及一个指向内容 X 文件的符号链接路径，开启开关导出 ZIP
- **THEN** ZIP 中只为内容 X 与内容 Y 各生成一个不同名的 `external_audio/` 普通文件条目（序号前缀不同互不覆盖），内容 X 的条目在清单中同时绑定材料与听力卡两条引用，符号链接源被跳过并计入跳过数量，且目录 A/B 中原始文件的内容、修改时间与存在性均保持不变

#### Scenario: Non-UTF8 or special-character source names become safe ASCII entries
- **WHEN** 外部被引用文件的名字包含非 UTF-8 字节（Unix）或 `..`、空格、中文、引号、`#` 等特殊字符，开启开关导出 ZIP
- **THEN** 对应 ZIP 条目名为合法 UTF-8 且为 `external_audio/` 加单段安全 ASCII 文件名（仅字母数字、`_`、`-`、`.`，无 `..` 与路径分隔符），导入该 ZIP 时静态白名单审查通过

### Requirement: Restored external audio uses owned UUID files and transactional mapping
恢复含外部副本与合规清单的 ZIP 时，系统 SHALL 在 `.pre-import.bak` 快照成功后把外部副本写入 `<user_dir>/audio/` 下以 36 位连字符 UUID 为主文件名（`<uuid>.<安全扩展名>`）的非符号链接普通文件（与既有受管个人音频文件回收白名单规则一致），绝不覆盖已有文件（同内容同名文件可复用并计入跳过）。随后 MUST 在合并数据库的同一事务内只把清单绑定的记录字段映射为对应的相对 `"audio/<落盘文件名>"` 引用，并继续遵守既有时间戳防旧备份回滚、本机有效音频保护与孤立记录跳过规则；未在清单中绑定的本地已有行与其它未映射引用 MUST NOT 被改动。日后删除记录时这些恢复文件与普通受管个人音频遵循完全相同的引用检查与文件回收规则。

#### Scenario: Cross-machine restore materializes external audio and rewires material and card references
- **WHEN** 机器 A 上某外部原始文件同时被一条材料与一张听力卡的 `front` 引用，开启开关导出 ZIP 后在与 A 外部路径不存在或不同的机器目录 B（全新 `user_dir`）导入
- **THEN** 目录 B 的 `<user_dir_B>/audio/` 中出现一个（而非两个）36 位 UUID 命名的普通音频文件且字节与源文件一致，恢复后的该材料与听力卡读回的 `audio_path` 均解析到该真实存在文件，`backup.json` 与 SQLite 中存储为 `audio/<文件名>` 相对形式，原外部文件未被复制到目录 B 的原机器路径

#### Scenario: Timestamp conflict and unreferenced local rows keep their local audio paths
- **WHEN** 目录 B 本地已有一条同 ID 但 `updated_at` 比备份更新的材料（`audio_path` 指向存在的本机文件 M）以及另一条不在清单中的本地材料（`audio_path` 指向存在的外部文件 L），导入携带旧时间戳与外部副本映射的较旧 ZIP
- **THEN** 导入成功后材料 1 因本地 `updated_at` 较新不被旧备份行覆盖，其 `audio_path` 仍指向 M；不在清单中的材料 2 的 `audio_path` 保持 L 不变，新插入或按时间戳允许更新的清单绑定行才指向恢复的 `audio/<UUID>.<ext>` 文件

#### Scenario: Restored external audio obeys shared-reference reclamation on later deletion
- **WHEN** 在外部副本恢复后，某恢复的 `<user_dir>/audio/<uuid>.mp3` 同时被恢复的材料与一张听力卡引用，用户先删除该材料、随后再删除引用它的最后一张卡片
- **THEN** 删除材料时因听力卡仍引用该文件而保留磁盘文件，删除最后一张引用卡片后该文件位于 `audio/` 且为 UUID 命名且不再被引用而被正常回收；源机器原始外部文件（若在本机）始终不被删除

### Requirement: Legacy and new version backup compatibility matrix
默认关闭外部音频副本时导出的 ZIP 与 `backup.json` MUST 可被旧版与新版双向无缝导入导出。开启开关并实际打包了外部副本的 ZIP 在 `schema_version` 仍为当前 `6` 且含可选清单字段的情况下：新版导入器 SHALL 完整恢复外部音频与映射；旧版 ZIP 导入器因只接受 `backup.json` 与 `audio/<filename>` 会在静态审查阶段以「非预期的文件条目」错误拒绝 `external_audio/...`，拒绝发生在生成 `.pre-import.bak` 和任何数据库/磁盘修改之前（不半恢复）。若单独提取该 ZIP 的 `backup.json` 给旧版 JSON 导入器，旧版忽略未知顶层清单字段并按既有剥离语义导入记录。

#### Scenario: Switch-off ZIP passes legacy whitelist and legacy strict JSON shape
- **WHEN** 使用默认关闭开关导出含受管个人录音与外部引用的 ZIP，用仅允许 `backup.json` 和单段 `audio/<filename>` 的旧版白名单规则以及不含 `external_audio` 字段且拒绝未知字段的旧版 JSON 结构镜像校验其内容与条目名
- **THEN** ZIP 全部条目名通过旧版白名单，`backup.json` 反序列化到拒绝未知字段的旧版结构不报错且 `schema_version` 等于旧版支持的当前版本 `6`

#### Scenario: External-enabled ZIP is rejected cleanly by legacy ZIP rules and ignored field in legacy JSON
- **WHEN** 用模拟旧版白名单（仅 `backup.json` 与 `audio/<filename>`）审查一份开关开启后实际包含外部副本的 ZIP，并将其中 `backup.json` 解析到不含 `external_audio` 字段（但未启用拒绝未知字段）的旧版 JSON 结构
- **THEN** 旧版 ZIP 白名单在第一个 `external_audio/...` 条目处即判定为非预期文件条目而失败（对应旧版在快照与写库前返回错误），而单独解析 `backup.json` 到旧版结构成功、忽略清单键且外部音频引用为 `None` 或 `""`

### Requirement: Lossless SQLite v5-to-v6 migration adding three preference columns with v5 checkpoint backup
存储层 `SCHEMA_VERSION` SHALL 为 `6`（业务表总数保持 `20` 不变）。从 `user_version = 5` 迁移到 `6` 前 SHALL 在 `wal_checkpoint` 后生成自包含的 `.v5.bak` 文件；迁移幂等检查并按需 `ALTER TABLE learner_profile` 添加 `desired_retention REAL NOT NULL DEFAULT 0.90`、`day_rollover_hour INTEGER NOT NULL DEFAULT 4` 与 `listening_material_rate REAL NOT NULL DEFAULT 1.0`，且 SQLite `user_version` 更新与列迁移在同一事务内完成。从 v1–v4 直接升至 v6 同样幂等成功。

#### Scenario: Fresh v6 database has all three columns with defaults
- **WHEN** 在全新 SQLite 文件上打开并执行 `migrate()`，查询 `PRAGMA user_version` 与 `PRAGMA table_info(learner_profile)`
- **THEN** `user_version` 为 `6`、业务表总数为 `20`，`learner_profile` 包含三个新列且非空默认值分别为 `0.90`、`4`、`1.0`
- **AND** 再次调用 `migrate()` 无报错、无重复列且不生成多余 `.v5.bak`

#### Scenario: Existing v5 database backs up to .v5.bak and upgrades without data loss
- **WHEN** 先写入 v5 画像与错题/跟读数据的数据库执行 `migrate()` 升级到 v6
- **THEN** 同目录生成 `<db>.v5.bak` 且备份 `user_version = 5`，迁移后原数据保留且三个新列取默认值 `0.90`、`4`、`1.0`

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
