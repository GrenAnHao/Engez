# Spec Delta

## MODIFIED Requirements

### Requirement: Optional neural TTS with local cache and fallback
When enabled and reachable, the system SHALL synthesize speech through an optional OpenAI-compatible online neural TTS provider (`/audio/speech`), using the configured online voice and online model, synthesize cached audio at a neutral `1.0` speed independent of playback rate, apply the learner's configured `0.5×–1.5×` playback rate exactly once on the local audio player, cache generated audio deterministically under the app data directory's `cache/tts/` folder keyed by `(provider, voice, text)` so one synthesis serves all playback speeds, and reuse cached files offline. The system MUST NOT expose or persist the unimplemented Edge-TTS mode.

#### Scenario: Repeated playback hits local cache offline
- **WHEN** a learner plays a sentence that was previously synthesized via online neural TTS and later disconnects from the network
- **THEN** the system plays the locally cached audio file immediately at the learner's current playback rate without making another network request

#### Scenario: Online TTS failure falls back seamlessly to local voice
- **WHEN** online neural TTS fails due to timeout, missing API key, or network error
- **THEN** the system surfaces a non-blocking fallback hint and automatically plays the utterance using local offline speech synthesis at the configured rate

## ADDED Requirements

### Requirement: Online TTS playback rate and voice isolation
The system SHALL keep local OS TTS voice selection, online TTS voice selection, and online TTS model selection independent, SHALL apply playback speed exactly once per utterance (whether on cache miss playback or cache hit playback), and SHALL reuse a single neutral-speed cached audio file when the learner changes playback rate.

#### Scenario: Non-default playback rate is applied once rather than squared
- **WHEN** online TTS mode is active and the learner sets playback rate to `1.5×` (or `0.75×`) and plays an uncached sentence for the first time and replays it from cache
- **THEN** the synthesis request is issued at neutral `speed = 1.0` and the cached MP3 is played back by the local player at `1.5×` (or `0.75×`), not `2.25×` (or `0.5625×`), on both first play and cache-hit replay

#### Scenario: Changing playback rate reuses existing cached synthesis
- **WHEN** a sentence has been synthesized and cached at neutral speed and the learner subsequently changes the playback rate and plays it again
- **THEN** the system hits the same cached file without issuing a new `/audio/speech` HTTP request

#### Scenario: Local voice choice never leaks into online synthesis
- **WHEN** the learner selects a local OS voice (such as a `Microsoft ...` voice ID) in local mode, then switches to OpenAI online TTS mode without picking an online voice
- **THEN** online synthesis sends a valid online voice identifier (default `alloy` or the saved online voice) rather than the local SAPI voice ID, and local playback continues using the saved local OS voice

#### Scenario: Switching TTS modes preserves each engine's selection
- **WHEN** the learner configures online voice `nova` and model `tts-1-hd` in OpenAI mode, switches to local mode and selects a local voice, then switches back to OpenAI mode
- **THEN** OpenAI mode restores `nova` and `tts-1-hd` while local mode retains the chosen local voice

### Requirement: Only supported TTS modes are offered and legacy Edge mode normalizes to local
The system SHALL only offer `local` (local system voice) and `openai` (OpenAI-compatible neural voice) TTS modes in Settings, and MUST normalize any legacy persisted or imported `edge` TTS mode to `local` on deserialization or database read without surfacing an unsupported-feature error.

#### Scenario: Legacy persisted edge mode degrades cleanly to local
- **WHEN** a database or legacy JSON backup contains `tts_mode` equal to `"edge"`
- **THEN** loading or importing it yields `local` TTS mode, playback immediately uses local system TTS without attempting an Edge network request, and Settings highlights the local voice option

#### Scenario: Settings TTS switcher shows exactly two supported modes
- **WHEN** the learner opens `成长与设置 → 有声与 TTS 语音引擎`
- **THEN** the engine switcher presents only `本地系统语音（离线）` and `在线神经语音（/audio/speech）`, and shows voice/model controls matching the selected engine

### Requirement: TTS cache maintenance is non-blocking
Clearing the TTS cache SHALL execute on a background blocking task rather than on the UI thread, prevent concurrent duplicate clears while one is in flight, and report completion or failure via the application's asynchronous event channel with a user-visible summary.

#### Scenario: Clearing TTS cache leaves UI responsive and reports reclaimed space
- **WHEN** the learner clicks `清理 TTS 缓存` while many cached MP3 files exist
- **THEN** the UI thread does not synchronously delete files, the button enters a loading/disabled state until the background task finishes, and a completion notice reports the number of removed files and reclaimed bytes without affecting personal data
