# Spec Delta

## ADDED Requirements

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
