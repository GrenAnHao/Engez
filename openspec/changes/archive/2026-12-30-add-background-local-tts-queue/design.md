# Design

## Context

背景与动机见 `proposal.md`（公开报告 [Issue #2](https://github.com/GrenAnHao/Engez/issues/2) PERF-4 的本地 TTS 部分与第四批「本地 TTS 独立后台线程队列」）。行为契约见 `specs/tts-and-hybrid-audio-engine/spec.md` 的 4 条 `ADDED` Requirement（与主规格既有 8 条 Requirement 均不冲突，因此不修改既有 Requirement 全文）。以下全部为逐行读源码核实的事实（含 rune 固定 rev `2f12e32251a2828fcb62d2ac955e03d8eb1ee891` 的 `rune-speech` 源码）：

- **`TtsEngine` 的 `Send` 属性核实（不臆测）**：
  - `TtsEngine`（`crates/audio/src/tts.rs:21-29`）字段：`speech: rune::Speech`、`selected_voice: Option<String>`、`rate: f64`、`line_map: HashMap<UtteranceId, usize>`、`active_line_idx: Option<usize>`、`active_word: Option<Range<usize>>`、`active_sentence: Option<Range<usize>>`。
  - `rune::Speech`（`rune-speech/src/lib.rs:75-78`）为 `#[derive(Clone)] pub struct Speech { owner: Arc<Owner> }`，`Owner { engine: Arc<SpeechEngine> }`（`:59-61`），`Drop for Owner` 调 `self.engine.shutdown()`（`:65-67`）。`SpeechEngine`（`rune-speech/src/machine.rs:166-170`）只有 `next_id: AtomicU64`、`state: Mutex<MachineState>`、`backend: OnceLock<Arc<dyn SpeechBackend>>`；`trait SpeechBackend: Send + Sync`（`machine.rs:22`）；`Waker` 类型为 `std::sync::Arc<dyn Fn() + Send + Sync>`（`rune-core/src/lib.rs:153`）。`MachineState` 只含状态枚举、`VecDeque`、`Option<Arc<dyn Fn() + Send + Sync>>` 与布尔值。因此 `Speech` 自动满足 `Send + Sync`。
  - `UtteranceId` 是 `pub struct UtteranceId(NonZeroU64)`（`rune-speech/src/model.rs:17`），其余字段为 `String`/`f64`/`usize`/`Range<usize>`/`HashMap`——**`TtsEngine` 全部字段均 `Send`，故 `TtsEngine: Send`（且非自动推导障碍）成立**，无需也不允许写任何 `unsafe impl Send`（`english-audio` 与 `english-app` 的 `lib.rs:1` 均强制 `#![forbid(unsafe_code)]`）。
  - 但 `TtsEngine` 不可 `Clone` 且含可变状态（`selected_voice`、`rate`、`line_map`、活动边界），若用 `Arc<Mutex<TtsEngine>>` 共享给多线程，`build_options()` 内阻塞数秒的 `is_available()`/`voices()` 会在锁内执行，导致其他线程（包括 UI 的 `stop`、`set_rate`）被 Mutex 卡住。
- **`HybridAudioPlayer` 与 `AudioController` 不可整体移入后台线程**：`AudioController`（`crates/audio/src/lib.rs:91-102`）含 `on_finished: Option<Box<dyn Fn() + 'static>>`（没有 `+ Send`）及 `Player`/`Recorder`；`AppState.hybrid_audio` 字段声明处（`crates/app/src/state.rs:441`）明确带 `#[allow(clippy::arc_with_non_send_sync)] // Audio player stays on UI thread`。因此 `HybridAudioPlayer` 必须留在 UI 线程，内部若继续同步调用 `tts` 就会通过共享 `Mutex<HybridAudioPlayer>` 把 `audio.tick()`、录音停止等全部拖慢。
- **底层阻塞点与超时常量（`rune-speech` 源码核实）**：
  - `Speech` 只是句柄，`Speech::is_available()`/`voices()` 直接同步调 `backend.is_available()`/`voices()`（`machine.rs:209-215`）。`Speech::speak`/`enqueue` 在更新状态后调用 `drain_backend_ops()` **在调用线程同步执行** `b.speak_utterance(...)` 等后端调用（`machine.rs:224-245,440-493`）。
  - Linux `LinuxBackend`（`rune-speech/src/linux/mod.rs`）：`CONNECT_TIMEOUT = 2s`、`REPLY_TIMEOUT = 2s`、`SHUTDOWN_ACK_TIMEOUT = 500ms`、`SPAWN_WAIT_BUDGET = 500ms`（`:30-33`）。`is_available()` 调 `ensure_connected()`、`voices()` 也先调 `ensure_connected()`（`:352-359`）；`ensure_connected`（`:209-299`）在无活跃连接时在调用线程同步 `open_transport()`（TCP 2s 连接超时；若未运行则执行 `speech-dispatcher --spawn` 并轮询最多 500ms，`:440-473`），起 reader/writer 线程后 `ready_rx.recv_timeout(reply_timeout + 100ms)` 同步等初始化回复（单次回复超时上限 2.1s）。**失败无负缓存**：连接失败使 `guard.active` 为 `None` 时，下次 `ensure_connected` 循环直接 `break` 并再次调 `open_transport()?`（`:214-228`）——即每次探测失败都会重新付一次秒级连接/拉起成本。
  - `TtsEngine::build_options`（`tts.rs:122-141`）先调一次 `self.speech.is_available()`（`:123`）；未显式选音色时先调 `self.speech.voices()`（`:133`）再调 `self.preferred_english_voice()`（`:134`，内部 `english_voices()` 又调一次 `self.voices()`，`:66-77`）——单次发声最多触发 **1 次 `is_available()` + 2 次 `voices()`**，未连接时每次都可能进 `ensure_connected()`。Linux `speak_utterance` 连上后走 `send_cmd` 给 writer mpsc（`:365-376`），本身很快，瓶颈在 `build_options` 的同步 `ensure_connected`。
  - Windows `WindowsBackend`（`rune-speech/src/windows/mod.rs`）：首次 `ensure_started()`（`:101-125`）在**调用线程**内懒启动专属 STA COM 线程 `"rune-speech-sapi"`（`CoInitializeEx(COINIT_APARTMENTTHREADED)`、创建 `ISpVoice`、枚举音色，`:248-290`）并阻塞 `init_rx.recv()` 等待初始化结果；连接建立后 `speak`/`stop` 经 `send_cmd` 推送队列并 `SetEvent`（`:128-139`），`stop` 用 `SPF_ASYNC | SPF_PURGE_BEFORE_SPEAK` 异步清除（`:353-372`）。SAPI COM 对象始终活在 rune 自己的 STA 线程里，`Speech` 句柄可从我们的后台工作线程安全调用，不要求我们的工作线程初始化 COM 或泵消息（也绝不触碰裸 COM 指针）。
  - 资源释放阻塞点：最后一份 `Speech` `Arc<Owner>` drop（发生在 `TtsEngine` drop 且无其他 `Speech` clone 时）在**执行 drop 的线程**上同步调 `engine.shutdown()` → 后端 `shutdown()`（`machine.rs:387-404`）：Linux 最多等 500ms SSIP Shutdown ACK 并 join reader/writer（`linux/mod.rs:393-414`），Windows 发 `WinCmd::Shutdown` 并 `join` STA 线程（`windows/mod.rs:198-215`）。因此在 UI 线程替换/丢弃 `TtsEngine` 也会卡顿，释放必须在后台线程做。
- **UI 线程现有同步触点与锁耦合**：
  - `speak_local_now`（`state_v2.rs:1136-1163`）与 `speak_lines_queue`（`:1165-1191`）锁 `hybrid_audio` 后调 `hybrid.set_rate(rate)`（同时改 `audio` 与 `tts` 的 rate）和 `tts.set_voice`，再调 `play_text_or_cache_with_line` / `tts.enqueue_lines`，整个 SSIP 连接过程持有 `hybrid_audio` 锁，其他需要 `hybrid_audio` 的录音/播放操作全部排队冻结。
  - `AppState.poll`（`state.rs:754-840`）每 50ms 锁 `hybrid_audio` 调 `hybrid.tick()`（`hybrid.rs:141-151` 内部调 `tts.poll_boundary()`），读 `tts().is_active()`（`:783`）决定 `wake_after(50ms)`（`:835-837`），并更新 `tts_state.active_line_idx`/`active_word`/`active_sentence`（比较时只比了 `active_line_idx` 和 `active_word`）与 `failed_message` → `"语音播报异常：{err}"`。
  - 设置页音色下拉（`views/growth_settings.rs:701-710`）在每次视图渲染时都执行 `s.hybrid_audio.lock().map(|h| h.tts().english_voices())`——Linux 未连接语音服务时每次渲染都可能同步重连 2 秒级！`:825-844` 逻辑为 `en_voices.is_empty()` → 显示 `Alert` Warning「未检测到系统英文语音包。可在 Windows 设置 → 时间和语言 → 语音 中添加 English (US)，或切换到在线神经语音（/audio/speech）。」，非空才渲染 `Select`（key `set-local-tts-voice`）。因此引入异步音色列表后**必须用显式的“初次探测是否完成”标志区分「检测中」和「探测完为空」**，否则会误闪无音色警告（也破坏现有渲染测试对音色下拉的出现预期）。
- **App 内全部直接触碰本地 TTS 的位置（已用 `rg` 全量枚举，无遗漏）**：
  - `state.rs`：`:435-439` `set_tts_engine`（测试用 `TtsEngine::with_speech(Speech::fake(&fake))` 注入，`v2_practice_modes.rs:101,416` 调用）；`:783` `poll` 的 `hybrid.tts().is_active()`；`:1046-1055` `SnapshotLoaded` 画像守卫通过后 `tts_mut().set_rate`/`set_voice`；`:1631-1644` `TtsAudioCached`（`hybrid.set_rate(rate)` + `play_text_or_cache_with_line`）；`:1645-1675` `TtsFallbackLocal`（设冷却、同步调 `speak_local_now` 后**立刻**读 `tts_state.notice` 判断 `local_also_failed` 拼 `"（本地语音引擎当前也不可用）"`，再设 `notice` 与 `toast_keyed("tts-fallback", ...)`）。
  - `state_v2.rs`：`:855-876` `set_tts_mode_preference`（切 `Local` 时 `tts.set_voice`）、`:878-897` `set_local_tts_voice_preference`、`:941-948` `set_tts_rate`、`:1051`（OpenAi 缓存命中分支 `hybrid.set_rate(rate)`）、`:1071`（OpenAi 冷却期回退 `speak_local_now`）、`:1136-1191` `speak_local_now`/`speak_lines_queue`、`:1193-1201` `stop_all_audio`（调用点：`:1221` `start_guided_session`、`:1261` `exit_guided_session`、`:3053` `start_roleplay_scenario`，及 `views/graded_listening.rs:70`、`views/graded_reader.rs:48,69`、`views/guided_session.rs:207`；`speak_lines_queue` 在 `views/graded_reader.rs:62`、`views/guided_session.rs:201` 调用）。
  - `state_shadowing.rs`：`:252`（播参考音文件前）、`:295`（非重叠模式录音开始前）、`:487`（回放本人录音前）、`:506`（回放某次尝试录音前）共 4 处 `hybrid.tts_mut().stop()`，作用是与文件播放互斥防叠播。
  - `state_phonetics.rs`：`:266`（`play_phoneme_only` 调 `hybrid.set_rate(self.phonetics.drill_rate)` 后 `play_phoneme_clip`）、`:521-527`（`play_current_minimal_pair_prompt` 用 `drill_rate` 后 `tts.speak` 或 `play_word_pair_sequence`）、`:553-554`（`replay_minimal_pair_word` 用 `drill_rate` 后 `tts.speak`）、`:569-570`（`replay_minimal_pair_both` 用 `drill_rate` 后 `play_word_pair_sequence`）、`:691-692`（诊断单词提示发音用 `drill_rate` 后 `tts.speak`）。注意这些地方通过 `hybrid.set_rate(drill_rate)` 把音素练习语速直接写进了 `TtsEngine.rate`（同时污染了共享 `audio` 播放器 rate，依赖后续播放入口重设 rate 才恢复）。
- **提示/高亮/语速隔离既有契约（v5、v6 Agent Notes 与主规格）**：
  - `local_tts_voice` 只给本地引擎；`openai_tts_voice` 只给在线 HTTP `/audio/speech`，互不串用；切 `Local` 模式要把 `local_tts_voice` 应用回本地引擎。
  - 在线合成固定 `speed = 1.0`，缓存键由 `openai_tts_cached_path` 唯一生成；缓存 MP3 播放时 `audio` 播放器显式应用一次 `tts_rate`；在线失败冷却：404/鉴权 10 分钟、限流/超时/其它 60 秒、缓存写入失败 0；冷却期内未命中缓存的在线朗读直接走本地。
  - `tts_rate` 与 `listening_material_rate` 独立：`set_tts_rate`（`on_change` 预览）改内存 `profile.tts_rate` 并实时作用于下一次 TTS 发声，不写库不弹 toast；`commit_tts_rate_preference` 落库一次并发 key 为 `profile-saved` 的去重 toast；`set_listening_material_rate` 只改 `listening_material_rate` 与 `audio` 播放器；`speak_english_at_rate` 临时语速（跟读 `shadowing.rate`）不改画像 `tts_rate`；`SnapshotLoaded` 只在初始加载或 `tts_rate`/`local_tts_voice` 真正变化时同步本地 TTS 参数，常规晚到快照不重置语速。
  - `tts_state.notice` 写入现状：单句本地 `speak_local_now` 成功只设 `active_line_idx` **不清 `notice`**；多行 `speak_lines_queue` 成功设 `active_line_idx = Some(0)` **且清 `notice = None`**；`TtsAudioCached` 成功清 `notice = None`；切到 `Local` 模式清 `notice`；单句本地错误三类文案（`NoEnglishVoice` 的长安装指引、`SpeechUnavailable` 的服务不可用指引、其它 `语音播报失败：{e}`）与多行两类文案（`NoEnglishVoice | SpeechUnavailable` 合并文案、`朗读队列启动失败：{e}`）不同，需保留对应入口文案。
  - `HybridAudioPlayer::play_phoneme_clip` 缺文件回退时同步返回 `fell_back_to_word = true`，`state_phonetics.rs:272-274` 据此立即弹出 `"音素音频暂不可用，已回退示范例词：{fallback_word}"` info toast；`last_backend()` 在文件播放后须为 `Some(PlaybackBackend::CachedFile)`（`v6_tts_and_deletion.rs:273` 断言依赖）；`speak_local_now` 同步设置 `tts_state.active_line_idx = line_idx`（`v2_practice_modes.rs:222,226` 立即断言依赖）。
  - 测试基础设施：`AppEvent` 为 `#[derive(Debug, Clone)]`（`events.rs:101`），而 `AudioError` 含 `Io(#[from] std::io::Error)` **不实现 `Clone`**（`crates/audio/src/lib.rs:29-59`）——因此后台回传到 `AppEvent` 的错误必须用自定义 `Clone` 错误分类类型，不能直接放 `AudioError`。`rune::SpeechVoice` 与 `rune::SpeechEvent` 均 `Clone + Debug + PartialEq + Eq`（`SpeechVoice` `#[non_exhaustive]`，构造用 `SpeechVoice::new(...)`），`TtsBoundaryUpdate` 已派生 `Clone, Debug`。
  - `FakeSpeech`（`rune-speech/src/fake.rs`）：`#[derive(Clone)]` 内含 `Arc<Mutex<FakeInner>>`（`Send + Sync`）；`new()` 默认 `available = true`、空音色表；`Speech::fake(&fake)` 内部 `let driver = fake.clone()` 共享同一个 `FakeInner`（`lib.rs:109-112`）；提供 `set_available`、`set_voices`（写入 `voices` 后若 `sink` 已存在发 `SpeechEvent::VoicesChanged`，`fake.rs:95-108`）、`spoken() -> Vec<FakeUtterance>`、`stop_count()`（记录后端收到 `stop()`/`shutdown()` 次数）、`emit_started`、`step_word`、`emit_sentence`、`finish_active`——完全支持跨线程后台引擎测试而测试线程保留控制/断言句柄。
- **依赖与 crate 约束**：`crates/audio/Cargo.toml` 依赖仅 `rune`、`symphonia`、`thiserror`、`zip`（dev-deps `tempfile`），**没有 `tokio`**。因此 `english-audio` 的后台 TTS 队列使用 `std::thread` 与 `std::sync::{mpsc, Arc, Mutex, atomic}`，不引入任何新 Cargo 依赖。`english-core`/`english-storage` 不受影响，无 SQLite schema 或 `config.toml` 格式变更。`LatestRequestGuard` 与 RACE-3 的在线合成 `tts_gen` 网络迟到守卫由第二批并行 PR 负责，本提案不重复实现网络请求守卫。

## Goals / Non-Goals

**Goals:**
- 本地 TTS 的可用性探测、音色枚举/刷新、发声与停止、多行队列、引擎替换与底层资源释放 100% 在专属后台工作线程执行；UI 线程所有朗读/停止/音色语速设置/音色下拉渲染调用均为非阻塞内存操作与 channel 投递。
- `TtsEngine` 在每个 `AppState` 实例独占的后台线程内创建并只被该线程访问（线程封闭单所有者），不写 `unsafe`、不跨线程共享 `Mutex<TtsEngine>`、不把 `AudioController` 移出 UI 线程；`english-audio` 不新增 `tokio` 依赖。
- 单调序号 + 过期丢弃 + 待执行替换式命令合并 + 阻塞探测后二次通道检查，确定性保证：连点只播最新意图、停止后未开始的旧句绝不开口、旧播放/错误事件不覆盖更新意图的状态。
- 缓存可用性与英文音色目录（含负缓存 30 秒冷却退避与显式绕过），消除每次发声重复 3 次音色查询与设置页每帧同步 `english_voices()`；保留词/句/行高亮更新与 50ms 活跃唤醒，保留全部无音色/不可用/在线回退提示文案与冷却契约。
- 本地音色、语速按请求快照原子生效并与音素 `drill_rate`、跟读 `shadowing.rate`、在线 `openai_tts_voice`/`model` 完全隔离；本地语音与文件/录音播放互斥不叠播；释放 `AppState` 后即使底层探测尚未返回，也绝不再发声且线程最终退出。

**Non-Goals:**
- 不改动在线 OpenAI 兼容 TTS 的 HTTP 合成、`openai_tts_cached_path` 缓存键、中性 `1.0` 合成、`synthesize_speech_openai` 并发去重/重试、10 分钟/60 秒在线冷却规则或 `TtsAudioCached` 正常缓存 MP3 播放链路（仅把播放文件前停止本地 TTS 的动作改为非阻塞命令）。
- 不实现 RACE-3 中在线 HTTP 请求在途作废的全局 `tts_gen`/`LatestRequestGuard` 守卫（属第二批竞态守卫 PR）；本提案的序号水位只治理进入本地 TTS 队列的命令与本地工作线程回传的事件。若实施时 main 已合入 `tts_gen` 守卫，`speak_local_now` 作为内部入口照常调用本队列即可自然叠加两层保护。
- 不改造 `DemoSpeaker`（`crates/audio/src/lib.rs:433-461` 当前在仓库内无任何调用方）与 `TtsEngine` 既有公开同步 API（`tts.rs` 原有公开方法签名与行为保留，供纯引擎层测试与直接使用）。
- 不引入新语音后端（不恢复 Edge TTS、不新增 SAPI COM 直绑代码、不改 `speech-dispatcher` 外部配置格式）、不改数据库 schema/备份格式/`config.toml` 格式、不新增 UI 设置按钮（避免设置页布局与 key 冲突）。

## Decisions

### 1. 线程模型：每实例专属 `std::thread` 内构造并独占持有 `TtsEngine`（`Send` 已核实但线程封闭最优）

既然已核实 `TtsEngine: Send`，线程模型按「最简方案」选定如下：

- 在 `english-audio` 新增 `src/tts_queue.rs`，提供两个核心类型：
  - `LocalTtsClient`（`#[derive(Clone)]`，`Send + Sync`）：只含 `cmd_tx: std::sync::mpsc::Sender<TtsEnvelope>`、`seq_counter: Arc<AtomicU64>` 与共享停止标志 `shutdown: Arc<AtomicBool>`。所有方法（`send(cmd) -> u64`、`speak(...) -> u64`、`enqueue_lines(...) -> u64`、`set_voice(Option<String>)`、`set_rate(f64)`、`refresh_voices(force: bool)`、`stop() -> u64`、`replace_engine(TtsEngine)`）只做 `seq = seq_counter.fetch_add(1, Ordering::SeqCst).wrapping_add(1).max(1)` 分配并 `let _ = cmd_tx.send(TtsEnvelope { seq, command });`，立即返回分配的 `seq`，通道断开时静默忽略（不 panic），永不阻塞。
  - `LocalTtsService`：由 `AppState` 持有**唯一一份**（字段 `local_tts: LocalTtsService`），内含 `client: LocalTtsClient`、`worker_handle: Option<std::thread::JoinHandle<()>>` 与用于测试/受控关闭确认的 `stopped_rx: std::sync::mpsc::Receiver<()>`。事件输出通过构造参数传入的类型擦除回调 sink（`Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>`）推回，因此 `english-audio` 无需知道 `AppEvent` 类型、不反向依赖 `english-app`：在 `AppState::build` 中传入闭包 `move |ev| { let _ = tx_for_tts.send(AppEvent::LocalTts(ev)); if let Some(w) = waker_slot_for_tts.lock().ok().and_then(|g| g.clone()) { w(); } }`（闭包捕获 `AppState.event_tx` 克隆 `tx_for_tts` 与共享唤醒器槽 `waker_slot: Arc<std::sync::Mutex<Option<Waker>>>`；`AppState::on_setup` 调 `self.local_tts.set_waker(waker)` 写入该槽）。这样事件进入既有 `event_rx`，被现有 `poll` 与 `drain_events` 自动消费；有 `waker` 时桌面帧立即被唤醒，headless 测试无 `waker` 时由 `common::wait_until`/`drain_events` 轮询驱动。
- **引擎在线程内原地创建**：`LocalTtsService::spawn(config: LocalTtsServiceConfig, factory: Box<dyn FnOnce() -> TtsEngine + Send>, event_sink: Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>) -> Self`：`factory` 移入 `std::thread::Builder::new().name("english-local-tts".into()).spawn(...)` 闭包，在**新线程内部**执行 `let mut engine = factory();`。生产默认 `factory = Box::new(TtsEngine::new)`；测试用 `Box::new(move || TtsEngine::with_speech(Speech::fake(&fake_for_worker)))`（`fake_for_worker` 为测试传入的 `fake.clone()`，线程内构造出的 `TtsEngine` 永不离线程；测试线程保留原 `fake` 句柄读写）。因为 `TtsEngine` 整个生命周期不跨线程移动，即便未来某个平台底层给 `Speech` 加了 `!Send` 线程亲和包装，只要工厂闭包 `Send` 线程内构造也不受影响（额外稳健性），而当前版本完全无 `unsafe`。
- **`AppState` 实例级而非全局单例**：每个 `AppState::build` 创建自己的 `LocalTtsService`（1 条专属线程，空闲时 `recv_timeout` 阻塞不耗 CPU，不向 tokio 阻塞线程池塞长任务）。并行 `cargo test` 同时跑几十个 `AppState` 时各自拥有独立引擎、`FakeSpeech` 驱动器与命令通道，绝不串句或互相 `stop`。
- **`HybridAudioPlayer` 不再持有 `TtsEngine`**：从 `crates/audio/src/hybrid.rs` 移除 `tts: TtsEngine` 字段和 `tts()`/`tts_mut()` 访问器，避免「一份在后台、一份在 `hybrid` 里」的双引擎误用；`HybridAudioPlayer` 专注 `AudioController` 文件播放/录音与 `PlaybackBackend`/`cached_active_line_idx`（`play_text_or_cache_with_line`/`play_phoneme_clip`/`play_word_pair_sequence` 的本地 TTS 侧协调上移到 `AppState` 或改为接收 `&LocalTtsClient`——拍板见决策 3，保证调用点语义清晰）。`tts.rs` 的 `TtsEngine` 原公开 API 全部保留不动（`tts_hybrid_tests.rs` 中直接测 `TtsEngine` 的 2 个测试原样通过）。

- **Alternatives considered**：
  - **把 `TtsEngine` 留在 `Arc<Mutex<HybridAudioPlayer>>` 里，UI 调用改用 `tokio::task::spawn_blocking` 加锁操作 `tts`** — 最强理由：`HybridAudioPlayer` 与 `set_tts_engine` 改动最小；但 `speak`/`is_available` 在 Mutex 内阻塞 2s 级时，其他调用 `hybrid.lock()` 做文件播放/停止录音的线程与 UI 回调全部一起阻塞在锁上；若改为锁外只锁 `Arc<Mutex<TtsEngine>>`，`stop`/`set_rate` 仍卡在同一个 `TtsEngine` Mutex 上，做不到即时停止/即时改语速，且并发 `spawn_blocking` 任务无法取消过期朗读。否定。
  - **把 `TtsEngine` 预先在 UI 线程 `TtsEngine::new()` 创建好再通过 `thread::spawn(move || ...)` 移到工作线程** — 最强理由：默认工厂和测试工厂接口更简单，利用已证实的 `TtsEngine: Send` 直接 move；虽然 `TtsEngine::new()` 只调 `Speech::new()`（惰性 backend，`LinuxBackend::new`/`WindowsBackend::new` 不连 socket/不起 STA 线程，`linux/mod.rs:177-183`、`windows/mod.rs:93-99`）所以其实也不阻塞，但「工厂闭包移入、引擎在线程内构造」除了同样零 UI 阻塞外还额外支持「未来非 `Send` 引擎也能在同一线程模型内工作」、并让 `Drop` 100% 确定发生在线程内（不依赖谁持有最后的 `Arc` 或外部临时引用 drop 顺序），因此选线程内工厂构造。`ReplaceEngine` 测试注入是唯一的跨线程移交 `TtsEngine` 场景，其安全性由已核实的 `TtsEngine: Send` 保证且移交后立即只被 worker 使用。
  - **使用进程级 `OnceLock` 全局单例 TTS 工作线程** — 最强理由：全程只需一条后台线程；但与 `FakeSpeech` 按测试实例注入冲突（并行测试互相覆盖全局引擎），且一个 `AppState` drop 会把另一个仍在运行的窗口/实例的 TTS 停掉。实例级线程只在实例存活期间占用 1 条轻量线程，收益远大于极少的线程资源成本。

### 2. 命令协议、单调序号裁决、合并与「阻塞探测后二次检查」算法

消息与载荷类型（全部定义在 `english-audio` 的 `tts_queue.rs`）：

- `SpeakOrigin`（`#[derive(Debug, Clone, PartialEq, Eq)]`）：
  - `Single`（`speak_local_now` 单句）：成功不清 `notice`（保持现状）；失败用 `speak_local_now` 三类文案；投递时 UI 预置 `active_line_idx = line_idx`。
  - `Lines`（`speak_lines_queue` 多行）：成功清 `notice = None` 且初始行号预置 `Some(0)`（异步失败后由结果覆盖）；失败用 `speak_lines_queue` 两类文案（`NoEnglishVoice`/`SpeechUnavailable` 共用多行提示、`Failed` 用 `朗读队列启动失败：{e}`）。
  - `Drill`（音素/最小对立/诊断发音练习）：成功不主动改 `notice`、不预置额外 `active_line_idx`（高亮以 `PlaybackState` 为准，行号为 `None` 或句内状态，与现状一致）；失败写 `"语音播报失败：{e}"` 或不可用提示（`NoEnglishVoice`/`SpeechUnavailable` 用清晰中文语音不可用提示），但不额外弹堆叠 toast（现状 `state_phonetics.rs:531` 对部分失败会弹 warning toast——这里保留无英文/服务不可用时写 `tts_state.notice`，调用方若期望 warning toast 见 Risks 与 tasks 中保持 `play_current_minimal_pair_prompt` 提示的策略说明，默认走统一非阻塞 notice 避免后台迟到 toast 轰炸）。
  - `OnlineFallback { online_reason: String }`（`TtsFallbackLocal`）：成功保留已同步展示的 `online_reason` 于 `notice`（不动）；失败且序号仍最新时写 `"{online_reason}（本地语音引擎当前也不可用）"` 并 `toast_keyed("tts-fallback", NoticeKind::Warning, ...)` 原地更新同一条 toast。
- `TtsCommand`（**不要 `#[derive(Debug)]` 或 `Clone`**，因为 `ReplaceEngine` 内含未 derive `Debug`/`Clone` 的 `TtsEngine`；可手写仅打印变体名的 `Debug` 方便日志）：
  - `SetVoice { voice: Option<String> }`
  - `SetRate { rate: f64 }`
  - `Speak { text: String, line_idx: Option<usize>, rate: f64, voice: Option<String>, origin: SpeakOrigin }`
  - `EnqueueLines { lines: Vec<String>, rate: f64, voice: Option<String>, origin: SpeakOrigin }`
  - `RefreshVoices { force: bool }`
  - `Stop`
  - `ReplaceEngine { engine: TtsEngine }`
  - `Shutdown`
  - 外层 `pub struct TtsEnvelope { pub seq: u64, pub command: TtsCommand }`。
- `LocalTtsFailure`（`#[derive(Debug, Clone, PartialEq, Eq)]`）：`NoEnglishVoice`、`SpeechUnavailable`、`Failed(String)`。`From<AudioError>` 把 `AudioError::NoEnglishVoice`、`AudioError::SpeechUnavailable` 和其余错误（含 `SpeechFailed(String)`）映射到这三个可 `Clone` 变体。
- `TtsWorkerEvent`（`#[derive(Debug, Clone, PartialEq, Eq)]`）：
  - `CatalogUpdated { available: bool, english_voices: Vec<SpeechVoice> }`（只在真正完成一次后台可用性+音色目录探测/刷新时发——也是测试统计真实探测次数的依据）
  - `PlaybackState { seq: u64, active_line_idx: Option<usize>, active_word: Option<Range<usize>>, active_sentence: Option<Range<usize>>, is_active: bool }`
  - `SpeakOutcome { seq: u64, origin: SpeakOrigin, result: Result<(), LocalTtsFailure> }`（启动发声/入队命令的同步执行结果）
  - `PlaybackFailed { seq: u64, message: String }`（播放过程中由 `poll_boundary().failed_message` 异步发现的合成失败，UI 格式化 `"语音播报异常：{message}"`）

`LocalTtsServiceConfig`（可克隆调试默认值，全部拍板默认参数）：
- `unavailable_cache_ttl: Duration = Duration::from_secs(30)`（负可用缓存冷却）
- `active_poll_interval: Duration = Duration::from_millis(30)`（本地发声期间 worker 轮询 `poll_boundary` 的间隔上限；发声结束后停发高亮并回到空闲等待）
- `idle_poll_interval: Duration = Duration::from_millis(200)`（空闲时 `recv_timeout` 超时周期，仅用于醒来检查 `shutdown` 原子标志，不发任何 UI 事件）
- `probe_delay_before_dispatch: Duration = Duration::ZERO`（默认零开销；**显式公开的测试辅助配置**，模拟慢速语音准备/握手在 prepare 完成后、真正 dispatch 发声前的耗时，供测试确定性注入竞态而无需真实 SSIP 服务）

**worker 循环与序号裁决精确算法**（保证确定性、可写成同逻辑纯函数单测）：
1. worker 局部状态：`last_seq: u64 = 0`（最大已消费序号）、`last_playback_seq: u64 = 0`（当前播放意图所属命令序号）、`last_sent_pb: Option<(Option<usize>, Option<Range<usize>>, Option<Range<usize>>, bool)> = None`、`availability_cache: Option<(bool, Instant)> = None`、`english_voices_cache: Vec<SpeechVoice>`、`voices_cache_loaded: bool = false`、以及一个小型本地暂存队列 `pending_inbox: VecDeque<TtsEnvelope>`（用于二次检查时发现的新命令转到下一轮）。
2. 每轮开始先查共享 `shutdown` 原子标志（`load(Ordering::Acquire)`），true 立即跳 `shutdown` 清理分支退出。否则按 `engine.is_active()` 选择 `recv_timeout(active_poll_interval 或 idle_poll_interval)` 拿首条命令（超时返回 `None`），再把 `pending_inbox.drain(..)` 与循环 `cmd_rx.try_recv()` 收到的所有 envelope 合并为候选列表。
3. 对候选列表按 seq 过滤与排序/归并：逐条读入——若 `seq <= last_seq` 直接丢弃（过期命令；即使多发送者乱序到达也不会让旧序号覆盖新序号）；否则处理并推进 `last_seq = seq`（对批内已读全部命令跟踪本轮 `max_seq_seen`，最终 `last_seq = max(last_seq, max_seq_seen)`）。`Shutdown` 命令或 `shutdown` flag 一旦在本轮出现：立即 break（不执行本轮任何尚未执行的朗读）。
4. **批内合并（fold）**：对本轮有效 envelope 按顺序归并：
   - 跟踪 `voice_updates: Vec<(seq, Option<String>)>` 和 `rate_updates: Vec<(seq, f64)>`（只在无更高 seq 冲突时更新 worker 默认 voice/rate 预置；因为 `Speak`/`EnqueueLines` 自带快照，直接记录最新默认 `SetVoice`/`SetRate` 值用于未显式快照处即可）。
   - `ReplaceEngine` 保留 seq 最大的一个（并应用，清可用性/音色缓存后强制执行一次探测）。
   - `RefreshVoices` 合并为可选 `max_force`（任一 `force = true` 即需要强制探测；若存在多个保留最后最大 seq 的 force 标志，`force: true` 优先）。
   - **替换式播放动作**（`Speak`、`EnqueueLines`、`Stop`）三者互斥，整批只保留 **`seq` 最大的那一个**（称为 `winning_action`）！因此若队列里积攒了 A(`seq=5`)、B(`seq=6`)、Stop(`seq=7`)，只会执行 Stop(7)；若 A(5)、Stop(6)、C(7)，只执行 C(7)（Stop 之后又有新点击 C，用户最新意图是听 C，完全符合直觉）。这比「按数组顺序依次播放 A、B」好得多，也与 `rune` `Speech::speak` 取消前句、`TtsEngine::speak_with_line`/`enqueue_lines` 替换当前队列的语义一致。
5. **应用参数与探测/缓存（全部在 worker 线程）**：
   - 先把无更高 seq 的新 `SetVoice`/`SetRate` 应用到 `engine.set_voice`/`engine.set_rate`。
   - 可用性缓存有效性判定：`Some((true, _))` 有效；`Some((false, ts))` 当 `ts.elapsed() < config.unavailable_cache_ttl` 时在负缓存冷却内有效，过期失效；`None` 为未探测/已失效。
   - 触发后台探测的条件：`winning_action`/`RefreshVoices` 中 `force == true`、或 `availability_cache` 不存在/负缓存已过期、或（`availability` 为可用但 `voices_cache_loaded == false` 且需要音色列表时）。探测步骤在 worker 线程执行：
     - `let avail = engine.is_available();` 若 `avail`：读取 `let voices = engine.english_voices();`（一次 `voices()`，内部过滤英文）并更新 `english_voices_cache`、`voices_cache_loaded = true`、`availability_cache = Some((true, Instant::now()))`；若 `!avail`：`availability_cache = Some((false, Instant::now()))`，`english_voices_cache` 清空（`voices_cache_loaded = false`）。
     - 若本轮因 `RefreshVoices` 触发，额外调用一次 `engine.refresh_voices()`（异步通知平台刷新）；后续平台发回 `SpeechEvent::VoicesChanged` 时（在下方 `poll_boundary` 检查）自动重读 `engine.english_voices()` 并再次发 `CatalogUpdated`。
     - 每次真正执行该探测块后发送一次 `TtsWorkerEvent::CatalogUpdated { available: avail, english_voices: english_voices_cache.clone() }`（测试用 `CatalogUpdated` 次数精确证明负缓存冷却内没有重复探测）。
6. **执行胜出的替换式动作 `winning_action`**（若 seq 已被前面 `last_seq` 吸收——注意 `winning_action` 是本轮最大 seq 的播放/停止动作，`last_seq` 要取整批最大 seq，动作执行不因此跳过！即 `last_seq` 只用于**丢弃后续收到的旧 envelope**，不能用 `action.seq < last_seq` 把自己批内刚选出的 winner 丢弃！实现时用局部变量 `executing_seq = winner.seq` 避免这类逻辑混淆）：
   - `Stop`：调 `engine.stop()`；`last_playback_seq = stop_seq`；立即发送 `PlaybackState { seq: stop_seq, active_line_idx: None, active_word: None, active_sentence: None, is_active: false }` 并更新 `last_sent_pb`。
   - `Speak`/`EnqueueLines`：
     - 若缓存 `availability` 为不可用且仍在负缓存冷却内（`avail == false && 未过期`）：**不调用 `engine.speak`/`enqueue_lines`**，直接发 `SpeakOutcome { seq: action_seq, origin, result: Err(LocalTtsFailure::SpeechUnavailable) }`；`last_playback_seq = action_seq` 并发空 `PlaybackState { seq: action_seq, active_line_idx: None, ..., is_active: false }`（清除 UI 可能乐观预置的行高亮）。
     - 若可用（或刚探测成功）：调拆分后的准备接口 `engine.prepare_speech_options(rate, voice.clone()) -> Result<SpeechOptions>`（见决策 5，内部设置 `self.rate`/`self.selected_voice` 快照，优先用已缓存的 `preferred_english_voice_id` 生成 `SpeechOptions` 避免再次重复 `voices()`；若返回 `NoEnglishVoice`/`SpeechUnavailable` 直接发对应 `SpeakOutcome::Err` 并把可用性缓存同步更新）。
     - **二次检查点（关键防「慢连接后旧句开口」）**：`prepare` 成功后、真正调用 `speak_prepared`/`enqueue_prepared` 前，若 `config.probe_delay_before_dispatch > 0` 先 `std::thread::sleep(config.probe_delay_before_dispatch)`（测试模拟慢 prepare 耗时，生产恒 0）；随后立即 `while let Ok(env) = cmd_rx.try_recv()` 抽干此刻通道里的新 envelope：过滤 `seq <= last_seq`（其中 `last_seq` 先推进到本轮最大已读 seq）后得到 `newer_cmds`；若 `shutdown` flag 为 true、`newer_cmds` 含 `Shutdown`，或含序号大于 `executing_seq` 的 `Speak`/`EnqueueLines`/`Stop`/`ReplaceEngine`，则**放弃本次发声**：把 `newer_cmds` 推入 `pending_inbox`（或当前循环就地重新合并处理），不调用 `engine` 发声也不发 `Ok` 的 `SpeakOutcome`（可发一条 `seq = executing_seq` 的取消性空 `PlaybackState` 或等下一轮 winner 的状态覆盖——因为 UI 有 `last_local_tts_intent_seq` 水位过滤，直接跳过旧 `SpeakOutcome` 即可，干净无副作用）。若只有 `SetVoice`/`SetRate` 且无更高 seq 的替换命令，则照常执行本次发声（快照参数已在 `SpeechOptions` 固定，不受后续 `SetRate` 影响）。
     - 通过二次检查后调 `engine.speak_prepared(&text, line_idx, &opts)` 或 `engine.enqueue_lines_prepared(&lines, &opts)`，设置 `last_playback_seq = executing_seq`、更新 `last_sent_pb`，并立即发一次当前 `PlaybackState`（含 `active_line_idx`/`is_active`）与 `SpeakOutcome { seq: executing_seq, origin, result }`（成功/失败都发）。发声失败若因 `SpeechUnavailable` 把 `availability_cache` 记为 `Some((false, Instant::now()))` 进入负缓存。
7. **循环末尾边界轮询**：若 `engine.is_active()` 或上一次发出的 `last_sent_pb` 处于活跃态（用于停止/自然结束收尾），调用 `engine.poll_boundary()`（拿到 `TtsBoundaryUpdate`，内部 `speech.take_events()` 已排干底层事件并更新 `line_map`/`active_line_idx`/`active_word`/`active_sentence`）：
   - 若 `update.events` 含 `SpeechEvent::VoicesChanged`：在 worker 线程重读 `engine.is_available()` 与 `engine.english_voices()` 更新缓存并发 `CatalogUpdated`（不因此重置 `last_seq` 或打断当前播放）。
   - 若 `update.failed_message` 为 `Some(msg)`：发 `PlaybackFailed { seq: last_playback_seq, message: msg }`（UI 按 seq 检查是否最新意图后格式化 `"语音播报异常：{msg}"` 写 `tts_state.notice`，保留原前缀文案）。
   - 组合四元组 `(update.active_line_idx, update.active_word, update.active_sentence, engine.is_active())`，若与 `last_sent_pb` 不同则发 `PlaybackState { seq: last_playback_seq, ... }` 并记录 `last_sent_pb`（`last_playback_seq` 仍是启动这次播放的命令序号，在没有任何新意图时等于 UI 的 `last_local_tts_intent_seq`，所以进度高亮事件会被正常接收；一旦有更新 `Speak`/`Stop` 把 `last_local_tts_intent_seq` 推高，旧 `last_playback_seq` 的高亮事件立即被 UI 丢弃，直到新命令的 `PlaybackState` 到达）。

- **Alternatives considered**：
  - **纯 FIFO 队列逐条执行所有 `Speak`，不做合并** — 最强理由：语义接近“队列”字面意思、每条点击都被朗读；但用户快速连点句子时旧句子已经不想听了，若第一条卡在 SSIP 连接 2 秒，后面排队的 5 句旧句会依次在恢复后疯狂连播 5 句。产品现状单句 `speak` 本身也是“替换当前句”（`Speech::speak` 内部 `cancel_active_and_queue`），只对一次多行 `EnqueueLines` **内部**的多行保持 FIFO 队列即可。合并替换式命令、保留多行批次内部顺序，最符合真实体验与现有语义。
  - **只靠 channel 消息先后顺序、不用序号比较** — 最强理由：`mpsc` 单发送者本身 FIFO，省掉 `seq`；但 `LocalTtsClient` 是可 `Clone` 的多生产者句柄（测试/未来异步任务可能克隆发送），多发送者 `mpsc` 到达顺序不保证等于发起时间顺序，且 UI 需要在水位上过滤迟到的 `PlaybackState`/`SpeakOutcome` 事件（事件通道与命令通道是两条独立通道，无跨通道顺序保证）。单调 `seq` 水位是跨通道丢弃过期事件唯一简单可靠的办法，也符合 prompt「带单调序号」「按序号丢弃」要求。
  - **用 `tokio::sync::mpsc` 替代 `std::sync::mpsc`** — 最强理由：`AppState` 已有 tokio runtime；但 `english-audio` 目前不依赖 `tokio`，为一条阻塞型系统 API 专用 worker 引入 tokio 依赖毫无意义，且 worker 在 `is_available` 阻塞期间不能用 `recv().await`（会阻塞 executor 线程），`std::sync::mpsc::Receiver::recv_timeout` 在专用 `std::thread` 上最自然。

### 3. `HybridAudioPlayer` 文件播放职责与互斥播放协调、50ms `poll` 改造

`HybridAudioPlayer`（`crates/audio/src/hybrid.rs`）保留 `audio: AudioController`、`last_backend: Option<PlaybackBackend>`、`cached_active_line_idx: Option<usize>`，移除 `tts: TtsEngine` 字段和 `tts()`/`tts_mut()` 方法（`with_components(audio, tts)` 改为 `with_audio(audio: AudioController)` 或保留双参构造仅兼容类型但忽略/移除——拍板：改为 `pub fn with_audio(audio: AudioController) -> Self`，`new()` 调 `with_audio(AudioController::new())`，同步更新 `tts_hybrid_tests.rs` 调用）。新增 `pub fn cached_active_line_idx(&self) -> Option<usize>` getter 和 `pub fn pause_for_tts(&mut self)`（内部 `self.audio.pause()`、`self.cached_active_line_idx = None`，不改 `last_backend` 文件播放属性以免误判——`last_backend` 在本地 TTS 启动时设为 `Some(PlaybackBackend::LocalTts)` 保持原语义）。

`HybridAudioPlayer` 的播放/停止方法调整为纯文件/协调职责（**不接触任何 `TtsEngine`**，本地 TTS 命令统一由 `AppState` 薄方法发出或传入 `&LocalTtsClient` 由组合方法发出——为最小化 `AppState` 调用点 diff 和复用文件互斥逻辑，拍板：`HybridAudioPlayer` 在创建后由 `AppState::build` 调 `hybrid.set_local_tts_client(client: LocalTtsClient)` 注入一次非阻塞命令客户端，字段为 `local_tts: Option<LocalTtsClient>`；这样 `HybridAudioPlayer` 自身测试可显式注入 `LocalTtsService` 的 client，未注入时安全 no-op 文件方法仍能测文件逻辑）：

- `play_text_or_cache_with_line(&mut self, text, cache_path: Option<&Path>, line_idx: Option<usize>) -> Result<PlaybackBackend>`：
  - `cache_path` 指向存在文件（或 `AppState` 文件分支调用）时：先通过 `if let Some(c) = &self.local_tts { c.stop(); }` 发后台本地 `Stop`，然后 `audio.load_audio(path)` + `audio.play()`，设 `cached_active_line_idx = line_idx`、`last_backend = Some(CachedFile)` 返回 `Ok(PlaybackBackend::CachedFile)`（与现状 `:64-72` 完全一致，`load_audio` 失败同步返回 `Err`）。注意 `audio.load_audio` 自动继承 `audio.rate`，因此调用方（缓存 MP3 入口）在调用前显式 `hybrid.set_rate(rate)` 保证 MP3 按 `tts_rate` 播放一次。
  - 本地 TTS 分支（`cache_path` 为 `None` 或文件不存在）：`self.audio.pause()`、`cached_active_line_idx = None`、`last_backend = Some(PlaybackBackend::LocalTts)`，通过 `self.local_tts` 发送 `Speak`（语速和音色由参数或调用方提供——为避免 `HybridAudioPlayer` 读 `profile`（`english-audio` 不认识 `LearnerProfile`），签名改为 `play_text_or_cache_with_line(&mut self, text, cache_path, line_idx)` 的本地分支只作内部 fallback 时由 App 层显式传参调用 `local_tts.speak`，**拍板更简单方案**：`HybridAudioPlayer` 的 `play_text_or_cache_with_line` 只处理文件播放与返回 bool/Option，本地 TTS 分支统一由 `AppState` 的 `speak_local_with_origin` 直接发 `local_tts.speak`！即保留 `HybridAudioPlayer` 的 `play_file_with_line`（内部播文件）与 `play_cached_or_local` 拆分为清晰的显式两步）。下面直接定稿最终 API 防止模糊：
    - `HybridAudioPlayer::play_cached_file_with_line(&mut self, path: &Path, line_idx: Option<usize>) -> Result<()>`（纯文件 `load_audio`+`play`+设 `cached_active_line_idx`/`last_backend`）。
    - `HybridAudioPlayer::play_phoneme_clip_file(&mut self, clip_path: &Path) -> bool`（`clip_path.is_file()` 且 `load_audio` Ok 时 `audio.play()`、清 `cached_active_line_idx`、设 `last_backend = CachedFile` 返回 `true`；否则只 `audio.pause()` 返回 `false`）。
    - `HybridAudioPlayer::stop_all(&mut self)`（只停 `audio`、清 segment bounds 和 `cached_active_line_idx`）；本地 TTS 停止由调用方同时调 `local_tts.stop()`（`AppState::stop_all_audio` 封装一次完成两者）。
    - 移除 `tts()`/`tts_mut()` 访问器以编译器强制迁移所有直调点；删除原 `play_text_or_cache*`/`play_phoneme_clip`/`play_word_pair_sequence`（其逻辑分别由上面文件方法 + `AppState` 本地 `local_tts` 调用组合替代，总共仅 4 个 App 调用区域，清晰可控）。`set_rate(&mut self, rate: f64)` 保留且只调 `self.audio.set_rate(rate)`（`rate()` 仍返回 `self.audio.rate()`——`v6_tts_and_deletion.rs:301` 对缓存 MP3 的 `hybrid.rate() == 0.6` 断言继续成立）。
    - `tick(&mut self) -> bool` 只调 `self.audio.tick()` 并做原有 `if !self.audio.is_playing() { self.cached_active_line_idx = None; }`，返回 `audio_changed`（**不再返回 TTS boundary**，TTS 高亮完全来自后台 `PlaybackState` 事件）。

在 `AppState` 侧的播放互斥与高亮合并规则：
- 启动本地朗读（`speak_local_with_origin`/`speak_lines_queue`）前：锁一次 `hybrid_audio` 执行 `hybrid.pause_for_tts()`（只暂停文件 `audio` 并清 `cached_active_line_idx`、设 `last_backend = Some(LocalTts)`），立即释放锁后再通过 `self.local_tts` 发送后台命令（**先放锁再发命令**，不在 `hybrid` 锁内做任何多余动作，虽然发消息本身也不阻塞）。同时设 `self.listening_is_playing = false`（文件播放器已暂停，保持 `poll` 一致）并乐观预置 `tts_state.active_line_idx`（`Single` 为 `line_idx`、`Lines` 为 `Some(0)`、`Drill` 不改初始行号）与 `local_tts_is_active`（等 worker `PlaybackState` 确认，乐观预置高亮兼容 `v2_practice_modes.rs:222,226`）。
- 播放文件前（`TtsAudioCached`、缓存 MP3 命中、听力片段播放、`play_review_listening_card` 文件分支、`guided_warmup_play_audio` 文件分支、跟读参考音文件播放、`shadowing_replay_user`/`shadowing_replay_attempt`、`state_phonetics` 音素文件分支）：除了原有的 `audio.load_audio`/`play_segment` 外，调用 `self.stop_local_tts()`（非阻塞发 `TtsCommand::Stop` 并记录最新意图水位）——保证正在发声的后台本地 TTS 不会和文件 MP3 叠播。原先在 `state_shadowing.rs` 4 处与 `play_phoneme_clip` 内部的 `tts.stop()` 由这一统一非阻塞方法替代；`play_review_listening_card`（`state.rs:3388-3395`）与 `guided_warmup_play_audio`（`state_v2.rs:1651-1658`）原本只播 `audio` 没显式停 TTS，现在播放片段前补一个非阻塞 `stop_local_tts()` 只会消除潜在叠播（如果本地 TTS 没在响，`Stop` 是幂等无害的——注意 `FakeSpeech::stop_count()` 会 +1，测试不断言 `stop_count == 0` 就没问题）。
- `poll`（`state.rs:754-840`）：
  - 保留 `while let Ok(ev) = self.event_rx.try_recv() { self.apply_event(ev); dirty = true; }` 不变（`AppEvent::LocalTts` 由此进入统一处理函数并标记 dirty）。
  - `if let Ok(mut hybrid) = self.hybrid_audio.lock()` 块内：`hybrid.tick()` 返回 `audio_changed`；删除 `tts_update` 相关块和 `hybrid.tts().is_active()`；改用 `let tts_active = self.tts_state.local_tts_is_active;` 决定 `if playing || recording || tts_active { tx.wake_after(Duration::from_millis(50)); }`（同时后台有 boundary 事件也会经 `waker` 即时唤醒，唤醒只会更快）。
  - 文件/缓存 MP3 播放时的 `active_line_idx` 合并：在锁内若 `!self.tts_state.local_tts_is_active && playing` 且 `hybrid.cached_active_line_idx().is_some()`，取 `file_line = hybrid.cached_active_line_idx()`，若 `self.tts_state.active_line_idx != file_line` 则更新并 `dirty = true`（精确复刻原 `hybrid.rs:147-149` 缓存行高亮合并行为）。当本地 TTS 停止时 worker 发来的 `PlaybackState(active_line_idx: None, is_active: false)` 若遇到文件仍在播放，UI 端应用时也可由 `poll` 在下一帧用 `file_line` 补齐（或直接在 `apply_local_tts_worker_event` 中若 `!is_active` 且 `self.listening_is_playing` 时不把文件行号清掉——更简单一致：由 `poll` 每帧在 `playing && !tts_active` 时统一对齐 `active_line_idx`）。

- **Alternatives considered**：
  - **保留 `HybridAudioPlayer` 内部 `TtsEngine` 不动，只把 `speak_local_now`/`speak_lines_queue` 两个入口改走新后台 worker** — 最强理由：改动面最小；但 `state_phonetics.rs` 5 处直接 `tts_mut().speak`/`play_word_pair_sequence`/`play_phoneme_clip` 和 `stop_all_audio` 仍会调旧的同步 `tts`（继续在 UI 线程同步探测 SSIP、两份引擎同时开口叠播！），不可能满足 spec 的非阻塞与互斥契约。必须移除 `HybridAudioPlayer` 内的同步引擎并清掉全部直调点。
  - **把 `audio` 与 `tts` 拆成两个独立的 `Arc<Mutex<...>>` 留在 UI 锁下，但 worker 通过克隆的 `Speech` 句柄直接调 `speech.speak`** — 最强理由：`Speech` 已证实 `Clone + Send`，听起来不必拆 `TtsEngine`；但那样会绕过 `TtsEngine` 的 `line_map`/`active_word`/`selected_voice` 状态，两套边界映射互不一致，且 `build_options` 仍会同步调 `voices()`。独占一个 `TtsEngine` 在 worker 内最干净。

### 4. 事件水位过滤、提示文案生命周期与 `TtsFallbackLocal` 兼容组合

`AppState` 侧新增/复用状态（`TtsRuntimeState` 在 `state_v2.rs:525-531`，所有字段派生 `Default` 兼容）：
- 在 `TtsRuntimeState` 内新增：`pub local_tts_is_active: bool`、`pub local_tts_available: Option<bool>`（`None` = 未探测完成）、`pub local_tts_voices: Vec<SpeechVoice>`、`pub local_tts_voices_ready: bool`（首次 `CatalogUpdated` 到达置 `true`）。
- 在 `AppState` 顶层新增：`pub local_tts: LocalTtsService`、`local_tts_intent_seq: u64`（最近发出的本地 `Speak`/`EnqueueLines`/`Stop` 命令 seq 水位，初始 0）、`local_tts_last_applied_seq: u64`（已应用到 UI 的最大事件 seq，单调不减，初始 0）。

`AppState::apply_local_tts_worker_event(&mut self, ev: TtsWorkerEvent)`（由 `apply_event` 的 `AppEvent::LocalTts(ev)` 分支调用，供 `poll` 与 `drain_events` 共用；也可被测试直接调用）：

1. `CatalogUpdated { available, english_voices }`：
   - 写 `tts_state.local_tts_available = Some(available)`、`tts_state.local_tts_voices = english_voices`、`tts_state.local_tts_voices_ready = true`。
   - **绝不写 `tts_state.notice`**（后台预热或可用性探测本身不弹黄横幅；用户在设置页看到下拉/Alert，主动点朗读失败才由 `SpeakOutcome` 写 `notice`——避免 App 启动后台预热在 Linux 无 `speech-dispatcher` 的机器上突然弹常驻错误横幅）。
   - 若当前 `local_tts_voice` 未变无需回发 `SetVoice`（worker 本身持有最新命令预置与音色快照）。

2. `PlaybackState { seq, active_line_idx, active_word, active_sentence, is_active }`：
   - 过滤条件：`if seq < self.local_tts_intent_seq || seq < self.local_tts_last_applied_seq { return; }`（序号早于当前最新 Stop/Speak 意图，或早于已应用的更新事件，直接忽略）。通过后令 `self.local_tts_last_applied_seq = seq`。
   - 更新 `tts_state.local_tts_is_active = is_active`、`active_word = active_word`、`active_sentence = active_sentence`；对 `active_line_idx`：若 `active_line_idx.is_some() || !self.listening_is_playing` 则直接写入，若 `None` 且文件播放器仍在播放则暂留给 `poll` 的 `cached_active_line_idx` 补齐（防闪烁）。
   - `Stop` 发出后 `self.local_tts_intent_seq` 被更新为 `Stop` 的 seq，worker 为 `Stop` 发送的 `PlaybackState.seq` 也等于该 `Stop` 的 seq，所以清空高亮的状态事件**会被接受**（`seq == intent_seq`）；而停止前旧播放发出的 `PlaybackState(seq_old < intent_seq)` 全被过滤。只有「当前最新那次播放」的进度事件才会更新高亮——简单且严格正确。

3. `SpeakOutcome { seq, origin, result }`：
   - 过滤条件：`if seq < self.local_tts_intent_seq { return; }`（该结果属于已被后续新句子或 Stop 取代的旧请求，一律不写 `notice`、不清新行高亮）。若 `seq == self.local_tts_intent_seq` 则处理。
   - `result == Ok(())`：
     - `origin == Lines` → `self.tts_state.notice = None`（复刻 `speak_lines_queue` 成功清提示行为）；
     - `Single` / `Drill` → 不动 `notice`（复刻 `speak_local_now` 成功不清提示行为）；
     - `OnlineFallback { .. }` → 保留已同步写入的在线原因 `notice`（若当前 `notice` 是其它旧提示也可在此写回 `online_reason` 确保一致：`if origin` 携带 `online_reason` 时设 `self.tts_state.notice = Some(online_reason)`，幂等无害）。
   - `result == Err(f)`：先清掉属于这次失败请求的乐观预置高亮（`self.tts_state.active_line_idx = None`、`active_word = None`、`active_sentence = None`、`local_tts_is_active = false`；若文件播放器在播则 `poll` 会补回文件行号），然后按 `origin` 与 `f`（`LocalTtsFailure`）写提示，**文案逐字对齐现状**：
     - `origin == OnlineFallback { online_reason }`：无论 `f` 是哪一种（因为能走到本地 `Speak` 且失败，本地就是不可用/无音色/发声失败），按现状 `local_also_failed` 语义写 `shown_reason = format!("{online_reason}（本地语音引擎当前也不可用）")`（若 `origin` 初始同步展示时已先显示 `online_reason` toast，此处用 `self.toast_keyed("tts-fallback", NoticeKind::Warning, shown_reason)` 原地更新为合并文案，只保留一条 toast）。
     - `origin == Lines`：`NoEnglishVoice` 或 `SpeechUnavailable` → `"未检测到可用系统英文语音包，请安装 English 语音包或在设置中开启在线 TTS。"`；`Failed(e)` → `format!("朗读队列启动失败：{e}")`（保持原 `:1186-1188` 多行专用文案；若希望发声中途异步 Failed 用「语音播报异常」前缀，可在 worker 对启动失败发 `Failed`、对 `poll_boundary.failed_message` 单独带标志——统一规则：worker 启动调用失败发 `SpeakOutcome`，`poll_boundary` 的异步 `failed_message` 发专用 `TtsWorkerEvent::PlaybackFailed { seq, message }` 由 UI 格式化 `"语音播报异常：{message}"`，两者绝不混淆，与现状 `state.rs:777` 一致！把 `PlaybackFailed` 加为 `TtsWorkerEvent` 的第 4 个变体，规格清晰）。以上失败只赋同一个 `tts_state.notice` 字符串槽（UI 检查 `if self.tts_state.notice.as_deref() != Some(text.as_str())` 避免重复置 dirty 触发不必要重绘），**不调用 `messages.warning`/`error` 弹堆叠 toast**——因此负缓存冷却期内连点 15 次也只更新同一条常驻 `notice` 横幅，绝不刷 toast 风暴。
     - `origin == Single` 或 `Drill`：`NoEnglishVoice` → 现有 `speak_local_now` 的完整英文语音包安装指引文案（`"未检测到系统英文语音包。可在 Windows 设置 → 时间和语言 → 语音 中添加 English (US)，或在「成长与设置」切换 OpenAI 兼容神经语音。"`）；`SpeechUnavailable` → `"本地系统语音合成服务不可用，可在「成长与设置」切换在线神经语音。"`；`Failed(e)` → `format!("语音播报失败：{e}")`。（`Drill` 用 `Single` 的非阻塞 `notice` 提示即可；音素最小对立 `play_current_minimal_pair_prompt` 原先对同步返回的 `Err` 用 `messages.warning` toast 展示，迁移到后台后统一由 `notice` 横幅展示清晰原因，属于 spec 允许的非致命提示形式且不会卡 UI，在 Risks 中说明这一提示载体的细微收敛。）

`TtsFallbackLocal`（`state.rs:1645-1675`）改造后完整流程（拍板）：
1. `self.logger.warn(&format!("TTS fallback to local: {reason}"));`
2. 原样保留冷却计算赋值 `self.openai_tts_cooldown_until_ms`（404/鉴权 10 分钟、含「缓存写入失败」0、其它 60_000ms），**逐字不改判断字符串匹配条件**。
3. 立即设置 `self.tts_state.notice = Some(reason.clone())` 和 `self.toast_keyed("tts-fallback", NoticeKind::Warning, reason.clone())`（用户零延迟看到在线失败原因与指引，符合主规格 `Online TTS failure falls back seamlessly to local voice` 的非阻塞 fallback hint）。
4. 调用内部 `self.speak_local_with_origin(&text, self.profile.tts_rate.clamp(0.5, 1.5), line_idx, SpeakOrigin::OnlineFallback { online_reason: reason })` 投递后台本地朗读（内部记录 `local_tts_intent_seq` 并暂停文件播放器、乐观预置 `active_line_idx`）。
5. 后续 worker 的 `SpeakOutcome` 若仍是最新（未被后续点击/Stop 取代）：成功则 `notice` 保留 `online_reason`；失败则按第 3 点更新为 `"{reason}（本地语音引擎当前也不可用）"` 并同 key 更新 toast。若随后一条在线 `TtsAudioCached` 播放成功，它按原逻辑清 `notice = None`（注意：若 `TtsFallbackLocal` 的后台本地发声在 `TtsAudioCached` 之后才失败且 seq 仍最新——例如用户同时触发了两个播放请求，后发的 `TtsAudioCached` 播缓存文件前已经调了 `stop_local_tts()` 把 `local_tts_intent_seq` 推大！因此旧 `OnlineFallback` 的迟到 `SpeakOutcome` 会因 `seq < local_tts_intent_seq` 被忽略，不会把刚播放成功的缓存 MP3 提示覆盖成错误提示！互斥 `Stop` 推高 `local_tts_intent_seq` 顺带解决了跨来源迟到错误覆盖问题，设计闭环非常漂亮，写进 Risks/Decisions 强调）。
6. 在线冷却期内的朗读（`speak_english_opt_with_rate` 在 `:1070` 判断 `now_utc_ms() < self.openai_tts_cooldown_until_ms`）继续直接调 `speak_local_now` → 走本地后台队列；缓存命中分支（`:1049`）完全不动，直接 `hybrid.set_rate(rate)` + `play_cached_file_with_line` 并在播放前 `stop_local_tts()`。

- **Alternatives considered**：
  - **`TtsFallbackLocal` 保持先同步设置合并提示，等后台异步结果回来再改** — 若不先展示在线原因，用户点朗读后 2 秒内屏幕没有任何反馈，体验倒退；且无法在本地成功时不误报「本地也不可用」。先同步展示 `reason`、本地确认失败再原地 `toast_keyed` 补充，兼顾即时反馈与最终准确提示，且不堆叠 toast（复用项目既有 `toast_keyed` 去重机制）。
  - **在 `TtsFallbackLocal` 里同步 `hybrid.lock()` 预查一次 `is_available()` 来决定提示** — 最强理由：几行代码保持同步分支逻辑；但那正是本提案要消灭的 UI 线程同步 SSIP 连接卡顿根源，直接否定。

### 5. `TtsEngine` 最小拆步接口与缓存友好音色选择（不改变原公开行为）

在 `crates/audio/src/tts.rs` 内做内部重构+新增公开方法，**原公开方法签名与外部行为保持不变**（`voice_discovery_auto_select_and_missing_voice_errors`、`rate_clamping_queue_advancement_and_boundary_events` 等直接测 `TtsEngine` 的测试零改动通过）：

- 将现有私有 `fn build_options(&self) -> Result<SpeechOptions>`（`tts.rs:122-141`）拆为：
  - 保留原 `fn build_options(&self) -> Result<SpeechOptions>`（照旧调 `is_available()` 和必要的 `voices()`，供原 `speak`/`speak_with_line`/`enqueue_lines` 使用，行为不变）；
  - 新增 `pub fn prepare_speech_options(&mut self, rate: f64, voice: Option<String>, cached_english_voice_id: Option<String>, cached_availability: Option<bool>) -> Result<SpeechOptions, AudioError>`（供后台 worker 用）：
    1. `self.set_rate(rate);`（复用 `tts.rs:111-116` 的有限正数检查与 `[MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE] = [0.5, 1.5]` 夹取）；
    2. `self.set_voice(voice);`（`None` 或空白置为 `None`，保证每次快照朗读清掉上一次残留音色，严格只按画像当前 `local_tts_voice` 或自动选英文音色——比现状只在 `Some` 时才 `set_voice` 更安全地防残留，且不会把 `openai_tts_voice` 传进来）；
    3. 可用性检查：若 `cached_availability == Some(true)` 则信任 worker 刚缓存的可用性结果（跳过一次 `is_available()` 同步调用）；否则 `if !self.speech.is_available() { return Err(AudioError::SpeechUnavailable); }`。
    4. 构造 `SpeechOptions::new().language("en-US").rate(self.rate as f32)`；若 `self.selected_voice` 为 `Some(id)` 则 `.voice(id)`；否则若 `cached_english_voice_id`（worker 从缓存 `english_voices_cache` 里预计算的 `preferred_english_voice` 结果 ID——排序规则完全复用 `preferred_english_voice()` 的 `quality_rank, default_rank, us_rank, name` 键，`tts.rs:76-92`）为 `Some(best_id)` 则 `.voice(best_id)`（零次 `voices()` 调用！）；否则回退到原 `build_options` 的音色选择分支。
    - 为了让 `prepare_speech_options` 不必每次由 worker 传 `preferred` 排序，worker 可直接把 `english_voices_cache`（`Vec<SpeechVoice>`）传给该方法（`cached_english_voices: Option<&[SpeechVoice]>`，worker 在更新 `english_voices_cache` 时用 `TtsEngine` 新增的纯函数 `pub fn pick_preferred_english_voice(english: &[SpeechVoice]) -> Option<&SpeechVoice>` 或复用排序规则预先算好 `preferred_english_voice_id: Option<String>` 传 `Option<&str>`）——拍板：`prepare_speech_options(&mut self, rate: f64, voice: Option<String>, cached_available: bool, cached_preferred_english_voice_id: Option<&str>) -> Result<SpeechOptions, AudioError>`，`cached_available = true` 表示缓存可用（worker 已保证负缓存冷却内不会调本方法；若 worker 判断需要现场探测则传 `false` 让方法内部检查 `is_available()`），简单明确。
- 将发声与多行入队的「执行段」拆为公开方法，原方法改为调它们：
  - `pub fn speak_prepared(&mut self, text: &str, line_idx: Option<usize>, opts: &SpeechOptions) -> UtteranceId`：把 `tts.rs:149-163` 中 `build_options()` 之后的逻辑原样搬入——`let trimmed = text.trim();`（准备阶段已保证非空，防御性保留 `trimmed` 直接发）`self.line_map.clear(); self.active_word = None; self.active_sentence = None; self.active_line_idx = None; let id = self.speech.speak(trimmed, opts); if let Some(idx) = line_idx { self.line_map.insert(id, idx); self.active_line_idx = Some(idx); } id`。原 `speak_with_line` 改为先 trim/空检查 → `let opts = self.build_options()?;` → `Ok(self.speak_prepared(trimmed, line_idx, &opts))`，外部可观察行为 100% 不变。
  - `pub fn enqueue_lines_prepared(&mut self, lines: &[String], opts: &SpeechOptions) -> Vec<UtteranceId>`：把 `tts.rs:170-189` 中 `self.speech.stop(); self.line_map.clear(); ... for ... { self.speech.enqueue(trimmed, opts); ... }` 原样搬入返回 `ids`。原 `enqueue_lines` 改为空列表早退 → `let opts = self.build_options()?;` → `Ok(self.enqueue_lines_prepared(lines, &opts))`。
- 原 `speak`/`speak_with_line`/`enqueue_lines`/`pause`/`resume`/`stop`/`poll_boundary`/`is_available`/`voices`/`english_voices`/`preferred_english_voice` 等签名保持不变，因此 `english-audio` 纯引擎测试和任何直接库使用方都不破坏。

- **Alternatives considered**：
  - **不改 `tts.rs`，worker 直接顺序调 `engine.set_rate(rate); engine.set_voice(voice); engine.speak_with_line(text, line_idx)`** — 最强理由：`tts.rs` 一行都不用改！但 `speak_with_line` 内部 `build_options()` 在发声前会再次同步调 `is_available()` + 可能 2 次 `voices()`，**在 `set_rate` 到 `speak` 之间无法插入 worker 的二次序号检查**，导致慢 `is_available()` 期间到达的 `Stop` 依然会在 `build_options` 返回后立刻由 `speech.speak` 发出（先开口半句再被下一条 `Stop` 停掉），违背 spec「在语音服务阻塞探测返回后、真正调用引擎发声前 MUST 再次检查...旧朗读 MUST NOT 再发声」。拆 `prepare` 与 `speak_prepared` 两步才能严格做到在发声调用前检查完新命令，收益直接对应核心 spec 场景。

### 6. 设置页与画像/模式设置集成（保持 UI 组件 key 与 v5/v6 行为）

- `views/growth_settings.rs:701-710`：删除 `s.hybrid_audio.lock().map(|h| h.tts().english_voices())`；改为：
  ```rust
  let voices_ready = s.tts_state.local_tts_voices_ready;
  let en_voices = &s.tts_state.local_tts_voices;
  ```
  渲染分支（在 `tts_mode_key == "openai"` 分支之后）改为：
  - `!voices_ready`（初次后台探测尚未返回）：渲染一个非错误的加载占位（如 `row` 中 `Text::new("正在检测系统英文音色...").secondary()`，或禁用的 `Select` 占位——拍板用纯 `text` 占位不创建多余 Select key，保证无 duplicate keys），并可给一个极轻的一次性触发（不需要在渲染函数里反复发命令——预热已在 `AppState::build` 与切模式时触发过，**渲染函数内绝不发命令**！保持纯函数式视图）。如果 `local_tts_available == Some(false)` 但 `voices_ready == true`，落入 `en_voices.is_empty()` 的现有 Warning `Alert` 分支——注意现有 `Alert` 文案是「未检测到系统英文语音包...」，当系统语音服务完全不可用时这句文案虽可接受，但更精确可在 `local_tts_available == Some(false)` 时显示 `"本地系统语音服务当前不可用，可在「成长与设置」切换在线神经语音，或稍后重试。"`——不过改 Alert 文案可能影响现有查找字符串测试？前面 grep 确认 `crates/app/tests/` 没有搜 `"未检测到系统英文语音包"` 的测试，但保持原 `Alert` 文案不动最稳妥（兼容性优先，已有 spec 只要求清晰指引，原文案已包含切在线语音指引）。所以 `voices_ready && en_voices.is_empty()` 统一保留原 `Alert` 与原文案不动。
  - `voices_ready && !en_voices.is_empty()`：保留原 `Select::new("set-local-tts-voice", voice_opts).value(s.profile.local_tts_voice.as_deref())...` 一字不动。
  - 预热与重探时机（保证测试和用户进入设置页时 `voices_ready` 尽快变为 true）：
    1. `AppState::build` 末尾创建 `LocalTtsService` 后立即 `client.refresh_voices(false)`（非阻塞投递，后台立即探测并发 `CatalogUpdated`）。
    2. `set_tts_engine`（`replace_engine`）后 worker 自动重探发 `CatalogUpdated`（所以 `v2_practice_modes.rs` 等测试只要 `wait_until` 等 `local_tts_voices_ready` 或目标行为即可完成）。
    3. `set_tts_mode_preference(TtsMode::Local)` 投递 `SetVoice(local_tts_voice)` 与 `RefreshVoices { force: true }`（绕过 30 秒负缓存重探，满足 spec 显式切回绕过冷却）。
    4. 新增公开方法 `AppState::refresh_local_tts_voices(&mut self)`（内部 `self.local_tts.client().refresh_voices(true)`，供测试或后续按钮显式调用）。
- `set_tts_rate`（`state_v2.rs:942-948`）：保留 `self.profile.tts_rate = f64::from(clamped)`，将 `hybrid.tts_mut().set_rate` 改为 `self.local_tts.client().set_rate(f64::from(clamped))`（发非阻塞 `SetRate`）；`commit_tts_rate_preference` 保持不变（继续调 `self.set_tts_rate(rounded)` 与 `save_learner_profile_opts`，不碰 `listening_material_rate`，保持 `on_change` 不做等值早退在 commit 的既有契约）。
- `set_local_tts_voice_preference` 与 `set_tts_mode_preference`：内存 `profile.local_tts_voice`/`tts_mode` 修改、冷却清零与 toast 逻辑保持不变；只把对引擎的调用改为 `self.local_tts.client().set_voice(...)` 非阻塞投递。
- `SnapshotLoaded` 中画像应用块（`state.rs:1046-1055`）：完全保留外层时间戳围栏（`prof.updated_at >= self.profile_updated_seq_ms && prof.updated_at >= self.profile.updated_at`）与 `!self.initial_route_resolved || tts_rate_changed` / `voice_changed` 条件，只将 `hybrid.tts_mut().set_rate/set_voice` 替换为 `self.local_tts.client().set_rate/set_voice`（发非阻塞 `SetRate`/`SetVoice`，避免晚到常规快照重置播放中语速的同时也不占用 UI 锁）。
- `AppState::build` 与 `set_tts_engine` 的生命周期细节：
  - 生产默认 `AppState::build` 里用 `TtsEngine::new` 工厂创建 `LocalTtsService::spawn_default(...)`；如果 `HybridAudioPlayer` 持有 `local_tts` client 或不再需要，`build` 只需构造 `LocalTtsService` 放在 `AppState.local_tts`。
  - `set_waker`：`AppState::on_setup`（`state.rs:677-687`）增加 `self.local_tts.set_waker(waker.clone())`——`LocalTtsService` 内部持有 `Arc<Mutex<Option<Waker>>>` 传给 worker 与事件闭包，更新该槽即可让 worker 事件及时唤醒 UI（`Waker` 是 `Arc<dyn Fn() + Send + Sync>`，克隆便宜安全）。

- **Alternatives considered**：
  - **后台探测完成前暂时隐藏 TTS 卡片或整个禁用音色下拉区域** — 最强理由：实现最简单；但会让用户误以为本地音色功能消失了。显示「正在检测系统英文音色...」占位文字并保留语速滑块、试听按钮和引擎切换正常可操作，体验更平滑且不会误报无音色警告。
  - **设置页音色下拉继续调 `hybrid.lock()`，只在 `tts_mode == Local` 时才调用** — 即使只在本地模式调，一旦无 `speech-dispatcher` 仍在每次渲染同步卡 2 秒，完全违背本提案核心目标，否定。

### 7. 退出清理与防线程泄漏（无 `unsafe`、非阻塞 Drop）

- `LocalTtsService` 内部结构（前面已定）补充细节：
  - `client: LocalTtsClient`（含 `cmd_tx: mpsc::Sender<TtsEnvelope>`、`seq_counter: Arc<AtomicU64>`、`shutdown: Arc<AtomicBool>`）。
  - `stopped_rx: mpsc::Receiver<()>`（worker 线程完成 `engine.stop()`、drop 引擎并准备退出时发送 `()`）。
  - `worker_handle: Option<std::thread::JoinHandle<()>>`。
  - `waker_slot: Arc<std::sync::Mutex<Option<Waker>>>`（供 `set_waker` 更新，worker 在调用 event_sink 后读取并调用其中的 `Waker`）。
- worker 线程主闭包的清理尾声（任何退出路径——收到 `Shutdown`、`shutdown` flag 被置 true、或命令通道完全断开 `RecvError`——都汇聚到同一尾声块）：
  1. 调用 `engine.stop()`（停止任何当前底层发声，底层 SAPI/SSIP 异步清除）。
  2. 显式 `drop(engine)` **在 worker 线程内**释放 `TtsEngine` → 最后一个 `Speech` `Arc<Owner>` drop → `engine.shutdown()` → SAPI STA 线程或 SSIP 连接回收（最多约 500ms 级耗时全部发生在后台线程）。
  3. `let _ = stopped_tx.send(());` 通知可能存在的测试等待者，随后线程函数返回，`JoinHandle` 指向的线程自然结束。
- `impl Drop for LocalTtsService`（正常释放 `AppState` 时的路径，**绝不无界 `join()` 阻塞 UI/测试主线程**）：
  1. `self.client.shutdown.store(true, Ordering::Release);`（worker 每轮循环、每次探测后发声前二次检查点都检查该 flag；即使当前正卡在 2 秒 SSIP `open_transport`，探测返回后也在发声前看到 `shutdown == true` 而直接 break 进入清理尾声，**绝不会再发出声音**——直接满足 spec「后续即便底层探测返回也不再有该实例的朗读在扬声器发声」）。
  2. 发送一条 `Shutdown` envelope（分配新 seq 推入 `cmd_tx`，若 worker 正阻塞在 `recv_timeout` 立即唤醒它进入尾声；若通道已断忽略 `Err`）。
  3. **不在 `Drop` 里调用 `self.worker_handle.take().join()`**（避免底层 SSIP 异常拖住 Drop 线程），让 `JoinHandle` 直接 detach（`std::thread` 的 `JoinHandle` drop 自动 detach 线程，线程清理完自己退出回收资源，非孤儿进程——SAPI/SSIP 是进程内或用户会话 speech-dispatcher 连接，无我们额外 spawn 的子进程）。因为 `shutdown` flag 保证退出前不再发声且引擎在 worker 尾声释放，detach 完全安全且无泄漏。
- 测试专用确定性验证方法（公开、非 `cfg(test)` 以便 `crates/audio/tests/` 集成测试使用，不在正常 UI 路径调用）：
  - `pub fn shutdown_and_wait_timeout(mut self, timeout: Duration) -> bool`：置 `shutdown` flag、发 `Shutdown`，用 `self.stopped_rx.recv_timeout(timeout)` 有界等待 worker 清理完成信号；收到信号后 `if let Some(h) = self.worker_handle.take() { let _ = h.join(); }` 并返回 `true`；超时则返回 `false`（`self` 随后 drop 走非阻塞 Drop 路径）。测试传入 `Duration::from_secs(3)` 确定性验证线程正常回收与 `fake.stop_count()` 增长。

- **Alternatives considered**：
  - **在 `Drop` 里直接 `send(Shutdown)` 后立刻 `join()` 等待线程结束** — 最强理由：Drop 返回时线程一定已结束、最干净；但如果 `LocalTtsClient` 的 `cmd_tx` 被 worker 之外其它 `AppState` 字段或闭包持有或 worker 卡在 2 秒 SSIP 握手里，`join()` 会把 UI 退出或测试 Drop 卡住最多数秒。用「原子停止 flag + Shutdown 唤醒 + 非阻塞 Drop detach + 测试有界超时等待 API」两全其美。

## Risks / Trade-offs

- [最小对立练习等 `Drill` 发音失败提示载体由部分调用点的 `messages.warning` toast 变为统一的 `tts_state.notice` 横幅] → `Drill` 失败写清晰中文 `notice`（非致命、不堆叠），不破坏主规格与任何现有测试（已 grep 确认没有测试断言这些音素 TTS 失败的 warning toast）；单句 `speak_local_now` 与多行 `speak_lines_queue` 的 `notice` 文案逐字保留，在线回退 `TtsFallbackLocal` 的 keyed toast 完整保留。
- [乐观预置 `tts_state.active_line_idx` 后若本地朗读因慢连接超时失败，会出现短暂行高亮随后消失] → 投递即预置高亮保持现有同步可观察接口（如 `speak_english_line` 后立即读 `active_line_idx`）兼容；worker 在发声前二次检查丢弃或发声失败时发出 `seq` 对应的清空 `PlaybackState`/`SpeakOutcome(Err)`，UI 校验水位后清除无效高亮；新点击若已替换则旧失败结果因 `seq < local_tts_intent_seq` 被忽略不会误清新句高亮。
- [`LocalTtsClient` 可克隆发送导致多发送者 `mpsc` 入队顺序与 `seq` 顺序不一致] → worker 每条 envelope 先检查 `seq <= last_seq` 丢弃过期命令；批内只执行最大 seq 的替换动作；UI 只记录 `client.send` 同步返回的 seq 更新 `local_tts_intent_seq`（UI 调用都在 UI 线程单线程顺序发生，UI 侧水位天然单调正确）。非 UI 线程若 clone client 发命令，其序号由共享 `AtomicU64` 分配、按 seq 比较裁决而非到达先后，同样不会旧覆盖新。
- [负缓存 30 秒冷却期间用户刚装好语音包或刚启动 `speech-dispatcher`，隐式朗读不会立刻恢复] → 显式绕过入口齐全：用户切到本地模式（`set_tts_mode_preference(Local)`）或调用 `refresh_local_tts_voices()` 会发 `force = true` 立即在后台重探；平台音色变更若产生 `VoicesChanged` 事件也会自动刷新缓存；30 秒默认值已在 `LocalTtsServiceConfig` 中做成可配置字段，未来按反馈微调无需改架构。
- [测试中 `set_tts_engine` 或朗读后立刻读 `fake.spoken()` / `local_tts_voices` 会因后台异步执行而读到尚未执行的状态，造成测试误判失败] → 迁移所有已知同步断言（`v2_practice_modes.rs:223,533-539` 等）为基于 `common::wait_until`（自动 `drain_events()`）或轮询 `fake.spoken()` 的条件等待，禁止新增固定长 `sleep`；新增队列核心测试使用 `LocalTtsServiceConfig.probe_delay_before_dispatch` 做精确时序编排（先投递慢 A → 等 worker 已进入 prepare/dispatch 延迟窗口的可观测标志或短暂 sleep 15ms → 发 Stop/C → `shutdown_and_wait_timeout` 后断言 `fake.spoken()` 永不含 A），不依赖 OS 调度运气。
- [并行运行的 `LatestRequestGuard`/RACE-3 TTS 守卫 PR 也修改 `state_v2.rs` `speak_*` 或 `events.rs`] → 本提案尽量把队列逻辑放在 `english-audio` 新文件 `tts_queue.rs`，App 侧集中在 `speak_local_now`/`speak_lines_queue` 内部实现替换和 `TtsFallbackLocal` 提示段；实施 Merge/rebase 时若 main 已给 `TtsFallbackLocal`/`TtsAudioCached` 加 `tts_gen` 或 `request_seq` 字段，保留其外层 `tts_gen` 过期检查不动，只把检查通过后调用的 `speak_local_now` 内部替换为后台队列投递，两层序号各司其职（`tts_gen` 拦在线网络迟到事件，本地 `seq` 拦本地队列命令与 worker 回调），不冲突也不重复造同一层。
- [`AppEvent` 新增 `LocalTts(TtsWorkerEvent)` 变体使 `AppEvent` 总数从 64 变 65，若并行 `unify-recall-session-and-domain-state` PR 同时重构 `AppEvent`] → 本提案的 `AppEvent::LocalTts` 在事件收敛重构中直接归入 `SettingsEvent`/`ReviewEvent` 中合适的音频/TTS 子事件（或保留为独立音频子事件）即可，且本提案所有逻辑集中在独立的 `apply_local_tts_worker_event` 小函数里，天然契合领域分发模式，不会增加合并难度。
- [worker 在 `ReplaceEngine` 时 drop 旧引擎或退出时 drop 引擎在后台线程最多耗时约 0.5–1s，导致紧随其后的 `Speak` 命令被推迟几十/几百毫秒执行] → 这是把原本发生在 UI 线程的 drop 阻塞挪到后台的正常代价（UI 零感知）；`ReplaceEngine` 仅测试或极少量场景使用，正常 `Speak` 热路径不重 drop 引擎，延迟只有 channel 投递 + 内存命令派发（微秒到毫秒级）。

## Migration Plan

无数据库、配置或备份格式迁移，纯代码内播放机制替换；按可独立编译与验证的 4 个小阶段落地（阶段 1–3 对应 `tasks.md` 第 1–3 组，阶段 4 对应 `tasks.md` 第 4 组全量集成门禁），不需要用户操作迁移：

1. **阶段 1（仅 `english-audio` 新增队列模块与 `tts.rs` 拆步，不碰 App 行为）**
   - 在 `tts.rs` 拆出 `prepare_speech_options`/`speak_prepared`/`enqueue_lines_prepared`（原方法改调它们、原测试全绿验证行为不变）；新建 `src/tts_queue.rs` 并在 `lib.rs` 导出类型；新增 `crates/audio/tests/tts_queue_tests.rs` 用 `FakeSpeech` 工厂完整覆盖序号丢弃、连点合并、慢准备期间 Stop/新 Speak 二次检查拦截、多行 FIFO 内部顺序、负缓存 `CatalogUpdated` 计数与强制重探、快照语速/音色隔离、`shutdown_and_wait_timeout` 清理与 Drop 后不再发声。此阶段 `HybridAudioPlayer` 和 `english-app` 暂不改，任何 app 测试零风险。回滚方式：直接 revert 新模块与拆步提交，零外部影响。

2. **阶段 2（`HybridAudioPlayer` 去同步 TTS + `AppState` 接线本地后台队列 + 测试适配）**
   - 改 `HybridAudioPlayer` 为纯文件协调（去 `tts` 字段与 `tts()`/`tts_mut()`，调整 `set_rate`/`tick`/文件播放方法），迁移 `crates/audio/tests/tts_hybrid_tests.rs` 中组合测试（`FakeSpeech` 后台服务或直接测文件方法与队列协同）；在 `english-app` 接入 `local_tts: LocalTtsService`、`TtsRuntimeState` 新字段、`local_tts_intent_seq`/`local_tts_last_applied_seq`、`AppEvent::LocalTts(TtsWorkerEvent)` 分支与 `apply_local_tts_worker_event`、`on_setup` 唤醒器注入与 `build` 后台预热；迁移 `state_v2.rs`（`speak_local_now`/`speak_lines_queue`/`speak_local_with_origin`/`set_tts_rate`/`set_local_tts_voice_preference`/`set_tts_mode_preference`/`speak_english_opt_with_rate` 本地与冷却回退/`stop_all_audio`）、`state.rs`（`set_tts_engine`/`poll`/`SnapshotLoaded` 引擎参数块/`TtsAudioCached`/`TtsFallbackLocal` 及文件播放前 `stop_local_tts`）、`state_shadowing.rs`（4 处停止）与 `state_phonetics.rs`（音素与最小对立显式 `drill_rate` 快照投递）；更新 `growth_settings.rs` 缓存音色列表与「检测中」占位；同组内把 `v2_practice_modes.rs` 等依赖立即 `fake.spoken()` 的断言改为 `wait_until` 条件等待并新增 `crates/app/tests/local_tts_background.rs` 集成测试（UI 非阻塞入口验证、连点只播最后一句、停止后不开口、设置页初次渲染不误报无音色、音色与语速隔离、缓存命中/在线冷却回退兼容）。回滚方式：该阶段一次性切换本地 TTS 路径（无开关残留两套并行引擎），整体 revert 即可回到原同步 `HybridAudioPlayer`，不影响数据库/配置。

3. **阶段 3（平台行为验证、v5/v6 笔记同步与并行守卫衔接检查）**
   - 核查并衔接第二批 TTS 竞态守卫（若 main 已含 `tts_gen`/`LatestRequestGuard`，确认 `TtsAudioCached`/`TtsFallbackLocal` 的外层守卫与本提案本地 `seq` 水位兼容且无重复冷却清除回归）；在可行环境运行 Linux/Windows 特定条件编译测试或 `cargo check`（Linux 下实际 CI 直接跑全量测试，Windows SAPI 后端代码本提案无 cfg(windows) 特化代码，共享跨平台 `std::thread`+`mpsc` 逻辑自动适用两平台）。
   - 原地同步 v5 笔记（`2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md`）与 v6 语速笔记（`architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md`）中 `hybrid.tts_mut()` 直调与共享 `hybrid.audio` rate 的过时事实（保留原 Decision 理由，更新调用位置为 `LocalTtsClient` 快照命令与 `audio` 显式 rate），新建 `.agents/notes/implemented/architecture/2026-12-29-background-local-tts-queue.md` 记录线程模型、`Send` 核实依据、合并与二次检查算法、缓存 TTL 与退出策略，互链上述两笔记。回滚方式：代码 revert 同步笔记事实即可。

4. **阶段 4（全量门禁与规格验证）**
   - 运行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`；确认 `english-audio`/`english-app` 的 `#![forbid(unsafe_code)]` 未变、`Cargo.toml`/`Cargo.lock` 零改动、无新增 SQLite schema；跑三个 Agent Notes 校验脚本与 OpenSpec `validate --strict`。归档前按项目 `operations.archive.guidance` 把 `tts-and-hybrid-audio-engine` delta 的 4 条 ADDED Requirement 合并进 `openspec/specs/tts-and-hybrid-audio-engine/spec.md` 后再验证一次。

### 已拍板默认假设汇总（非开放问题）

- 负可用缓存 TTL = **30 秒**；可用性与音色目录正向缓存长期复用，显式刷新（`force = true`，由切到本地模式或公开 `refresh_local_tts_voices()` 触发）、`ReplaceEngine`、`SpeechUnavailable` 失败或 `VoicesChanged` 事件触发重探/刷新。
- 工作线程发声期间 `poll_boundary` 周期上限 = **30ms**，空闲 `recv_timeout` 周期 = **200ms**（不发事件、不占 UI）。
- 后台不新增设置页按钮（显式绕过走切到本地模式与公开 `AppState::refresh_local_tts_voices()` 方法），不改变任何现有 UI 组件 key。
- 正常 `Drop` 采用「置 `shutdown` 原子 flag + 发 `Shutdown` + detach `JoinHandle`（不阻塞 Drop 线程）」，引擎 `stop()` 与 `drop` 在 worker 线程尾声执行；测试用 `shutdown_and_wait_timeout` 有界等待做确定性清理断言。
