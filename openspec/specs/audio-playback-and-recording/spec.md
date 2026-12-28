# audio-playback-and-recording Specification

## Purpose
定义 `english-audio` 的统一音频控制契约，涵盖本地音频加载、播放/暂停/定位、0.5×–1.5× 语速调节、片段边界自动暂停与单句循环、结束回调通知、WAV 麦克风录音以及用户主动触发的示范音频或本地 TTS 播放。

## Requirements

### Requirement: AudioController playback API and rate control
`english-audio` SHALL 暴露 `AudioController` 封装底层播放能力，提供 `load_audio(path)`、`play()`、`pause()`、`seek(ms)`、`set_rate(rate)`、`position_ms()`、`duration_ms()` 与 `set_on_finished(cb)`。`set_rate` MUST 支持听力要求范围 `0.5` 至 `1.5` 倍速，并对非法或非有限值进行保护处理。

#### Scenario: Load, play, seek, and report finish callback for audio file
- **WHEN** 调用 `load_audio` 加载合法音频文件（如 mp3 或 wav），注册 `set_on_finished` 回调并执行 `play()`
- **THEN** 播放器进入播放状态，`position_ms()` 随进度推进，`duration_ms()` 在元数据就绪后返回音频总时长
- **AND** 播放到达文件末尾时触发一次 `on_finished` 回调

#### Scenario: Missing or unreadable audio file returns error
- **WHEN** 调用 `load_audio` 传入不存在的路径
- **THEN** 返回明确错误且不破坏已有控制器稳定性

#### Scenario: Playback rate clamps cleanly to supported bounds
- **WHEN** 调用 `set_rate(0.5)`、`set_rate(1.5)` 或传入越界/NaN 速率
- **THEN** 有效值准确传递到底层播放器，非法值被忽略或钳制在合法范围

### Requirement: Segment-bounded playback and single-sentence looping
`AudioController` SHALL 支持设定播放区间 `[start_ms, end_ms]` 及单句循环开关。单句播放到达 `end_ms` 时，若未开启循环 MUST 自动暂停并触发结束回调；若开启循环 MUST 自动跳转回 `start_ms` 继续播放。

#### Scenario: Auto-pause at segment end boundary
- **WHEN** 指定区间 `[2000, 5000]` 并关闭循环后开始播放
- **THEN** 播放器从 `2000 ms` 附近开始播放
- **AND** 当 `position_ms() >= 5000` 时自动调用暂停且触发结束回调

#### Scenario: Loop restarts at segment start when enabled
- **WHEN** 指定区间 `[2000, 5000]` 并开启单句循环后播放到达 `5000 ms`
- **THEN** 播放器自动 seek 回 `2000 ms` 并保持播放状态

### Requirement: WAV microphone recording to app audio directory
`AudioController` SHALL 提供 `start_recording(out_path)` 与 `stop_recording() -> Result<PathBuf>` 接口，录制 16-bit PCM WAV 文件至调用方指定的输出路径（应用层固定为 `<app_data_dir>/audio/` 下）。停止录音后返回的文件 MUST 真实存在且字节大小大于 0。

#### Scenario: Record 5-second WAV produces non-empty file
- **WHEN** 调用 `start_recording(out_path)` 持续录制 5 秒后调用 `stop_recording()`（真实麦克风或测试 `FakeMicrophone`）
- **THEN** 返回的 `PathBuf` 指向已完成的 `.wav` 文件且文件大小大于 0 字节

#### Scenario: Stop without active recording returns error
- **WHEN** 在未处于录音状态时调用 `stop_recording()`
- **THEN** 返回明确错误且不panic

### Requirement: Explicit user-triggered demo playback with TTS fallback
系统 SHALL 支持为口语跟读提供示范播放：当目标句关联已有音频片段时播放对应音频；当无关联音频时可通过系统本地 TTS 合成播放。任何音频或 TTS 播放 MUST 由用户主动操作触发，不得在页面打开时自动播放。

#### Scenario: No automatic playback occurs on view open
- **WHEN** 用户打开今日计划、听力或口语页面且未点击任何播放按钮
- **THEN** `AudioController` 保持未播放状态，TTS 处于空闲状态
