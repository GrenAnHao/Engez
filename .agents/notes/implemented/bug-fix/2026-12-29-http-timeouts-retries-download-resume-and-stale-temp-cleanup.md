# Agent Note: HTTP 超时错配修正、统一自动重试、下载 Range 续传与启动陈旧临时文件清扫

Status: implemented

## Problem

优化报告第三批 PERF-5 暴露的对外网络与本地残留问题：

1. **远程 Whisper 被 30s 对话超时误杀**：`AiClient` 的 `reqwest::Client` 只设了 `.timeout(timeout_secs)`（默认 30s 的对话超时），没有 `connect_timeout`/`read_timeout`；远端转写（`transcribe_remote_whisper`）直接用这个 client，`whisper_timeout_secs`（默认 180s）只在本地 `whisper.cpp` 分支生效。1–3 分钟录音的远端推理常超过 30s，默认配置下必被截断，用户调高 `whisper_timeout_secs` 对远端完全无效。
2. **零自动重试**：对话、TTS、远端转写都只 `.send()` 一次；`AiError::is_retryable()` 只决定 UI 是否显示手点「重试」，运营商 429/502/503 抖动、偶发截断/非标准 JSON、超时都要用户手动再点；TTS 失败一次直接进入 60 秒冷却并回退本地语音。
3. **大文件下载把整包总超时当截止线且失败即删档**：`download.rs` 用 reqwest `.timeout(timeout_secs)`（含建连到响应体收完的总时长），调用方传 900s/1800s（ECDICT 216.8MB、ASR 包/模型），全程平均速度必须 ≥ 240KB/s，慢网到 90% 被删档下次从 0 重来；同时无 `read_timeout`，连接挂死要等 15–30 分钟总超时才报错；任何 `Err` 都删除已下载部分，无自动重试或 `Range` 续传。
4. **临时文件异常残留无启动清扫**：下载/导入/导出/ASR 安装的 `.tmp` 与 `.asr-staging-*` 在进程崩溃、强杀或 future 被 drop 时清理分支不会执行，`ensure_dirs` 只建目录从不清理。
5. **TTS 冷却过宽**：`TtsFallbackLocal` 把 429/超时/一般错误都设 60 秒冷却，一次瞬时抖动就让用户接下来一分钟都只能听本地语音，即使重新点击完全可以成功。

## Decision

1. **HTTP 客户端超时分层（`crates/ai/src/client.rs`）**：
   - `AiClient::from_config` 构造两个 client：对话/TTS 用 `http`（`.connect_timeout(15s)` + `.timeout(timeout_secs)` 总预算，`timeout_secs` 既有语义不变）；远端转写用独立 `whisper_http`（仅 `.connect_timeout(15s)`，无总超时、无 `read_timeout`）。
   - **不在 AI client 上设 `read_timeout`**：核对 reqwest 0.12.28 源码并在 mock 服务端实测发现，`ClientBuilder::read_timeout` 的计时器不仅包响应体，也在 `PendingRequest::poll` 等待响应头阶段生效；共享 30s `read_timeout` 会在 30s 掐断服务端推理 >30s 的远端转写（per-request `.timeout` 无法解除），也会让用户配置的 `timeout_secs > 30` 失效。因此对话/TTS 只由 `timeout_secs` 总预算约束，远端转写只由 `whisper_timeout_secs` 预算约束；仅下载 client（无整包总超时）保留逐次重置的 `read_timeout` 做停滞检测。
   - 远端转写 dedicated 预算：`transcribe_remote_whisper` 以 `whisper_timeout_secs` 计算 `deadline`，每次请求用 `RequestBuilder::timeout(remaining)`（覆盖等待响应头与读取响应体全程）；超时映射为 `AiError::Timeout { timeout_secs: whisper_timeout_secs }`。本地 whisper 仍使用同一 `whisper_timeout_secs` 子进程预算，本地/远端语义对齐。
2. **统一自动重试（`with_retry` + `AttemptError`）**：
   - 常量：`MAX_TRANSPORT_RETRIES = 2`（共 3 次尝试）；首次退避 500ms、之后 1500ms，统一乘 80%–120% 时间抖动（`retry_delay`，基于 `SystemTime` 纳秒，无新增依赖）；`Retry-After` 响应头按整数秒解析并封顶 10s（`RETRY_AFTER_CAP_SECS`），HTTP-date 形式不解析、回退指数退避。重试判定直接复用 `AiError::is_retryable()`：429 / 5xx / `Timeout` / `Network` 重试，400/401/403/404/422/`InvalidInput`/`Cancelled`/`JsonParse` 不重试；`AttemptError` 携带 `retry_after` 且 `is_retryable()` 仍决定是否重试。
   - **覆盖范围**：`send_chat_with_retry`（对话/连接测试/查词/角色扮演/微课等所有 `chat_json` 调用，429/5xx 在读响应体后转为带截断脱敏 body 的 `HttpStatus` 并重试）、`synthesize_speech_openai`（TTS 429/5xx/超时/网络重试，401/403/404 不重试）、`transcribe_remote_whisper`（仅在剩余 whisper 预算大于「退避 + 300ms」时重试，绝不在预算耗尽后继续重试；退避睡眠可被取消标志打断）。
   - **`JsonParse` 一次额外重试**：`chat_json` 在 `chat_json_once` 返回 `JsonParse`（含截断/非标准 JSON、空 content、无 choices、`translation` 为空等）时等待一次退避后再整轮尝试一次，仍失败则原样返回不可重试的 `JsonParse`；每次尝试内部的 429/5xx/transport 重试仍生效。HTTP 400/422 的 `response_format` 兼容回退逻辑不变（先带 `json_object`，识别到不支持再去掉重试一次）。
   - 错误脱敏/截断路径不变：`truncate_body` 仍先脱敏再截断，`AiError::Network` 仍用 `without_url()` 去 query；`truncate_body` 改为 `pub(crate)` 供 `download.rs` 复用。
3. **TTS 冷却只针对不可恢复错误（`settings/mod.rs` + `settings/tts.rs`）**：
   - `friendly_tts_fallback_reason` 返回的冷却改为：404 / 401 / 403 → `10 * 60 * 1000` ms；429、超时、5xx、网络等瞬时失败 → `0`；原因文案与「不含原始 JSON `{`」保证不变。
   - `AppEvent::TtsFallbackLocal` 处理器：仅当 `reason` 含 `（404）` 或 `鉴权失败` 时设 `openai_tts_cooldown_until_ms = now + 10min`，其余（含 `缓存写入失败` 与所有瞬时原因）一律清为 `0`，下一次点击立即重新尝试在线 TTS。`AiConfigSaved` 清冷却逻辑保留。
4. **下载改「停滞超时 + Range 续传 + 自动重试」（`crates/ai/src/download.rs`）**：
   - `DownloadRequest` 用 `stall_timeout_secs: Option<u64>` 取代原 `timeout_secs`（`None` → 默认 30s）；不再有整包总超时。每次尝试的 client 为 `.connect_timeout(15s).read_timeout(stall_timeout)`，仅当连接停止供数时失败。调用方（ECDICT、ASR 二进制/模型）统一传 `stall_timeout_secs: None`。
   - 最多 3 次尝试（1 初始 + 2 重试），退避同客户端 500ms→1500ms（80%–120% 抖动），重试判定复用 `AiError::is_retryable()`；退避睡眠可被取消标志打断。
   - **续传协议**：尝试 0 总是先删除同路径旧文件并从 0 开始；重试时若已有部分文件（`attempt > 0` 且小于 `max_bytes`）发 `Range: bytes=<len>-`。响应处理：`206` 校验并解析 `Content-Range: bytes <start>-<end>/<total|*>`，`start` 必须等于本地已下载长度且 `total` 不得超 `max_bytes`，否则删除部分文件并按可重试网络错误处理（下一次尝试从 0 重来）；`416` 删除部分文件后可重试；服务器忽略 Range 返回 `200` 时直接截断本地文件从 0 重写完整响应。写回前对已有前缀文件重新流式 SHA-256（`hash_existing_prefix`），追加写入后最终 `sha256_hex` 覆盖整份文件；`bytes_written` 为最终总字节数。
   - `max_bytes` 在 `Content-Length`、`Content-Range total`、流式累计三处强制；`max_bytes` 超限、`InvalidInput`、最终失败或取消时删除目标临时文件；重试之间**保留**部分文件以便续传（非最终失败不删），成功则保持完整文件；进度回调使用绝对已写字节（续传时首包会先回调一次续传起点），每 ≥512 KiB 与结束时触发。
5. **启动后台清理陈旧临时文件（`crates/app/src/paths.rs` + `state.rs`）**：
   - 新增 `AppPaths::cleanup_stale_temp_files(max_age) -> StaleTempCleanupReport { files_removed, dirs_removed, bytes_reclaimed }` 与 `STALE_TEMP_MAX_AGE = 24h`；扫描 `user_dir`、`audio_dir`、`backup_dir`、`dict_dir`、`assets/asr`、`assets/asr/models`、`tts_cache_dir` 的顶层条目。
   - 文件匹配：点开头且以 `.tmp` 结尾或含 `.tmp-`（覆盖 `.pre-import-*.tmp`、`.import-*.tmp`、`.bin-download-*.tmp`、`.model-download-*.tmp`、`.model-*.tmp`、`.json-backup-*.tmp`、`.<name>.tmp-<uuid>`、TTS 临时文件），以及非点开头的 `ecdict-*.download.tmp`、`ecdict.candidate-*.sqlite.tmp`；**显式排除含 `.prev-` 的名称**（Windows 极端回滚失败留下的有效旧副本）。仅当条目 mtime 早于 `now - max_age` 才删。
   - 目录匹配：仅 `.asr-staging-*`，以其内部最新文件 mtime 判定（无文件时回退目录 mtime；Windows 无法用 std 回写目录 mtime，因此采用文件基准，跨平台一致），过期则 `remove_dir_all`。
   - 绝不触碰：`.prev-*` 旧副本、`*.pre-import.bak` 快照、用户录音、已安装词典/ASR 二进制、未过期临时文件。`AppState::on_setup` 末尾调 `cleanup_stale_temp_files_in_background()` 在 `runtime.spawn` + `spawn_blocking` 中运行，不阻塞 UI 线程；有删除时写一条日志。
   - 相关旧笔记已同步：下载层描述见 [ECDICT 下载分层归位、官方哈希钉死与候选预校验原子回滚安装](../feature/2026-12-28-ecdict-hash-pinned-atomic-install-and-download-layering.md)，远端 whisper 分支见 [本地 whisper.cpp 有界超时、进程树强杀与 ASR 取消槽位](2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)，TTS 冷却策略见 [在线 TTS 语速/声音隔离与 schema v5](../bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md)。

## Alternatives considered

- **保留下载整包总超时（900s/1800s）并只在失败后从头重试** — 最强理由：改动最小，能防连接无限挂起。**被否**：216.8MB 的 ECDICT 在 900s 内要求全程 ≥240KB/s，跨境/代理慢网下永远下不完；重试从头再来把已下载进度全部浪费。改为「15s 建连 + 30s 停滞超时（每次读到字节重置）+ 最多 3 次尝试 + `Range` 续传」，既抓挂死连接又允许慢速大文件完成。
- **保留共享 client 的 `.read_timeout(30s)`、仅靠 per-request `.timeout(remaining)` 覆盖远端转写** — 最强理由：既给对话/TTS 加停滞检测又少一个 client。**被否**：reqwest 0.12 的 `read_timeout` 计时器在等待响应头阶段就参与 `PendingRequest::poll`，per-request total timeout 不能解除 30s 上限；实测服务端 31s 后才返回响应头时远端转写仍在 30s 被掐断并重试 3 次，`timeout_secs > 30` 的配置同样失效。改为对话/TTS 仅靠总预算、远端转写用独立无 `read_timeout` 的 `whisper_http` + per-request 预算，并补 31s 响应头延迟回归测试。
- **远程 Whisper 用固定 3 次尝试、每次完整 `whisper_timeout_secs` 预算** — 最强理由：实现最统一，和对话/TTS 共用 `with_retry`。**被否**：默认 180s 预算下最坏要等 3×180s = 9 分钟，用户体感像卡死；改为单一 `deadline` 预算内重试，预算耗尽立即返回 `Timeout { timeout_secs: whisper_timeout_secs }`，总等待绝不超过用户设置。
- **TTS 瞬时失败继续保留 60 秒冷却** — 最强理由：避免对已故障端点连续发付费请求。**被否**：`AiClient` 已自动重试 3 次吸收瞬时抖动，仍失败后继续冷却 60 秒会让用户一次网络抖动后整整一分钟只能听本地语音；改为仅 404/401/403 这类不可恢复错误进 10 分钟长冷却，瞬时失败由用户下一次点击自然限流（每次点击仍最多 3 次尝试）。
- **把重试次数/退避放进 `AiConfig` 配置项或设置页** — 最强理由：用户可自行调低/调高。**被否**：增加配置键、TOML 迁移、设置页输入校验与备份字段，收益低；固定常量 + 单元/集成测试即可覆盖，重访信号是出现需要用户级重试策略的真实反馈。
- **在 `download_to_file_with_progress` 返回前用 Drop guard 清理（不保留部分文件）** — 最强理由：无残留。**被否**：Drop 在进程崩溃/强杀时不会执行，且在重试之间保留部分文件才能实现 Range 续传；正常失败与取消路径仍显式删除，异常残留由启动清扫兜底（24h 宽限避免误删正在进行的下载）。
- **启动清扫放在 `Storage` 或阻塞启动流程** — 最强理由：启动时同步完成更简单。**被否**：违反 UI 线程非阻塞约束（磁盘遍历/删除大 staging 目录），放 `on_setup` 的 `spawn_blocking` 后台任务；且清理仅需 `AppPaths`，不必耦合存储层。
- **清理所有点开头或所有 `.tmp` 文件、含 `.prev-` 旧副本** — 最强理由：规则更简单、回收更彻底。**被否**：会误删 Windows 回滚失败保留的有效旧备份、用户隐藏文件或正在写入的临时文件；按明确白名单前缀 + 24h mtime 宽限 + 显式排除 `.prev-` 降低误删风险。

## Consequences

- **收益**：远端转写不再被 30s 对话超时误杀，`whisper_timeout_secs` 对本地与远端统一生效；对话/TTS/远端转写在 429/5xx/超时/网络抖动下自动退避重试（429 尊重 `Retry-After`、JSON 截断给 1 次重试），用户无需频繁手点重试；大文件下载不再有整包总超时，慢速连接可完成、断线可从断点 `Range` 续传、挂死连接 30s 内被发现，最终失败/取消仍不留半截文件；崩溃/强杀残留的 `.tmp` 与 `.asr-staging-*` 超过 24h 在启动后台回收，且绝不误删回滚快照/旧副本/用户录音；TTS 瞬时失败不再让用户困在 60s 本地回退里。
- **代价与已知上限**：
  - 对话/TTS 没有独立于总预算的停滞读超时：连接建立后若服务端慢慢吐响应体，仍由 `timeout_secs` 总预算兜底（默认 30s，可由用户调高）；远端转写由 `whisper_timeout_secs` 预算兜底；只有下载（允许任意长总时长）保留 30s 停滞读超时。持续 5xx/超时的端点会让对话/TTS 单次操作等待约「3×单次超时 + 2s 退避」；重试耗尽后仍返回原来的结构化可重试错误，UI 的手动重试按钮与 `is_retryable()` 语义不变。测试中依赖单次请求的 mock 改为可重复应答，相关测试耗时增加约 2–7 秒（`english-ai` 全套仍 < 10 秒）。
  - 偶发 JSON 截断现在多等一次约 500ms 退避；确定性坏 JSON 会请求两次后返回 `JsonParse`（`is_retryable()` 仍为 `false`）。
  - `Retry-After` 只解析整数秒且封顶 10 秒；HTTP-date 或不合法值回退指数退避。若未来服务端返回分钟级限流，应评估展示等待提示或调高上限。
  - 下载续传要求服务端支持 `Range`；不支持时自动退回从头下载（多耗一次已传流量）。续传一致性依赖 `Content-Range` 的 `start`/`total` 校验，没有做 ETag/`If-Range` 校验——若文件在两次尝试间被服务器替换且总长度相同，可能拼出错误内容（概率低，SHA-256 校验在安装前仍会拦截不匹配）。重试间保留的部分文件在进程崩溃后会留到下次启动清扫（>24h）或下次同路径下载；调用方使用随机 UUID 临时名，因此不会误用旧部分文件。
  - 启动清扫仅覆盖白名单目录与命名模式、且只清 >24h 的条目；用户自选导出目录（如 Downloads）中的 `.<name>.tmp-*` 不在清扫范围（无法安全遍历用户任意目录）。`.prev-*` 旧副本永不自动清理，需要时人工处理。
  - TTS 瞬时失败无冷却意味着用户连续点击会对故障端点每次发最多 3 个请求；若未来出现成本敏感场景再评估短冷却（如 5 秒）或把冷却时长随事件携带。
- **重访信号**：若服务端限流普遍返回 `Retry-After` > 10s 或需要全局冷却，调整 `RETRY_AFTER_CAP_SECS` 并在 UI 展示等待；若发现 Range 拼接口径问题，补 `ETag`/`If-Range` 与整包校验；若启动清扫需要覆盖更多临时模式/目录，扩展白名单并补对应自测；若重试导致可感知卡顿，改为可配置重试策略。

## Verification

- `cargo test -p english-ai --locked --no-fail-fast` 全绿：
  - 新增 `crates/ai/tests/http_resilience_tests.rs`（11 个测试）：429+503 后成功共 3 次请求、`Retry-After: 1` 实际延迟 ≥ 0.85s、500 重试耗尽后 3 次请求返回可重试 `HttpStatus 500`、JSON 截断重试一次成功 / 两次失败返回不可重试 `JsonParse` 且恰好 2 次请求、TTS 503 重试成功、TTS 401 不重试、远端转写用 `whisper_timeout_secs`（对话超时 1s 下 1.6s 延迟仍成功）、远端转写 503 在预算内重试成功、远端转写预算 1s 耗尽时 1 次请求后返回 `Timeout{timeout_secs:1}` 且不重试、**响应头延迟 31s（> 旧 30s `read_timeout` 上限）在 35s whisper 预算且 `timeout_secs=1` 下首次尝试即成功**（约 31s 的真实回归测试，证明 reqwest `read_timeout` 不会再掐断等待响应头）。
  - 新增 `crates/ai/tests/download_resume_tests.rs`（5 个测试）：断线后 `Range: bytes=100K-` + `206 Content-Range` 续传且整包 SHA-256 正确、服务器忽略 Range（200）时从 0 重下且哈希正确、503 重试成功、读停滞 1s 触发超时后从已落盘 16K 续传成功、重试耗尽返回 503 且删除部分文件。
  - 既有 `ai_client_tests`/`ai_v2_tests`/`url_and_error_redaction_tests`/`download_tests` 在 mock 改为可重复应答后全部通过（含 429/5xx/超时/JSON 错误/脱敏路径）；`client.rs` 内联单测覆盖退避范围、`Retry-After` 解析与上限、可重试状态码集合。
- 新增 `crates/app/tests/v23_stale_temp_cleanup_and_tts_cooldown.rs`：10 类陈旧临时文件 + 1 个陈旧 `.asr-staging-*` 被清理且计数/回收字节正确；新鲜临时文件、新鲜 staging、`.prev-` 旧副本、`.pre-import.bak`、用户录音、ECDICT/ASR 安装产物全部保留；二次清理幂等；TTS 404/401/403 冷却 10 分钟、429/超时/5xx/网络冷却 0，`TtsFallbackLocal` 瞬时失败不置冷却、404/鉴权失败置长冷却。
- 全工作区收尾检查通过：`cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py`、`cargo clippy --workspace --all-targets --locked -- -D warnings`（0 警告）、`cargo test --workspace --locked --no-fail-fast`（**71 个测试套件、346 passed / 0 failed / 1 ignored**）、Agent Notes 三线门禁（28 篇）；Windows 端到端由 `base: main` CI 验证（含读停滞/续传真实 socket 测试与字符/超时路径）。
- 未在真实公网慢速/跨境网络实测下载续传与 429 `Retry-After`，均由本地 mock TCP 服务精确复现；真实镜像源下载行为由既有 `v2_settings_and_export`/ASR 安装 mock 测试与后续真实验证覆盖。
