# Spec Delta

## Purpose

Upgrades the local SQLite database losslessly from schema version 3 to 4 with automatic pre-migration backups, a widened 7-source `mistakes` table, a new `shadowing_attempts` table, repository CRUD APIs, and backward-compatible full JSON backup export and import.

## ADDED Requirements

### Requirement: Lossless SQLite v3-to-v4 migration with automatic backup and table rebuild
The system SHALL upgrade existing SQLite databases to schema version 4 without data loss, creating an automatic `<db>.v3.bak` checkpoint backup before migrating from version 3 (while preserving `.v1.bak` and `.v2.bak` backups for older versions), rebuilding `mistakes` in a single transaction to widen its `source` check constraint to 7 values and add the 8 attribution/remediation columns, creating `shadowing_attempts`, and supporting idempotent re-execution of migration.

#### Scenario: Existing v3 database migrates to v4 preserving all rows
- **WHEN** a user opens an existing schema version 3 database containing mistakes (both unresolved and resolved), cards, reviews, and phonetics records
- **THEN** the system creates a `.v3.bak` backup file before migrating, upgrades `PRAGMA user_version` to `4`, preserves every prior row, initializes existing `resolved = 1` mistakes with `correct_streak = 3` and `occurrence_count = 1`, initializes unresolved rows with `correct_streak = 0` and `occurrence_count = 1`, and creates the `shadowing_attempts` table (20 tables total)

#### Scenario: Upgrading directly from v1 or v2 reaches v4 cleanly
- **WHEN** a user opens an existing schema version 1 or 2 database
- **THEN** the system creates the corresponding `.v1.bak` or `.v2.bak` backup, applies all schema upgrades cleanly to version 4 without losing prior records, and re-running migration afterward produces no errors or duplicate columns

### Requirement: Backward-compatible full JSON backup export and import
The system SHALL export schema version 4 backups including the extended mistake fields and `shadowing_attempts`, SHALL import legacy schema version 1, 2, and 3 JSON backups cleanly using sensible defaults for omitted v4 fields and tables, and SHALL report the current schema version and table count (20 tables) in export confirmation messages.

#### Scenario: Importing a legacy v2 or v3 backup succeeds with defaults
- **WHEN** a user imports a JSON backup exported from schema version 2 or 3 that omits v4 mistake columns and `shadowing_attempts`
- **THEN** the system restores all prior records intact, defaults omitted mistake metadata (`occurrence_count = 1`, `correct_streak = 3` if resolved else `0`), initializes an empty shadowing history, and passes validation

#### Scenario: Exporting a v4 database round-trips all v4 fields
- **WHEN** a user exports a schema version 4 database and imports it into a fresh database
- **THEN** the exported JSON reports `schema_version = 4`, preserves all extended mistake attribution/streak fields and `shadowing_attempts` rows verbatim, and the UI export confirmation reports v4 and 20 tables

### Requirement: Persistence APIs for mistake remediation and shadowing attempts
The storage layer SHALL expose zero-UI-dependency persistence methods for deduplicated mistake upsert (`record_or_bump_mistake`), listening/error tag updates (`update_mistake_error_tag`), cross-day remediation outcome recording (`record_mistake_remediation`), and shadowing attempt history management (`insert_shadowing_attempt`, `list_recent_shadowing_attempts`, and `delete_shadowing_attempt`).

#### Scenario: Storage APIs round-trip mistakes and shadowing attempts accurately
- **WHEN** callers insert or bump mistakes, update error tags, record remediation outcomes across UTC days, and insert, list, or delete shadowing attempts
- **THEN** all persisted values match exactly on subsequent queries and respect foreign-key and check constraints
