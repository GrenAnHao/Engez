# phoneme-catalog-and-audio Specification

## Purpose
Provides a complete offline catalog of 48 English phonetic symbols (vowels and consonants) with structured articulatory guidance, Chinese learner tips, example words, and bundled Creative Commons human recordings for accurate isolated phoneme playback.

## Requirements

### Requirement: Complete 48-phoneme English catalog with dialect annotations
The system SHALL ship an offline catalog covering 48 English phonetic symbols organized into monophthong vowels (12), diphthong vowels (8), core consonants (24), and pedagogical consonant clusters (`/tr/`, `/dr/`, `/ts/`, `/dz/`), displaying General American (GA) notation by default with British RP equivalents where pronunciations diverge.

#### Scenario: Inspecting any phoneme returns full educational metadata
- **WHEN** a learner selects any of the 48 phonemes in the offline catalog
- **THEN** the system provides its IPA symbol, vowel or consonant classification, articulation attributes (tongue position, lip rounding, voicing, place and manner of articulation), Chinese near-sound comparison, common error warning, and at least three high-frequency example words with highlighted target spellings

#### Scenario: Voiced and voiceless consonant pairs are explicitly linked
- **WHEN** a learner views a consonant that belongs to a voiced/voiceless pair (such as `/θ/` and `/ð/`, or `/p/` and `/b/`)
- **THEN** the system identifies its paired counterpart and indicates whether vocal-cord vibration is active

### Requirement: Bundled human isolated-phoneme audio with license attribution
The system SHALL bundle human-recorded isolated audio clips for every phoneme in a cross-platform playable audio format together with machine-readable and human-readable Creative Commons attribution notices, enabling zero-setup offline playback without relying on text-to-speech for isolated sounds.

#### Scenario: Playing an isolated phoneme offline uses human audio
- **WHEN** a learner triggers playback for any of the 48 phonemes with no network connection and no AI API key
- **THEN** the system prepares the bundled audio clip locally if not yet extracted and plays the human isolated phoneme recording at the user's selected playback rate

#### Scenario: Missing or corrupted phoneme clip degrades gracefully
- **WHEN** an isolated phoneme audio file cannot be read or decoded at runtime
- **THEN** the system does not crash, falls back to speaking the phoneme's first example word via the local speech engine, and displays a non-blocking notice

### Requirement: Example word playback and dictionary linkage
The system SHALL allow learners to play any example word associated with a phoneme and view its phonetic transcription and Chinese meaning offline.

#### Scenario: Clicking an example word plays spoken audio
- **WHEN** a learner clicks an example word on a phoneme detail card
- **THEN** the system plays the full spoken word through the hybrid audio player and displays its IPA transcription and Chinese definition
