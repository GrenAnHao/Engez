# Proposal

## Why

公开优化报告 [Issue #2](https://github.com/GrenAnHao/Engez/issues/2) 的 PERF-4（Linux 本地 TTS 在 UI 线程同步握手，冷启动/未拉起 `speech-dispatcher` 时连接超时与回复等待可达约 2.1 秒）与第四批「本地 TTS 独立后台线程队列」指出：本地系统语音的可用性探测、音色查询与朗读调用都在 UI 线程锁内同步执行，语音服务卡顿会冻结整个界面甚至阻塞录音控制锁；设置页音色下拉还在每次渲染时同步拉取系统音色列表。把本地 TTS 改为由专属后台线程独占引擎、经带单调序号的非阻塞命令队列驱动，可同时消除 UI 卡顿、连点旧句乱序发声与停止后旧回调干扰，并保持本地/在线音色与语速隔离契约不变。

## What Changes

- 本地 TTS 引擎改为在专属后台工作线程内创建并独占持有（`std::thread` + `std::sync::mpsc` 通道，不新增 `tokio` 依赖，零 `unsafe` 代码）：经源码逐字段核实 `TtsEngine` 满足 `Send`（底层 `rune::Speech` 为持有 `Arc` 的可克隆句柄），但由于 `HybridAudioPlayer` 还包含非 `Send` 的 `AudioController`（文件播放器/录音机回调未标 `Send`，需留在 UI 线程）且共享 `Mutex<TtsEngine>` 会在 2 秒级探测期间把 `stop`/参数更新一并卡在锁上，本提案不让 UI 线程直接触碰引擎，而是只通过可克隆的发送端句柄投递命令。
- 非阻塞命令协议与单调序号裁决：命令包含 `SetVoice`、`SetRate`、`Speak`（携带本次朗读语速/本地音色快照与可选行号）、`EnqueueLines`（多行队列）、`RefreshVoices`（支持强制重探）、`Stop`、`ReplaceEngine`（测试注入）与 `Shutdown`，统一封装单调递增 `seq`；后台丢弃 `seq <= last_seq` 的过期命令，合并尚未开始执行的替换式朗读请求只保留最新意图，并在语音服务阻塞探测结束后、真正发声前再次检查命令队列中的更新 `Stop`/新 `Speak`，保证点了停止或已点新句时旧句不再开口。
- 可用性与音色列表后台缓存：首次预热与显式刷新均在后台执行 `is_available()`/`voices()`；可用与音色目录正向缓存供朗读与 UI 直接读取，避免每次朗读重复多次查询音色列表；不可用负向结果缓存 `30` 秒冷却（显式刷新/切到本地模式强制重探可绕过），消除设置页反复渲染或连续点击时的重复秒级重连/拉起。设置页音色下拉改为只读 `AppState` 缓存音色列表，并在初次探测完成前显示「检测中」占位而非误报「未检测到英文语音包」警告。
- 边界高亮与状态事件异步回传：后台工作线程轮询 `TtsEngine::poll_boundary()`（发声期间约 30ms 周期，空闲时阻塞等待命令不空转）并经应用既有事件通道回传高亮/激活状态与发声结果快照（携带动机对应的 `seq`），UI 在 `poll`/`drain_events` 中丢弃早于当前停止/新意图水位的旧状态事件；UI 立即响应行选中预置高亮，保留词/句边界范围字段更新与 50ms 活跃唤醒行为（改用缓存的活跃状态，不再在 `poll` 中调 `tts().is_active()`）。
- 本地音色与语速隔离、在线回退兼容（不标 BREAKING，完全保持 v5/v6 契约）：本地后台朗读只使用画像本地系统音色与请求级语速快照（默认 `tts_rate` 夹在 `0.5×–1.5×`；音素练习用 `phonetics.drill_rate`、跟读回退用 `shadowing.rate` 各自显式传入，互不污染引擎默认参数或听力材料语速）；`set_tts_rate` 预览继续实时非阻塞下发到后台引擎；本地朗读启动时暂停文件播放器、缓存 MP3/文件/录音回放前停止本地 TTS，杜绝叠播。在线回退 `TtsFallbackLocal` 保留原有冷却计算（404/鉴权 10 分钟、其它 60 秒、缓存写失败不冷却）与即时提示/keyed toast `"tts-fallback"`，本地异步失败且仍为最新有效请求时按同 key 原地补充「本地语音引擎当前也不可用」而不堆叠 toast，旧请求迟到失败不覆盖新状态；在线中性 `1.0` 缓存键与单次变速规则不动。
- 生命周期与平台清理：每个 `AppState` 实例持有独立后台 TTS 服务（非全局单例，避免并行测试互相串引擎），Drop 时发送停止/关闭信号并断开命令发送端，使后台线程退出循环并在线程内停止、drop 引擎触发底层 SAPI/SSIP 资源回收（不在 UI 线程长时间 join）；后台唤醒回调复用 `Waker`，进程/测试退出不遗留孤儿朗读。
- 与第二批竞态守卫的关系：本提案专注本地 TTS 队列线程模型与本地发声状态序号保护；在线 HTTP 合成迟到回传的全局 `tts_gen`/`LatestRequestGuard` 守卫由第二批 RACE-3/`LatestRequestGuard` PR 负责（若合入在先，本提案的 `speak_local_now`/`speak_lines_queue` 入口与之自然串联，不重复实现其网络请求守卫）。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `tts-and-hybrid-audio-engine`: 新增本地语音后台非阻塞派发与音色缓存查询、单调序号合并与停止优先、本地音色/语速跨域隔离以及可用性退避缓存、优雅降级提示和退出清理的行为契约。

## Impact

- `crates/audio`（`english-audio`，保持 `#![forbid(unsafe_code)]`）：
  - 新增 `crates/audio/src/tts_queue.rs`（`LocalTtsClient` 可克隆非阻塞句柄、`LocalTtsService` 拥有工作线程 `JoinHandle` 与独占事件接收端、`TtsCommand`/`TtsEnvelope`/`TtsWorkerEvent`/`LocalTtsFailure`（`Clone` 错误分类，不直接携带非 `Clone` 的 `AudioError`）与引擎工厂接口），在 `crates/audio/src/lib.rs` 导出。
  - `crates/audio/src/tts.rs`：`TtsEngine` 现有公开签名（`new`/`with_speech`/`is_available`/`voices`/`set_voice`/`set_rate`/`speak`/`speak_with_line`/`enqueue_lines`/`stop`/`poll_boundary` 等）保持不变以兼容底层单测；新增供后台工作线程使用的「先准备参数选项 → 执行前二次序号检查 → 执行发声/多行入队」分段接口与可选 `set_waker`，避免每次发声重复调 3 次 `voices()`。
  - `crates/audio/src/hybrid.rs`：`HybridAudioPlayer` 不再直接持有和操作同步 `TtsEngine`（拆出文件播放 `AudioController` 与本地 TTS 客户端协调，或内部 `tts` 改为非阻塞 `LocalTtsClient` 句柄，移除会绕过队列的 `tts()`/`tts_mut()` 直访问器或改为明确返回客户端句柄），保持 `play_text_or_cache_with_line`、`play_phoneme_clip`、`play_word_pair_sequence`、`stop_all` 的组合语义（互斥停另一方、音素缺失时同步返回 `fell_back_to_word = true` 供即时提示），`tick` 只负责文件播放器进度与缓存行号；`tts_hybrid_tests.rs` 迁移到通过带 `FakeSpeech` 的后台服务验证同样行为。
- `crates/app`（`english-app`，保持 `#![forbid(unsafe_code)]` 与 UI 非阻塞）：
  - `AppState`（`state.rs`）新增本地 TTS 服务/句柄字段、独占 worker 事件应用函数、`local_tts_voices`/`local_tts_availability`（含是否已完成初次探测的标志）/`local_tts_active`/`last_local_tts_seq` 状态与 `set_tts_engine` 测试注入适配；`build`/`on_setup` 设置唤醒器并触发后台预热（`AppState::build` 不阻塞等待 SSIP/SAPI）。
  - `state_v2.rs`：`speak_local_now`、`speak_lines_queue`、`speak_english_opt`/`speak_english_opt_with_rate`（仅本地分支与缓存未命中冷却回退的内部实现改为投递后台命令，在线 HTTP 与缓存键逻辑不动）、`set_tts_mode_preference`、`set_local_tts_voice_preference`、`set_tts_rate`、`stop_all_audio` 改为非阻塞投递，保留原提示文案与画像写入规则；`TtsFallbackLocal`（`state.rs:1645-1675`）改为在线原因即时展示 + 异步本地失败按 `seq` 合并补充；`SnapshotLoaded`（`state.rs:1046-1055`）画像音色/语速变化同步改为后台 `SetVoice`/`SetRate` 命令。
  - `state_shadowing.rs`（4 处 `tts_mut().stop()`）与 `state_phonetics.rs`（音素回退、最小对立单/双词发声）改为显式带语速/音色快照的非阻塞命令，消除 `drill_rate` 经由共享 `hybrid.set_rate` 串改其它语速的问题。
  - `views/growth_settings.rs`（`:701-710`、`:825-844`）：删除每次渲染 `hybrid_audio.lock().tts().english_voices()`，改读缓存音色列表，初次探测未完成时显示「正在检测系统英文音色...」占位，探测完成且无英文音色时仍显示原安装/在线切换指引 `Alert` 与 `set-local-tts-voice` 下拉。
  - `events.rs`：新增承载 `english-audio` 事件载荷的一个 `AppEvent` 变体（如 `LocalTtsEvent(...)`），复用 `poll` 与 `drain_events` 的 `event_rx` 排空路径，使现有 `common::wait_until`/`drain_events` 测试基础设施自动处理后台 TTS 回传。
- 测试更新（不改动 Cargo 依赖与 SQLite schema/配置格式）：更新 `crates/app/tests/v2_practice_modes.rs`（`fake.spoken()` 立即断言改为 `wait_until` 条件等待）、`v6_tts_and_deletion.rs`、`v8_rate_and_day_preferences.rs`、`v14_ui_polish_and_example_lookup.rs`（冷却与回退提示断言适配异步本地发声结果）并新增后台 TTS 队列专项单元/集成测试（单调序号丢弃、连点合并、停止后不开口、缓存退避、音色/语速快照隔离、Drop 退出清理）。同步 `.agents/notes/implemented/bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md` 与 `architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md` 中的引擎调用位置事实并新增后台 TTS 架构笔记，通过 Agent Notes 三线门禁。
