# Spec Delta

## Purpose

Powers zero-configuration English pronunciation and lesson audio via local OS speech synthesis, optionally upgrades to locally cached neural TTS when online and configured, and preserves file-based playback and WAV recording for self-imported media and speaking practice.

## ADDED Requirements

### Requirement: Zero-config offline speech synthesis
The system SHALL provide a local text-to-speech engine that discovers available system English voices, auto-selects an English voice, supports playback rates from `0.5×` to `1.5×`, queues multi-line lessons, and emits word or sentence boundary updates for active highlighting.

#### Scenario: Playing bundled lesson audio with zero external files
- **WHEN** a learner clicks Play on a bundled lesson line or word without network access or imported MP3 files
- **THEN** the system synthesizes and speaks the English text locally at the configured playback rate and updates the active word/line highlight as playback progresses

#### Scenario: Graceful notice when no English system voice exists
- **WHEN** the host OS reports no available English speech synthesis voice
- **THEN** the system surfaces a clear, non-fatal notice explaining how to install an English voice pack or enable online neural TTS in Settings without crashing

### Requirement: Optional neural TTS with local cache and fallback
When enabled and reachable, the system SHALL synthesize speech through an optional online neural TTS provider (OpenAI-compatible speech endpoint or optional Edge-TTS), cache generated audio deterministically under the app data directory's `audio/tts_cache/` folder, and reuse cached files offline.

#### Scenario: Repeated playback hits local cache offline
- **WHEN** a learner plays a sentence that was previously synthesized via online neural TTS and later disconnects from the network
- **THEN** the system plays the locally cached audio file immediately without making another network request

#### Scenario: Online TTS failure falls back seamlessly to local voice
- **WHEN** online neural TTS fails due to timeout, missing API key, or network error
- **THEN** the system logs/surfaces a non-blocking fallback hint and automatically plays the utterance using local offline speech synthesis

### Requirement: Existing file playback and WAV recording compatibility
The system SHALL preserve imported audio/SRT segment playback (`[start_ms, end_ms]` auto-pause and single-line loop), `0.5×–1.5×` playback speed, WAV recording for speaking practice, and strict user-triggered playback with no automatic autoplay on page entry.

#### Scenario: No unexpected audio autoplay on navigation
- **WHEN** a learner opens the home screen, a curriculum unit, a reading passage, or a wordbook card
- **THEN** no audio plays until the learner explicitly activates a play control
