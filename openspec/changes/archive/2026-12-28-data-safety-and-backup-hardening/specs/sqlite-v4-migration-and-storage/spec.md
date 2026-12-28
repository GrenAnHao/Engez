# Spec Delta

## ADDED Requirements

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
