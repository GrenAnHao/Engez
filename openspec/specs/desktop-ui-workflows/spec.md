# desktop-ui-workflows Specification

## Purpose
定义 `english-app` 基于 `antd-rune` 的桌面主窗口外壳（四个一级导航项与上下文中栏/右栏详情面板）、非阻塞异步交互约束以及核心学习循环（材料阅读、听力精听、口语纠错、四类卡片复习与统计备份）的端到端用户工作流契约；四一级导航下的完整二级路由映射以 `v2-desktop-ux-and-navigation` 为准。

## Requirements

### Requirement: Three-pane desktop shell layout
应用主窗口 SHALL 使用 `antd-rune` 的 `WindowFrame` 自绘标题栏（一套窗口控制按钮与 52px 品牌栏），桌面外壳为左侧固定 4 个一级导航项（`学习`、`专项练`、`资料与错题`、`成长与设置`，二级页面与路由映射详见 `v2-desktop-ux-and-navigation`）、中央路由工作区，以及随当前工作流展开或收起的上下文中栏/右侧详情面板（词句详情、AI 解释、纠错或复习辅助信息）。`GuidedSession` 引导课按专注契约隐藏侧栏与顶栏进入全屏 3 步或 6 步流程。

#### Scenario: Navigating switches center workspace and contextual right panel
- **WHEN** 用户依次点击左侧 `Menu` 的四个一级导航项（学习、专项练、资料与错题、成长与设置）
- **THEN** 中央内容区切换到对应一级工作区，选中子路由与视图高亮正确，切换路由时不保留过期的临时浮层
- **AND** 触发 AI 解释、选中词句详情或口语纠错结果时展示对应的上下文详情面板（右侧辅助面板或内联详情卡），并可手动关闭

### Requirement: Non-blocking UI with explicit loading and retryable error states
`english-app` SHALL 在 `AppState` 中持有 `Arc<Mutex<Storage>>`、`Arc<AiClient>`、`Arc<Mutex<HybridAudioPlayer>>`、`DailyPlan` 与当前复习队列状态。所有数据库操作与压缩包/磁盘重 IO MUST 通过 `tokio::task::spawn_blocking` 执行，AI/ASR/下载网络任务 MUST 通过 App 自有 tokio `runtime.spawn` 执行，音频播放状态通过后台轮询与 `AppEvent` 同步回 UI 线程。渲染闭包内 MUST NOT 直接调用 `storage.lock()`、发起网络请求或执行重磁盘 IO。所有异步操作期间 UI MUST 显示 loading 状态，失败时 MUST 展示含重试入口的错误提示。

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
统计/成长页 SHALL 使用 `Statistic` 与 `Progress` 及原生矢量热力图展示：今日/本周复习量、按 `card_type` 的复习分布、未解决 `mistakes` 按 `error_type` 的分布以及本地学习日连续学习天数（由 `reviews`、`mistakes`、`speaking_sessions` 按当前 `DayBoundary` 聚合，不新增表）。页面 SHALL 支持标记错误已解决，并提供导出按钮通过保存对话框导出个人数据备份 JSON（`UserData` 范围）。

#### Scenario: View mistake distribution and export full JSON backup
- **WHEN** 用户在口语流程写入错误记录后打开成长统计页，随后点击“导出数据”并选择目标路径
- **THEN** 统计页展示按 `error_type` 分组的未解决错误分布及今日/本周复习量与本地学习日连续学习天数
- **AND** 导出的 JSON 文件包含 `materials` 等个人数据数组且不含内置静态词典、机器绝对路径或 API Key，可被标准 JSON 解析器读取

### Requirement: Safe user-initiated deletion of materials, vocabulary items, cards, and shadowing attempts
界面 SHALL 提供以下删除入口：导入/收藏材料、词句库条目（连同其卡片）或单张复习卡片、跟读历史记录。删除操作 MUST 先经用户二次确认，在 `spawn_blocking` 后台任务中执行数据库删除，删除过程中不阻塞 UI，完成后通过 `AppEvent` 刷新列表、清理选中态与复习队列并给出结果提示。删除词条或单卡时 SQLite 外键级联删除其下属复习记录；删除材料时按既有契约级联删除字幕片段并将关联词条的 `source_material_id` 置空（保留已收藏词句与卡片）。删除记录后，仅当某音频文件位于当前用户数据目录的 `audio/` 目录内、文件名为应用生成的 UUID 命名格式、且不再被数据库任何材料/口语会话/跟读/对话/卡片引用时，才删除该磁盘文件；绝不删除用户目录外的原始文件、其它记录仍引用的共享文件、跟读参考音频或 TTS 缓存文件。删除失败时 MUST 展示可重试的非阻塞错误提示。

#### Scenario: Deleting imported material removes segments and reclaims unreferenced copied audio
- **WHEN** 用户在材料列表确认删除一条已复制到 `<user_dir>/audio/<uuid>.mp3` 的导入音频材料（无其他记录引用该音频）
- **THEN** 数据库中该 `material` 与其 `segments` 被删除，关联 `items` 保留且 `source_material_id` 变为 `NULL`，磁盘上对应的 `<user_dir>/audio/<uuid>.mp3` 被删除，UI 列表与选中态同步刷新

#### Scenario: Original user file outside app audio directory is never deleted
- **WHEN** 用户删除一条 `audio_path` 指向 `user_dir/audio/` 之外的原始文件（或文件名不符合应用 UUID 命名规范）的材料记录
- **THEN** 数据库记录被删除，但磁盘上的原始外部文件保持完好

#### Scenario: Shared or card-referenced audio survives material deletion
- **WHEN** 被删材料复制的音频文件仍被另一张未删除的 `listening` 复习卡 `front` 或另一条材料引用
- **THEN** 材料记录被删除，但该磁盘音频文件不被删除

#### Scenario: Deleting vocabulary item and single card cascades dependents
- **WHEN** 用户分别确认删除一个关联 2 张卡片（共若干 `reviews`）的词句条目，以及确认单独删除另一张卡片
- **THEN** 删除条目时其 `items`、下属 `cards` 与相关 `reviews` 均被删除，其他条目与卡片不受影响；单独删除卡片时仅该 `cards` 行及其 `reviews` 被删除且对应 `items` 保留；若当前正在复习的队列包含被删卡片，该卡从当前复习队列中移除

#### Scenario: Deleting shadowing attempt removes only its unreferenced user recording
- **WHEN** 用户在「跟读与语调」最近跟读记录中删除一条带有 `<user_dir>/audio/<uuid>.wav` 个人录音的跟读记录
- **THEN** 该 `shadowing_attempts` 行与其个人录音文件被删除（前提是无其他记录引用该录音），而 `ref_audio_path` 指向的参考音频或 TTS 缓存保持完好，列表项即时移除

#### Scenario: Non-blocking delete errors are retryable and preserve local UI state
- **WHEN** 后台删除任务因数据库锁定或 IO 错误失败
- **THEN** 界面不卡死，展示带重试入口的错误提示，未落库的内存数据不被静默清空

### Requirement: Stale async completions and out-of-order snapshots never regress newer local state
应用 SHALL 为每次派发的画像保存分配严格单调递增的 `updated_at` 并在派发时把最新画像同步镜像到内存；后台快照中的画像只在不早于最新已派发保存时间戳且不早于当前内存画像时间戳时才应用。三个后台列表刷新通道 SHALL 各自携带单调 `refresh_id` 并忽略早于本通道已应用最大 `refresh_id` 的字段更新。快照更新卡片列表后，`review_queue` 与 `current_review` MUST 移除已不在当前 `cards` 中的卡片。

#### Scenario: Late older profile save completion cannot revert newer model or voice preference
- **WHEN** 用户连续快速触发多个画像偏好 setter（内存已乐观更新为最新值），随后一个携带更旧 `updated_at` 与旧模型名的 `ProfileSaved` 事件晚到
- **THEN** 内存画像的模型/音色等字段保持新值不被回滚，同 key 提示正常去重且不破坏触发刷新的行为

#### Scenario: Older out-of-order background snapshot list refresh cannot overwrite newer list state
- **WHEN** 同一快照通道先后派发两个刷新请求（序号 N 与 N+1），N+1 先到达应用后序号 N 的旧快照才到达
- **THEN** 序号 N 的旧快照不覆盖 `cards`/`items`/`plan` 等字段（`SnapshotLoaded` 仅递增完成计数 `snapshot_seq`），状态保持较新结果

#### Scenario: Deleted card never remains or resurrects in active review queue after snapshot refresh
- **WHEN** 复习队列中原本含有某卡片，而随后应用的最新卡片列表快照已不含该卡片
- **THEN** 该卡片立即从 `review_queue` 中剔除，且若 `current_review` 正指向它则同步更新或清空；后续旧序号快照携带该卡片也不能使其复活

### Requirement: Warmup choice language consistency and resilient metadata extraction
热身/主动回忆复习在选择题模式下 MUST 保证正确选项与所有干扰选项属于同一语言类别：中文释义题不得混入英英释义或音标串，英文释义回退题也不得混入中文释义，且题干指令与实际选项语言一致。构造热身卡片元数据时 SHALL 优先选取中文释义作为 `meaning_zh`（即使 `card.back` 误存英文释义），拒绝把音标串（如 `/els/`）或中文教学备注（如 `部门前用介词 in`）当作英文例句展示或挖空；`cloze_example` 只在确实含目标挖空标记 `____` 时渲染。

#### Scenario: Legacy word card with English back and phonetic note renders clean Chinese choice
- **WHEN** 复习队列中一张单词卡 `front` 为 `else`、`back` 误存为长英文释义，`item.note` 存为 `/els/`，但词库有其中文释义
- **THEN** 热身选义题题干提示选择中文释义，正确项与全部干扰项均为中文释义（不出现 1 个英文长释义混 3 个中文词），且不渲染「例句填空：/els/」
