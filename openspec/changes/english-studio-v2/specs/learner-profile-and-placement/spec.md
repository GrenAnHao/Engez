# Spec Delta

## Purpose

Profiles each learner's goals, daily study commitment, and CEFR English level (A1–C1) on first launch and adapts audio speed, drills, reading scaffolding, and speaking hints across every learning stage.

## ADDED Requirements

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
