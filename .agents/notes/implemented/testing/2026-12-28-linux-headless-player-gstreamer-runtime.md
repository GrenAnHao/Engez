# Agent Note: Linux 无头测试运行 rune::Player 的 GStreamer 运行时前置条件

Status: implemented

## Problem

在没有安装 GStreamer 的干净 Debian 12 Linux 容器中运行 `cargo test --workspace`，工作区 250+ 测试中只有 4 个失败：`playback_reaches_end_and_segment_bounds_pause_or_loop`（`duration_ms=0`）、`speak_with_line_tracks_exact_index_and_plain_speak_leaves_none`（`active_line_idx` 为 `None` 而非 `Some(2)`，实际测的是缓存 WAV 文件播放后的 `tick()`）、`phase2_listening_import_dictation_and_review_card_playback`（`is_playing()` 为假）与 `shadowing_overlap_keeps_ref_playing_handles_unplug_and_cancels_on_navigate`（`is_playing()` 为假）。所有纯逻辑测试、`FakeSpeech` TTS 测试、`FakeMicrophone` 录音测试与 `symphonia` 纯 Rust MP3 解码测试均通过。

## 根因链路（对照 `rune` rev `2f12e322` 源码核实）

1. `rune::Player` 实际重导出的是 `rune_media_av` 的 `video::Player`（`crates/rune-media-av/src/lib.rs` 中 `pub use video::Player`），不是 `AudioClipPlayer`。`AudioController::load_audio` 用 `Player::audio(path)` 创建它，时长读取走 `Player::duration`。
2. `Player` 的 native 管线总开关 `PLAYBACK_GATE`（`video/mod.rs`）在窗口事件循环启动（`enable_playback()`）前默认关闭，因此在单元/集成测试进程里 `playback_enabled()` 恒为 `false`，`Player` 音频本来就处于 headless 分支：
   - `read()`/`edit()` 每次调用 `open_now()`，只在首次调用 `self.backend.probe(...)` 打开媒体读取 `Meta.duration`；
   - `follow_clock()` 使用线程本地 `HEADLESS.clock`（由 `rune::media::video::headless_frame(t)` 推进）调用 `advance_virtual(now)` 纯时钟推进播放位置，不创建系统声卡输出。
3. 但 Linux 的 `backend.probe`（`video/linux/mod.rs`）调用 `StillDecoder::open`，它通过运行时 `dlopen` 加载 GStreamer 1.0 构建 `playbin` 管线并置 `Paused` 状态等待 `AsyncDone` 查询时长。机器上没有 GStreamer 动态库时，`probe` 返回错误，`Player` 进入 `Failed`，`duration` 为 `None`（`duration_ms()` 为 0）、`advance_virtual` 不推进播放态，于是所有依赖 `Player` 播放文件或查询时长的测试失败。`set_headless_audio(true)` 只影响 `AudioOutput::open` 是否打开硬件声卡，对这条 headless `probe` 路径完全不生效（headless `Player` 根本不会去打开 `AudioOutput` 硬件流）。

## Decision

1. **测试代码与生产代码保持零改动（不引入 `set_headless_audio`、不按平台跳过或忽略测试）**：原先尝试在 4 个测试夹具中注入 `set_headless_audio(true)` 的改动已全部回退，既有 4 个测试文件与 HEAD 逐字节一致；`rg 'set_headless_audio' crates/` 在仓库中为 0 匹配。测试覆盖的真实逻辑不变。
2. **Linux 无 root 本地 GStreamer 运行时准备（仅本机验证环境，不入库）**：在无 `sudo` 的 Debian bookworm 容器里，从 `deb.debian.org` pool 下载以下 `.deb` 并用 `dpkg-deb -x` 解压到本地目录（如 `/tmp/engez-tooling/sysroot`）：
   - `libgstreamer1.0-0`（核心库与 `libgstcoreelements.so`、`gst-plugin-scanner`）
   - `libgstreamer-plugins-base1.0-0`（插件链接的 `libgstaudio`/`libgstpbutils` 等辅助库）
   - `gstreamer1.0-plugins-base`（`playbin`/`decodebin`、`typefind`、`audioconvert`、`audioresample`、`volume`）
   - `gstreamer1.0-plugins-good`（**`wavparse` 在 `plugins-good` 的 `libgstwavparse.so` 中，不在 `plugins-base`**；`plugins-base` 的 `libgstrawparse.so` 提供的是 `rawaudioparse`，不含 `wavparse`）
   - `liborc-0.4-0`、`libunwind8`（bookworm `1.6.x`）、`libdw1` 与 `libelf1`（bookworm `0.188`）（`libgstreamer` 的 `ldd` 非系统依赖）
   - `libglib-2.0` / `libgobject-2.0` / `libgmodule-2.0` 容器系统已自带（`2.74`）。
3. **运行测试前固定导出 6 个环境变量并保持一致**（用一个固定 env 脚本在所有 cargo 命令前 source，避免中途改变 `LD_LIBRARY_PATH` 触发 `rune` 相关 build script 重跑与全量重编）：
   - `LD_LIBRARY_PATH=<sysroot>/usr/lib/x86_64-linux-gnu`
   - `GST_PLUGIN_PATH=<sysroot>/usr/lib/x86_64-linux-gnu/gstreamer-1.0`
   - `GST_PLUGIN_SYSTEM_PATH_1_0` 与 `GST_PLUGIN_SYSTEM_PATH` 同设为上述 `gstreamer-1.0` 目录（防止去宿主机找其它版本插件混载）
   - `GST_PLUGIN_SCANNER=<sysroot>/usr/lib/x86_64-linux-gnu/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner`（**非标准 Debian 布局下必须显式指定，否则 GStreamer 默认找 `/usr/lib/...` 下的 scanner 失败，外部插件工厂一个都不会注册**，现象就是 `playbin` 能实例化但 `typefind`/`wavparse` 不存在）
   - `GST_REGISTRY_1_0` 指向可写的临时文件路径（如 `/tmp/engez-tooling/gst-registry.bin`），避免往只读 `$HOME/.cache` 写插件缓存。
   - 用 `ctypes` 调 `gst_init` + `gst_element_factory_find` 自检关键工厂（`playbin3`、`decodebin`、`typefind`、`wavparse`、`audioconvert`、`audioresample`、`volume`、`fakesink` 全部非空）作为环境就绪判据。

## Alternatives considered

- **用 `set_headless_audio(true)` 让 `AudioOutput` 走 `SilentDevice`** — 最强论据是 `rune-media-av` 文档把 `SilentDevice` 宣传为无头测试的标准路径且完全纯 Rust、不需要 GStreamer；实测开启后 4 个测试原样失败（`duration_ms` 仍为 0），因为 `Player` headless 分支的时长探测与虚拟时间推进在 `Player` 自身 `probe`/`advance_virtual` 中实现，根本不调用 `AudioOutput::open`。这是一条直觉上合理但无效的弯路，记录在此防止后续 Agent 重走。
- **给 Linux 播放测试加 `#[cfg(target_os = "windows")]` 或 `#[ignore]`** — 最强论据是项目 CI 本来就只跑 `windows-latest`、Linux 并非发布目标；但保留这 4 个测试能真实验证片段边界自动暂停/循环/结束回调、`HybridAudioPlayer` 缓存行号跟随以及删除播放中音频前的句柄释放行为，只需外部 GStreamer 运行库即可全绿，比砍测试划算。
- **在容器内改代码绕开 `Player` 用 `symphonia` 自写 WAV 播放后端** — 最强论据是 Linux 下彻底摆脱 GStreamer；但 `english-app` 的产品目标平台是 Windows（Windows 上 `Player` 用系统自带 Media Foundation + WASAPI，零外部运行库依赖），为测试便利改动生产音频后端属于用产品架构迁就测试环境，明确拒绝。

## Consequences

> CI 平台分工（第三批同步）：`.github/workflows/ci.yml` 的 `test-cross` 因此在 `ubuntu-latest` 只跑零 UI 依赖的 `english-core`/`english-storage`/`english-ai`（macOS runner 已按 [移除 macOS 跨平台测试笔记](../../implemented/process/2026-12-30-ci-drop-macos-from-test-cross.md) 移除），完整 GUI/player 测试保留在 `windows-latest`，详见 [CI 质量与依赖边界门禁、跨平台测试矩阵与 Release 版本同步嵌入契约](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)。

- **收益**：保持全部测试源码原样，在 Linux 无头容器里也能跑绿 100% 工作区测试；厘清了 `rune::Player` 在 Linux 测试中的真实依赖链（headless 虚拟时钟播放但仍需 GStreamer `playbin` 做时长 probe），后续维护者遇到同样报错可直接按本笔记配置，不必重复试错。本环境准备步骤全部在 `/tmp` 与测试进程环境变量内完成，不向仓库、数据库或 `config.toml` 写入任何机器路径。
- **代价与已知上限**：Linux 本机跑全量测试需要额外准备约几十 MB 解压后的 GStreamer 动态库/插件与固定的环境变量导出（CI 若未来新增 Linux 全量测试 job，需在 `apt-get install` 步骤安装 `libgstreamer1.0-0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good` 且安装系统包时 GStreamer 默认 scanner 路径可用，无需手设 `GST_PLUGIN_SCANNER`）；只测 `english-core`/`english-storage`/`english-ai` 时完全不需要 GStreamer。**重访信号**：当项目正式把 Linux 纳入 CI 全量测试矩阵时，在 CI workflow 中固化 `apt-get install gstreamer1.0` 相关包的步骤；若 `rune` 后续版本在 headless `probe` 中加入纯 Rust WAV 头解析，可简化或去掉该运行时前置条件。

## Verification

- 在无 root、无 PulseAudio/speech-dispatcher 的 Debian 12 容器中配置上述本地 GStreamer 运行时并 `source` 固定 env 脚本后，单独重跑 `audio_tests`、`tts_hybrid_tests` 以及全工作区 `cargo test --workspace --no-fail-fast` 全部通过（含原失败的 4 个测试）。
- 用 Python `ctypes` 调用 `gst_element_factory_find` 实测 `playbin3=True`、`decodebin=True`、`typefind=True`、`wavparse=True`（安装 `gstreamer1.0-plugins-good` 前为 `False`）、`audioconvert=True`、`audioresample=True`、`volume=True`、`fakesink=True`。
- `git diff` 确认 `crates/audio/tests/audio_tests.rs`、`crates/audio/tests/tts_hybrid_tests.rs`、`crates/app/tests/phase2_listening.rs`、`crates/app/tests/v4_mistakes_and_shadowing.rs` 相对仓库 HEAD 零改动。
