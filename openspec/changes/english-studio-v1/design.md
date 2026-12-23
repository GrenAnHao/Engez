# Design

## Context

`D:\OneDrive\Project Files\Engez` 目前为绿地空项目，目标动机与能力边界见 [proposal.md](./proposal.md)，行为契约见 `specs/*/spec.md`。以下已验证的环境事实直接约束本设计：

- **工具链**：`rustc 1.100.1`、`cargo 1.100.1`，宿主平台为 Windows（PowerShell 5.1）。
- **UI 依赖**：`antd-rune` 并非 crates.io 包，而是同级目录本地仓库 `../antd-rune/crates/antd-rune`（`edition = "2024"`、`resolver = "3"`），固定依赖 `rune = { git = "https://github.com/anomalyco/rune", rev = "2f12e32251a2828fcb62d2ac955e03d8eb1ee891" }`。该版本已在 Cargo git 缓存中存在。
- **已验证 `antd-rune` 导出组件**：`WindowFrame`、`TitleBar`、`SplitWorkspace`、`WorkspaceNode`、`DockPanel`、`DockTab`、`SplitAxis`、`Menu`、`MenuItem`、`Tabs`、`Drawer`、`Statistic`、`Progress`、`Input`、`FilePicker`、`Popover`、`VirtualDataGrid`、`TimeBar`、`Slider`、`Switch`、`Select`、`Tag`、`Card`、`Button`、`Spin`、`Alert`、`Result`、`Empty`、`MessageState`、`NotificationState`、`AntApp`、`WidgetStore`，以及 `native-host` feature 下的 `RuneNativeHost`。
- **已验证 `rune` 媒体与文本 API（rev `2f12e32`）**：
  - 默认 feature 已启用 `media`、`windows-media`、`macos-media`、`text-edit`、`text-selection`、`headless`。
  - `rune::Player`：`Player::audio(path)`、`play()`、`pause()`、`seek(seconds: f64)`、`set_rate(rate: f32)`、`set_looping(bool)`、`time() -> f64`、`duration() -> Option<f64>`、`state() -> PlayerState`、`set_waker(rune::Waker)`；无原生 `on_finished` 回调。
  - `rune::Recorder`：`Recorder::to_file(path).format(RecordFormat::Wav)`、`start()`、`stop() -> Result<Recording, String>`、`elapsed() -> f64`、`state() -> RecorderState`、`set_waker(...)`；桌面窗口下走 Windows WASAPI 16-bit PCM WAV，无窗口测试可使用 `FakeMicrophone`。
  - 可选 feature `speech` 提供 `rune::Speech`（Windows SAPI 5 / macOS `AVSpeechSynthesizer` / Linux SSIP）。
- **已验证 crates.io 版本与签名差异**：
  - `rusqlite = { version = "0.44", features = ["bundled"] }`（`0.44.0` 可用）。
  - `fsrs = "6"`（`6.6.2` 可用）。其构造签名为 `FSRS::new(&[])`（或 `FSRS::default()`），并非原始规格草稿中写的 `FSRS::new(Some(&[]))`；`MemoryState` 与 `desired_retention` 为 `f32`，`days_elapsed` 为 `u32`。

## Goals / Non-Goals

**Goals:**

- 构建依赖方向严格单向的 5-crate Cargo workspace，使 `english-core` 与 `english-storage` 脱离 GPU/UI 栈即可快速编译和测试。
- 在 `english-app` 内保持 UI 线程完全非阻塞，通过 `tokio` 异步运行时 + `AppSpec::poll` 驱动数据库、AI/ASR 与音频事件回传。
- 用最少的工程复杂度打通 Phase 0–4 四条学习闭环，不引入规格之外的数据库表、AI 方法或页面。

**Non-Goals:**

- 不重述 `proposal.md` 中已排除的产品功能（社交、云同步、音素评分、FSRS 训练、移动端、自动字幕对齐等）。
- 不抽象通用插件机制、跨平台打包安装器或复杂主题编辑器。
- 第一版不依赖 `assets/ecdict.sqlite` 实现离线查词（仅保留目录/资源占位说明）。

## Architecture Overview

```text
+-----------------------------------------------------------------------+
|                         english-app (binary)                          |
|  antd-rune WindowFrame + SplitWorkspace + 6 Menu Views + Review Queue |
|  AppState { storage, ai, audio, plan, current_review, ui_rx }         |
|  AppSpec::poll drains mpsc results & ticks AudioController            |
+--------+---------------------+---------------------+------------------+
         | spawn_blocking      | tokio::spawn        | Arc<Mutex<_>>
         v                     v                     v
+-----------------+   +-----------------+   +---------------------------+
| english-storage |   |   english-ai    |   |       english-audio       |
| rusqlite 0.44   |   | reqwest + tokio |   | rune::Player / Recorder   |
| (bundled)       |   | Whisper API /   |   | + optional rune::Speech   |
| 7 tables + WAL  |   | whisper.cpp CLI |   | [start_ms, end_ms] guard  |
+--------+--------+   +--------+--------+   +-------------+-------------+
         |                     |                          |
         +----------+----------+                          |
                    v                                     |
           +-----------------+                            |
           |  english-core   |<---------------------------+
           | Domain Types    |  (types only; NO rune/antd-rune)
           | fsrs 6.6.2      |
           | DailyPlan       |
           | SRT/VTT & Diff  |
           | Stats / Streak  |
           +-----------------+
```

依赖 DAG 保证：`english-core` 零 UI/DB/HTTP 依赖；`english-storage` 仅依赖 `english-core`、`rusqlite`、`serde`/`serde_json`、`uuid`；`english-ai` 仅依赖 `english-core`、`reqwest`、`tokio`、`serde`/`serde_json`；`english-audio` 依赖 `english-core` 与 `rune`（仅媒体/语音能力）；`english-app` 组合四者及 `antd-rune`。

## Decisions

### 1. Workspace 配置与 Windows 构建优化

- **决策**：在根目录 `Cargo.toml` 使用 `edition = "2024"`、`resolver = "3"`，将 5 个 crate 列入 `members`。`antd-rune` 使用相对路径依赖 `{ path = "../antd-rune/crates/antd-rune", features = ["native-host"] }`，`rune` 固定为 `rev = "2f12e32251a2828fcb62d2ac955e03d8eb1ee891"`（启用 `speech` 供 TTS 示范）。
- **构建优化**：复用 `antd-rune` 的 Windows dev/test profile 设置（`[profile.dev] debug = "line-tables-only"`、`[profile.dev.package."*"] opt-level = 2; debug = false`），避免多 GB PDB 链接峰值与调试帧率卡顿。
- **替代方案**：从 crates.io 引用 `antd-rune`（不可行，尚未发布）；将 `antd-rune` 整体 vendor 进本仓库（冗余且与现有 sibling 仓库重复维护）。

### 2. FSRS v6 调度适配（`english-core`）

- **决策**：领域层与 SQLite 维持 `f64` 精度，在 `english-core::scheduler` 调用 `fsrs = "6.6.2"` 时显式转换为 `f32`：
  - 使用 `FSRS::new(&[])` 初始化默认参数（`desired_retention` 默认 `0.90f32`，暴露为可传入参数）。
  - 新卡判定：`card.reps == 0 || card.last_review.is_none()` → `next_states(None, desired_retention, 0)`。
  - 复习卡：`elapsed_days = ((now_ms - last_review).max(0) / 86_400_000) as u32` → `next_states(Some(MemoryState { stability: card.stability as f32, difficulty: card.difficulty as f32 }), desired_retention, elapsed_days)`。
  - 间隔换算：`interval_days = item_state.interval.max(0.0)`；`next_due_ms = now_ms + (interval_days * 86_400_000.0).round() as i64`（若 `Again` 且模型返回亚天或短重学间隔，保留 `max(60_000)` 毫秒级下限，同时与单元测试直接对比 `fsrs-rs` 原始 `stability`、`difficulty`、`interval` 以确保数学一致性）。
  - 计数更新：`reps += 1`；若复习卡（非新卡）评分为 `Rating::Again`，则 `lapses += 1`；`last_review = Some(now_ms)`。
- **替代方案**：直接把 `fsrs::MemoryState` 暴露给上层 crate（会泄漏第三方类型且与规格 `f64` 字段不一致）。

### 3. SQLite 7 表 Schema 与 `Storage` 接口演进（`english-storage`）

- **决策**：
  - `Storage::open(path)` 自动创建父目录，执行 `PRAGMA foreign_keys = ON;` 与 `PRAGMA journal_mode = WAL;`。
  - 迁移脚本仅创建规格第 2 节定义的 7 张表与 `idx_cards_due`，保持幂等（`CREATE TABLE IF NOT EXISTS`、`CREATE INDEX IF NOT EXISTS`）。
  - 除规格第 4 节列出的全部方法外，补充 UI 工作流与测试必需但**不新增表**的同步方法：
    - `delete_material(id)` / `delete_item(id)`（用于级联删除验证与材料管理）。
    - `list_items(filter)` / `update_item_annotation(id, translation, note)` / `count_cards_by_item(id)`（服务词句库与阅读器）。
    - `list_cards_by_item(item_id)` / `list_reviews_since(since_ms)` / `list_all_reviews()` / `list_speaking_sessions_since(since_ms)` / `list_speaking_sessions()` / `resolve_mistake(id)`（服务统计页与 `DailyPlan` 推断）。
    - `export_all_json()`（单事务读取全部 7 张表并序列化为带 `exported_at_ms` 与 `schema_version` 的 JSON）。
  - **调度更新签名说明**：为持久化复学所需的 `lapses` 与 `last_review`，在保留规格约定的 `update_card_schedule(card_id, due, stability, difficulty, reps)` 方法（内部默认保持原 `lapses`、更新 `last_review`）的同时，提供 `update_card_schedule_full(card_id, due, stability, difficulty, reps, lapses, last_review)` 供复习队列写入完整 FSRS 状态。
  - **听力卡 `front` 序列化约定**：`listening` 卡片的 `front` 字段保存紧凑 JSON：`{"material_id":"<uuid>","segment_id":"<uuid>","audio_path":"<rel_or_abs>","start_ms":1234,"end_ms":4567}`，`back` 为原文 `segment.text`，避免为此新增表或列。
  - **未完成听力片段推断**：不新增进度表，而是在内存中结合 `items(kind='listening_clip')` / `cards(card_type='listening')` / `reviews` 判断当日已完成状态。
- **替代方案**：为每日计划和听力进度新增 `daily_plans` / `segment_progress` 表（违反规格第 3.3 节与第 10.4 条“不新增规格之外的表”）。

### 4. `AiClient` 协议、配置与本地 `whisper.cpp` 降级（`english-ai`）

- **决策**：
  - 使用 OpenAI 兼容 REST 契约：`POST {base_url}/chat/completions`（LLM）与 `POST {base_url}/audio/transcriptions`（Whisper multipart）。
  - 配置加载优先级：环境变量（`ENGLISH_STUDIO_AI_BASE_URL`、`ENGLISH_STUDIO_AI_API_KEY`、`ENGLISH_STUDIO_AI_MODEL`、`ENGLISH_STUDIO_WHISPER_BIN`、`ENGLISH_STUDIO_WHISPER_MODEL`、`OPENAI_API_KEY`）> `<app_data_dir>/config.toml` > 内置默认 `base_url` 与 `timeout_secs = 30`。绝不写入 SQLite。
  - LLM 请求体指定 `response_format: { "type": "json_object" }`，并在解析前做一次安全的 ```json 代码块剥离，再用 `serde_json::from_str` 严格反序列化为 `WordExplanation`、`SentenceAnalysis`、`SpeakingFeedback` 或 `TranslationEnvelope`。
  - 结构化错误枚举 `AiError` 区分 `ConfigMissing`、`InvalidInput`、`Timeout`、`Network`、`HttpStatus { status, body }`、`JsonParse`、`Io`、`ProcessFailed { code, stderr }`，并实现 `is_retryable(&self) -> bool` 供 UI 控制“重试”提示。
  - 当配置了 `whisper_cpp_bin` 时，`transcribe` 通过 `tokio::task::spawn_blocking` 执行 `std::process::Command`（传 `-f <audio_path>`、可选 `-m <model>` 与 `-nt` 纯文本输出标志），不发起远程上传。
  - 自动化测试通过本地 `tokio::net::TcpListener` 迷你 HTTP server 模拟正常 JSON、500 错误、超时和 multipart 上传，无需公网与真实 API key。
- **替代方案**：为每次测试引入 `wiremock`（额外依赖），或跳过 HTTP 集成测试（无法验证 timeout、header 与 JSON 契约）。

### 5. `AudioController` 桥接 `rune::Player` / `Recorder` / `Speech`（`english-audio`）

- **决策**：
  - 内部持有 `player: Option<rune::Player>`、`recorder: Option<rune::Recorder>`、`segment_bounds: Option<(u64, u64)>`、`loop_segment: bool`、`finished_fired: bool`、`on_finished: Option<Box<dyn Fn() + 'static>>`。
  - 因 `rune::Player` 没有 `on_finished` 回调，在 `AudioController` 上提供 `tick(&mut self)` 方法（由 `english-app` 的 `AppSpec::poll` 每帧或经 `Waker` 唤醒时调用）：
    - 若设置 `segment_bounds = Some((start_ms, end_ms))` 且 `position_ms() >= end_ms`：
      - `loop_segment == true` → `seek(start_ms)` 并保持播放。
      - `loop_segment == false` → `pause()` 并在未触发时调用一次 `on_finished`。
    - 若 `player.state() == PlayerState::Ended` 且未触发 → 触发一次 `on_finished`。
  - `set_rate(rate: f64)` 忽略 `NaN`/非正值，并将有效速率钳制到 `0.5..=1.5` 后调用 `player.set_rate(rate as f32)`。
  - 录音固定调用 `Recorder::to_file(out_path).format(RecordFormat::Wav)`；在单元测试或无设备环境下允许注入 `rune::FakeMicrophone` 验证 5 秒录音产物大小 `> 0`。
  - 口语示范播放：新增薄包装 `speak_demo(text)`（内部使用 `rune::Speech`），与 `AudioController` 并列暴露，且所有调用点严格绑定用户按钮事件，杜绝自动播放。
- **替代方案**：引入 `rodio` + `cpal` 独立音频栈（违背规格第 6 节“封装 Rune 的 `Player` 和 `Recorder`”，且增加 Windows 编译与设备冲突风险）。

### 6. UI 状态管理、异步桥接与 `antd-rune` 组件映射（`english-app`）

- **决策**：
  - 在 `main()` 创建多线程 `tokio::runtime::Runtime`，存入 `AppState` 供 `spawn_blocking` / `spawn` 使用。
  - 所有异步任务完成后向 `std::sync::mpsc::Sender<AppEvent>` 发送强类型结果并调用 `rune::Waker::wake()`；`AppSpec::poll` 非阻塞 `try_recv()` 应用状态变更、驱动 `audio.tick()` 并更新 `messages` / `notifications`。
  - 使用 `RuneNativeHost` 注入 `FilePicker` 与保存对话框能力；应用数据目录通过 `dirs`（或 `std::env::var_os("APPDATA")` / `rune::dirs`）定位 `<app_data_dir>/english-studio/`。
  - **组件映射表**（均已从 `../antd-rune` 验证存在）：
    - 主外壳：`WindowFrame` + `TitleBar`（配合 `rune::Titlebar` 原生窗口控制按钮，`CaptionStyle::None`）+ `Layout` + 固定 `Sider` 导航 `Menu` + 中央内容区 + 按需展开/可关闭的右侧固定辅助面板。
    - **外壳布局决策变更**：放弃 `SplitWorkspace`，因为它会强制给每个窗格附加带标签/最大化/折叠按钮的 IDE 式 `DockPanel` 表头且无法关闭，与学习类应用不符；经用户确认改为 `Layout` + `Sider` + 按需右侧辅助面板（默认收起，AI 解释/词句详情/口语纠错时自动展开）。
    - 今日计划：`Statistic` × 4、`Button`（开始复习）、`Card` + 建议列表。
    - 材料库/阅读器：`Input`、`FilePicker`、可滚动正文区、`Popover` 选中操作条、`Spin` + `Alert`（带重试按钮）。
    - 听力逐句：`Select`（材料）、`TimeBar`（`bounds_ms(0, duration_ms)`）、`VirtualDataGrid`（片段）、`Input`（听写）、`Switch`（单句循环）、`Slider`（`0.5..=1.5`）。
    - 口语跟读：`Card`（目标句）、`Button`（示范播放 / 录音切换）、`Tag`（error_type）、右侧 `issues` 列表 + 保存按钮。
    - 复习队列：`Card`、`Progress`、`Input`（听写）、录音控件、`Button`（Again / Hard / Good / Easy）、`Result`（完成态）。
    - 词句库：`VirtualDataGrid`、`Select`（kind 筛选）、`Input`（tag 筛选/编辑）、`Card`（右侧详情）。
    - 统计：`Statistic`、`Progress`、`Button` + `FilePicker`（导出 JSON）。

### 7. 应用数据目录与示例资源

- **决策**：
  - `<app_data_dir>/english-studio/english-studio.db`：唯一 SQLite 文件。
  - `<app_data_dir>/english-studio/audio/`：导入的听力音频与录制的口语 `.wav` 文件（命名为 `<uuid>.<ext>` 避免路径冲突）。
  - `<app_data_dir>/english-studio/config.toml`：可选 AI/ASR 本地配置（不包含于 JSON 导出）。
  - `assets/seed/`：放置示例英文短文（~300 词）、示例 SRT 与示例 `speaking_prompt` JSON（便于 Phase 1–3 手工验收），`assets/ecdict.sqlite` 仅作可选预留说明。

## Risks / Trade-offs

- **`antd-rune` 为本地 sibling 路径依赖**：`../antd-rune/crates/antd-rune` 强绑定本机目录布局 → 在根目录 README/变更说明中显式记录该路径约束，并确保 `english-core`、`english-storage`、`english-ai` 三个 crate 完全不依赖 `antd-rune` 与 `rune`。
- **阅读器文本拖选浮层在 `rune` 中的精确交互 API**：虽然 `rune` 默认启用了 `text-selection`，具体划词回调在 `antd-rune` 包装层可能需要组合 `SelectedText` 与指针释放事件 → 在 Phase 1 实现前先核对 `rune` `text-selection` 导出签名；若原生划词范围无法直接绑定 `Popover` 锚点，则提供“点击单词/句子快速选中 + 复制选区检测”双模式保证流程畅通。
- **`TimeBar` 默认时间窗面向小时级（4h）**：`TimeBar` 默认 `min_span_ms = 10_000` → 听力音频时长通常为 1–10 分钟，Phase 2 需显式调用 `bounds_ms(0, duration_ms)` 并调低 `min_span_ms` 与窗口范围，必要时展示格式化 `mm:ss` 读数。
- **`rune::Player` 缺少原生完成事件回调**：`AudioController` 依赖 `AppSpec::poll` 周期调用 `tick()` 才能捕获 `Ended` 与 `end_ms` → 播放期间通过 `tx.wake_after`（例如每 50ms）保持轮询活性，暂停/空闲时停止定时唤醒以节省 CPU。
- **Windows 真机麦克风权限与测试隔离**：自动化 `cargo test` 运行在无头环境 → `english-audio` 测试默认通过 `FakeMicrophone` 验证录音流程和文件非空；真实麦克风采集在 Phase 3 手工验收阶段实测。
- **`whisper.cpp` 不同版本的 CLI 参数差异**：不同构建版本的可执行文件名与标志可能略异 → 配置文件支持显式指定 `whisper_cpp_bin` 与 `whisper_cpp_model`，默认传通用参数 `-m <model> -f <wav> -nt`，并在错误消息中完整保留 stderr。

## Open Questions

- 无阻塞性设计问题；若用户后续希望指定默认的 LLM 模型名或 `whisper.cpp` 可执行文件路径，只需在本地 `<app_data_dir>/english-studio/config.toml` 或环境变量中配置即可，不影响当前架构与任务拆分。
