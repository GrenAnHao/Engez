# Spec Delta

## Purpose

Extends the mistake notebook to capture seven learning error sources with structured attribution, deduplicated occurrence tracking, listening cause tagging, weekly top-5 insights, and offline format-rotating cross-day remediation.

## ADDED Requirements

### Requirement: Expanded mistake sources, attribution metadata, and deduplicated capture
The system SHALL support seven mistake sources (`speaking`, `writing`, `listening`, `vocab`, `spelling`, `pronunciation`, and `grammar`) with structured attribution metadata (`error_tag`, optional canonical `phoneme_pair_key`, optional `detail_json`, `occurrence_count`, `correct_streak`, `last_practiced_day`, `last_drill_kind`, and `updated_at`), and SHALL deduplicate repeated unresolved mistakes sharing the same `(source, normalized corrected text, phoneme_pair_key)` key.

#### Scenario: Review Again and wordbook spelling errors auto-capture with pattern classification
- **WHEN** a learner rates a review card `Again`, chooses the wrong meaning in the wordbook, or submits a misspelled word such as `recieve` for `receive`
- **THEN** the system records a mistake with the appropriate source (`vocab` or `spelling`) and deterministic spelling pattern classification (`spelling_transposition` for `recieve` vs `receive`, as well as omission, extra letter, or substitution for other spelling errors)

#### Scenario: Minimal-pair miss links directly to the confused phoneme pair
- **WHEN** a learner answers incorrectly in a minimal-pair discrimination drill
- **THEN** the system records a `pronunciation` mistake tagged with the canonical phoneme pair key (such as `s|th`) so it can be filtered and linked back to the phonetics drill

#### Scenario: Repeated unresolved mistake increments occurrence count without duplicating rows
- **WHEN** an identical unresolved mistake with the same source, normalized corrected text, and phoneme pair key occurs again
- **THEN** the system increments `occurrence_count` on the existing unresolved record, resets `correct_streak` to `0`, updates timestamps and latest `original` text, and avoids inserting a duplicate unresolved row

### Requirement: Listening dictation error-cause tagging
The system SHALL automatically record failed listening dictation attempts as `listening` mistakes and SHALL provide one-click cause-tag chips (`listening_linking`, `listening_weak_form`, `listening_unknown_word`, and `listening_too_fast`) directly alongside the dictation feedback panel.

#### Scenario: Tagging a failed dictation updates the recorded mistake attribution
- **WHEN** a learner fails a dictation attempt in graded listening or imported audio listening and clicks a cause-tag chip such as `没听出连读`
- **THEN** the system updates that mistake's `error_tag` to `listening_linking` and reflects the selected cause immediately in both the listening panel and the mistake notebook

### Requirement: Weekly top-5 mistake insights and multi-dimensional filtering
The system SHALL compute a rolling 7-UTC-day insight ranking the top 5 error tags weighted by `occurrence_count`, and SHALL allow filtering the mistake notebook by source, error tag, search text, and resolved status.

#### Scenario: Weekly insights rank recurring tags by occurrence count
- **WHEN** the learner has unresolved and recent mistakes spanning multiple error tags within the last 7 UTC days
- **THEN** the mistake notebook displays up to 5 top tags ordered by total weighted occurrence count within that window, and excludes older mistakes outside the 7-day window from the weekly ranking

#### Scenario: Filtering narrows displayed mistakes without mutating records
- **WHEN** the learner filters by a specific source, error tag, search keyword, or toggles resolved visibility
- **THEN** only matching mistake records are displayed while all underlying statistics and records remain intact

### Requirement: Offline format-rotating remediation and cross-day 3-streak mastery
The system SHALL provide a fully offline mistake remediation drill queue that rotates away from each mistake's `last_drill_kind` (for example, rotating a choice error into spelling or dictation), promotes a mistake to `resolved = true` after 3 correct checks across distinct UTC days, resets the streak on failure, keeps manual resolution available, and links `pronunciation` mistakes directly back to the phonetics minimal-pair trainer.

#### Scenario: Format rotation avoids repeating the previous drill format
- **WHEN** a learner launches offline remediation for a mistake whose `last_drill_kind` was recorded as a choice drill
- **THEN** the remediation engine selects a different supported drill format (such as spelling or listening dictation) without requiring any AI API key

#### Scenario: Passing on three distinct UTC days resolves the mistake automatically
- **WHEN** a learner passes remediation for the same mistake on 3 distinct UTC calendar days
- **THEN** `correct_streak` reaches `3` and the system automatically sets `resolved = true`

#### Scenario: Multiple passes on the same UTC day do not double-count the daily streak
- **WHEN** a learner passes remediation for the same mistake twice on the same UTC calendar day
- **THEN** the system updates `last_drill_kind` and timestamps on the second pass without incrementing `correct_streak` beyond the count achieved by the first pass that day

#### Scenario: Failing remediation resets the streak
- **WHEN** a learner answers incorrectly during remediation for a mistake with `correct_streak > 0`
- **THEN** the system resets `correct_streak` to `0`, records the failed drill format, and keeps `resolved = false`

#### Scenario: Pronunciation mistake opens targeted minimal-pair drill
- **WHEN** a learner activates the practice link on a `pronunciation` mistake carrying a `phoneme_pair_key`
- **THEN** the application navigates to the phonetics minimal-pair trainer pre-configured for that phoneme contrast
