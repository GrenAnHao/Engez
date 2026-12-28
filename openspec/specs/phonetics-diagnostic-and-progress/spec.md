# phonetics-diagnostic-and-progress Specification

## Purpose
Persists per-phoneme mastery, phoneme-pair confusion statistics, and pronunciation diagnostic snapshots via lossless SQLite v3 migration, and drives offline pronunciation diagnostics and adaptive minimal-pair practice queues.

## Requirements

### Requirement: Lossless SQLite v3 incremental migration and backup compatibility
The system SHALL upgrade existing SQLite v1 and v2 databases to schema version 3 without data loss, creating an automatic pre-migration backup file, adding phoneme progress, phoneme-pair confusion statistics, and diagnostic snapshot tables, extending learner profile with a phonetics onboarding completion flag, and preserving backward-compatible full JSON backup export and import.

#### Scenario: Existing v2 database upgrades without losing prior learning data
- **WHEN** a user opens the application with an existing schema version 2 database containing cards, reviews, mistakes, and unit progress
- **THEN** the system creates a `.v2.bak` backup before migrating, upgrades schema version to 3, retains all existing rows intact, and initializes `phonetics_onboarding_done` to false

#### Scenario: Importing a legacy v2 JSON backup succeeds cleanly
- **WHEN** a user imports a JSON backup exported from schema version 2 that omits phonetics tables
- **THEN** the system restores all v2 data and initializes empty phonetics progress records without failing validation

### Requirement: Offline pronunciation confusion diagnostic
The system SHALL provide a 5-question quick diagnostic (and an optional 8-question full diagnostic covering all eight curated Chinese-learner contrast packs) using spoken minimal-pair audio discrimination, persisting results and identifying weak contrast packs.

#### Scenario: Completing diagnostic identifies weak contrast packs
- **WHEN** a learner completes all diagnostic listening prompts and answers incorrectly on one or more contrast packs
- **THEN** the system persists a diagnostic snapshot with accuracy and identified weak pack identifiers, highlights those packs as top recommendations, and allows starting targeted practice in one click

#### Scenario: Perfect diagnostic confirms strong baseline discrimination
- **WHEN** a learner answers every diagnostic item correctly
- **THEN** the system persists the 100% diagnostic snapshot, congratulates the learner, and lets them optionally explore any contrast pack or proceed directly to vocabulary and guided lessons

### Requirement: Minimal-pair drill scoring and confusion tracking
The system SHALL support both A/B identification drills (listen to one word and choose between the two minimal-pair words) and Same/Different discrimination drills (listen to two consecutive words and judge whether they are identical or different), recording per-phoneme mastery and per-pair confusion statistics on every attempt.

#### Scenario: Incorrect answer records pair confusion and feeds review queue
- **WHEN** a learner mistakes `/θ/` for `/s/` in a minimal-pair drill (e.g., choosing `sink` when `think` was played)
- **THEN** the system increments the wrong count for the canonical pair key `s|th`, resets that pair's correct streak, updates individual phoneme attempt metrics, and prioritizes that pair in the confusion-review drill mode

#### Scenario: Repeated accurate practice promotes phoneme mastery
- **WHEN** a learner listens to a phoneme and achieves sustained accuracy across practice attempts (at least 3 correct discriminations with >= 80% accuracy)
- **THEN** the system transitions that phoneme's status from `unseen` or `learning` to `mastered` while allowing the learner to manually toggle status if desired
