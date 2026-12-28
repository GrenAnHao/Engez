# cmudict-and-minimal-pairs Specification

## Purpose
Provides an offline compact English pronunciation dictionary derived from CMUdict, deterministic phoneme-to-word mapping, an offline minimal-pair generator, and eight curated contrast packs targeting the most common pronunciation confusions among Chinese learners.

## Requirements

### Requirement: Bundled compact CMUdict pronunciation index
The system SHALL ship a compressed offline English pronunciation dictionary derived from the BSD-licensed CMU Pronouncing Dictionary filtered to high-frequency vocabulary intersecting the built-in lexicon, preserving phoneme sequences and lexical stress markers.

#### Scenario: Offline pronunciation lookup succeeds without network
- **WHEN** the system initializes pronunciation data offline
- **THEN** it loads the compact pronunciation index into memory with at least 15,000 common English words mapped to normalized phoneme sequences and stress markers

#### Scenario: Pronunciation license notice is bundled
- **WHEN** the application assets are inspected
- **THEN** the phonetics attribution notice includes the BSD-2-Clause license text and source attribution for CMUdict

### Requirement: Deterministic offline minimal-pair generation
The system SHALL generate minimal pairs for any pair of distinct English phonemes present in the pronunciation dictionary by finding high-frequency word pairs whose phoneme sequences have equal length and differ at exactly one phoneme position corresponding to the target pair.

#### Scenario: Generating minimal pairs for two vowels or two consonants
- **WHEN** a learner selects any two distinct supported phonemes (such as `/ɪ/` and `/iː/`, or `/θ/` and `/s/`)
- **THEN** the system deterministically returns a deduplicated list of real minimal-pair words (such as `ship`/`sheep`, `live`/`leave`, or `think`/`sink`), ordered by learner familiarity/frequency and enriched with IPA transcriptions and Chinese meanings

#### Scenario: Filtering out obscure words and homophones
- **WHEN** the minimal-pair generator evaluates candidate words from the pronunciation index
- **THEN** it excludes proper nouns, non-alphabetic tokens, entries without Chinese definitions in the built-in lexicon, and homophone pairs that share identical spelling or pronunciation

#### Scenario: Unsupported or sparse phoneme pair handles empty results cleanly
- **WHEN** a learner chooses two phonemes that yield no qualifying minimal pairs in the dictionary
- **THEN** the system informs the learner clearly and suggests the nearest curated contrast pack instead of entering a broken drill state

### Requirement: Curated Chinese-learner confusion contrast packs
The system SHALL bundle eight curated minimal-pair contrast packs targeting high-frequency Chinese-learner confusions: `/θ/-/s/` & `/ð/-/z/`, `/v/-/w/`, `/l/-/n/` & `/l/-/r/`, `/ɪ/-/iː/`, `/æ/-/e/`, `/ʊ/-/uː/`, `/ʃ/-/s/` & `/tʃ/-/tr/`, and final voiced/voiceless stops without trailing schwa insertion.

#### Scenario: Every curated pack ships ready-to-drill pairs offline
- **WHEN** a learner opens any of the eight curated contrast packs
- **THEN** the system provides a Chinese explanation of why Chinese speakers commonly confuse the pair, articulation contrast cues, and at least eight verified minimal-pair items available immediately offline
