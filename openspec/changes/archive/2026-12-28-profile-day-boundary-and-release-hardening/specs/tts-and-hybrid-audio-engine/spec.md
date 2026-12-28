# Delta Spec: tts-and-hybrid-audio-engine

## MODIFIED Requirements

### Requirement: Optional neural TTS with local cache and fallback
系统 SHALL 提供在线神经 TTS（OpenAI 兼容接口）作为可选增强并在不可用时自动回退本地 SAPI，绝不用离线合成冒充神经模型。语速独立于听力材料语速：本地 SAPI 与 OpenAI 合成都使用画像 `tts_rate`（合成固定 `speed=1.0`，本地播放倍速在播放器上施加一次，OpenAI 缓存音频播放时在 `audio` 播放器上设置 `tts_rate`）。合成缓存键包含 `openai:<model>`、音色、`1.0` 基准速、文本与请求哈希，存于 `<cache_dir>/tts/`；非阻塞读取、限时后台合成与写入。

#### Scenario: Repeated playback hits local cache offline
- **WHEN** a learner plays a sentence that was previously synthesized via online neural TTS and later disconnects from the network
- **THEN** the system plays the locally cached audio file immediately at the learner's current playback rate without making another network request

#### Scenario:  Online TTS failure falls back seamlessly to local voice
- **WHEN** online neural TTS fails due to timeout, missing API key, or network error
- **THEN** the system surfaces a non-blocking fallback hint and automatically plays the utterance using local offline speech synthesis at the configured rate

## ADDED Requirements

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
