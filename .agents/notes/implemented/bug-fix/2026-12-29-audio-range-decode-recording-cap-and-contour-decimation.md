# Agent Note: 音频区间 seek 解码、单次录音时长上限与音高曲线抽稀（PERF-6）

Status: implemented

## Problem

1. **长参考音频整文件解码再裁切**：`crates/audio/src/analysis.rs` 的 `decode_audio_mono` 对 `.wav` 先 `std::fs::read` 整份文件再全量转 `Vec<f32>`，对 `.mp3` 用 `symphonia` 循环解码完整首音频，最后才在末尾按 `bounds_ms` 执行 `decoded.samples[s..e].to_vec()`。用户导入 1–2 小时讲座材料后，跟读每一句 5 秒片段都要重复完整解码整段长音频（1 小时 mono f32 约 230 MB 内存峰值，WAV 还同时持有原始字节、`mono` 与切片副本三份）。
2. **录音无最大时长上限**：`AudioController::start_recording_inner`（`crates/audio/src/lib.rs`）构造 `rune::Recorder` 时未挂载 rune 现成的 `.max_duration(...)`；用户忘关麦克风时 WAV 文件以约 `5.3 MB/min` 持续膨胀，停录后还会触发超长音频全量 YIN 分析。同时 rune 在到达 `max_duration` 自动收尾后状态转为 `RecorderState::Stopped`，`AudioController` 既没有消费自动停止的接口，在竞态下再调 `stop_recording()` 还会因 `Phase::Stopped` 返回 `not recording`。
3. **超长音高曲线无抽稀且每帧全量克隆**：`analyze_samples` 按 10 ms 步长保留全部 `PitchPoint`（10 分钟约 6 万点），`views/shadowing_charts.rs` 每次 UI 视图构建（播放/录音期间 50 ms 刷新一次）都把双轨波形与两条完整 `pitch_contour` 克隆成新 `Vec` 并逐点提交给 canvas 路径绘制。

## Decision

1. **WAV 与 MP3 区间按需 seek 解码（`crates/audio/src/analysis.rs`）**：
   - `decode_pcm_wav_file` 仅顺序读取 RIFF/WAVE 12 字节头与各块 8 字节头，遇到非 `fmt `/`data` 块直接 `Seek` 跳过（含奇数长度补齐字节），拿齐 `fmt ` 与 `data` 后立即停止扫描；按 `bounds_ms` 计算精确帧范围 `[start_frame, end_frame)`，一次 `Seek` 到目标字节偏移后以约 64 KiB 分块流式读取并直接混成单声道 `mono`，全程不读整文件也不再二次 `.to_vec()`。仅对容器/格式不兼容情况回退 `symphonia`，语义明确的空区间/空音频直接返回 `AudioError::AnalysisFailed`。
   - `decode_with_symphonia` 对 `bounds_ms = Some((lo_ms, hi_ms))` 且 `lo_ms > 100 ms` 时，先以 `SeekMode::Accurate` 定位到 `lo_ms - 100 ms`（提前约 3–4 个 MPEG 帧预热 MP3 bit reservoir 与 IMDCT 合成滤波器组）并调用 `decoder.reset()`；`OutOfRange` 或 `UnexpectedEof` 直接映射为空区间错误，其他不支持 seek 的流重新从文件头打开并流式丢弃区间前帧。解码循环按帧计数器严格只拷贝 `[keep_start..keep_end)`，一旦 `cur_frame >= end_frame` 立即 `break`，不再解码尾段；`Vec::with_capacity` 上限封顶为 `MAX_PREALLOC_SAMPLES`（600 s @ 16 kHz），避免超大 `end_ms` 触发过度预分配。
2. **默认 5 分钟录音安全上限与全链路自动收尾（`crates/audio/src/lib.rs`、`crates/app/src/{state.rs,practice/{speaking,shadowing}.rs,review/standalone.rs,curriculum/guided.rs,roleplay/mod.rs,views/roleplay.rs}`）**：
   - `english_audio` 导出 `DEFAULT_MAX_RECORDING_DURATION = Duration::from_secs(5 * 60)`；`AudioController` 默认启用该上限并提供 `set_max_recording_duration(Option<Duration>)`（`Some(Duration::ZERO)` 归一为 `None`）与 `max_recording_duration()`，在 `start_recording_inner` 透传 `Recorder::max_duration(...)`。
   - 新增 `AudioController::take_recorder_auto_stopped()` 消费因到达上限而进入 `RecorderState::Stopped` 的录音句柄并返回已收尾文件路径；`stop_recording()` 亦兼容 `RecorderState::Stopped` 竞态，直接返回已收尾录音而非报错 `not recording`。
   - `AppState` 新增 `ActiveRecordingKind`（覆盖 `Shadowing`、`SpeakingPractice`、`Roleplay`、`GuidedSpeaking`、`GuidedWarmup`、`ReviewVoice`、`ReviewSpeaking` 7 个录音入口），将角色扮演录音切换收拢为 `roleplay_toggle_recording`，各入口手动停录与 `AppState::poll` 捕获 `take_recorder_auto_stopped()` 复用同一套 `finish_*` 收尾逻辑，并向用户弹出清晰的时长上限警告 toast（如「已达到单次录音时长上限（5 分钟），已自动停止并……」）。
3. **双层音高曲线抽稀与 `Arc` 零拷贝画布共享（`crates/audio/src/analysis.rs`、`crates/app/src/{state_shadowing.rs,views/shadowing_charts.rs,views/phonetics.rs}`）**：
   - `analyze_samples` 先基于完整 10 ms 原始 YIN 帧计算精确的 `median_f0_hz` 与 `voiced_ratio`，随后经 `decimate_pitch_contour(&pitch_contour, MAX_PITCH_CONTOUR_POINTS)`（`MAX_PITCH_CONTOUR_POINTS = 1_200`，12 秒以内完整保留 10 ms 原始分辨率不丢一点）对超长曲线做分桶抽稀；每个桶仅当有声帧占比 `>= 50%` 时输出有声均值点，否则保留无声断点（`None`），确保句间停顿断线与 `compare_contours` 64 桶对比精度不受影响。
   - `ShadowingState` 保留既有公开字段 `ref_analysis`/`user_analysis` 兼容的同时，新增 `Arc` 共享缓存（`ref_waveform_cache`、`user_waveform_cache`、`ref_pitch_plot_cache`、`user_pitch_plot_cache`）并由 `set_analyses`/`clear_analyses` 同步维护；`views/phonetics.rs` 改调 `dual_waveform_canvas_shared` / `pitch_contour_canvas_shared` 实现每帧 O(1) `Arc::clone` 零堆分配。`views/shadowing_charts.rs` 保留原公开签名委托至同一实现，在入口与 `canvas_with` 内按画布宽度自适应上限 `((plot_w * 1.5) as usize).clamp(64, 1_024)` 二次抽稀（短于上限时 `Cow::Borrowed` 零分配），即使外部直接传入 6 万点合成曲线也不会拖慢渲染。

## Alternatives considered

- **MP3 使用 `SeekMode::Coarse` 按字节比例粗定位** — 最强理由是跳过前段帧头扫描、对多小时文件几乎零 IO；但 VBR MP3 的码率随时间变化，按字节线性估算会偏移数秒导致参考片段与字幕错位，且无 Xing/VBRI 头时易触发 `Unseekable`。`SeekMode::Accurate` 只扫 4 字节帧头并 `ignore_bytes` 跳过帧体（不解码音频样本、不分配 PCM 缓冲），兼具 VBR 精确度与极低内存/CPU 开销。
- **在 `AppState::poll` 靠 `recording_elapsed_ms() >= 300_000` 手动调 `stop_recording()`** — 最强理由是改动集中在 `app` 侧、不依赖 `Recorder::max_duration`；但受限于 50 ms UI 轮询与后台线程延迟，无法在精确采样边界截断，且后台采集线程仍可能多写盘。直接挂载 rune 原生 `.max_duration(...)` 既在采集线程样本级精确收尾，又由 `take_recorder_auto_stopped` 干净回流 UI。
- **把 `ShadowingState::{ref_analysis, user_analysis}` 直接改成 `Option<Arc<AudioAnalysis>>`** — 最强理由是少维护几个内部缓存字段；但会破坏已有公开字段类型与测试调用习惯，且仍需每次在视图构建时把 `PitchPoint` 映射/抽稀成 `(f32, Option<f32>)`。维持原字段不变并缓存预抽稀的 `Arc<[...]>` 切片既零破坏又彻底消除 50 ms 帧重算。

## Consequences

- **收益**：长音频（1–2 小时 WAV/MP3）单句跟读分析不再读入/解码整文件，内存占用与解码耗时与目标片段时长而非整文件时长成正比；忘记停止录音时在 5 分钟边界自动精确收尾、落盘并给出明确 UI 提示；超长录音或合成数据的 `pitch_contour` 内存与画布顶点数被硬性封顶，跟读页 50 ms 刷新零 `Vec` 克隆。全程保持 `english-audio` 的 `#![forbid(unsafe_code)]` 与纯 Rust 零 C 依赖约束。
- **代价与已知上限**：MP3 `SeekMode::Accurate` 仍需顺序跳过起始位置之前的 MPEG 帧头（不解码，仅读头跳过），若文件达数十小时首次定位会有少量顺序磁盘读；单次录音上限当前固定为常量 5 分钟（代码层已留 `set_max_recording_duration` 入口但未开放设置项）；12 秒以上录音的 `pitch_contour` 会按桶平均抽稀至 1,200 点（12 秒内 100% 原始精度）。**重访信号**：当用户提出需要录制超过 5 分钟的长段口语/讲座且希望在设置页自定义上限，或需在实时电平条上展示倒计时/上限刻度时重访。

## Verification

- 本轮核对命令与结果（独立 `base: main` worktree）：
  - `cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py --self-test`、`python3 scripts/verify-workspace-boundaries.py`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 全部通过。
  - `crates/audio/tests/analysis_tests.rs`（8 passed）：新增 WAV 含奇数 `JUNK`/尾随 `LIST` 块区间 seek 精确逐采样比对与反向/空/越界区间校验、拼接多秒真实 MP3 `SeekMode::Accurate` 预热区间比对与越界拒绝、18 秒音频与 6 万点合成曲线抽稀保真（`voiced_ratio` 精确且保留句间无声断点）。
  - `crates/audio/tests/audio_tests.rs`（5 passed）：新增 `recorder_auto_stops_at_max_duration_and_finalizes_bounded_wav`，验证默认 5 分钟上限、0 值归一、`600 ms` 上限自动精确收尾为约 `600 ms` WAV、`take_recorder_auto_stopped()` 消费，以及自动停止后竞态调用 `stop_recording()` 正常返回已收尾文件。
  - `crates/app/tests/v4_mistakes_and_shadowing.rs`（5 passed）：新增 `recorder_max_duration_auto_stops_in_poll_and_decimates_large_pitch_contours`，验证 `AppState::poll` 捕获自动停止、重置状态、弹出含「时长上限」警告 toast 并自动触发跟读声学分析，以及 6 万点曲线经 `decimate_pitch_for_plot` 与 `pitch_contour_canvas` 在浅色/深色主题下正常渲染。
  - 全工作区 `cargo test --workspace --locked --no-fail-fast` 与 Agent Notes 三线校验全部通过。

## Related notes

- 与 [多源错题自动归因、跨天回炉与离线影子跟读](../feature/2026-12-26-mistake-attribution-and-shadowing.md) 部分重叠（延续纯 Rust 零 unsafe 解码与 YIN 曲线边界，升级为区间按需解码与超长曲线抽稀）。
- 与 [桌面异步录音 Starting 状态误判修复与物理麦克风切换](2026-12-26-async-recorder-starting-state.md) 部分重叠（延续 `AudioController` 与 `AppState::poll` 录音生命周期管理，新增 `max_duration` 自动停止分支与 `ActiveRecordingKind` 路由）。
