# Proposal

## Why

当前仓库为空白绿地项目，需要从零构建一款纯 Rust、本地优先的英语学习桌面应用（`english-studio`），以 `antd-rune` 作为原生 GPU 渲染 UI 层。现有分散式学习工具往往将听力、口语、阅读与词汇割裂在不同数据孤岛中，缺乏统一的间隔重复调度和错误回流机制；本变更通过同一套材料库、词句库、FSRS v6 复习引擎与错误本闭环打通四条学习路径，所有核心学习数据默认保存在本地应用数据目录。

## What Changes

- 新增 Cargo workspace（根目录）及 5 个 crate：`crates/core`（`english-core`）、`crates/storage`（`english-storage`）、`crates/ai`（`english-ai`）、`crates/audio`（`english-audio`）、`crates/app`（`english-app`，二进制 `english-studio`），以及 `assets/seed/` 示例资源目录（`assets/ecdict.sqlite` 预留为可选占位，不作为 v1 运行时强依赖）。
- 新增本地 SQLite 持久化层（`rusqlite 0.44` bundled），包含且仅包含 7 张核心表：`materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`，统一 UUID v4 主键与 UTC Unix 毫秒时间戳，开启外键约束并暴露同步 `Storage` 接口及全表 JSON 导出能力。
- 新增 `english-core` 领域模型与纯逻辑：FSRS v6 调度封装（`fsrs = "6"` 默认参数，`desired_retention = 0.90` 可配置，不做参数训练）、`DailyPlan` 每日队列生成（不持久化，从历史记录推断完成状态）、SRT/VTT 字幕解析、听写文本比对及复习统计/连续学习天数计算。
- 新增 `english-ai` 异步客户端（`reqwest` + `tokio`，默认 30s 超时）：从环境变量或本地配置文件读取凭据（绝不写入 SQLite），提供严格 JSON 输出的 `explain_word`、`split_sentence`、`correct_speaking`、`translate_segment`，以及支持 Whisper API 上传与本地 `whisper.cpp` CLI 回退的 `transcribe`。
- 新增 `english-audio` 音频控制器：封装 `rune::Player` 与 `rune::Recorder`（WAV 录制、片段边界 `[start_ms, end_ms]` 自动暂停、单句循环、0.5×–1.5× 语速调节、结束回调桥接），并可选集成 `rune::Speech` 作为无示范音频时的本地 TTS 播放能力。
- 新增 `english-app` 桌面 UI（基于本地 `antd-rune` 的 `WindowFrame` + `SplitWorkspace` 三栏布局）：涵盖 6 个导航入口（今日计划、材料库/阅读器、词句库、听力、口语、统计）与复习队列流程，通过 `tokio` 异步任务和 `AppSpec::poll` 非阻塞刷新 UI，严格按 Phase 0–4 分阶段验收交付。

## Capabilities

### New Capabilities

- `workspace-and-storage`: Cargo workspace 结构、crate 依赖隔离约束、应用数据目录布局、7 表 SQLite schema、外键级联删除、同步 `Storage` API 以及全表 JSON 导出。
- `srs-core-and-daily-plan`: 核心领域类型、基于 FSRS v6 的间隔重复调度、每日学习计划生成、SRT/VTT 字幕解析、听写比对以及统计/连续学习天数聚合逻辑。
- `ai-and-asr-client`: 外部 LLM 与 ASR 服务接入、配置与超时管理、结构化错误返回、严格 JSON 输出约束（词句解释、长难句拆分、口语表达纠错、片段翻译）与 Whisper API / 本地 `whisper.cpp` 转写。
- `audio-playback-and-recording`: 音频播放与录音控制、片段范围自动暂停与单句循环、语速调节、结束通知回调、WAV 文件录制以及用户主动触发的示范音频/TTS 播放。
- `desktop-ui-workflows`: 基于 `antd-rune` 的三栏桌面外壳、非阻塞异步状态桥接以及今日计划、材料库与阅读器、听力逐句、口语跟读、复习队列、词句库、统计 7 类交互视图与 Phase 0–4 端到端学习闭环。

### Modified Capabilities

（无——本项目为绿地初始化，尚无已有主规范。）

## Impact

- **代码与目录**：新增根目录 `Cargo.toml`、`crates/{core,storage,ai,audio,app}/` 及 `assets/seed/`；本规划阶段不改动或创建任何代码文件。
- **关键依赖**：
  - `antd-rune`：本地 sibling 仓库路径依赖 `../antd-rune/crates/antd-rune`（启用 `native-host`），该仓库不存在于 crates.io。
  - `rune`：固定至与 `antd-rune` 一致的 Git rev `2f12e32251a2828fcb62d2ac955e03d8eb1ee891`（含默认 `media` / `windows-media` / `text-edit` / `text-selection` / `headless`，可选 `speech`）。
  - `rusqlite = { version = "0.44", features = ["bundled"] }`（crates.io `0.44.0` 可用）。
  - `fsrs = "6"`（crates.io `6.6.2` 可用）。
  - `tokio`、`reqwest`、`serde`、`serde_json`、`uuid`、`chrono`、`thiserror` 等常规 Rust 生态依赖。
- **边界与明确不做（Non-Goals）**：
  - 不引入规格外的数据库表、AI 功能或 UI 页面。
  - 不做社交、排行榜、云同步、多用户。
  - 不做音素级发音评分（口语纠错仅覆盖表达与语法）。
  - 不做 FSRS 参数训练 / 优化器。
  - 不做课程体系、词书商城。
  - 不做移动端。
  - 不做自动字幕对齐（仅解析已有 SRT / VTT）。
  - 不做复杂语法知识图谱。
