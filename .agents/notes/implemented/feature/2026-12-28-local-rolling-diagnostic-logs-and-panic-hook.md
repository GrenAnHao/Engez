# Agent Note: 本地有界滚动诊断日志、密钥脱敏与崩溃钩子协议

Status: implemented

## Problem

这是一个纯本地桌面应用，没有远端日志收集：线上/用户机器出现 TTS 回退、ECDICT 下载或校验失败、备份导入导出失败、删除记录失败或进程 panic 时，用户重启应用后所有上下文丢失（`AppEvent::Error` 只在内存里保留一条 `last_error` 并弹一次 toast，历史记录与崩溃栈原因无处可查）。同时若随便引入日志 crate 或随意打日志，又可能把 `config.toml` 里的 API Key 明文写进日志文件、逐帧或高频重试刷屏撑爆磁盘，或在日志目录不可写时导致应用启动失败/在 UI 线程卡顿。

## Decision

1. **零新增 crate 依赖的自包含滚动日志器 `crates/app/src/logging.rs`（`pub mod logging`）**：
   - `AppLogger`（内部 `Arc<Mutex<LoggerInner>>`，实现 `Clone` 与自定义 `Debug`）管理 `<data_dir>/logs/english-studio.log`。`AppLoggerOptions` 默认 `max_file_bytes = 5 MiB`、`max_rotated_files = 3`、`dedup_window_ms = 2_000`（测试可注入小阈值与 `dedup_window_ms = 0`）。
   - 写入格式为单行 UTF-8：`[YYYY-MM-DDTHH:MM:SS.mmmZ] [LEVEL] <消息>`。消息在写入前先把换行/回车/制表符压成空格并截断至最多 `1_500` 个字符，保证单行日志不会被伪造换行注入多行假条目。
   - 文件句柄在构造时打开并保持 `OpenOptions::create(true).append(true)` 的 `std::fs::File`，写日志直接用无缓冲 `File::write_all`（只进 OS 页缓存，**不做 `sync_all`/`fsync`** 磁盘刷盘等待），写完立即对其他读取者可见（测试无需 flush 即可读取）。`LoggerInner` 跟踪 `current_bytes`：当文件非空且加上新行会超过 `max_file_bytes` 时先 `rotate_locked`：丢弃当前句柄、删除最旧的 `english-studio.log.<N>`（默认 `.3`）、把 `.(N-1)→.N` 逆序改名直到 `.1→.2`、再把 active `rename` 为 `.1`、重新 `create/append` 打开新 active 文件。`max_rotated_files = 0` 时直接截断 active 文件。任一时刻日志文件最多 `max_rotated_files + 1` 个（默认 4 个），总磁盘占用上限约为 `max_file_bytes × (max_rotated_files + 1)` 加一行长度（默认约 20 MiB）。
2. **密钥脱敏与短时间重复去重（写入前必经两道纯函数/检查）**：
   - `pub fn redact_secrets(input: &str) -> String` 以 Unicode `char` 向量做**两遍**纯函数扫描（`redact_standalone_tokens` 后接 `redact_param_values`，中文上下文与 ASCII token 混合安全，零正则/零新增依赖）：
     - 第一遍独立令牌：在 token 起始边界（前一字符不是 `is_token_char`（ASCII 字母数字或 `-`/`_`）或位于串首）遇到 `sk-` 后紧跟 ≥8 个 token 字符替换为 `sk-***REDACTED***`；大小写不敏感 `Bearer ` 后非空非空白令牌替换为 `Bearer ***REDACTED***`（吞到下一个空白字符，原行为保留）；精确大小写 `AIza` 后紧跟 ≥35 个 token 字符替换为 `AIza***REDACTED***`（吞整段连续 token 字符）。
     - 第二遍参数值：参数名大小写不敏感匹配完整集合 `{access_token, api-key, api_key, apikey, token, key}`（串首或前一字符不是 ASCII 字母数字/`_`/`-`，故 `task-key=`、`monkey=` 不误伤），支持无引号 `name = value`（`=` 两侧允许空白）与带配对引号 JSON 键 `"name": "value"`（额外允许 `:`），值长度 **≥8 个字符**才替换为 `***REDACTED***` 并保留参数名、`=`/`:`、空白与引号（`key=a` 或 `task-list key=value` 等短值不遮）。值分隔符含空白及 `& " ' ; ) } ] , * # < > \``：`key=sk-abcdef123456` 经第一遍已变 `key=sk-***REDACTED***`，第二遍在 `*` 处停止只看到 3 字符 `sk-`，不会二次吞掉 `sk-***REDACTED***` 原有格式（既兼容既有测试断言又完整遮密）。`task-list`、`desk-lamp` 等普通词不受影响，中文周围文本原样保留。
     - 同一套脱敏规则在 `crates/ai/src/client.rs` 内聚实现为 `redact_sensitive_text` 供网络错误与 HTTP 响应体使用（受 crate 边界约束 `english-ai` 不能依赖 `english-app`，详见 [AI URL 拼接与错误/响应脱敏笔记](../../implemented/bug-fix/2026-12-29-ai-url-query-preservation-and-secret-redaction.md)）。
   - 去重键为 `[LEVEL] <脱敏后消息>`：若与上一条成功记录的消息相同且 `now_ms - last_logged_ms` 落在 `dedup_window_ms`（≥0 且 < 窗口）内则直接跳过（典型用于离线无音色时每点一次朗读重复触发的 TTS fallback warning）；超过窗口或内容不同则正常写入并更新时间。
3. **失败静默降级与锁中毒容错（绝不因日志影响主功能）**：创建目录、打开文件或 `rename`/`write_all` 失败时把 `file` 置为 `None`（或保持原状并忽略单步 `rename` 错误继续尝试打开），后续日志写入成为静默空操作，不返回 `Err`、不 `unwrap()`、不 panic；锁获取用 `let Ok(mut g) = self.inner.lock() else { return; };` 处理中毒（即使别的线程在持有日志锁时 panic 也不会连锁 panic）。`AppLogger::path()` 与 `AppLogger::log_dir()` 供设置页展示实际日志位置。日志只记录低频离散事件（不做逐帧埋点、不在每帧轮询写盘）。
4. **App 接线范围与 panic 崩溃文件**：
   - `AppState` 新增 `pub logger: crate::logging::AppLogger` 字段，在 `AppState::build` 中以 `paths.data_dir.join("logs")` 初始化并写入首行 `"English Studio starting (version ..., schema v...)"`。在 `apply_event` 中以下离散事件落盘（均发生在后台任务已完成回传 `AppEvent` 后的轻量单行字符串格式化，不做重 IO）：`AppEvent::Error`（ERROR 级，含 `ErrorScope` 与 `retryable`）、`EcdictStatusChanged`（含“失败”字样用 WARN，其余 INFO）、`TtsFallbackLocal`（WARN）、`DataExported` / `BackupImported` / `ZipBackupExported` / `ZipBackupImported`（INFO 含摘要与音频计数）、`UserRecordDeleteFailed`（WARN）。设置页「本地数据分离与备份恢复」卡片的 `path_rows` 增加本地滚动诊断日志目录路径展示与容量/脱敏说明。日志只记录错误原因文本，从不主动读取或写入 `AiConfig.api_key`（即使有错误文本夹带密钥也会被 `redact_secrets` 兜底脱敏）。
   - 二进制 `crates/app/src/main.rs` 在解析完 `--data-dir` / `--user-dir` 参数之后（确保 `--data-dir` 覆盖已生效，与主程序使用同一 `data_dir`）、启动 GUI 之前调用 `english_app::logging::install_panic_hook(AppPaths::default_app_dirs().data_dir.join("logs"))`：
     - `install_panic_hook` 保存 `std::panic::take_hook()` 的原 hook，在新 hook 中提取字符串 panic 负载（`&str` 或 `String`，其他类型记 `"non-string panic payload"`）、`info.location()`（`file:line:col`）与当前线程名，调用 `handle_panic_event` 后**最后调用原默认 panic hook**（完整保留标准 stderr panic 输出与测试框架默认行为）。
     - `handle_panic_event` → `write_panic_log_to` 用 `OpenOptions::create_new(true)` 写 `panic-<YYYYMMDDTHHMMSS>-<纳秒>-<尝试序号>.log`（同毫微秒冲突最多重试 100 次，**绝不覆盖已有崩溃文件**；崩溃日志写自己独立文件而不抢运行中 `AppLogger` 的锁，降低在已死锁进程里二次死锁的风险），内容包含版本号、线程、位置、panic 文本并经过同一 `redact_secrets` 脱敏；写文件任何失败返回/忽略为 `None` 后继续调用默认 hook。

## Alternatives considered

- **引入 `tracing` + `tracing-subscriber` rolling file appender 或 `env_logger`/`log` 全局 logger** — 最强论据是生态成熟、支持宏调用与级别过滤、内置 rolling appender；但全局 `log`/`tracing` subscriber 每个进程只能 `set_global_default` 一次，与测试进程内创建多个独立 `AppState`（各用临时目录）直接冲突（测试日志全写进第一个测试目录）；同时引入多层依赖且仍需自定义 panic hook 写独立文件与密钥脱敏 filter。自包含 `AppLogger` 随实例绑定 `log_dir`，每个测试的临时目录日志互不串扰，零新增依赖。
- **写日志时异步 `spawn_blocking` 或专用 channel 后台线程写文件** — 最强论据是连 OS 页缓存 `write` 系统调用也完全不占 UI 线程；但日志点只有启动与低频错误/备份事件（非每帧、非每次播放进度 tick），单行 <2 KB 的页缓存 append `write_all` 微秒级完成，引入额外任务队列反而使测试必须等待异步刷盘才能断言日志文件内容，并增加 panic 时队列中未写日志丢失的概率。采用直接无缓冲 `write_all` + 严格限制打点频率与单行长度。
- **panic 崩溃信息追加到同一个 `english-studio.log`（复用 `AppLogger` 句柄）** — 最强论据是用户只需看一个日志文件；但 panic 发生时线程可能已经持有 `AppLogger` 内部 `Mutex`（例如在写一条错误日志时 panic），在 panic hook 里再次获取同一个非可重入锁会**直接死锁导致进程挂起且默认 hook 无法执行**。写独立 `panic-*.log` 用 `create_new` 无锁创建文件可完全规避该死锁风险，代价是严重崩溃会多一个小文本文件。
- **把滚动日志大小/保留份数做成设置页可调项** — 最强论据是用户能按自己磁盘偏好调大保留窗口；但普通学习者对日志配置没有诉求，增加设置项反而扩大 schema/设置面与测试矩阵。用常量默认值（5 MiB×4 文件 ≈ 20 MiB 上限）并在 `AppLoggerOptions` 代码层可注入供测试与将来扩展，当前已在设置页展示实际目录供手动清理。

## Consequences

- **收益**：用户遇到 TTS 回退、词库下载校验失败、导入导出失败或应用闪退后，重启仍有本地持久证据可查（`<data_dir>/logs/english-studio.log` 与 `panic-*.log`），大幅缩短排障时间；日志总量硬封顶（默认 ≤20 MiB 量级滚动文件 + 用户手动删旧的 `panic-*.log`）；密钥泄漏有双重防线（调用点不记录密钥 + 统一脱敏器）；任何日志 IO 异常均不影响启动、播放、学习或崩溃默认输出。
- **代价与已知上限**：日志时间戳统一使用 UTC（避免跨时区或夏令时排序混乱，与国内本地 UTC+8 相差 8 小时阅读时需自行换算或看文件名纳秒序号，已在格式 `Z` 后缀明示）；`panic-*.log` 文件本身不设自动数量滚动上限（只有 app 正常 panic 退出才产生，正常进程崩溃次数远低于 MB 级日志；文件都很小通常几 KB），若用户机器存在外部看门狗反复拉起进程崩溃循环则可能积累较多小文件；日志无法捕获被外部 `kill -9` / Windows 任务管理器强制结束或断电导致的瞬时终止（OS 页缓存内已写入数据在进程正常退出后保留，强杀内核页缓存一般仍在，但断电未落盘部分可能丢最后几行）。**重访信号**：当用户反馈 panic 文件积累过多或需要跨重启长历史保留时给 `logs/` 目录增加启动时清理超过 30 天旧 `panic-*.log` 的维护任务；当多语言用户反馈 UTC 时间戳阅读不便时在设置页提供本地时间显示开关（存储格式仍保持 UTC ISO-8601）；当未来接入远程崩溃上报时必须先复用/扩展 `redact_secrets` 白名单审查且默认关闭远程上传（本应用保持本地优先）。

## Verification

- `cargo test -p english-app --lib`：`logging.rs` 内 7 个纯单元测试（不依赖窗口；原 4 个保留，另新增 3 个覆盖 `AIza...` 密钥、URL query 中的 `api-key`/`token`/`key` 参数与 JSON 引号键脱敏、短值与普通词不误伤，以及 `sk-` 占位串不被第二遍二次吞掉）：`rotation_keeps_bounded_file_count_and_sizes`（写 120 条不同消息验证 active + `.1`–`.3` 共 ≤4 个文件、无 `.4`、单文件大小受控）、`redaction_masks_api_keys_and_bearer_tokens_and_dedupes_within_window`（含中文上下文脱敏、普通 `task-list`/`desk-lamp` 不误伤、100ms 内同消息去重、2.5s 后再次记录）、`unwritable_log_directory_degrades_to_noop`（日志路径被普通文件挡住时 `info/warn/error` 全部安全空操作）、`panic_event_writes_unique_files_with_payload_and_redacts_secrets`（`handle_panic_event` 两次生成不同 `panic-*.log`、含位置与 panic 文本且密钥脱敏）。`redaction` 中的断言覆盖 `panic_hook` 委托给 `handle_panic_event` 的纯逻辑，`install_panic_hook` 本身保持薄包装（`take_hook` → 调用 `handle_panic_event` → `default_hook(info)`）。
- `cargo test -p english-app --test v9_diagnostics_logging`：`app_startup_and_async_errors_write_redacted_rolling_log_file` 端到端验证 `AppState` 启动创建 `<root>/logs/english-studio.log` 并写启动行、真实后台失败 ZIP 导入事件触发 `[ERROR]` 行落盘、通过公开 `state.event_tx` 发送携带 `sk-zzzz9999iiii8888` 的真实 `AppEvent::Error` 经 `drain_events` 处理后文件中出现 `sk-***REDACTED***` 且不含原始密钥，并验证设置页 `build_shell` 正常渲染日志目录行。
