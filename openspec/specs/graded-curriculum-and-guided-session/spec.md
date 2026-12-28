# graded-curriculum-and-guided-session Specification

## Purpose
Delivers built-in A1–C1 thematic micro-lesson units, additive SQLite v2 persistence preserving v1 learning records, and a single-flow 15-minute guided daily session combining review, listening, reading, vocabulary, and speaking.

## Requirements

### Requirement: Bundled A1-C1 thematic curriculum pack
系统 SHALL 内置至少 `26` 个结构化离线微课单元并保证 A1–C1 五个级别与 `daily`/`travel`/`career`/`exam`/`immersion` 五个目标轨道交叉组合（5×5 共 `25` 种组合）**每种组合至少有 1 个内置单元**，外加至少 30 个角色扮演剧本；内置单元在启动时幂等种子入库。扩充新增单元 MUST 使用新的唯一 `slug`（作为 `curriculum_units.id`），对已有内置单元的原地更新只更新内容与标题而绝不删除重建行，确保老用户 `unit_progress` 完整保留。

#### Scenario: Clean startup populates full learning roadmap
- **WHEN** the application starts on a brand-new local database
- **THEN** all bundled wordbooks, curriculum units, and roleplay scenarios are populated automatically and repeated restarts do not duplicate rows or reset completion status

#### Scenario:  Unit contains multimodal learning assets
- **WHEN** a learner opens any bundled curriculum unit
- **THEN** the unit supplies bilingual dialogue or passage lines, key vocabulary/expressions, stage-adapted exercises, and guided speaking prompts usable fully offline

#### Scenario: All 25 CEFR-by-goal combinations have bundled offline units
- **WHEN** 遍历 5 个 CEFR 级别（A1–C1）与 5 个学习目标（daily、travel、career、exam、immersion）的全部 25 种组合查询内置 `units.json` 与种子入库后的 `curriculum_units`
- **THEN** 每一种组合都至少存在 1 个 `origin = 'builtin'` 的内置微课单元，且每个内置单元包含 7 句双语行、6 个重点词组、4 道练习与 2 个开口提示

### Requirement: Additive SQLite v2 schema and full export
The system SHALL migrate v1 databases additively to schema version `2`, retaining all seven v1 tables and existing records while adding tables for learner profile, lexicon, word states, wordbooks, curriculum units, unit progress, and multi-turn dialogue history.

#### Scenario: Upgrading an existing v1 database preserves all records
- **WHEN** a user opens an existing v1 database containing materials, items, cards, reviews, and mistakes
- **THEN** the migration preserves every v1 row and foreign key constraint, creates the v2 tables idempotently, and records schema version `2`

#### Scenario: Full JSON export includes v1 and v2 tables
- **WHEN** the learner exports data from Settings
- **THEN** the generated JSON archive contains schema version `2` alongside all v1 and v2 table records without including AI API keys

### Requirement: Guided 15-minute daily learning session
The system SHALL provide a distraction-free guided session flow that sequences FSRS warm-up reviews, the learner's active curriculum unit (listen/read, key phrases, stage-adapted drills, guided speaking), and a completion summary that unlocks the next unit.

#### Scenario: Starting the daily loop from the home screen
- **WHEN** a learner clicks "继续今日学习" on the home screen
- **THEN** the system enters the distraction-free guided session with step progress, completes each step in sequence, persists unit progress and review ratings, and shows a completion summary unlocking the next recommended unit

#### Scenario: Session adapts duration and drill steps to learner level
- **WHEN** a learner completes the guided session with `0` due FSRS cards on Day 1
- **THEN** the session skips the empty review warm-up gracefully and proceeds straight into the active unit's listening/reading, key words, stage drills, and speaking step

### Requirement: Goal-first curriculum recommendation within one CEFR level tolerance
`select_next_recommended_unit` SHALL 在所有未 `Completed` 的候选单元中，先在**距离画像 CEFR 不超过 1 级的容差带内**选择（容差带内排序依次为：学习目标 `goal_tag` 是否匹配 `profile.goals` → 是否进行中（`InProgress` 优先于 `NotStarted`）→ 级别距离 `level_dist` 升序 → `ord` 升序），只有当不存在任何容差带内未完成单元时才考虑距离超过 1 级的单元。已 `Completed` 单元 MUST 被跳过（除非全部单元都已完成时走既有回退逻辑）。

#### Scenario: Goal-matching unit one level away beats non-goal unit at exact level
- **WHEN** 学习者画像 CEFR 为 `B1`、目标仅为 `career`，候选未完成单元包含一个 `B1`（同级）但 `goal_tag = "daily"` 的单元，以及一个 `A2` 或 `B2`（相差 1 级）但 `goal_tag = "career"` 的单元
- **THEN** 推荐函数选择那个相差 1 级但目标为 `career` 的单元，而不是同级非目标单元

#### Scenario: Beyond one level away goal match does not jump three levels prematurely and in-progress breaks ties
- **WHEN** 画像 CEFR 为 `B1`、目标为 `career`，存在距离 2 级（如 `C1` 或 `A1` 相对某远级）的目标单元、距离 1 级或同级的非目标单元，同时存在两个同容差内且都匹配目标的单元（一个进行中、一个未开始）
- **THEN** 距离 2 级的目标单元不会优先于距离 1 级以内的非目标单元被推荐；而在两个同为容差内且目标匹配的单元之间优先推荐进行中的那个单元，且不返回已完成单元
