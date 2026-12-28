# Spec Delta

## Purpose

Provides zero-setup offline English-Chinese word lookups, optional external ECDICT dictionary attachment, automatic LingQ-style word familiarity tracking with vocabulary estimation, and ready-to-study graded wordbooks linked to spaced repetition.

## ADDED Requirements

### Requirement: Bundled compact offline lexicon
The system SHALL ship a compact built-in English-Chinese lexicon covering core A1–C1 vocabulary with phonetic symbols, part of speech, Chinese definitions, CEFR tags, and frequency ranks so lookups work offline with zero setup.

#### Scenario: Instant offline lookup without API key or network
- **WHEN** a learner clicks an English word while offline and without an AI API key
- **THEN** the system resolves and displays the word's phonetic symbol, part of speech, Chinese meaning, and CEFR tag from the local lexicon

#### Scenario: Inflected word normalization matches base entry
- **WHEN** a learner clicks an inflected form such as `studies`, `running`, or `went`
- **THEN** the system normalizes the token to its base form (`study`, `run`, `go`) and returns the corresponding lexicon entry when an exact surface match is absent

### Requirement: Optional external ECDICT attachment
The system SHALL allow learners to attach an existing external ECDICT SQLite database from Settings and query it seamlessly as a read-only fallback whenever a word is missing from the compact built-in lexicon.

#### Scenario: Attaching valid external dictionary expands coverage
- **WHEN** a learner selects a valid external ECDICT SQLite file in Settings
- **THEN** the system validates its readable dictionary schema, saves the path in local settings, and resolves rare words missing from the built-in lexicon from that external database

#### Scenario: Invalid external dictionary shows clear error
- **WHEN** a learner selects a file that is missing or lacks the expected dictionary columns
- **THEN** the system rejects the attachment with an actionable error message and continues using the built-in lexicon safely

### Requirement: Word familiarity state machine and vocabulary estimation
The system SHALL track per-word familiarity states (`New`, `Learning`, `Known`, `Ignored`) independently across all reading texts and compute an estimated active vocabulary count from known and learning entries.

#### Scenario: Clicking a word updates state and highlights across texts
- **WHEN** a learner marks `deliberate` as `Learning` in one lesson and opens another lesson containing `deliberate`
- **THEN** the system displays `deliberate` with the learning highlight color in both lessons and increments the learner's tracked vocabulary statistics

#### Scenario: Adding word to spaced repetition creates card cleanly
- **WHEN** a learner clicks "加入复习" inside a word lookup card
- **THEN** the system marks the word as `Learning` and creates or reuses a corresponding FSRS `word` review card without creating duplicates

### Requirement: Out-of-the-box graded wordbooks
The system SHALL bundle six selectable graded wordbooks spanning survival A1, daily A2, intermediate B1, exam high-frequency B2, IELTS B2–C1, and career/tech B1–C1, enrolling learners into daily new-word batches linked to FSRS review.

#### Scenario: Enrolling in a wordbook serves daily new words immediately
- **WHEN** a learner selects a graded wordbook and sets a daily new-word target
- **THEN** the Wordbook practice mode immediately presents new words with definitions, example sentences, pronunciation playback, and one-click `认识` (`Known`) or `加入复习` (`Learning` + FSRS card) actions
