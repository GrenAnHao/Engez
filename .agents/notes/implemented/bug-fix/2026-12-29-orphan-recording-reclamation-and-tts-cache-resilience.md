# Agent Note: 个人录音防孤儿回收、后台延迟清扫与 TTS 缓存原子写/去重/自愈

Status: implemented

## Problem

1. **个人录音 WAV 孤儿持续泄漏**：每次录音在 `<user_dir>/audio/` 生成新 `<uuid>.wav`，但复习语音（`review_recall.voice_audio_path`、`review_last_recording_path`）、引导热身语音（`warmup_voice_audio_path`）、引导口语（`speaking_last_audio_path`）、角色扮演录音（`roleplay.last_audio_path`）、口语练习未落库（纯离线无 ASR 或 ASR/AI 报错）的录音仅保存在内存指针中，重录/切卡/换题/退出时直接被覆写或置 `None`；跟读分析或写库失败、麦克风中断（非跟读场景）与自动停录的未归属分支同样遗留未引用 WAV；且应用没有任何后台孤儿录音清扫机制。
2. **TTS 缓存在线并发重复合成、非原子直写、坏缓存永久静音与清理遇锁中断**：
   - `speak_english_opt_with_rate` 仅检查 `cache_path.is_file()`，未命中时无 in-flight 去重，连点同一句会并发发出多次计费在线合成请求；
   - 回写缓存直接 `tokio::fs::write(&cache_path, &bytes)` 落最终 `.mp3`，中途中断或并发写会留下截断/0 字节文件；
   - `AudioController::load_audio` 只检查文件存在便创建异步 `Player`，解码失败后 `PlayerState::Failed` 在 `poll()` 中从未被消费——坏缓存永远命中 `is_file()` 分支导致该句永久静音；
   - `clear_tts_cache` 清理前未释放正在播放缓存的 `Player` 句柄（Windows 易触发文件占用错误），且 `AppPaths::clear_tts_cache` 循环遇单个 `remove_file` 失败即 `?` 中止整个清理；`cache/tts/` 也缺乏总容量软上限。

## Decision

1. **播放器显式卸载句柄与异步失败消费（`crates/audio/src/{lib.rs,hybrid.rs}`）**：
   - `AudioController` 新增 `unload_audio()`（暂停并 `drop` 底层 `Player` 立即释放 OS 文件句柄）、`unload_if_matches(target)`、`unload_if_under(dir)` 与 `take_player_failure() -> Option<(PathBuf, String)>`（检测 `PlayerState::Failed(msg)` 时立即卸载并返回失败路径与原因）。
   - `HybridAudioPlayer` 新增 `stop_and_unload_all()` 与 `take_audio_player_failure()`。材料与跟读删除入口（`state_deletion.rs`）同步升级为 `stop_and_unload_all()`。
2. **个人录音源头堵漏与启动延迟后台孤儿清扫（`crates/app/src/{state_deletion.rs,state.rs,review/standalone.rs,curriculum/guided.rs,roleplay/mod.rs,practice/{speaking,shadowing}.rs}`）**：
   - 拆分两类排除语义：`collect_active_ui_slot_audio_paths` 仅收集业务 UI 槽位（不含播放器黏性 `current_path()`），供 `AppState::reclaim_unreferenced_owned_recordings` 过滤，确认不在业务槽位后先 `unload_if_matches` 卸载已回放录音句柄，再在 `spawn_blocking` 中经 `reclaimable_owned_audio_path` 严格白名单 + 短锁 `Storage::filter_unreferenced_audio_paths` 批量核验后才于锁外 `remove_file`；`collect_active_in_memory_audio_paths` 在此基础上额外排除 `hybrid.audio().current_path()`，供 24h 后台清扫使用。另提供 `detach_and_reclaim_abandoned_recording` 先清空匹配的 UI 槽位再回收，用于麦克风中断、中止热身/复习录音及无归属自动停录分支。
   - 全量覆盖 7 条录音流并严守在途异步取消顺序：独立口语（重录/换题/`SpeakingTargetReady`；`run_speaking_pipeline` 在 LLM 前后及持有 `storage.lock()` 写库前均校验 `asr_flag`，彻底消除与回收并发写库产生的悬空 `SpeakingSession`）、复习语音与复习口语（重录/换卡/重试/评分推进/重开队列前均先 `asr_review.cancel()`，`ReviewVoiceTranscribed` 携带 `asr_seq` 由 `TranscribeSlot::is_active` 校验）、引导热身与引导口语（重录/切卡/换题/重启或退出引导课前均先 `asr_guided.cancel()`，`WarmupVoiceTranscribed`/`GuidedSpeakingTranscribed` 携带 `asr_seq` 校验）、角色扮演（重录/换场景）、跟读（分析或插库失败经 `AppEvent::ShadowingRecordingCleanup` 取消 ASR 并回收）、麦克风非跟读中断与无归属自动停录。
   - 新增可测后台清扫函数 `sweep_orphan_personal_recordings(storage, audio_dir, min_age, exclude_paths) -> OrphanAudioSweepReport` 与 `ORPHAN_RECORDING_GRACE_PERIOD = 24h`、`ORPHAN_SWEEP_STARTUP_DELAY = 15s`：锁外遍历 `audio_dir` 筛选满足 `reclaimable_owned_audio_path`、不在内存活跃集合且 `mtime >= 24h` 的候选，仅当存在候选时短锁批量调用 `Storage::filter_unreferenced_audio_paths` 并于锁外删除。`AppState::on_setup` 启动延迟 15 秒后在后台低频执行，避免与启动热路径争锁。
3. **TTS 缓存原子写、并发去重、坏缓存自愈、容错清理与软预算淘汰（`crates/app/src/{paths.rs,settings/{mod,tts}.rs,state.rs,ecdict_manager.rs,events.rs}`）**：
   - **原子写**：`paths::write_tts_cache_atomic(cache_path, bytes)` 拒绝 0 字节响应，写入同目录唯一 `.tts-<uuid>.tmp` 并 `sync_all()` 后直接 `rename` 原子覆盖目标路径（Unix `rename` 与 Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` 均原子替换，确保坏缓存与 0 字节截断文件能被新合成字节可靠覆写；失败则清理临时文件并返回错误，崩溃遗留的 `.tts-*.tmp` 由既有启动 24 小时临时文件清理兜底）。
   - **并发去重**：`AppState` 维护统一 `tts_inflight: Arc<Mutex<HashMap<PathBuf, (Option<usize>, u64)>>>`。同一未缓存句子在途期间再次点击只更新最新 `(line_idx, play_gen)` 不重复发网络请求；异步任务用 RAII `TtsInflightGuard::take()` 在成功（`TtsAudioCached`）与失败（`TtsFallbackLocal`）两条路径均原子取出最新 `(line_idx, play_gen)` 并移除表项（`Drop` 兜底异常退出），杜绝失败分支表项泄漏或高亮错行。
   - **坏缓存自愈与无删写竞态**：0 字节缓存命中且不在冷却期时直接落入在线合成，由 `write_tts_cache_atomic` 原地 `rename` 替换而不派发并发 `remove_file`（仅冷却期回退本地时才后台校验仍为 0 字节后删除）；`AppState::poll` 每帧消费 `take_audio_player_failure()`，经 `AppState::handle_audio_player_failure` 检查失败路径是否为 `cache/tts/` 下**真实存在**的非符号链接普通文件（`is_owned_tts_cache_file` 对 `ENOENT` 返回 `false` 避免误报）：是且无在途合成时加入 `tts_bad_cache_pending_delete` 并异步 `remove_file`（待删期间重击直接回退本地语音，直到 `TtsBadCacheCleaned` 清除占位后再重新合成，彻底消除滞后删除误删新缓存的竞态），同时保留本地语音不可用原因提示；目录外用户音频绝不删除。
   - **容错清理与软上限**：`AppState::clear_tts_cache` 在派发后台任务前先 `unload_if_under(&tts_cache_dir)` 释放句柄；`AppPaths::clear_tts_cache_tolerant() -> io::Result<TtsCacheClearReport>` 遇单文件占用/删除失败累加 `skipped_files` 继续清理其余文件，`on_tts_cache_cleared` 如实汇报已清理与跳过数量（保留 `clear_tts_cache() -> io::Result<(usize, u64)>` 兼容包装）。新增 `TTS_CACHE_MAX_BYTES = 300 MiB` 与 `AppPaths::prune_tts_cache_to_budget`，在启动后台清理任务中按最旧 `mtime` 惰性淘汰超预算缓存。

## Alternatives considered

- **在口语练习 ASR/AI 失败或纯离线录完后立刻删除刚录的 WAV** — 最强论据是零延迟清理、不会等下一次重录或换题；但口语练习页提供「回放录音」与失败「重试」按钮，立即删除会导致用户刚录完就无法回放或重试。保留当前槽位供本轮回放/重试，在重录、换题时即时回收，加上 24 小时宽限后台清扫兜底，兼顾体验与零长期泄漏。
- **在 `handle_audio_player_failure` 中直接同步 `std::fs::remove_file` 删坏缓存** — 最强论据是少一个 `tts_bad_cache_pending_delete` 集合和 `TtsBadCacheCleaned` 事件；但违反 AGENTS.md 的 UI 线程禁止磁盘 IO 约束。采用内存待删标记 + `spawn_blocking` 删除既保证 UI 零阻塞又杜绝下一帧重击命中同一坏文件。
- **每次写入 TTS 缓存后同步扫目录做 LRU 淘汰** — 最强论据是实时严守容量上限；但每次朗读都在热路径 `read_dir` + `metadata` 遍历数百上千缓存文件得不偿失。改为启动后台清理任务惰性执行 300 MiB 软上限裁剪，热路径零额外系统调用。

## Consequences

- **收益**：纯离线录音、切换/重录/失败/中断产生的无引用 WAV 不再永久堆积；启动后延迟后台清扫自动回收超过 24 小时的历史遗留孤儿 UUID 录音而不触碰任何 DB 引用、近期录音或非 UUID 用户文件；连点同一未缓存句子只发 1 次在线 TTS 请求；TTS 缓存无半写文件且坏缓存自动清理回退不再永久静音；清理 TTS 缓存先释句柄且单文件占用不中断其余清理；缓存目录受 300 MiB 软预算约束。
- **代价与已知上限**：后台孤儿清扫采用 24 小时宽限期（未到 24 小时且因强杀脱离内存槽位的孤儿会在次日启动清扫时回收）；`sweep_orphan_personal_recordings` 与 `reclaim_unreferenced_owned_recordings` 均复用 `Storage::filter_unreferenced_audio_paths` 单次批量查询校验引用（仅当存在符合白名单且满 24h 的候选时才短暂持锁）；300 MiB 为启动时软上限，单次会话内极端大量朗读可短暂超过直到下次启动裁剪。**重访信号**：当用户需要界面内的「立即扫描并清理孤儿录音」手动按钮或可配置缓存容量上限时，直接复用 `sweep_orphan_personal_recordings` 与 `prune_tts_cache_to_budget` 暴露设置项即可。

## Verification

- `crates/app/tests/v23_stale_temp_cleanup_and_tts_cooldown.rs` 新增 4 组端到端测试：
  - `orphan_recording_sweep_respects_grace_period_db_refs_whitelist_and_exclusions`：验证 24h 宽限期、DB 引用保留、UUID 白名单保护（非 UUID 文件与子目录不删）及内存活跃排除集合。
  - `superseded_memory_only_recordings_are_reclaimed_while_persisted_stay`：验证复习换卡、口语换题时未入库录音被后台回收，而已写入 `speaking_sessions` 的录音保持完好。
  - `tts_cache_atomic_write_inflight_dedup_bad_cache_self_heal_and_budget_prune`：验证原子写拒绝空字节/覆写坏文件/零 `.tmp` 残留、本地 mock HTTP 验证连点 3 次仅发 1 次在线 TTS 请求、0 字节缓存无删写竞态原地原子替换、待删坏缓存期间回退本地且清理后恢复合成、`ENOENT` 不误报坏缓存、`handle_audio_player_failure` 仅清理 `cache/tts` 绝不删 `user/audio`，以及 `prune_tts_cache_to_budget` 按最旧 `mtime` 优先淘汰。
  - `recording_reclaim_unloads_replayed_audio_detaches_aborts_and_guards_asr_and_llm_races`：验证已回放录音在换题时显式卸载句柄并回收、中止进行中复习/热身录音先清槽位再回收、同卡旧 `asr_seq` 过期 `ReviewVoiceTranscribed`/`WarmupVoiceTranscribed` 不覆写或误删新录音、`run_speaking_pipeline` 在 LLM 期间被取消时不向 SQLite 写入悬空 `SpeakingSession`，以及 `SpeakingTargetReady` 同步回收旧录音。
- 全工作区 `cargo fmt --all -- --check`、`scripts/verify-workspace-boundaries.py`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked --no-fail-fast` 与 Agent Notes 三线门禁全部通过。

## Related notes

- 与 [用户记录删除闭环与严格白名单个人音频回收](../feature/2026-12-28-user-record-deletion-and-audio-reclamation.md) 部分重叠（复用 `reclaimable_owned_audio_path` 与 `is_audio_path_referenced` 扩展到源头覆盖回收与启动延迟 24 小时后台孤儿清扫，并在删除材料/跟读时先 `stop_and_unload_all()` 释放句柄）。
- 与 [在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移](2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md) 部分重叠（升级其在线 TTS 缓存写盘为原子替换、新增并发去重、坏缓存自愈、句柄释放+容错清理与 300 MiB 启动软上限）。
- 与 [HTTP 超时重试、断点续传下载、24h 陈旧临时文件清理与 TTS 分级冷却](2026-12-29-http-timeouts-retries-download-resume-and-stale-temp-cleanup.md) 部分重叠（在其启动后台清理任务中集成 TTS 缓存软上限裁剪，并复用 `.tts-*.tmp` 命名规则兜底崩溃残留）。
