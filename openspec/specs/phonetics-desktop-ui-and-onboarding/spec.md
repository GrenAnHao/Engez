# phonetics-desktop-ui-and-onboarding Specification

## Purpose
Delivers an interactive desktop Phonetics & Discrimination workbench inside the Practice hub—featuring an IPA vowel trapezoid, consonant articulation matrix, vector vocal-tract diagrams, and minimal-pair drills with keyboard shortcuts—plus a beginner-friendly phonetics entry path from Onboarding and the Learn home screen.

## Requirements

### Requirement: Integrated Phonetics & Discrimination workspace inside Practice hub
The system SHALL expose an "音标与辨音" tab inside the existing Practice hub switcher while keeping the four-item primary sidebar unchanged, offering three focused sub-views: 48-Phoneme Interactive Chart, Minimal-Pair Trainer, and Quick Pronunciation Diagnostic.

#### Scenario: Switching to Phonetics tab preserves navigation simplicity
- **WHEN** a learner navigates to "专项练" and selects "音标与辨音"
- **THEN** the four-item sidebar remains unchanged and the main canvas renders the phonetics workbench with smooth scrolling and consistent desktop spacing

### Requirement: Interactive IPA vowel chart, consonant matrix, and vocal-tract diagram
The system SHALL display vowels on an interactive IPA trapezoid (with glide arrows for diphthongs) and consonants in a Place-of-Articulation by Manner-of-Articulation matrix, alongside a vector side-profile vocal-tract diagram and Chinese coaching card that update immediately on phoneme selection.

#### Scenario: Selecting a phoneme plays human audio and updates articulation diagram
- **WHEN** a learner clicks a vowel on the IPA trapezoid or a consonant cell in the matrix
- **THEN** the system immediately plays the phoneme's isolated human recording, highlights the selected symbol, renders its tongue position, lip shape, velum/airflow cues, and voicing indicator in the vocal-tract diagram, and shows Chinese near-sound guidance plus clickable example words

#### Scenario: Filtering chart by Chinese-learner difficulty highlights priority sounds
- **WHEN** a learner toggles the "中国学习者高频难点" filter on the phoneme chart
- **THEN** the chart visually emphasizes high-confusion phonemes (such as `/θ/`, `/ð/`, `/v/`, `/ɪ/`, `/æ/`, `/ʊ/`, `/l/`, `/r/`) for rapid focused study

### Requirement: Minimal-pair discrimination workbench with side-by-side error comparison and shortcuts
The system SHALL provide an interactive minimal-pair drill supporting Curated Confusion Packs, Custom Two-Phoneme Contrast, and Weak-Pair Review modes, with playback speed switching (`0.75×` / `1.0×`), side-by-side articulatory comparison after wrong answers, and non-intrusive keyboard shortcuts.

#### Scenario: Answering incorrectly displays side-by-side articulation contrast
- **WHEN** a learner submits a wrong choice in an A/B or Same/Different minimal-pair question
- **THEN** the system reveals both words with differing target phonemes highlighted, renders side-by-side vocal-tract comparison cues for the confused phoneme pair, and provides replay buttons to hear both words back-to-back

#### Scenario: Keyboard shortcuts accelerate minimal-pair practice
- **WHEN** the learner is on the Minimal-Pair Trainer with no text input focused and presses `Space`, `1`, `2`, or `Enter`
- **THEN** `Space` replays the prompt audio, `1` and `2` select the first or second choice before submission, and `Enter` advances to the next question after feedback is shown

### Requirement: Beginner phonetics onboarding entry path
The system SHALL connect phonetics to the main beginner learning journey ("音标与辨音 → 单词 → 句子 → 引导课") by offering a beginner phonetics option during Onboarding and a dismissible/completable Phonetics Kickstart card on the Learn page for A1 learners or learners who opted into phonetics onboarding.

#### Scenario: Beginner opts into phonetics kickstart during onboarding
- **WHEN** a learner selects A1 or chooses "从零基础音标发音起步" during Onboarding, or completes the optional 5-question pronunciation diagnostic after placement
- **THEN** the system persists their diagnostic outcome (if taken) and guides them directly to the Phonetics workbench or displays a prominent Phonetics Kickstart card at the top of the Learn page

#### Scenario: Completing or skipping phonetics kickstart unlocks clean Learn home
- **WHEN** a learner finishes the phonetics diagnostic / starter pack or clicks "已完成/跳过音标入门" on the Learn kickstart card
- **THEN** the system marks `phonetics_onboarding_done` as true and collapses the kickstart card so daily guided sessions remain the primary focus
