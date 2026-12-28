# audio-waveform-and-yin-pitch Specification

## Purpose
Provides zero-unsafe offline decoding for WAV and MP3 audio segments, normalized waveform envelopes, zero-dependency YIN fundamental frequency (F0) pitch contours with speaker-median semitone normalization, contour similarity comparison, and deterministic CMUdict-based intonation guides when no reference audio file exists.

## Requirements

### Requirement: Offline WAV and MP3 decoding with optional segment slicing
The audio subsystem SHALL decode PCM WAV recordings (8/16/24/32-bit integer and 32-bit float, mono or multi-channel downmixed to mono) and MP3 reference files offline without unsafe code or external C toolchains, SHALL support optional `[start_ms, end_ms]` slicing, and SHALL return typed non-fatal errors for missing, empty, or unsupported audio files.

#### Scenario: Decoding WAV recordings and bundled MP3 clips yields normalized mono samples
- **WHEN** callers decode a recorded PCM WAV file (optionally bounded by `[start_ms, end_ms]`) or a bundled/imported MP3 file
- **THEN** the decoder returns finite mono PCM samples in `[-1.0, 1.0]` along with the sample rate and duration matching the requested segment bounds

#### Scenario: Unsupported or missing files fail safely with typed errors
- **WHEN** callers request analysis on a missing, corrupted, or unsupported format file
- **THEN** the decoder returns a typed non-fatal error without panicking or disrupting audio playback

### Requirement: Waveform envelope and zero-dependency YIN fundamental frequency extraction
The audio subsystem SHALL compute a normalized 96-bin RMS/peak waveform envelope in `[0.0, 1.0]` and SHALL extract fundamental frequency (F0) frames across 75–500 Hz using the YIN algorithm with energy gating, parabolic interpolation, 3-point median smoothing, voiced/unvoiced masking, and speaker-median semitone normalization (`semitone_rel`).

#### Scenario: Synthetic sine waves yield accurate F0 and normalized waveform bins
- **WHEN** callers analyze a synthetic 220 Hz or 440 Hz sine-wave WAV signal
- **THEN** the extracted median F0 is within ±2% of the true frequency, all waveform envelope bins lie within `[0.0, 1.0]`, and voiced `semitone_rel` values are finite and centered near `0.0`

#### Scenario: Silent audio produces unvoiced frames without NaN or panic
- **WHEN** callers analyze a completely silent or near-zero-energy audio buffer
- **THEN** all pitch frames are marked unvoiced, no `NaN` or infinite values are emitted, and analysis completes cleanly

### Requirement: Speaker-normalized contour comparison and offline CMUdict intonation guide
The audio subsystem SHALL compare reference and learner pitch contours in speaker-normalized semitone space to produce a bounded similarity score and concise Chinese prosody feedback, and the core domain layer SHALL generate a deterministic CMUdict-derived word-stress and rising/falling intonation guide whenever no reference audio file is available on disk.

#### Scenario: Octave-shifted rising intonation achieves high contour similarity
- **WHEN** callers compare two contours having identical rising pitch shape separated by one octave (for example, 130 Hz→180 Hz vs 260 Hz→360 Hz)
- **THEN** semitone normalization removes the pitch-register offset and produces a high similarity score alongside positive intonation guidance

#### Scenario: Offline sentence without reference audio produces deterministic stress and intonation guide
- **WHEN** a learner practices a sentence using local TTS with no local MP3/WAV reference file
- **THEN** the system resolves word stress markers (`0`/`1`/`2`) from the offline CMUdict index and sentence-final punctuation (`?` vs `.`/`!`) to produce a deterministic stress and rising/falling intonation guide
