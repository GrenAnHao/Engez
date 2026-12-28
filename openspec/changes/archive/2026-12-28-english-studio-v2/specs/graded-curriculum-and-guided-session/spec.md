# Spec Delta

## Purpose

Delivers built-in A1–C1 thematic micro-lesson units, additive SQLite v2 persistence preserving v1 learning records, and a single-flow 15-minute guided daily session combining review, listening, reading, vocabulary, and speaking.

## ADDED Requirements

### Requirement: Bundled A1-C1 thematic curriculum pack
The system SHALL bundle at least 15 structured offline curriculum units across CEFR levels `A1` through `C1` and goal tracks, plus at least 30 roleplay scenarios, seeded idempotently on startup without overwriting user progress.

#### Scenario: Clean startup populates full learning roadmap
- **WHEN** the application starts on a brand-new local database
- **THEN** all bundled wordbooks, curriculum units, and roleplay scenarios are populated automatically and repeated restarts do not duplicate rows or reset completion status

#### Scenario: Unit contains multimodal learning assets
- **WHEN** a learner opens any bundled curriculum unit
- **THEN** the unit supplies bilingual dialogue or passage lines, key vocabulary/expressions, stage-adapted exercises, and guided speaking prompts usable fully offline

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
