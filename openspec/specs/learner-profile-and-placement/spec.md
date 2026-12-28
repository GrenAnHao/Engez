# learner-profile-and-placement Specification

## Purpose
Profiles each learner's goals, daily study commitment, and CEFR English level (A1–C1) on first launch and adapts audio speed, drills, reading scaffolding, and speaking hints across every learning stage.

## Requirements

### Requirement: First-launch onboarding wizard
On first launch without a completed learner profile, the system SHALL present a guided onboarding flow covering learning goals, CEFR level selection or adaptive placement test, and daily study duration before entering the main home screen.

#### Scenario: Completing onboarding with self-selected level
- **WHEN** a new learner selects one or more goals, chooses CEFR level `B1`, selects `20 分钟`, and completes onboarding
- **THEN** the system persists the learner profile, enrolls a matching default wordbook, prepares the Day-1 curriculum track, and lands on the populated home screen with zero manual material imports required

#### Scenario: Skipping onboarding placement test
- **WHEN** a new learner chooses self-selection instead of the adaptive test and picks `A1`
- **THEN** the system saves `A1` immediately and initializes beginner-friendly slow audio, word-selection drills, and survival core vocabulary

### Requirement: Adaptive 10-question placement test
The system SHALL provide a 10-question adaptive placement test combining vocabulary recognition, listening comprehension, and contextual fill-in questions that adjusts difficulty up or down based on learner answers.

#### Scenario: High accuracy places learner at upper level
- **WHEN** a learner answers most medium and advanced items correctly during the 10-question placement test
- **THEN** the system completes with a computed CEFR level (`B2` or `C1`), an initial estimated vocabulary count, and applies those settings upon confirmation

#### Scenario: Low accuracy steps difficulty down
- **WHEN** a learner misses consecutive baseline questions during the placement test
- **THEN** subsequent questions drop to lower CEFR difficulty and the test finishes with an `A1` or `A2` recommendation

### Requirement: Stage-adaptive practice profiles
The system SHALL derive default playback rate, listening drill mode, reading scaffolding, and speaking hint depth from the learner's active CEFR level across `A1`, `A2`, `B1`, `B2`, and `C1`.

#### Scenario: Beginner A1 vs intermediate B1 adaptation
- **WHEN** the active learner level is `A1`
- **THEN** default listening speed is `0.75×`, primary listening drills use audio-to-meaning choice or word ordering, reading displays bilingual lines by default, and speaking prompts provide full English templates

#### Scenario: Advanced C1 adaptation
- **WHEN** the active learner level is `C1`
- **THEN** default listening speed is `1.0×` or faster, primary drills emphasize full dictation and shadowing, reading highlights only unknown or rare expressions without forcing translations, and speaking prompts focus on open-ended argumentation with optional tone rewrites

### Requirement: Retest and manual level switching
The system SHALL allow learners to manually change their CEFR level, goals, and daily duration or retake the adaptive placement test at any time from Settings.

#### Scenario: Manual level upgrade updates active recommendations
- **WHEN** a learner switches CEFR level from `A2` to `B1` in Settings
- **THEN** the updated level persists across restarts and immediately updates the default stage profile and recommended curriculum units without erasing prior review or word-state history

### Requirement: Per-engine TTS voice and model preferences
The learner profile SHALL persist the local system voice identifier, the online TTS voice identifier (default `alloy`), and the online TTS model identifier (default `tts-1`) as separate fields across restarts and JSON backup export/import. Profile JSON deserialization MUST accept legacy backups that contain only `tts_voice` by mapping it to the local system voice and applying default online voice/model values.

#### Scenario: Online voice and model persist independently across restart
- **WHEN** a learner sets online voice `nova` and online model `tts-1-hd`, saves preferences, and restarts or reloads the profile from SQLite
- **THEN** the reloaded profile retains online voice `nova`, online model `tts-1-hd`, and its previously chosen local system voice independently

#### Scenario: Legacy profile JSON with tts_voice imports cleanly
- **WHEN** importing a profile JSON object from schema v2–v4 that contains `"tts_voice": "Microsoft David Desktop"` and no online voice/model fields
- **THEN** deserialization succeeds with `local_tts_voice = "Microsoft David Desktop"`, `openai_tts_voice = "alloy"`, `openai_tts_model = "tts-1"`, and does not error on `alias` or missing-field handling

### Requirement: Profile persistence for retention, local day rollover, and listening material rate
`LearnerProfile` SHALL 新增三个字段并持久化到 `learner_profile` 表对应列（Schema v6）：`desired_retention`（默认 `0.90`，期望记忆保持率）、`day_rollover_hour`（默认 `4`，学习日切日小时 `0..=23`）与 `listening_material_rate`（默认 `1.0`，听力材料语速）；三者均带 `#[serde(default = ...)]` 以保证反序列化 v1–v5 旧 JSON 备份时自动填充默认值。设置页的修改 SHALL 更新内存画像并通过后台画像保存持久化，且用户数据 JSON 备份导出与恢复能往返这三个字段。

#### Scenario: Fresh install defaults and persistence across storage reload
- **WHEN** 在全新 v6 数据库读取默认画像，修改 `desired_retention = 0.85`、`day_rollover_hour = 5`、`listening_material_rate = 1.15` 并保存后重新从 SQLite 读取
- **THEN** 首次读取默认画像返回 `0.90`、`4`、`1.0`
- **AND** 再次读取返回保存后的 `0.85`、`5`、`1.15`，且 `tts_rate` 保持原有独立值不被覆盖

#### Scenario: Legacy JSON backup omits v6 fields and imports with defaults
- **WHEN** 导入一份 schema_version 为 5（或无这三字段的 v1–v4 备份）的 JSON 备份，其中画像对象不含 `desired_retention`、`day_rollover_hour`、`listening_material_rate`
- **THEN** 反序列化不报错并采用默认 `0.90`、`4`、`1.0`（若本机画像更新则按既有画像时间戳裁决规则保留本机较新值）
