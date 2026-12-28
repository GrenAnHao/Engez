# pronunciation-shadowing-and-word-feedback Specification

## Purpose
Delivers an integrated Shadowing & Intonation workbench inside the desktop app with cross-module launch buttons, non-blocking A/B playback and timed shadowing capture, native vector waveform and pitch-contour visualization, and optional Whisper word-level feedback linked to CMUdict weak phonemes.

## Requirements

### Requirement: Integrated Shadowing and Intonation workbench
The desktop application SHALL preserve the 4-item sidebar and 6-item Practice switcher, SHALL add `跟读与语调` as the 4th sub-tab inside `专项练 → 音标与辨音`, SHALL allow loading target sentences from curriculum units, roleplay lines, imported listening segments (preserving reference audio path and segment timestamps), unresolved mistakes, or custom text, and SHALL provide one-click `送去跟读对比` buttons from `阶梯精听`, `自导听力`, and `情景口语`.

#### Scenario: Cross-module button pre-populates the shadowing workbench
- **WHEN** a learner clicks `送去跟读对比` from a listening segment (with audio path and bounds), a graded listening sentence, or a roleplay line
- **THEN** the application navigates to `专项练 → 音标与辨音 → 跟读与语调` with the target text, translation, and optional reference audio path/time bounds pre-loaded

### Requirement: A/B comparison playback and timed Shadowing mode
The workbench SHALL support reference playback at `0.75×`, `0.85×`, or `1.0×`, recording and replay, non-blocking A/B alternating comparison, and a timed Shadowing mode using non-blocking timer state transitions.

#### Scenario: A/B alternating playback transitions cleanly without blocking the UI
- **WHEN** a learner has both a reference source and a recorded attempt and triggers A/B comparison playback
- **THEN** the non-blocking timer state machine plays the reference, pauses for the 350 ms gap, and then plays the learner recording without sleeping on the UI thread

#### Scenario: Shadowing mode auto-arms recording after 0.5-second delay
- **WHEN** the learner enables Shadowing mode and starts a shadowing round
- **THEN** the state machine waits through the configured 0.5-second delay before transitioning into active recording cleanly and deterministically

### Requirement: Native vector waveform and pitch-contour visualization
The workbench SHALL render theme-aware dual-track waveform envelopes and semitone-normalized YIN pitch contours natively on the UI canvas, overlaying the decoded reference pitch curve when a reference audio file exists or the offline CMUdict stress and intonation guide when operating with local TTS only.

#### Scenario: Headless canvas rendering succeeds cleanly for both reference modes
- **WHEN** the shadowing view renders with a decoded reference curve or with an offline CMUdict intonation guide across light and dark themes
- **THEN** rendering completes without panics, zero-size layout failures, or NaN geometry coordinates

### Requirement: Optional Whisper word-level feedback linked to CMUdict weak phonemes
When an ASR backend is configured, stopping a shadowing recording SHALL transcribe audio, display word-level diff feedback with CMUdict weak-phoneme suggestions, and allow saving missed words as mistakes; when no ASR backend is configured, the workbench SHALL show a calm offline self-check state without an error banner.

#### Scenario: Configured ASR highlights missed words and suggests weak phonemes
- **WHEN** an ASR backend is configured and returns a transcript missing words containing difficult phonemes such as `/θ/` in `think`
- **THEN** the workbench displays the word-level diff with red wavy underlines, surfaces `/θ/` with a one-click action to open its minimal-pair drill pack, and allows saving the missed word as a mistake

#### Scenario: Offline mode without ASR shows calm self-check status
- **WHEN** no Whisper backend is configured and a learner finishes a shadowing recording
- **THEN** the workbench displays the acoustic waveform, pitch contour, and offline self-check guidance without displaying any error alert
