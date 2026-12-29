# Agent Note: 桌面异步录音 Starting 状态误判修复与物理麦克风切换

Status: implemented

## Problem

在真实 Windows 桌面环境中点击「跟读与语调」（以及其他录音入口）的开始录音后，界面会立即弹回空闲状态、波形与音高曲线为空，但后台 WASAPI 录音线程仍在持续写入一个 `data` 块长度始终为 `0` 的未收尾 `.wav` 文件（实测膨胀至 `12.6 MB`）；与此同时，当系统默认采集设备被 `ToDesk Virtual Audio` 等虚拟驱动占领时，录到的音频会在固定 `1.01 s` 全零后无限循环同一段 `0.30 s`（`13,230` 采样点）合成波形，导致 YIN 有效发声占比为 `0%`。既有 `FakeMicrophone` 无头测试同步直入 `Recording` 状态，因而未能暴露异步设备启动与虚拟麦克风劫持这两类真实桌面缺陷。

## Decision

1. **将 `RecorderState::Starting` 视为进行中录音，并显式消费异步失败、中断与时长上限自动停止**：在 `crates/audio/src/lib.rs` 中重导出 `AudioInputDevice` 与 `RecorderState`，让 `AudioController::is_recording()` 同时覆盖 `RecorderState::Starting | RecorderState::Recording`（`recording_level()` 仍仅在 `Recording` 时采样）。`start_recording_inner` 在 `recorder.start()` 后立即检查 `RecorderState::Failed` 快速失败；新增 `recorder_state()`、`is_recorder_starting()`、`cancel_recording()`、`take_recorder_failure()`、`take_recorder_interrupted()` 与 `take_recorder_auto_stopped()`（默认挂接 `DEFAULT_MAX_RECORDING_DURATION = 5 min` 上限并经 `ActiveRecordingKind` 回流收尾，详见 [音频区间 seek 解码、单次录音时长上限与音高曲线抽稀](2026-12-29-audio-range-decode-recording-cap-and-contour-decimation.md)），并将 `"stopped before recording started"` 映射为可读中文提示。
2. **统一 `AppState::poll` 生命周期、防串扰与路由切换取消**：`crates/app/src/state.rs` 新增 `recorder_starting` 状态字段，并在 `poll()` 释放 `hybrid_audio` 锁后统一处理 `take_recorder_failure()` 与 `take_recorder_interrupted()`（跟读中断时自动对已收尾片段调用 `finalize_shadowing_recording`）。当 `shadowing.phase == ShadowingPhase::Recording` 时，不再向 `speaking_is_recording` 写入脏状态；`AppState::navigate()` 与 `set_shadowing_target()` 在切换页面或目标句时取消进行中的录音，防止遗留后台采集线程。
3. **延迟发布 `last_user_audio_path` 与保留 `Overlap` 示范播放**：`crates/app/src/state_shadowing.rs` 仅在录音收尾（`finalize_shadowing_recording`）后写入 `last_user_audio_path`，避免录音中提前启用回放/A-B 按钮读取未完成文件；`ShadowingTriggerMode::Overlap` 触发自动录音时保留参考音频播放；`views/phonetics.rs` 在 `Starting` 阶段展示 `"启动麦克风中..."`；`views/roleplay.rs` 与 `shortcuts.rs`（`R` 键）改为通过 `messages.warning(...)` 显式暴露启停错误。
4. **44.1 / 48 kHz 盒式降采样 YIN 与 p95 能量门控**：`crates/audio/src/analysis.rs` 保留原始采样率下的 96 桶波形包络与 `sample_rate` 元数据；当 `sample_rate > 20_000` 时，先对送入 YIN 的信号执行整数倍盒式降采样（44.1 kHz → 14.7 kHz，48 kHz → 16 kHz），将基频计算耗时降至约 `1/9`。能量门控由单帧峰值 RMS 改为帧 RMS 的 95 分位（`(p95_rms * 0.10).max(0.005)`），防止停录时的单次鼠标点击瞬态噪声淹没正常人声帧。
5. **非阻塞麦克风选择与虚拟设备一键切换（仅落本机 `config.toml`）**：`crates/audio/src/lib.rs` 提供 `list_input_devices()` 与 `is_likely_virtual_microphone()` 启发式检测（覆盖 `virtual`、`虚拟`、`todesk`、`sunlogin`、`向日葵`、`vb-cable`、`voicemeeter`、`stereo mix`、`立体声混音` 等关键字），`AudioController` 支持 `set_input_device()` 并透传给 `Recorder::device_id()`。`crates/app/src/paths.rs` 将机器本地设备 ID 读写于 `config.toml` 的 `[audio].input_device_id`（保留 `[ai]` 等其他节），绝不写入 `user-data.db` 或导出备份。自 BUG-4 配置加固起，`save_input_device_id` 通过 `english_ai::update_config_toml` 共享锁与原子替换写入（解析失败拒绝覆盖原文件并返回 `Err`），`AppState::select_audio_input_device` 内存切换立即生效、`spawn_blocking` 落盘后经 `AppEvent::AudioInputDeviceSaveResult` 回传结果：成功才弹「已切换」toast，失败记日志并提示「麦克风已切换，但写入 config.toml 失败」（见 [config.toml 原子并发更新与凭据保护笔记](2026-12-29-config-toml-atomic-update-and-credential-protection.md)）。启动与点击「刷新麦克风」时通过 `spawn_blocking` 异步枚举设备并经 `AppEvent::AudioInputDevicesLoaded` 回传；检测到有效设备为虚拟/远程麦克风且存在物理设备时，跟读台与「成长与设置 → 学习与系统设置」（「有声与 TTS 语音引擎」卡片）共用 `views/common.rs::render_microphone_selector` 展示黄色提示及「一键切换到 <物理麦克风>」按钮。

## 关键不变量与边界

- **本地设备配置与个人学习数据严格分离**：`input_device_id` 属于机器硬件绑定标识，只能（must）存放在本机 `config.toml` 的 `[audio]` 节，严禁（never）进入 SQLite `user-data.db` 或备份 JSON。`[ai]` 节写入（含 `whisper_timeout_secs`）必须保留 `[audio]` 节不变（见 [本地 whisper.cpp 有界可取消执行与多流程转写序号槽](../../implemented/bug-fix/2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)）。
- **异步录音启动语义对齐**：只要底层 `Recorder` 处于 `Starting` 或 `Recording`，`AudioController::is_recording()` 必须（must）返回 `true`，且在 `finalize_shadowing_recording` 之前绝不（never）发布 `last_user_audio_path`。
- **保持纯 Rust 与 UI 非阻塞**：设备枚举、配置写入、音频解码与 YIN 分析必须（must）运行在 `spawn_blocking` 后台线程，相关实现延续 [多源错题自动归因、跨天回炉与离线影子跟读](../../implemented/feature/2026-12-26-mistake-attribution-and-shadowing.md) 的 `#![forbid(unsafe_code)]` 边界。

## Alternatives considered

- **通过 `thread::sleep` 等待 WASAPI 脱离 `Starting` 状态再返回 `start_recording()`** — 最强论据是调用方拿到的句柄一定已进入 `Recording`；但会阻塞 UI 线程最长 2 秒，违背非阻塞硬约束，且无法消除 `Starting` 阶段被中途取消/失败的竞态。最终改为在 `AudioController::is_recording()` 中正确包含 `Starting` 并在界面显示 `"启动麦克风中..."`。
- **仅在文档或提示语中要求用户去 Windows 声音设置切换默认麦克风** — 最强论据是不新增任何 UI 与配置文件字段；但装有 ToDesk / 网易虚拟音频等软件的桌面用户极难排查为何录出的波形整齐重复、音高为 0%。最终增加非阻塞下拉选择与一键切换物理麦克风，并仅落本机 `config.toml`。
- **将选中的 `input_device_id` 存入 SQLite `learner_profile` 表** — 最强论据是复用现有用户偏好表结构；但 `learner_profile` 会随 JSON 备份跨设备同步，而 Windows MMDevice GUID 仅对单台机器有效，违背「机器绝对路径与本地绑定不入库、不入备份」约束。

## Consequences

- **收益**：彻底消除真实 Windows 桌面录音点击即弹回、后台死录膨胀 WAV 与未完成文件被提前回放的问题；支持 `Starting` / `Failed` / `Interrupted` 全生命周期提示、跨页自动取消录音与 `Overlap` 同步跟读；44.1 / 48 kHz YIN 分析更快且抗停录点击脉冲；在默认麦克风被虚拟驱动劫持时可一键切换并持久化物理麦克风。
- **代价与已知上限**：`is_likely_virtual_microphone` 基于名称关键字启发式匹配，极少数自定义名称的虚拟驱动可能漏检，仍需用户从下拉框手动选择；目前跟读台与「成长与设置 → 学习与系统设置」均提供共享麦克风选择入口（详见 [全局快速查词抽屉、12 周热力图与桌面体验精修](../../implemented/feature/2026-12-26-quick-dictionary-heatmap-and-polish.md)），全局仍共用同一个 `AudioController::input_device_id`，因此切换后对所有录音页同时生效；Windows 后台若已存在旧版本遗留的未收尾 `.wav` 文件需用户手动清理。**重访信号**：当用户需要按页面区分采集设备、支持更多音频输出设备切换或新增非英文/小众虚拟声卡误报/漏报反馈时重访。

## Verification

- `cargo test --workspace` 全量通过（`137 passed; 0 failed; 1 ignored`，忽略项为 `demo_seed`）且 `cargo build -p english-app --bin english-studio` 零警告：
  - `crates/audio/tests/audio_tests.rs`（4 passed）：新增 `recorder_reports_state_cancel_denied_and_interrupted`，覆盖 `Starting`/`Recording` 状态接口、`cancel_recording()`、拒绝麦克风权限即时失败、录音中途拔出返回 `Interrupted` 与已收尾部分 WAV、`set_input_device()` 归一化及 `is_likely_virtual_microphone()` 判定。
  - `crates/audio/tests/analysis_tests.rs`（5 passed）：新增 `high_rate_44100_decimation_and_click_spike_gate_preserve_pitch`，验证 44.1 kHz 16-bit WAV 降采样 YIN 误差在 ±2% 内且 p95 门控在满幅点击脉冲下保留语音帧（`voiced_ratio >= 0.7`）。
  - `crates/app/tests/v4_mistakes_and_shadowing.rs`（4 passed）：覆盖录音中 `last_user_audio_path` 为 `None`、`Overlap` 模式保留参考音播放、路由切换自动取消录音、`FakeMicrophone::unplug_after` 自动触发中断分析，以及 `config.toml` `[audio].input_device_id` 往返读写（保留 `[ai]` 节）与虚拟麦克风推荐物理设备。
- 真实 Windows 桌面验证（隔离 `--data-dir`）：
  - 修复前复现 `麦克风 (ToDesk Virtual Audio)` 在 `1.01 s` 全零后循环 `13,230` 采样点（`peak = 10764`）。
  - 跟读台正确弹出虚拟麦克风警告与「一键切换到 麦克风阵列 (Realtek(R) Audio)」；点击切换后警告消失，`config.toml` 写入 `[audio].input_device_id = "{0.0.1.00000000}.{26fda4b8-362e-4319-bf8d-4f78b098bdaa}"`。
  - 实机点击「开始录音 (R)」稳定保持 `"启动麦克风中..."` → 红色 `"停止录音 (MM:SS)"` 及实时电平条（`检测到清晰人声`）；停止后生成收尾完整的 44.1 kHz WAV（`37d7211c-...wav`，`12.77 s`，`frozen=True`，`exact_len=True`，`first_nz=0.0405s`，无 `13,230` 采样循环，中位音高 `142 Hz`），点击「回放录音」无告警；`2248e5f4-...wav`（`21.84 s`，中位音高 `106 Hz`）亦收尾完整。
