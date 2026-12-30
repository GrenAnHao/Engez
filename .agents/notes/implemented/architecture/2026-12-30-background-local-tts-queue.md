# Agent Note: 本地系统 TTS 独占后台线程队列与异步音色缓存

Status: implemented

## Problem

在将本地系统语音合成（`TtsEngine`）放在 `HybridAudioPlayer` 内、经 `Arc<Mutex<HybridAudioPlayer>>` 由 UI 线程直接调用的旧架构下，存在四类阻塞与竞态问题：

1. **UI 渲染与交互回调同步阻塞**：`rune-speech` 的 `Speech::is_available()`、`voices()`、`speak()`、`enqueue()` 均在调用线程同步执行后端操作。Linux `speech-dispatcher` 后端在服务未就绪时会同步等待最高 `2s` 连接超时 + `500ms` 拉起预算 + `2.1s` 握手回复，且失败无负缓存；`TtsEngine::build_options` 单次发声最多同步触发 1 次 `is_available()` 与 2 次 `voices()`；设置页 `views/growth_settings.rs` 在每次渲染时同步持锁调用 `h.tts().english_voices()`。任何一次探测超时都会在 `Mutex<HybridAudioPlayer>` 内卡死 UI 渲染、`audio.tick()` 与录音控制。
2. **连续点击排队堆积与停止后迟到发声**：用户快速连点多句朗读或点击停止时，尚在阻塞探测中的旧朗读返回后仍可能继续发声或回写旧行高亮。
3. **跨场景语速污染**：音素练习 `set_phonetics_rate` 与 `play_phoneme_only` 曾直接修改共享 `HybridAudioPlayer` 速率，导致音素练习语速泄漏到文件播放器或后续普通 TTS。
4. **不可用环境重复拉起守护进程**：无系统语音服务时每次点击朗读与渲染都会重新发起超时连接或拉起 `speech-dispatcher`。

## Decision

1. **所有权拆分：`TtsEngine` 迁入专属后台线程，`HybridAudioPlayer` 留在 UI 线程**：
   - 经逐字段核实，`TtsEngine`（`crates/audio/src/tts.rs`）全部字段（`rune::Speech` 内部为 `Arc<Owner>` / `Arc<SpeechEngine>` / `AtomicU64` / `Mutex<MachineState>` / `OnceLock<Arc<dyn SpeechBackend + Send + Sync>>`，加上 `Option<String>`、`f64`、`HashMap<UtteranceId, usize>`、`Option<usize>`、`Option<Range<usize>>`）天然满足 `Send`，在保持 `#![forbid(unsafe_code)]` 下无需任何 `unsafe` 即可由后台工作线程独占持有。
   - `AudioController` 含非 `Send` 回调（`Box<dyn Fn() + 'static>`）与桌面音频句柄，`HybridAudioPlayer` 继续留在 UI 线程，彻底移除其内置 `TtsEngine` 字段及 `tts()`/`tts_mut()` 直调访问器，仅负责文件播放、录音、缓存 MP3 行高亮（`play_cached_file_with_line`、`cached_active_line_idx`）、音素音频文件播放（`play_phoneme_clip_file`）以及供本地 TTS 互斥调用的 `pause_for_tts()`。
   - `LocalTtsService`（`crates/audio/src/tts_queue.rs`）启动命名线程 `english-local-tts`，在线程内部通过工厂闭包原地构造 `TtsEngine` 并独占消费 `mpsc::Receiver<TtsEnvelope>`，退出时在工作线程内部执行 `engine.stop()` 并释放 `engine`，确保 Windows SAPI/WinRT 与 Linux SSIP 资源都在同一持有线程生命周期内回收。

2. **单调序号、替换式合并、发声前二次检查与快照隔离**：
   - `LocalTtsClient`（`Clone + Send + Sync`）为每条命令分配单调递增 `seq: u64`（`AtomicU64`），携带 `SpeakOrigin`（`Single`、`Lines`、`Drill`、`OnlineFallback { online_reason }`、`BadCacheFallback { base_notice }`）以及该次请求独立的 `(rate, voice)` 快照。
   - 后台循环采用 `recv_timeout` + `try_recv` 抽干合并：丢弃 `seq <= last_consumed_seq` 的过期包；同一批次的 `Speak`/`EnqueueLines`/`Stop` 仅保留 `seq` 最大的胜出动作（`Stop` 最新则只停不播；`Stop` 后再点新句则只播新句；所有空文本/空队列/负缓存冷却/准备失败分支均先执行 `engine.stop()` 并同步发出 `PlaybackState { is_active: false }`，防止被合并的 `Stop` 或在播旧句残留在引擎中）。
   - `TtsEngine` 拆出 `prepare_speech_options`、`speak_prepared`、`enqueue_lines_prepared`（保留原有 `speak_with_line`/`enqueue_lines` 签名不变）。后台在阻塞准备完成后、真正发声前再次非阻塞抽干检查 `cmd_rx` 与 `shutdown` 标志（测试可配 `probe_delay_before_dispatch` 确定性覆盖窗口），若已被 `Shutdown`、更高 `seq` 的 `Stop`/`Speak`/`EnqueueLines`/`ReplaceEngine` 取代则直接放弃旧发声。
   - UI 侧在 `AppState.settings`（`SettingsDomainState`，见 `crates/app/src/settings/{mod,tts}.rs` 及 [统一回忆状态机与领域子状态拆分](2026-12-29-unified-recall-session-and-domain-state.md)）内维护 `local_tts`、`local_tts_intent_seq`、`local_tts_last_applied_seq` 与独立的 `local_tts_notice_watermark_seq` 水位线：`speak_local_with_origin`/`speak_lines_with_origin` 派发时乐观置 `local_tts_is_active = true` 并清旧词/句高亮（确保跟读 A/B 对比与 `AfterRef` 状态机不会在工作线程回包前误判朗读结束）；`stop_local_tts()` 推进 `local_tts_intent_seq` 并立即清 `local_tts_is_active` 与行/词/句高亮；`SettingsEvent::AiConfigSaved`（含旧 `AppEvent::AiConfigSaved` 兼容转发）清空横幅提示时仅推进 `local_tts_notice_watermark_seq`，既阻止配置保存前的旧失败提示迟到覆写，又不阻断仍在播报的本地语音正常收到结束 `PlaybackState { is_active: false }`；`apply_local_tts_worker_event` 丢弃 `seq < local_tts_intent_seq` 的陈旧事件，并与既有的在线 TTS 守卫（`settings.tts_play_guard`、`settings.tts_fallback_allowed`）分层衔接。文件/缓存 MP3/录音/音素音频启动前先发非阻塞 `stop_local_tts()`，本地发声前先锁 `hybrid_audio` 执行 `pause_for_tts()` 并立即放锁再投递命令，保证绝不叠播且绝不跨锁等待。

3. **异步音色目录缓存、30 秒负向可用性冷却与非阻塞退出**：
   - `AppState` 构造时即在后台触发一次非阻塞 `refresh_voices(false)` 预热；`AppState.settings.tts_state`（`TtsRuntimeState`）缓存 `local_tts_is_active`、`local_tts_available`、`local_tts_voices`、`local_tts_voices_ready`。`CatalogUpdated` 绝不主动写入 `settings.tts_state.notice`，避免无语音包环境启动即弹常驻黄横幅。
   - 探测到语音服务不可用时默认进入 `30s` 负缓存冷却（`LocalTtsServiceConfig::unavailable_cache_ttl`）：冷却内的隐式 `Speak`/`EnqueueLines`/`RefreshVoices { force: false }` 直接依据缓存返回 `LocalTtsFailure::SpeechUnavailable` 而不重复连接或拉起守护进程；主动切换至 `TtsMode::Local` 或显式调用 `refresh_local_tts_voices()` 发 `RefreshVoices { force: true }` 绕过冷却重探。活跃播放时后台以 `30ms` 轮询词/句边界，空闲时以 `200ms` 轮询并监听 `SpeechEvent::VoicesChanged` 自动刷新目录。
   - 设置页 `views/growth_settings.rs` 渲染时只读内存缓存：`!local_tts_voices_ready` 显示纯文本占位「正在检测系统英文音色...」（不误报缺少语音包）；就绪后按列表是否为空渲染既有 Warning `Alert` 或音色 `Select`（key `set-local-tts-voice`）。
   - `Drop for LocalTtsService` 仅原子置位 `shutdown = true` 并发送 `TtsCommand::Shutdown` 后立即返回（detach，不阻塞 UI 退出）；测试通过 `shutdown_and_wait_timeout(timeout)` 有界等待工作线程收尾。
   - 在线回退与语速隔离事实已原地同步至 [在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移](../bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md) 与 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)。

## Alternatives considered

- **使用 `tokio::task::spawn_blocking` 每次借用 `Arc<Mutex<TtsEngine>>` 执行发声** — 最强理由是无需自建工作线程与命令协议，直接复用 `AppState.runtime`；但一旦某次 `is_available()`/`voices()` 阻塞数秒，锁被占用导致 `stop()`、`set_rate()` 与后续点击全部排队堆积，且在不同线程池工作线程间迁移 SAPI/WinRT 句柄破坏单线程亲和性。专属单所有者线程彻底消除锁竞争与跨线程亲和风险。
- **保留 `HybridAudioPlayer` 内的同步 `TtsEngine`，只把设置页音色查询挪到后台** — 最强理由是改动面小、既有调用方基本不动；但点击朗读、音素跟读、回退本地 TTS 与 `poll` 仍会在 UI 线程同步阻塞在 `build_options` 和 `Mutex<HybridAudioPlayer>` 上，且双引擎实例会造成叠播。移除同步直调并统一走 `LocalTtsService` 才能从根本满足非阻塞与互斥契约。
- **在 `Drop for LocalTtsService` 里同步 `join()` 等待工作线程结束** — 最强理由是保证析构返回时线程百分百退出；但如果此时底层 OS 语音后端正卡在秒级探测超时，会直接拖死窗口关闭与 UI 退出。非阻塞置位 `shutdown` + detach（配合发声前二次检查确保永不迟到发声）兼顾退出响应与无僵尸播放，测试场景再用 `shutdown_and_wait_timeout` 确定性同步等待。

## Consequences

- **收益**：UI 渲染、音色下拉、语速滑块与朗读/停止/录音控制完全脱离本地语音阻塞链路；连续快速点击只播最新一句，停止后绝不复活旧高亮或旧朗读；音素 `drill_rate`、画像 `tts_rate` 与听力 `listening_material_rate` 彻底隔离；不可用环境下 30 秒负缓存杜绝重复拉起 `speech-dispatcher` 风暴；零新增 crate 依赖、零 `unsafe`、零 SQLite schema 变更。
- **代价与已知上限**：本地发声状态、失败提示与词/句高亮从同步返回变为异步事件回传，依赖 `FakeSpeech` 立即断言的测试必须改用条件轮询等待（`wait_until`）；`Drop` 采用非阻塞 detach，若退出瞬间后端恰好卡在 `2s` 系统调用内，后台线程最多存活至该系统调用返回后立刻停止并退出（且不会再开口）；若用户通过 `set_tts_engine` 替换测试引擎，目录状态会短暂重置为未就绪直至后台发出新 `CatalogUpdated`。**重访信号**：若未来引入支持真正可取消探测的底层 speech 后端或需要多路并发本地朗读混音时，再评估是否把单命令队列升级为可取消异步句柄或独立通道。

## Verification

- `cargo test -p english-audio --locked`：`crates/audio/tests/tts_queue_tests.rs` 9 项测试（快速连点合并、停止优先与发声前二次检查拦截、空文本/空队列/失败路径停播与状态一致性、30 秒负缓存防风暴与 `force=true` 绕过、高亮事件转发、`Speak`/`EnqueueLines` 快照隔离、`Shutdown` 与非阻塞 `Drop` 无迟到发声、`ReplaceEngine` 线程内热切换）与 `tts_hybrid_tests.rs` 全绿。
- `cargo test -p english-app --locked`：`crates/app/tests/local_tts_background.rs` 7 项端到端测试（后台朗读与词边界高亮、连点与 `stop_all_audio` 序号水位线防覆写、设置页加载占位与缓存音色渲染、音素 `drill_rate` 与 `tts_rate` 隔离、在线回退本地不可用异步合并提示、跟读 A/B 与 `AfterRef` 跨 `poll()` 等待本地 TTS 播完、`AiConfigSaved` 抑制旧提示且不阻断在播收尾）、`settings::tts::local_tts_unit_tests` 以及既有 `v2_practice_modes`、`v6_tts_and_deletion`、`v8_rate_and_day_preferences`、`v14_ui_polish_and_example_lookup`、`v21_async_race_guards`、`v23_stale_temp_cleanup_and_tts_cooldown` 全绿。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`python3 scripts/verify-workspace-boundaries.py` 与 Agent Notes 三线门禁脚本全部通过。
