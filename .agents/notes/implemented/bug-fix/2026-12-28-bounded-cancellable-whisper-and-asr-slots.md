# Agent Note: 本地 whisper.cpp 有界可取消执行与多流程转写序号槽

Status: implemented

## Problem

本地 `whisper.cpp` 子进程原先在 `spawn_blocking` 中通过 `std::process::Command::output()` 同步等待退出：外层 `tokio::time::timeout` 即使加上也无法终止已阻塞的内核进程（丢弃 JoinHandle 后后台线程与子进程仍继续跑）。一旦模型路径不匹配、模型过大或程序挂起，调用会永久占住后台阻塞线程并让 UI 一直处于转写 Loading；HTTP 用的 `timeout_secs`（默认 30s）若直接套用到本地 CPU 推理又容易误杀慢机器上的正常长音频转写。

跟读转写失败时原代码发送 `AppEvent::Error { scope: ErrorScope::Speaking }`，既把无关的口语页 `speaking_status` 置为 `Error`，又让 `shadowing.asr_status` 永远停在 `Loading`（`ShadowingAsrStatus::Error` 变体从未被赋值）。此外 6 处转写并发或重试时缺少请求序号隔离，被取消或已被新请求取代的旧任务回包可能覆盖新请求的界面状态。

## Decision

1. **独立本地转写超时配置与结构化取消错误**：`AiConfig`（`crates/ai/src/config.rs`）新增 `whisper_timeout_secs: u64`（`DEFAULT_WHISPER_TIMEOUT_SECS = 180`，最小 `1` 秒），支持 `config.toml` `[ai].whisper_timeout_secs` 与环境变量 `ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS`；`save_to_file` 与设置页使用的 `save_ai_settings_to_file` 均写入该键并保留 `[audio]` 等无关节（统一经 `update_config_toml` 加锁原子更新，见 [配置原子并发更新笔记](2026-12-29-config-toml-atomic-update-and-credential-protection.md)），且 `ecdict_manager.rs` 保存 AI 设置时从 `settings_draft.whisper_timeout_secs_edit` 读取（输入无效时回退当前 `ai_config.whisper_timeout_secs`），设置页提供「本地转写超时秒数」输入框。`whisper_timeout_secs` 现在**同时**约束本地与远端转写：远端请求用 per-request `.timeout(remaining)` 占用同一 `deadline` 预算并在预算内对可重试错误自动重试（不再是对话的 30s 超时），详见 [HTTP 超时错配修正、统一自动重试、下载 Range 续传与启动陈旧临时文件清扫](2026-12-29-http-timeouts-retries-download-resume-and-stale-temp-cleanup.md)。`AiError` 新增 `Cancelled`，`is_retryable()` 恒为 `false`。
2. **`tokio::process` 托管子进程 + 并发管道排空 + 显式 kill 与收割**：`AiClient::transcribe_with_cancel(&self, audio_path: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<String>`（`transcribe(audio_path)` 委托传 `None`）在 `crates/ai/src/client.rs` 实现：
   - 入口先查取消标志，再校验音频文件存在（不存在仍返回 `Io` 错误）。
   - 本地分支设置 `.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true)`，把 `child.stdout`/`child.stderr` take 到两个 `tokio::spawn` 读取任务并发 `read_to_end`（避免 stderr 超管道容量写满阻塞子进程）。主循环 `tokio::select!` 监听 `child.wait()` 与 50ms ticker（检查 `AtomicBool` 取消与 `Instant` deadline）。
   - 命中超时或取消时：spawn 后记录的 `child_pid = child.id()` 交给内部 `terminate_whisper_child(&mut child, child_pid)`——**Windows 下先用 `tokio::process::Command` 调系统 `taskkill /PID <pid> /T /F` 杀整棵进程树**（三个标准流设 `Stdio::null()`、`kill_on_drop(true)`、外层 `tokio::time::timeout(3s)` 防 `taskkill` 自身卡死，忽略退出码），**然后**全平台执行 `child.kill().await` 与 `child.wait().await`（必须先发 `taskkill /T` 再杀父进程，否则父 `cmd.exe` 先退出后进程树关系断开导致孙进程漏杀）；再 `out_task.abort()` / `err_task.abort()` 并 await 两个读取任务退出。Windows 下杀死孙进程后管道写端关闭、阻塞读线程退出，测试二进制不再被孙进程拖尾约 30 秒。超时返回 `AiError::Timeout { timeout_secs: timeout.as_secs() }`，取消返回 `AiError::Cancelled`。正常退出再 await 两个读取结果，非 0 退出返回 `ProcessFailed`（含 stderr）。
   - 远端 Whisper 分支把 HTTP 上传与读取响应体包进 pinned future，用 `select!` 加 60ms 取消 ticker 监听取消标志；取消时 drop 请求 future 中止 HTTP 并返回 `Cancelled`。远端每次上传/读响应以 `whisper_timeout_secs` 为总 deadline、per-request `.timeout(remaining)`，429/5xx/网络/超时在剩余预算 > 退避+300ms 时自动重试，预算耗尽返回 `Timeout { timeout_secs: whisper_timeout_secs }`，详见 [HTTP 超时错配修正、统一自动重试、下载 Range 续传与启动陈旧临时文件清扫](2026-12-29-http-timeouts-retries-download-resume-and-stale-temp-cleanup.md)。
3. **App 层 `TranscribeSlot`（序号 + 取消标志）隔离各流程转写**：`AppState`（`crates/app/src/state.rs`）与对应领域子状态为各流程持独立 `TranscribeSlot { seq: u64, cancel: Arc<AtomicBool> }`（`asr_speaking`、`asr_guided`、`asr_shadowing`、角色扮演 `roleplay.asr_slot`，以及独立复习/引导热身各自的 `RecallSession.voice_slot`，详见 [统一回忆状态机 RecallSession、ReviewDomainState 与领域子状态](../architecture/2026-12-29-unified-recall-session-and-domain-state.md)）。`begin()` 先把旧 flag 置 `true` 取消在途任务，自增 `seq` 并生成新 `Arc<AtomicBool>` 返回 `(seq, flag)`；发起新转写前各任务把 `flag` 传进 `transcribe_with_cancel`。
   - 非跟读成功分支只有在 `Ok` 且 `!flag.load(SeqCst)` 时才发送原转写成功事件（避免已取消结果落地）；被取消或已置位的返回发送 `AppEvent::AsrCancelled { scope, seq }` → `apply_asr_cancelled` 仅在 `slot.is_current(seq)` 时把对应 Loading 的 `AsyncStatus` 复位为 `Idle`（不弹错误横幅），防止已被取代的旧任务的迟到回包把新任务的 Loading 提前清掉。`ErrorScope::Guided` 同时检查 `speaking_asr_status` 与 `warmup_voice_status`。
4. **跟读转写超时/取消静默回落离线自评，其余错误归入跟读卡自身**：
   - 跟读转写因 `Cancelled` 或超时结束（或成功回包时 flag 已置位）发送 `AppEvent::ShadowingAsrSoftFallback { attempt_id, seq, message }` → `apply_shadowing_asr_soft_fallback` 校验 `seq` 当前且 `active_attempt_id == Some(attempt_id)` 后把 `asr_status` 置为 `OfflineSelfCheck`（延续无错误横幅原则，超时附一条 `messages.info` 说明，`message = None` 时静默）。
   - 其他错误（如 `whisper.cpp` 非零退出、`ProcessFailed`）发送 `AppEvent::ShadowingAsrFailed { attempt_id, seq, message }` → `apply_shadowing_asr_failed` 在 `Loading` 状态下设置 `ShadowingAsrStatus::Error(message)`，由跟读面板自身的 Warning 卡片（`sh-asr-error`）展示，不再误改口语页 `speaking_status`。
   - 跟读 `Loading` 卡片提供「取消转写」按钮（`sh-asr-cancel-btn` → `cancel_shadowing_transcription()`：置位取消标志、立即切到 `OfflineSelfCheck` 并给 info 提示）；`AppState::navigate` 在跨路由切换时调用 `self.asr_shadowing.cancel()` 取消后台在途转写；切到无 ASR 路径或开始离线自评时同样 `cancel()` 旧槽位。

## 关键不变量与边界

- `english-ai` 维持 `#![forbid(unsafe_code)]`：子进程终止通过 `tokio::process::Child::kill()`（安全的 OS 子进程 kill+reap）、`kill_on_drop(true)` 以及 Windows 上安全 Rust 调外部命令 `taskkill /PID <pid> /T /F` 完成，不调用 Win32 Job Object/libc 私有 FFI。Unix 平台不引入 unsafe `setsid`/进程组杀树，仍由 `child.kill()` 杀直接子进程并 abort 管道读取 task（不 await 管道 EOF），非 `exec` 的 shell 孙进程可能自然存活至自身命令结束（测试 mock 已把 `sleep 30`/`ping -n 30` 缩短到 6 秒上限且大于内层 1s 超时预算）。
- 本地 `whisper_timeout_secs` 与 HTTP `timeout_secs` 相互独立，MUST NOT 用 `max(http_timeout)` 合并（否则配置 `whisper_timeout_secs = 1` 会被默认 30s HTTP 超时吞掉）。
- 取消标志为 `true` 的任务结果 MUST NOT 写入学习状态或转写文本；凡带 `seq` 的回落/取消事件 MUST 先过 `is_current(seq)` 守卫。跟读的取消/超时回落 MUST 遵循 [多源错题自动归因、跨天回炉与离线影子跟读](../../implemented/feature/2026-12-26-mistake-attribution-and-shadowing.md) 确立的「缺少 ASR 或 ASR 不可用时平静自评、不弹错误横幅」不变量。`config.toml` 保存 MUST 继续保留 `[audio].input_device_id`（延续 [桌面异步录音 Starting 状态误判修复与物理麦克风切换](../../implemented/bug-fix/2026-12-26-async-recorder-starting-state.md)）。

## Alternatives considered

- **保留 `spawn_blocking` + `std::process::Command::output()`，外层包 `tokio::time::timeout`** — 最强论据是改动只有几行且 std `output()` 内部已并发排空管道；但被 timeout 后丢弃的是 JoinHandle，阻塞线程与 OS 子进程照常运行，是“假超时、真孤儿”，实测 CPU 继续满转且用户重复点击会叠多个 whisper 进程。因此选 `tokio::process` + 显式 `kill().await`。
- **全程用一个全局 `Arc<AtomicBool>` 转写取消标志** — 最强论据是只需一个字段、一次置位全停；但用户在跟读页取消转写会顺带打断另一页刚发起的口语评测，且没有 `seq` 时无法区分“用户主动取消当前请求”与“旧请求被新请求取代”（旧任务的取消回包会把新任务的 Loading 误清为 Idle）。每流程独立 `TranscribeSlot` 成本仅 5 个小结构体。
- **直接用 `tokio::time::timeout(dur, child.wait_with_output())` 依赖 `kill_on_drop`** — 最强论据是无需手写管道读取任务，十几行搞定；但 `wait_with_output` 消费 `Child` 后外层 drop future 虽会触发 `kill_on_drop`，却无法在函数返回前确认子进程已被回收，测试紧接着断言 `/proc/<pid>` 不存在会出现时序抖动，且孙进程持有管道时读取阶段仍可能拖延。显式持有 `Child`、kill 后 await 并 abort 读取任务保证返回即已收割。

## Consequences

- **收益**：本地 `whisper.cpp` 挂起最多占用 `whisper_timeout_secs`（默认 180s）后必被强杀并收割，支持用户一键取消与跨路由自动取消；远端转写同样可取消；管道大输出不死锁；旧请求迟到回包不会覆盖新请求状态；跟读超时/取消不再弹错误框、不再污染口语页状态，且修好了跟读 ASR 失败永久转圈的问题；各流程取消互不串扰。
- **代价与已知上限**：每次转写多启动 2 个短生命周期的 `tokio` 管道读取任务（开销为微秒至毫秒级，可忽略）；Windows 超时/取消额外调一次系统自带 `taskkill.exe`（仅在超时/取消路径触发，正常转写零开销；若系统目录被裁剪无 `taskkill` 则静默回退 `child.kill()`），Unix 包装脚本下的非 `exec` 孙进程仍可能自然存活到自身命令结束（但因不 await 管道 EOF，函数返回不受其拖住）；`whisper_timeout_secs` 默认 180s 对超大模型（如 large-v3 纯 CPU）初次加载仍可能偏紧，需要用户按机器调大。**重访信号**：当 Unix 包装脚本孙进程残留引发资源问题时，评估安全的 `pkill -P` 进程树清理（保持 `#![forbid(unsafe_code)]`）或提供本地模型一键下载托管后去掉包装脚本层。

## Verification

- `cargo test -p english-ai`：`crates/ai/tests/ai_client_tests.rs` 中 `local_whisper_timeout_kills_child_despite_longer_http_timeout`（`timeout_secs = 30`、`whisper_timeout_secs = 1` 时约 1s 返回 `Timeout { timeout_secs: 1 }`；mock 睡眠为 `exec sleep 6` / Windows `ping -n 6`，外层 `timeout(5s)` 作为唯一硬截止，去掉重复的内层 `<4s` 墙钟断言）、`local_whisper_cancel_flag_kills_and_reaps_child_and_pre_cancel_short_circuits`（Linux 验证取消返回非可重试 `Cancelled` 且 `/proc/<pid>` 消失，证明已 kill 并 reap；pid 文件改为最长 10s 条件轮询且可解析 `u32` 即提前退出，外层 `timeout(5s)` 唯一硬截止；预置取消立即短路）、`local_whisper_large_stderr_does_not_deadlock_pipes`（>200 KB stderr 后正常返回 stdout；Windows 批处理夹具用 `cmd.exe` 内置 `for /l %%i in (1,1,2500) do echo <100 e> 1>&2` 产生约 255 KB stderr，**不得调用 `powershell.exe`**；外层安全超时为 `15s`，大于内层 `whisper_timeout_secs = 10` 预算，高负载下若真卡死由内部预算先报 `Timeout` 而非外层 `Elapsed(())`）、`remote_whisper_cancel_aborts_pending_http_request`（远端挂起响应下取消返回）全部通过；`ai_v2_tests` 验证 `whisper_timeout_secs` TOML 保存/读取及来源标记且 `[app]`/`[audio]` 等节保留；`download_tests` 取消下载测试同样只保留外层 `5s` 硬超时与 `Cancelled`/临时文件清理断言。
- `cargo test -p english-app`：`crates/app/tests/v6_tts_and_deletion.rs` 验证跟读转写超时/取消事件回落 `OfflineSelfCheck` 且无 error 横幅、非超时 ASR 错误落入 `ShadowingAsrStatus::Error` 而不污染 `speaking_status`、`TranscribeSlot` 序号守卫忽略旧 seq 回包、`navigate` 取消跟写在途转写。
