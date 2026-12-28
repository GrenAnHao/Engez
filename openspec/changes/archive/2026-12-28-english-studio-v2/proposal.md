# Proposal

## Why

`english-studio` v1.0 虽然跑通了 7 表 SQLite、FSRS v6 与 `antd-rune` 原生桌面壳，但产品架构站在了“给懂行学习者用的空白资料管理后台”而非“打开即可跟着学的全阶段英语软件”的立场上，导致真实使用中存在 5 个核心痛点：

1. **冷启动为空壳**：首次打开材料、听力、词库、卡片全部为 0，需要用户自行搜文章、找 MP3+SRT、手工摘词制卡。
2. **缺乏水平分级与自适应**：零基础（A1）与四六级/雅思/职场（B2–C1）面对完全相同的盲听写和空白跟读界面，新手易被劝退、进阶者缺乏 `i+1` 挑战。
3. **菜单按数据库表拆分而非按学习主线组织**：6 个并列入口本质是孤立 CRUD 页，缺少“点一个主按钮即走完 15 分钟听→词→读→练→说闭环”的引导会话。
4. **缺少内置词典、分级词书与词态追踪**：`assets/ecdict.sqlite` 仍为空占位，阅读器无法做到点词即查、自动标注陌生/学习中/已掌握词态并估算词汇量。
5. **语音与 AI 能力闲置**：`rune::Speech` 原生英语朗读与逐词高亮、`english-ai` 结构化大模型接口未被用于开箱有声课程、按水平生成定制课及多轮情景角色扮演。

参考 Duolingo（微课启动与连胜）、Babbel/Busuu/流利说（自适应定级与主题单元课）、墨墨/扇贝/Anki（开箱分级词书 + FSRS）、LingQ/欧路（`i+1` 输入 + 三态词高亮 + 离线点查）、每日英语听力/Cake（阶梯精听与影子跟读）以及 Speak/ELSA（多轮 AI 角色扮演与表达改写），需要启动 `english-studio-v2` 架构升级。

## What Changes

- **60 秒冷启动引导与 CEFR 自适应引擎**：新增首次启动向导（学习目标、A1–C1 自选或 10 题自适应定级测验、每日时长），自动装配对应词书、课程路线和 Day-1 学习队列；所有练习的语速、听力题型、阅读脚手架与口语提示随 `CefrLevel` 自动切换。
- **内置离线即用内容与词典 + 外接完整 ECDICT**：
  - 随包提供精简离线英汉核心词典（覆盖 A1–C1 高频词、音标、词性、释义、CEFR 等级与词频），支持词形还原匹配；支持在设置页一键挂载/导入外部完整 `ecdict.sqlite`（`stardict` 表结构）。
  - 随包提供 6 本分级词书（生存核心 A1、日常基础 A2、牛津进阶 B1、四六级/考研高频 B2、雅思核心 B2–C1、职场与技术 B1–C1）及 ≥15 个跨 A1–C1 主题微课单元和 ≥30 个情景对话剧本。
  - 引入 LingQ 式 `user_word_states`（`New` / `Learning` / `Known` / `Ignored`），自动染色文本、估算当前词汇量并联动 FSRS 卡片。
- **15 分钟沉浸式引导会话与课程路线图**：新增 `GuidedSession` 编排器，将 FSRS 热身复习与当前单元微课（听/读 → 核心词组 → 阶梯练习 → 引导口语 → 结算解锁）串成单主线闭环。
- **混合有声引擎（离线优先 + 可选神经语音缓存）**：基于已集成的 `rune::Speech` 封装 `TtsEngine`（Windows SAPI 5 / OneCore 英语音色、0.5×–1.5× 调速、多句队列、逐词/逐句高亮回调），零配置即可让所有课程/词书/阅读发声；同时支持可选在线神经语音（OpenAI TTS `/v1/audio/speech` 与可选 Edge-TTS）并缓存至 `<data_dir>/audio/tts_cache/`，断网或未配置时自动无感回退本地 `rune::Speech`。保留 `AudioController` 用于缓存音频、自导 MP3/WAV+SRT 与 WAV 录音。
- **AI 无限分级定制课、多轮情景角色扮演与界面内配置**：
  - 新增 `generate_custom_unit` 按用户 CEFR、已知词抽样与薄弱错误生成 `i+1` 定制微课并落库。
  - 新增 `reply_roleplay` 支持多轮情景对话（含回复翻译、母语级改写、表达/语法纠错与分层提示，仍不做音素级发音评分），错句一键沉淀到错误本与 FSRS。
  - 新增 `test_connection` 与本地 `config.toml` 读写（凭据绝不写入 SQLite），并保持未配置 API Key 时离线课程/词书/词典/TTS/跟读 100% 可用。
- **BREAKING（数据库与导航重塑，保留 v1 数据兼容）**：
  - SQLite 从 v1 的 7 表升级为 **v2 增量迁移**（`SCHEMA_VERSION = 2`），保留全部 7 张 v1 表与历史数据，新增 9 张表（`learner_profile`、`lexicon_entries`、`user_word_states`、`wordbooks`、`wordbook_words`、`curriculum_units`、`unit_progress`、`dialogue_sessions`、`dialogue_turns`），同步扩展全表 JSON 导出。
  - 主导航由 v1 的 6 个表管理页重塑为 4 栏学习导航（`学习`、`专项练`、`词库与错题`、`成长与设置`）+ 无侧栏 `GuidedSession` + 首次 `Onboarding`；自导文章/MP3+SRT 退居「专项练 → 我的素材」选配入口。

## Capabilities

### New Capabilities

- `learner-profile-and-placement`: 首次启动引导向导、学习目标与每日时长配置、A1–C1 自选及 10 题自适应定级测验、跨阶段 `StageProfile` 自适应规则与随时重测/切级。
- `offline-lexicon-and-wordbooks`: 内置精简离线英汉核心词典、英文词形还原、外部完整 `ecdict.sqlite` 一键挂载回退、LingQ 式四态词汇追踪与词汇量估算、开箱可选分级词书与每日背词 FSRS 联动。
- `graded-curriculum-and-guided-session`: 内置 A1–C1 分级主题微课与情景剧本种子、SQLite v2 增量 schema 与全表导出、`GuidedSession` 15 分钟单主线闭环编排与单元进度解锁。
- `tts-and-hybrid-audio-engine`: 基于 `rune::Speech` 的零配置本地英语 `TtsEngine`（音色枚举、调速、朗读队列、词句高亮边界）、可选在线神经语音本地缓存与断网自动回退，以及现有 `AudioController` 播放/录音兼容。
- `ai-lesson-generator-and-roleplay-coach`: 按 CEFR 与薄弱点生成 `i+1` 定制微课、多轮 AI 情景角色扮演与表达/语法改写、连通性测试、界面内 `config.toml` 配置管理与无 Key 优雅降级。
- `v2-desktop-ux-and-navigation`: 4 栏主导航（学习/专项练/词库与错题/成长与设置）、沉浸式引导会话、可点击染色分词阅读器、阶梯精听、多轮口语、统一词库错题本、界面内完整设置及 `antd-rune` Standard 密度桌面体验。

### Modified Capabilities

（无——`openspec/specs/` 当前为空；`english-studio-v1` 尚未归档，本变更在增量兼容 v1 核心资产的基础上定义 v2 产品架构并显式取代 v1 的“无课程体系、无词书、固定 7 表、6 栏 CRUD 导航”约束。）

## Impact

- **受影响的 crate 与资源**：
  - `assets/`：新增 `assets/lexicon/core_lexicon.json`、`assets/curriculum/wordbooks.json`、`assets/curriculum/units.json`、`assets/curriculum/roleplay_scenarios.json`。
  - `crates/core`（`english-core`）：新增 `profile.rs`、`lexicon.rs`、`curriculum.rs`、`session.rs`，保留并复用既有 FSRS v6 调度、字幕解析、听写比对与统计逻辑。
  - `crates/storage`（`english-storage`）：`SCHEMA_VERSION` 升至 `2`，增量建表与幂等种子导入、只读挂载外部 `ecdict.sqlite`、扩展 `DatabaseExport`。
  - `crates/audio`（`english-audio`）：扩展 `TtsEngine` 与 `HybridAudioPlayer`（复用 `rune::Speech` 与 `AudioController`）。
  - `crates/ai`（`english-ai`）：新增 `generate_custom_unit`、`reply_roleplay`、`synthesize_speech_openai`、可选 Edge-TTS 客户端、`test_connection` 与 `AiConfig::save_to_file`。
  - `crates/app`（`english-app`）：重构导航与视图体系，保留 `tokio` 非阻塞异步桥接、`DensityProfile::Standard`、`ScrollArea`、`Menu::bordered(false)` 与 Windows 11 原生标题栏。
- **潜在新增依赖**：仅在需要时引入轻量纯 Rust 哈希（如 `sha2` 用于 TTS 缓存键）与 WebSocket 支持（如可选 `tokio-tungstenite`，亦可仅保留 HTTP 端点/feature 门控以控制体积，具体选型在 `design.md` 中说明）。
- **明确不做（Non-Goals）**：
  - 不做社交、排行榜、云同步、多用户账号体系。
  - 不做音素级声学发音打分（口语纠错仍仅针对表达、搭配与语法）。
  - 不做 FSRS 优化器训练。
  - 不做付费课程商城与移动端。
  - 不做自动字幕时间轴强制对齐（自导音频仍仅解析 SRT/VTT）。
