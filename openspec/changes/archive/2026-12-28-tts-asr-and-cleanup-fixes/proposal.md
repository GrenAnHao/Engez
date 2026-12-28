# Proposal

## Why

审查发现第一批影响日常使用与稳定性的一组确定性缺陷与缺口：在线 OpenAI 神经语音把 `rate` 同时用于服务端合成 `speed` 与本地播放器倍速，导致实际语速变成 `rate²`；本地系统音色 ID 与在线 `voice` 共用 `profile.tts_voice` 字段，本地选过音色后切到 OpenAI 会每次因非法 voice 失败并静默回退；从未实现的 `TtsMode::Edge` 仍残留在枚举、存储分支与状态迁移中；本地 `whisper.cpp` 子进程没有超时和取消机制，卡死会永久占用后台线程；TTS 缓存清理在 UI 线程同步删除文件；用户在界面里无法删除误导入的材料、词句卡片与跟读记录。

## What Changes

- 修复 OpenAI 神经语音语速叠加：在线合成统一使用中性语速 `speed = 1.0`，缓存文件与语速解耦（同一 `(voice, text)` 只缓存一份），播放缓存时仅在本地播放器上应用一次当前语速；跟读台复用在线缓存参考音时使用一致的缓存键。
- 拆分音色与模型配置：`LearnerProfile` 使用独立的 `local_tts_voice`（本地系统音色）、`openai_tts_voice`（默认 `alloy`）与 `openai_tts_model`（默认 `tts-1`）；设置页按当前引擎展示对应音色选择器与模型输入框，OpenAI 模式提供常用 `tts-1`/`tts-1-hd`/`gpt-4o-mini-tts` 预设与常用 voice 列表。
- **BREAKING** 移除未实现的 `TtsMode::Edge` 变体、`english-ai` 的 `edge-tts` Cargo feature、`synthesize_speech_edge` 与 `synthesize_edge_placeholder`；`FromStr` 与 serde 反序列化对历史 `"edge"` 字符串归一为 `TtsMode::Local`，SQLite v5 迁移同步把存量 `tts_mode = 'edge'` 行更新为 `'local'`。
- SQLite 升级至 v5（表数量保持 20 张不变）：幂等新增 `learner_profile.openai_tts_voice` 与 `openai_tts_model` 列，升级前自动生成 `.v4.bak` 检查点备份；JSON 备份兼容旧版 `tts_voice` 字段（映射为本地音色）并支持 `schema_version = 5` 往返。
- 本地 `whisper.cpp` 改用 `tokio::process::Command` + `kill_on_drop(true)` 执行，使用独立的本地转写超时（`[ai].whisper_timeout_secs`，默认 180 秒，最低不小于 `timeout_secs`），支持调用方取消（`AtomicBool` 标志轮询，命中即杀子进程），超时/取消均返回结构化 `AiError`（取消为不可重试）；远端 Whisper HTTP 转写同样响应取消标志；跟读流程遇转写超时或取消时回落到平静的离线自评状态而非错误弹窗。
- `clear_tts_cache` 改为 `spawn_blocking` 后台执行并通过 `AppEvent` 回传清理结果，清理期间按钮显示加载态防重复点击，不再阻塞 UI 线程。
- 补齐材料、词句条目/单张卡片、跟读记录的删除入口与存储接口：删除前需用户显式确认，后台 `spawn_blocking` 落库，联动删除关联记录，并且**仅当文件位于当前 `user_dir/audio` 目录内且不再被任何数据库记录或卡片引用时**才删除对应的个人录音/已复制音频文件（绝不删除外部原始音频、参考音频或 TTS 缓存文件）。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `tts-and-hybrid-audio-engine`: 在线 TTS 仅保留 OpenAI 兼容接口、中性语速合成与本地单次变速、缓存目录与键规则修正、本地与在线音色隔离，以及非阻塞 TTS 缓存清理。
- `learner-profile-and-placement`: 学习画像按引擎分别持久化本地音色、在线音色与在线模型，并向后兼容旧字段。
- `ai-and-asr-client`: 本地 `whisper.cpp` 子进程受独立超时约束且可取消，超时/取消/丢弃 Future 均终止子进程；转写取消语义结构化。
- `sqlite-v4-migration-and-storage`: 新增 v5 无损增量迁移（v4→v5 生成 `.v4.bak`、增加 OpenAI 音色/模型列、归一化历史 `edge` 模式，保持 20 张表）与 v5 JSON 往返。
- `desktop-ui-workflows`: 提供材料、词句/卡片、跟读记录的非阻塞确认删除及安全的个人音频文件回收规则。

## Impact

- `crates/core`：`TtsMode` 移除 `Edge`（自定义容错反序列化/FromStr 归一）；`LearnerProfile` 字段调整（`tts_voice` → `local_tts_voice`，新增 `openai_tts_voice`、`openai_tts_model`）。
- `crates/storage`：`SCHEMA_VERSION = 5`、`.v4.bak` 迁移备份、三处 `learner_profile` 查询/写入语句同步新列、新增 `delete_card` 与音频路径引用计数/安全删除辅助接口。
- `crates/ai`：`AiConfig` 新增 `whisper_timeout_secs`（含 `save_to_file` 保留与序列化），`AiError` 新增 `Cancelled`，`transcribe_with_cancel` 支持本地子进程超时/取消/强杀与远端取消；删除 `edge-tts` 模块与 Cargo feature。
- `crates/app`：TTS 播放/设置 UI/跟读缓存查找改用新音色字段与中性缓存键；设置页新增在线音色/模型控件；转写调用方支持取消（跟读页展示「取消转写」按钮）；TTS 缓存清理异步化；材料库/我的素材、词句库、跟读历史 UI 增加删除入口与状态事件。
- 文档与规格：更新 README 相关说明、`openspec/specs/` 主规格同步与本变更归档、同步/新增 Agent Notes。
