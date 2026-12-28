# Delta Spec: learner-profile-and-placement

## ADDED Requirements

### Requirement: Profile persistence for retention, local day rollover, and listening material rate
`LearnerProfile` SHALL 新增三个字段并持久化到 `learner_profile` 表对应列（Schema v6）：`desired_retention`（默认 `0.90`，期望记忆保持率）、`day_rollover_hour`（默认 `4`，学习日切日小时 `0..=23`）与 `listening_material_rate`（默认 `1.0`，听力材料语速）；三者均带 `#[serde(default = ...)]` 以保证反序列化 v1–v5 旧 JSON 备份时自动填充默认值。设置页的修改 SHALL 更新内存画像并通过后台画像保存持久化，且用户数据 JSON 备份导出与恢复能往返这三个字段。

#### Scenario: Fresh install defaults and persistence across storage reload
- **WHEN** 在全新 v6 数据库读取默认画像，修改 `desired_retention = 0.85`、`day_rollover_hour = 5`、`listening_material_rate = 1.15` 并保存后重新从 SQLite 读取
- **THEN** 首次读取默认画像返回 `0.90`、`4`、`1.0`
- **AND** 再次读取返回保存后的 `0.85`、`5`、`1.15`，且 `tts_rate` 保持原有独立值不被覆盖

#### Scenario: Legacy JSON backup omits v6 fields and imports with defaults
- **WHEN** 导入一份 schema_version 为 5（或无这三字段的 v1–v4 备份）的 JSON 备份，其中画像对象不含 `desired_retention`、`day_rollover_hour`、`listening_material_rate`
- **THEN** 反序列化不报错并采用默认 `0.90`、`4`、`1.0`（若本机画像更新则按既有画像时间戳裁决规则保留本机较新值）
