# ai-and-asr-client Specification

## Purpose
定义 `english-ai` 对外部 LLM 与 ASR 服务的调用契约，包括凭据读取隔离、默认 30 秒超时、结构化错误处理、严格 JSON 输出结构约束以及 Whisper API 与本地 `whisper.cpp` 转写支持。

## Requirements

### Requirement: Externalized configuration, 30s timeout, and structured errors
`AiClient` SHALL 仅从环境变量或本地配置文件读取 `base_url`、`api_key`、`model` 与可选的本地 `whisper.cpp` 路径/模型路径，MUST NOT 将任何 API key 写入 SQLite 数据库。所有外部 HTTP 请求 MUST 设置超时（默认 30 秒）。网络超时、非 2xx 状态码、配置缺失或 JSON 解析失败 MUST 返回结构化错误，供 UI 展示可重试提示，MUST NOT 静默降级为空数据。

#### Scenario: Missing API key returns configuration error without panicking
- **WHEN** 环境变量与本地配置文件均未提供有效 `api_key` 并调用远程 AI 接口
- **THEN** 返回结构化的配置缺失错误
- **AND** 数据库中不包含任何凭据字段或密钥记录

#### Scenario: Slow upstream triggers timeout error
- **WHEN** 远程 HTTP 端点超过配置的超时时间（默认 30s）仍未响应
- **THEN** 请求被取消并返回可重试的超时错误

#### Scenario: Invalid HTTP status or malformed JSON surfaces structured error
- **WHEN** 上游返回 HTTP 500 或非法的非 JSON 文本
- **THEN** 方法返回结构化的 HTTP/解析错误（携带可重试标志与摘要信息），而非返回空字符串或空列表

### Requirement: Strict JSON structured outputs for word, sentence, and speaking helpers
`AiClient` SHALL 提供 `explain_word(word, context)`、`split_sentence(sentence)`、`correct_speaking(target, transcript)` 与 `translate_segment(text)` 四个异步方法。所有 prompt MUST 要求严格 JSON 输出并校验反序列化；`explain_word` MUST 传入原文语境句子；`correct_speaking` MUST 仅纠正表达与语法，不做音素级发音评分。

#### Scenario: Word explanation requires sentence context and deserializes strictly
- **WHEN** 调用 `explain_word("bank", "We sat on the grassy bank of the river.")` 且上游返回合法 JSON
- **THEN** 实际发出的请求体包含目标词与原文语境句子 `context`
- **AND** 返回的 `WordExplanation` 包含完整的 `word`、`phonetic`、`meanings`、`examples`、`collocations`

#### Scenario: Word explanation rejects empty context
- **WHEN** 调用 `explain_word("bank", "   ")`
- **THEN** 返回结构化参数错误，避免发出脱离语境的请求

#### Scenario: Speaking correction forbids phoneme scoring and caps presentation fields
- **WHEN** 调用 `correct_speaking(target, transcript)`
- **THEN** 请求提示词明确约束仅评估表达与语法、不返回音素评分字段
- **AND** 成功反序列化出 `SpeakingFeedback`（`transcript`、`issues`、`overall_comment`），每条 `SpeakingIssue` 含 `original`、`corrected`、`error_type`、`explanation`

#### Scenario: Sentence splitting and segment translation return typed results
- **WHEN** 调用 `split_sentence` 与 `translate_segment` 且上游返回合规 JSON
- **THEN** 分别返回完整 `SentenceAnalysis`（`original`、`clauses`、`key_vocab`、`translation`）与非空译文字符串

### Requirement: Audio transcription via Whisper API or local whisper.cpp
`AiClient` SHALL 提供 `transcribe(audio_path)` 与可取消的 `transcribe_with_cancel(audio_path, cancel)` 异步方法，返回转写后的纯文本。默认通过 Whisper 兼容 API 以 multipart 上传音频文件；当用户配置了本地 `whisper.cpp` 可执行文件路径时，系统 SHALL 通过本地子进程调用 `whisper.cpp` 并解析其纯文本输出，且本地子进程执行 MUST 具有独立且有下限保护的超时时间（`[ai].whisper_timeout_secs`，默认 180 秒，可配置下限为 1 秒）以及主动取消能力；超时、取消或调用 Future 被丢弃时 MUST 终止并收割子进程，不得遗留孤儿 `whisper-cli` 进程。并发读取子进程 stdout/stderr 以避免管道缓冲区写满造成死锁。取消 MUST 返回专门的结构化取消错误（不可标记为可重试）。

#### Scenario: Remote Whisper API uploads audio via multipart form
- **WHEN** 未配置本地 `whisper.cpp` 且调用 `transcribe(audio_path)`
- **THEN** 客户端向转写端点发起带认证头和音频文件multipart 字段的 POST 请求并返回解析后的纯文本

#### Scenario: Local whisper.cpp path overrides remote API
- **WHEN** 配置了有效的本地 `whisper.cpp` 可执行文件路径（及可选模型路径）并调用 `transcribe(audio_path)`
- **THEN** 系统通过子进程调用该本地程序而不发起远程 HTTP 上传
- **AND** 进程退出码为 0 时返回去除空白后的纯文本；非 0 退出码时返回结构化错误（含 stderr 摘要）

#### Scenario: Missing audio file fails before calling upstream
- **WHEN** 传入的 `audio_path` 不存在或无法读取
- **THEN** 返回结构化 IO 错误而不发起无效网络请求或子进程调用

### Requirement: Bounded and cancellable transcription subprocess lifecycle
本地 `whisper.cpp` 子进程 MUST 在超时到达或取消标志置位时被显式终止并等待退出，同时不得把长耗时 CPU 推理误判为短 HTTP 超时。远端转写与本地转写在取消标志置位后 MUST 尽快以不可重试的取消错误返回。跟读页在转写进行中 SHALL 提供「取消转写」操作；跟读转写因超时或取消结束时应回落到离线自评状态而不弹出错误横幅。

#### Scenario: Hanging local whisper process is killed at timeout
- **WHEN** 配置了一个永不自行退出的模拟 `whisper.cpp` 脚本（如 `sleep 60`），并把 `whisper_timeout_secs` 设为较小值（测试下限可注入缩短超时）
- **THEN** 调用在超时预算附近返回 `Timeout` 结构化错误，子进程已被杀死且不再运行，调用线程及时返回不泄漏

#### Scenario: Cancelling transcription terminates child immediately
- **WHEN** 本地模拟 `whisper.cpp` 正在运行（如 `sleep 60`）时调用方把取消标志置为 `true`
- **THEN** 转写在约 1 秒内返回 `Cancelled` 错误（`is_retryable() == false`），子进程被终止且退出被回收

#### Scenario: Verbose stderr output does not deadlock local whisper
- **WHEN** 模拟 `whisper.cpp` 向 stderr 写入超过管道容量（>64 KiB）的诊断文本后向 stdout 输出正常转写文本并以 0 退出
- **THEN** 调用正常完成并返回正确 stdout 文本，不因 stderr 管道缓冲区填满而超时

#### Scenario: Cancelling remote transcription aborts HTTP wait
- **WHEN** 未配置本地 `whisper.cpp` 且远端模拟服务挂起响应，调用方在请求期间置位取消标志
- **THEN** 调用在约 1 秒内返回 `Cancelled` 错误而不必等满 HTTP 超时

#### Scenario: Shadowing cancels or times out ASR calmly into self-check
- **WHEN** 跟读台配置了 ASR 且一次转写被用户取消或因超时失败
- **THEN** 界面回到可再次录音/播放的平静状态并进入离线自评提示，不弹出错误告警框，后续仍可正常发起新转写
