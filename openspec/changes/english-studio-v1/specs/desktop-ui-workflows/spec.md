# Spec Delta

## Purpose

定义 `english-app` 基于 `antd-rune` 的桌面主窗口布局、非阻塞异步交互约束以及全部 6 个导航入口与复习队列的端到端用户工作流和 Phase 0–4 验收行为。

## ADDED Requirements

### Requirement: Three-pane desktop shell layout
应用主窗口 SHALL 使用 `antd-rune` 的 `WindowFrame` 自绘标题栏（配合 `rune::Titlebar`，仅保留一套窗口控制按钮），主体使用 `Layout` + `Sider` 固定左侧导航栏（`Menu` 含 `今日计划`、`材料库`、`词句库`、`听力`、`口语`、`统计` 六个入口）、中央内容区，以及按需展开的右侧固定辅助面板（可关闭，展示词句详情、AI 解释、错误记录或统计摘要）。系统 MUST NOT 引入规格之外的业务页面。

#### Scenario: Navigating switches center workspace and contextual right panel
- **WHEN** 用户依次点击左侧 `Menu` 的六个导航项
- **THEN** 中央内容区切换到对应视图且右侧辅助面板默认收起，切换导航时自动收起
- **AND** 触发 AI 解释、选中词句详情或口语纠错结果时自动展开右侧辅助面板，并可手动关闭

### Requirement: Non-blocking UI with explicit loading and retryable error states
`english-app` SHALL 在 `AppState` 中持有 `Arc<Mutex<Storage>>`、`Arc<AiClient>`、`Arc<Mutex<AudioController>>`、`DailyPlan` 与 `current_review`。所有数据库操作 MUST 通过 `tokio::task::spawn_blocking` 执行，所有 AI/ASR 请求 MUST 通过 `tokio::spawn` 执行，音频状态通过回调/轮询同步回 UI 线程。渲染闭包内 MUST NOT 直接调用 `storage` 或 `reqwest`。所有异步操作期间 UI MUST 显示 loading 状态，失败时 MUST 展示含重试入口的错误提示。

#### Scenario: Slow AI call keeps UI responsive and supports retry
- **WHEN** 用户发起 AI 解释或 ASR 转写且请求耗时较长或最终失败
- **THEN** 界面立即可见 loading 指示且窗口仍可交互/切换视图
- **AND** 请求失败时展示可读错误信息和“重试”按钮，不静默清空既有内容

### Requirement: Today's Plan view
今日计划页 SHALL 在顶部使用 `Statistic` 展示四项指标（到期卡、新卡、今日已复习、口语时长），提供“开始复习”主按钮进入复习队列，并在下方列出今日听力建议与口语建议，点击条目跳转至听力或口语页。打开页面 MUST NOT 自动播放任何音频。

#### Scenario: Launch Today's Plan and jump to review, listening, or speaking
- **WHEN** 用户打开今日计划页
- **THEN** 顶部显示当前到期卡数、新卡数、今日已复习数和今日口语时长
- **AND** 点击“开始复习”进入复习队列；点击听力或口语建议项分别跳转到对应页面并定位该材料/目标句

### Requirement: Materials and Reader loop with edit-before-save
材料库/阅读器页 SHALL 提供 `Input` 粘贴文本与 `FilePicker` 选择文件以创建 `material`。阅读器正文区域可滚动；用户选中文本时弹出轻量操作条（`Popover` 或浮层），提供“加入词句库”、“AI 解释”与“生成句子卡”。AI 解释结果展示于右侧辅助栏，并提供“编辑后保存”按钮，MUST NOT 未经用户确认自动写入卡片。生成卡片时按选中内容自动判定 `card_type`（单词 -> `word`，句子 -> `sentence`）。

#### Scenario: Import 300-word article, explain selection, edit and save card
- **WHEN** 用户粘贴一篇约 300 词的文章创建 material，选中其中的单词或句子并点击“AI 解释”，在右侧辅助栏编辑释义后点击保存并生成卡片
- **THEN** 新建 `material`、`item` 与 `card` 被持久化到本地数据库
- **AND** 单词生成的 `card_type` 为 `word`，句子生成的 `card_type` 为 `sentence`

### Requirement: Listening segment dictation loop
听力逐句页 SHALL 支持选择材料（并支持导入音频文件与 SRT/VTT 字幕写入 `materials` 与 `segments`），下方以 `TimeBar` 展示音频进度，以 `VirtualDataGrid` 渲染片段列表（列：序号、起始时间、文本、状态）。点击行播放 `[start_ms, end_ms]` 并在 `end_ms` 自动暂停；每行提供“听写”按钮展开 `Input` 与 `segment.text` 比对；听写错误 MUST 自动创建 `listening` 类型卡片（`front` 为音频片段引用，`back` 为原文）。页面 SHALL 提供单句循环开关与 `0.5×–1.5×` 语速 `Slider`。

#### Scenario: Import audio and SRT, dictate sentences, and capture error card
- **WHEN** 用户导入约 2 分钟音频与 SRT 字幕，点击某句播放并逐句听写，其中至少 1 句输入有误
- **THEN** 单句在 `end_ms` 处自动暂停（开启循环时回跳 `start_ms`）
- **AND** 错误句自动生成 1 张 `listening` 类型卡片并出现在复习队列中

### Requirement: Speaking shadowing and mistake feedback loop
口语跟读页 SHALL 展示目标句（来自 `speaking_prompt` 或材料选句），提供“播放示范”（已有音频或本地 TTS）与“录音/停止”按钮。停止录音后，系统 MUST 自动调用 `transcribe` 显示转写文本，再调用 `correct_speaking(target, transcript)` 并在右侧辅助栏展示最多 3 条 `issues`。用户点击“保存到错误本”后，每条 issue 写入 `mistakes`，并支持可选生成 `speaking` 类型卡片；整个流程结果同时记录至 `speaking_sessions`。

#### Scenario: Record 5-second speech, view corrections, and save to mistakes
- **WHEN** 用户点击录音说出约 5 秒英语后再次点击停止
- **THEN** 系统自动完成转写并展示至多 3 条表达/语法纠错 issue（无音素评分）
- **AND** 点击“保存到错误本”后对应记录写入 `mistakes` 并在统计页可见，若勾选则同步生成 `speaking` 卡片

### Requirement: Unified Review Queue across all four card types
复习队列页 SHALL 一次只展示一张卡片，按 `card_type` 渲染正面：`word`（单词及可选挖空例句）、`sentence`（中文提示回忆英文）、`listening`（音频播放按钮与听写输入）、`speaking`（提示与录音按钮）。显示答案后，底部提供 `Again` / `Hard` / `Good` / `Easy` 四个评分按钮，点击后调用 FSRS 调度、更新卡片并写入 `reviews`，然后切换下一张；队列为空时展示完成状态与今日统计。

#### Scenario: Rate due card and advance queue to completion
- **WHEN** 用户在复习队列揭示答案并点击 `Good`（或其它评分）
- **THEN** 卡片的 `due`、`stability`、`difficulty`、`reps`（及必要时的 `lapses`/`last_review`）更新至数据库，新增一条 `reviews` 记录
- **AND** 界面自动加载下一张卡片，全部完成后展示今日复习完成摘要

### Requirement: Vocabulary Library management
词句库页 SHALL 使用 `VirtualDataGrid` 列出全部 `items`，列包含类型、文本、来源、标签、已生成卡片数，并支持按 `kind` 与 `tag` 筛选。点击任意行在右侧辅助栏展示详情，支持编辑 `translation` 与 `note`，并支持手动选择 `card_type` 生成卡片。

#### Scenario: Filter items and manually generate a card
- **WHEN** 用户按 `kind = sentence` 或指定标签筛选词句库，点击某行编辑备注并选择 `card_type` 点击生成卡片
- **THEN** 列表仅显示符合条件的条目，修改持久化到 `items`，新卡片写入 `cards` 且该行的已生成卡片数加 1

### Requirement: Statistics view and JSON export
统计页 SHALL 使用 `Statistic` 与 `Progress` 展示：今日/本周复习量、按 `card_type` 的复习分布、未解决 `mistakes` 按 `error_type` 的分布以及连续学习天数（均由 `reviews`、`mistakes`、`speaking_sessions` 聚合，不新增表）。页面 SHALL 支持将未解决错误标记为已解决，并提供“导出数据”按钮通过 `FilePicker` 选择保存路径导出全部 7 张表的 JSON 文件。

#### Scenario: View mistake distribution and export full JSON backup
- **WHEN** 用户在口语流程写入错误记录后打开统计页，随后点击“导出数据”并选择目标路径
- **THEN** 统计页展示按 `error_type` 分组的未解决错误分布及今日/本周复习量与连续学习天数
- **AND** 导出的 JSON 文件包含全部 7 张表且可被标准 JSON 解析器读取
