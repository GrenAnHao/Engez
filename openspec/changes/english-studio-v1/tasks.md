# Tasks

## 1. Phase 0 — Workspace 与核心库

- [x] 1.1 创建根目录 `Cargo.toml`（`edition = "2024"`、`resolver = "3"`、复用 `antd-rune` Windows dev/test profile 优化）与 `crates/{core,storage,ai,audio,app}` 五个 crate 骨架及 `assets/seed/` 目录，固定 `antd-rune`（`../antd-rune/crates/antd-rune`，`native-host`）、`rune`（rev `2f12e32251a2828fcb62d2ac955e03d8eb1ee891`，启用 `speech`）、`rusqlite = { version = "0.44", features = ["bundled"] }` 与 `fsrs = "6"`，验证 `cargo check --workspace` 编译通过。
- [x] 1.2 在 `english-core` 中实现核心领域类型（`CardType`、`Rating`、`Skill`、`ReviewOutcome`、`DailyPlan` 及 7 表对应结构体）、枚举字符串/整数双向映射（`Rating` 严格映射 `1..=4`）、`card_type` 自动推断规则及单元测试，验证 `cargo test -p english-core` 通过且依赖树不含 `rune`/`antd-rune`。
- [x] 1.3 在 `english-core` 中基于 `fsrs = "6.6.2"`（`FSRS::new(&[])`、`desired_retention = 0.90` 可配置、无优化器训练）实现调度模块，并编写覆盖“新卡首次”“间隔 1 天复习”“lapse 后重学”三个场景的单元测试，对比 `fsrs-rs` 官方输出一致并验证 `cargo test -p english-core` 通过。
- [x] 1.4 在 `english-core` 中实现 `DailyPlan` 生成器（到期卡 <= 50 按 `due ASC`、新卡 <= 20 按 `created_at ASC`、听力建议取前 2 个未完成材料各最多 5 句、口语建议随机 3 个 `speaking_prompt`，并基于 `reviews`/`speaking_sessions` 推断完成状态）、SRT/VTT 字幕解析器（含异常时间轴结构化错误）、听写规范化比对（含差异输出）与统计/连续学习天数聚合逻辑，验证相关单元测试全部通过。
- [x] 1.5 在 `english-storage` 中实现 `Storage::open`（自动建目录、`PRAGMA foreign_keys = ON`、`PRAGMA journal_mode = WAL`）、幂等迁移脚本（严格仅创建 `materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions` 与 `idx_cards_due`）、全部同步 CRUD/查询方法（含 `update_card_schedule`、`update_card_schedule_full`、`delete_material`、`delete_item`、`list_items`、`update_item_annotation`、`count_cards_by_item`、`list_reviews_since`、`list_speaking_sessions_since`、`resolve_mistake`）与全表 JSON 导出 `export_all_json`，验证 `cargo check -p english-storage` 通过且不含 `rune`/`antd-rune` 依赖。
- [x] 1.6 为 `english-storage` 的每个公开方法编写至少 1 个基于临时文件 SQLite 的集成测试，覆盖 schema 校验、`CHECK` 约束拒写、`UNIQUE(material_id, idx)` 事务回滚、插入/查询/更新、级联删除（`material -> segments`、`item -> cards -> reviews`/`speaking_sessions`、`SET NULL`）与 7 表 JSON 导出往返，验证 `cargo test -p english-storage` 全部通过。
- [x] 1.7 在 `english-ai` 中实现 `AiClient` 配置加载（环境变量与本地 `<app_data_dir>/config.toml`，绝不写入 SQLite）、默认 30s 超时、结构化 `AiError`（含 `is_retryable`）、严格 JSON 输出结构（`WordExplanation`、`SentenceAnalysis`、`Clause`、`SpeakingFeedback`、`SpeakingIssue`）、4 个异步方法（`explain_word` 校验非空 `context`、`split_sentence`、`correct_speaking` 禁止音素评分、`translate_segment`）及 `transcribe`（Whisper API multipart 上传 + 本地 `whisper.cpp` CLI 分支），并使用本地 `tokio::net::TcpListener` 模拟服务验证正常 JSON、500、超时、参数校验与 multipart/本地命令分支全部通过。
- [x] 1.8 在 `english-audio` 中实现 `AudioController`（封装 `rune::Player` 与 `rune::Recorder`，含 `load_audio`、`play`、`pause`、`seek`、`set_rate` 0.5–1.5 钳制、`position_ms`、`duration_ms`、`set_on_finished`、`tick()`、区间 `[start_ms, end_ms]` 自动暂停与单句循环、`start_recording`/`stop_recording` WAV）以及 `rune::Speech` 示范播放薄包装，编写测试验证音频播放结束回调与 5 秒 WAV 录制（`FakeMicrophone` 下产物大小 > 0），验证 `cargo test -p english-audio` 通过。
- [x] 1.9 执行 Phase 0 验收门禁：确认 `cargo test -p english-core -p english-storage`、`cargo test --workspace` 全绿，核验 `cargo tree -p english-core -p english-storage` 无 UI 依赖且 `crates/app` 不直接依赖 `rusqlite`/`reqwest`，输出 Phase 0 变更说明（修改文件、新增依赖与版本、未解决问题）。

## 2. Phase 1 — 阅读 + 词汇闭环

- [x] 2.1 在 `english-app` 中搭建 `WindowFrame` + `TitleBar` + `SplitWorkspace` 三栏外壳（左侧 `Menu` 含今日计划/材料库/词句库/听力/口语/统计，中央路由工作区，右侧可折叠辅助栏），注入 `RuneNativeHost`，初始化 `<app_data_dir>/english-studio/{english-studio.db, audio/}` 并建立 `tokio` + `mpsc` + `rune::Waker` + `AppSpec::poll` 非阻塞异步桥接，验证应用可启动并在 6 个导航间无阻塞切换。
- [x] 2.2 在 `assets/seed/` 准备约 300 词示例英文文章、示例 SRT 与 `speaking_prompt` 种子文件，在材料库/阅读器页实现 `Input` 粘贴文本与 `FilePicker` 导入创建 `material`（异步 `spawn_blocking` 入库）与可滚动正文阅读器，验证导入 300 词文章后在材料列表与数据库中持久化可见。
- [x] 2.3 先核对 `rune` `text-selection` 可用交互签名后，在阅读器实现文本选中轻量操作条（`Popover` 或浮层，提供“加入词句库”“AI 解释”“生成句子卡”），调用 `AiClient::explain_word` / `split_sentence` 在右侧辅助栏展示 loading、结构化结果或可重试错误，并提供“编辑后保存”按钮（不自动写入卡片），按单词/句子自动判定 `card_type`，验证收藏单词与句子均能正确写入 `items` 与 `cards`。
- [x] 2.4 实现复习队列页核心流程：一次展示一张卡，实现 `word`（单词 + 可选挖空例句）与 `sentence`（中文提示回忆英文）正面渲染、答案揭示与 `Again`/`Hard`/`Good`/`Easy` 按钮（调用 `core::schedule`、`update_card_schedule_full` 与 `insert_review`）以及空队列完成摘要，验证评分后到期时间与复习记录正确持久化。
- [x] 2.5 实现词句库页：`VirtualDataGrid` 展示 `items`（列：类型、文本、来源、标签、已生成卡片数），支持按 `kind` 与 `tag` 筛选，点击行在右侧辅助栏编辑 `translation`/`note` 并支持手动选择 `card_type` 生成卡片，验证筛选、编辑与手动建卡计数刷新正确。
- [x] 2.6 执行 Phase 1 验收门禁：使用约 300 词文章完成导入、收藏 5 个词句、生成 5 张卡并完成一轮复习，运行 `cargo test --workspace` 全绿并输出 Phase 1 变更说明。

## 3. Phase 2 — 听力闭环

- [x] 3.1 实现音频文件（复制到 `<app_data_dir>/audio/<uuid>.<ext>`）与 SRT/VTT 字幕文件导入流程，解析生成 `segments` 并经由 `replace_segments` 写入 SQLite，验证导入 2 分钟音频与字幕后可在材料列表选择并查出完整按序片段。
- [x] 3.2 实现听力逐句页：材料选择器、`TimeBar`（`bounds_ms(0, duration_ms)` 适配分钟级音频与 `mm:ss` 读数）、`VirtualDataGrid` 片段表（列：序号、起始时间、文本、状态）、单句循环 `Switch` 与 `0.5×–1.5×` 语速 `Slider`；点击行加载音频片段播放并在 `end_ms` 自动暂停（开启循环时回跳 `start_ms`），验证播放控制与区间自动暂停工作正常。
- [x] 3.3 在听力片段行实现“听写”展开 `Input` 与规范化文本比对，听写错误时自动创建 `listening` 卡片（`front` 为音频片段 JSON 引用，`back` 为原文），并在复习队列页实现 `listening` 卡片正面（音频播放按钮 + 听写输入），验证错误句自动入队且可在复习队列播放片段音频。
- [x] 3.4 执行 Phase 2 验收门禁：导入 2 分钟音频 + SRT，逐句听写 10 句并故意触发至少 2 句错误，验证生成 `listening` 卡片进入复习队列且可正常回放，运行 `cargo test --workspace` 全绿并输出 Phase 2 变更说明。

## 4. Phase 3 — 口语闭环

- [x] 4.1 实现口语跟读页：展示目标句（来自 `speaking_prompt` 或材料选句）、“播放示范”按钮（已有音频片段或 `rune::Speech` 本地 TTS，禁止自动播放）与“录音/停止”按钮（WAV 写入 `<app_data_dir>/audio/<uuid>.wav`），验证点击录音与停止可生成非空 WAV 文件。
- [x] 4.2 串联口语停止后的异步管线：自动调用 `AiClient::transcribe` 显示转写文本，再调用 `AiClient::correct_speaking(target, transcript)`，将本次记录写入 `speaking_sessions`，在右侧辅助栏展示最多 3 条 `issues`（含 loading 与可重试错误提示），并验证不含音素评分。
- [x] 4.3 实现“保存到错误本”操作将每条 `issue` 写入 `mistakes`（支持可选同步生成 `speaking` 卡片），在复习队列页实现 `speaking` 卡片正面（提示 + 录音按钮），并在统计页接入未解决 `mistakes` 按 `error_type` 分布与“标记已解决”操作，验证错误本与统计页数据同步。
- [x] 4.4 执行 Phase 3 验收门禁：录制 5 秒口语完成转写与至少 2 条纠错，写入 `mistakes` 并在统计页可见（自动测试辅以 mock AI 与 `FakeMicrophone`），运行 `cargo test --workspace` 全绿并输出 Phase 3 变更说明。

## 5. Phase 4 — 整合与打磨

- [x] 5.1 实现今日计划页：顶部 4 张 `Statistic`（到期卡、新卡、今日已复习、口语时长）、“开始复习”主按钮跳转复习队列，下方展示今日听力建议与口语建议列表并支持点击跳转目标页面与定位材料/目标句，验证打开页面绝不自动播放音频。
- [x] 5.2 完善统计页：用 `Statistic` 与 `Progress` 展示今日/本周复习量、按 `card_type` 的复习分布、未解决 `mistakes` 按 `error_type` 分布与连续学习天数，并接入“导出数据”按钮通过 `FilePicker` 保存 7 表全量 JSON 文件，验证导出的 JSON 可被标准解析器读取且不含 API key。
- [x] 5.3 统一打磨所有异步操作（DB/AI/ASR/音频）的 loading 指示与可重试错误提示，核对无额外 DB 表/AI 功能/UI 页面越界、无工作目录散落音频文件、无渲染闭包阻塞调用，执行全量 `cargo test --workspace` 与端到端核验清单，输出 Phase 4 最终变更说明。

## Workflow follow-up

- Phase 0–4 全部实现与验收通过后，由用户评审并按需执行 `/opsx-archive` 归档 `english-studio-v1` 变更。
