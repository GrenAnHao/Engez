# local-diagnostics-and-log-retention Specification

## Purpose

定义 `english-studio` 本地滚动诊断日志的文件位置、大小与滚动备份数量上限、API Key/Bearer 令牌脱敏、重复日志限频与写入失败静默降级行为，以及二进制启动安装的非破坏性 panic 崩溃日志钩子契约。

## Requirements

### Requirement: Bounded rolling local diagnostic log with secret redaction
系统 SHALL 在 `<data_dir>/logs/english-studio.log` 写入 UTF-8 单行诊断日志（格式为带毫秒时间戳与级别的 `[ISO-8601 UTC] [LEVEL] message`），默认单文件大小上限 `5 MiB`、最多保留 3 个滚动备份文件（`.1` 至 `.3`，`.1` 最新，总占用不超过 4 个文件）。写入前 MUST 对内容中的 API Key（如 `sk-...` 令牌）与 `Bearer <token>` 凭据做脱敏替换；对相同内容的连续日志在 `2` 秒内去重防止刷屏。创建目录、打开文件或写入日志失败 MUST 静默降级为空操作（不 panic、不阻塞 UI、不影响主功能）。

#### Scenario: Log rotation keeps total files and disk usage bounded
- **WHEN** 持续向日志器写入超过 `4 × max_file_bytes` 字节的日志（测试使用较小 `max_file_bytes` 验证）
- **THEN** `<logs_dir>/english-studio.log` 大小始终不超过 `max_file_bytes`（加上当次单行），且不存在 `english-studio.log.4` 或更高序号的历史日志文件（最多 `english-studio.log` + `.1` + `.2` + `.3` 共 4 个文件，文件名形如 `english-studio.log.1`）

#### Scenario: API keys and bearer tokens are redacted and repeats deduplicated
- **WHEN** 两条相同内容错误日志在 100 毫秒内连续写入，且消息文本包含 `"sk-abcdefghijklmnopqrstuv"` 与 `"Bearer secret-token-12345"`
- **THEN** 日志文件中相同消息在 2 秒窗口内只落盘一次，且不包含明文 `sk-abcdefghijklmn` 或 `secret-token-12345` 片段，而包含脱敏占位标记

#### Scenario: Unwritable log directory degrades to no-op without crashing app
- **WHEN** 指定的日志目录路径不可创建（例如路径指向一个已存在的普通文件）时初始化并使用 `AppLogger`
- **THEN** `AppLogger` 构造成功为降级模式，后续 `info`/`warn`/`error` 调用不返回错误或 panic，应用其余功能正常初始化与运行

### Requirement: Binary startup installs non-destructive panic file logger
二进制入口 `main` SHALL 在启动时安装 panic hook：发生 panic 时向 `<data_dir>/logs/panic-<时间戳>-<纳秒>.log` 写入带 panic 消息与源码位置的诊断文件（目录不存在则尽力创建），随后调用原默认 panic hook 保留标准 stderr 输出；写崩溃文件失败不影响原默认 panic hook 执行。

#### Scenario: Panic hook writes file and preserves default hook behavior
- **WHEN** 调用 panic 钩子共用的诊断写入函数（对应 `handle_panic_event` 行为）传入 panic 消息与位置信息
- **THEN** 对应 `<data_dir>/logs/` 下生成新的 `panic-*.log` 文件且内容包含 panic 负载文本，默认 panic 输出链路未被丢弃
