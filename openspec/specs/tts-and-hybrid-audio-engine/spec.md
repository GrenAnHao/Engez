# tts-and-hybrid-audio-engine Specification

## Purpose
Powers zero-configuration English pronunciation and lesson audio via local OS speech synthesis, optionally upgrades to locally cached neural TTS when online and configured, and preserves file-based playback and WAV recording for self-imported media and speaking practice.

## Requirements

### Requirement: Zero-config offline speech synthesis
The system SHALL provide a local text-to-speech engine that discovers available system English voices, auto-selects an English voice, supports playback rates from `0.5×` to `1.5×`, queues multi-line lessons, and emits word or sentence boundary updates for active highlighting.

#### Scenario: Playing bundled lesson audio with zero external files
- **WHEN** a learner clicks Play on a bundled lesson line or word without network access or imported MP3 files
- **THEN** the system synthesizes and speaks the English text locally at the configured playback rate and updates the active word/line highlight as playback progresses

#### Scenario: Graceful notice when no English system voice exists
- **WHEN** the host OS reports no available English speech synthesis voice
- **THEN** the system surfaces a clear, non-fatal notice explaining how to install an English voice pack or enable online neural TTS in Settings without crashing

### Requirement: Optional neural TTS with local cache and fallback
系统 SHALL 提供在线神经 TTS（OpenAI 兼容接口）作为可选增强并在不可用时自动回退本地 SAPI，绝不用离线合成冒充神经模型。语速独立于听力材料语速：本地 SAPI 与 OpenAI 合成都使用画像 `tts_rate`（合成固定 `speed=1.0`，本地播放倍速在播放器上施加一次，OpenAI 缓存音频播放时在 `audio` 播放器上设置 `tts_rate`）。合成缓存键包含 `openai:<model>`、音色、`1.0` 基准速、文本与请求哈希，存于 `<cache_dir>/tts/`；非阻塞读取、限时后台合成与写入。

#### Scenario: Repeated playback hits local cache offline
- **WHEN** a learner plays a sentence that was previously synthesized via online neural TTS and later disconnects from the network
- **THEN** the system plays the locally cached audio file immediately at the learner's current playback rate without making another network request

#### Scenario:  Online TTS failure falls back seamlessly to local voice
- **WHEN** online neural TTS fails due to timeout, missing API key, or network error
- **THEN** the system surfaces a non-blocking fallback hint and automatically plays the utterance using local offline speech synthesis at the configured rate

### Requirement: Existing file playback and WAV recording compatibility
The system SHALL preserve imported audio/SRT segment playback (`[start_ms, end_ms]` auto-pause and single-line loop), `0.5×–1.5×` playback speed, WAV recording for speaking practice, and strict user-triggered playback with no automatic autoplay on page entry.

#### Scenario: No unexpected audio autoplay on navigation
- **WHEN** a learner opens the home screen, a curriculum unit, a reading passage, or a wordbook card
- **THEN** no audio plays until the learner explicitly activates a play control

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

### Requirement: Independent TTS speech rate and listening material playback rate
`LearnerProfile.tts_rate`（TTS 语音朗读语速）与 `LearnerProfile.listening_material_rate`（听力材料/音频片段语速）SHALL 完全独立：设置页的 TTS 语速滑块只修改 `tts_rate` 与 TTS 引擎参数，不改变听力材料语速；听力页、分级听力页与引导课的材料语速滑块只修改 `listening_material_rate` 与音频播放器参数，不改变 TTS 语速。每次播放前 MUST 在对应播放器上显式设置当前语速，防止共享 `audio` 播放器在播放过缓存 TTS 后残留错误的语速。两者均持久化到画像并在重启后独立恢复。

#### Scenario: Adjusting TTS rate leaves listening material rate unchanged
- **WHEN** 用户将听力材料语速设为 `1.20×`，随后在「设置」把 TTS 语速滑块调到 `0.80×`
- **THEN** `profile.tts_rate` 变为 `0.80`，而材料语速 `listening_material_rate` 仍为 `1.20` 且下一次播放听力片段仍以 `1.20×` 播放

#### Scenario: Adjusting listening material rate leaves TTS rate unchanged
- **WHEN** 用户把 TTS 语速设为 `0.90×`，随后在听力页把材料语速滑块调到 `1.30×`
- **THEN** 下一次听力片段播放速率为 `1.30×`，而随后 `speak_english` 本地 TTS 与 OpenAI 缓存 TTS 播放仍使用 `0.90×` 语速

#### Scenario: Both rates survive reload independently and shadowing reference uses its own rate
- **WHEN** 用户设置 `tts_rate = 0.85` 与 `listening_material_rate = 1.10` 后重新启动应用，并进入跟读模块以跟读自带的 `0.75×` 倍速播放参考示范
- **THEN** 重新加载后 `profile.tts_rate` 为 `0.85`、`listening_material_rate` 为 `1.10`
- **AND** 跟读参考示范按其自身 `shadowing.rate`（如 `0.75×`）播放且不篡改全局 TTS 或材料语速

### Requirement: Actionable TTS fallback notices and failure cooldown
当在线 OpenAI 兼容 TTS 合成失败回退本地语音时，系统 SHALL 将底层错误转换为不包含原始 JSON 或 request_id 的中文原因说明，并给出下一步设置指引。对 HTTP 404（接口不支持 `/audio/speech`）或鉴权失败 SHALL 进入 10 分钟内存冷却期，对限流/超时/其他暂时性错误进入 60 秒冷却期；冷却期内未命中本地缓存的朗读请求 SHALL 直接播放本地语音而不重复发起在线 HTTP 请求。已有缓存 MP3 播放 MUST 不受冷却影响；用户切换语音模式或保存 AI 配置时 MUST 清除冷却与旧错误提示。

#### Scenario: 404 unsupported speech endpoint shows clean guidance and suppresses request storm
- **WHEN** 用户配置的是不支持 `/audio/speech` 的对话接口（返回 404 JSON 错误体），在学习或热身中连续点击多句朗读
- **THEN** 首次回退提示为简洁中文原因与设置建议且不出现 `{` 或 `request_id`，随后 10 分钟冷却期内的朗读直接走本地语音不再发送失败的在线请求，也不反复弹新错误横幅

#### Scenario: Saving AI config or switching TTS mode clears cooldown immediately
- **WHEN** 系统处于 TTS 失败冷却期且用户修改并保存 AI 接口配置或手动切换语音模式
- **THEN** 冷却标记与旧回退提示被清除，下一次朗读立即允许重新尝试在线语音合成
