# Spec Delta

## Purpose

定义 `english-ai` 对外部 LLM 与 ASR 服务的调用契约，包括凭据读取隔离、默认 30 秒超时、结构化错误处理、严格 JSON 输出结构约束以及 Whisper API 与本地 `whisper.cpp` 转写支持。

## ADDED Requirements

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
`AiClient` SHALL 提供 `transcribe(audio_path)` 异步方法，返回转写后的纯文本。默认通过 Whisper 兼容 API 以 multipart 上传音频文件；当用户配置了本地 `whisper.cpp` 可执行文件路径时，系统 SHALL 通过本地子进程调用 `whisper.cpp` 并解析其纯文本输出。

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
