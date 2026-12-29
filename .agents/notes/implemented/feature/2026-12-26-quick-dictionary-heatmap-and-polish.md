# Agent Note: 全局快速查词抽屉、12 周活跃热力图与桌面体验精修

Status: implemented

## Problem

在桌面端完整体验英文工作室时暴露出两类效率与一致性缺口：其一，缺少全局随时查词入口，学习者必须跳进「分级精读」找句子点词，也无法在「学习」首页或「学习成长」直观看到近 12 周多源活跃趋势与每日目标完成闭环；其二，界面多处存在原型期遗留瑕疵——「学习成长」同屏叠了两排 KPI 卡并重复出现「连续学习」与孤立的「统计」大标题，麦克风设置仅藏在跟读台，引导页/课程卡/背词书直接泄漏 `a2-daily`、`daily` 等英文 slug，设置页词书下拉出现 `日常基础词书（A2） (A2)` 重复后缀，背词书「先测选义」在 `habit` 中同时采入「日常安排」与「日程；安排」两个高度重叠干扰项，音标页右侧例词在默认 `860px` 高度下被截在首屏边缘，且「高亮中国学习者高频难点」开关辨识度不足。

## Decision

1. **全局离线快速查词抽屉（`Ctrl+K` / 侧边栏入口）**：`crates/app/src/state_quick_dict.rs` 与 `views/quick_dict.rs` 基于 `antd_rune::Drawer` 构建右侧抽屉，挂接侧边栏顶部轻量触发器（`sidebar-quick-dict-btn`）与全局快捷键（`Ctrl+K` / `Cmd+K` 开关、`Esc` 关闭，打开期间拦截其余单键全局快捷键防误触背景页）。抽屉通过 `DrawerPart::Mask` 固定从 `TITLEBAR_H + insets.top`（`44 px` 自定义标题栏下方）开始渲染并裁切，确保与窗口右上角 `— □ ×` 按钮完全分层不重叠。查询结果区包裹 `.instant_changes()` 并按查询词赋独立 key，切换查询（如未命中 `Alert` → 命中词卡）时同帧移除旧节点，消除淡出残影；查询经 `220 ms` 防抖或回车在 `tokio::task::spawn_blocking` 中复用 `Storage::lookup_lexicon`（29k 内置 + 已挂载 ECDICT）、`english_core::search_phrases`、`lookup_cmu_pronunciation`（返回 GA 近似音标、ARPABET 与音节重音模式）与 `build_intonation_guide`（多词短语），经 `AppEvent::QuickDictReady` 按递增 `request_seq` 丢弃过期响应回传。精确命中的多词短语直接提升为主结果卡片（释义卡片 `quick-dict-phrase-meaning`），下方仅展示其余相关固定搭配以避免重复。抽屉内支持朗读、LingQ 四态切换（与 `apply_optimistic_word_familiarity` 同步）、一键加入 FSRS 复习队列以及一键「送去跟读对比」。
2. **零新增表近 12 周活跃热力图与每日目标闭环**：不升级 `SCHEMA_VERSION`（维持 v4 / 20 表），在 `crates/core/src/stats.rs` 中纯函数聚合 `reviews`、`speaking_sessions`、`shadowing_attempts`、`unit_progress` 与 `user_word_states`：新增 `compute_activity_heatmap`（周一对齐、12×7 列主序、未来日期置 `None`、0–4 档相对分位热度）、`compute_shadowing_summary` 与 `compute_daily_goal_progress`。`crates/storage/src/mistakes_v4.rs` 补充 `list_all_shadowing_attempts()` 供热力图读取完整历史（跟读台近期列表仍取前 12 条）。（第三批起 App 视图对这三项聚合改调 `compute_activity_heatmap_with_boundary` / `compute_shadowing_summary_with_boundary` / `compute_daily_goal_progress_with_boundary` 并传 `s.current_day_boundary()`，Schema 为 v6 但仍不新增统计表；原无 `_with_boundary` 函数保留 `DayBoundary::UTC` 委托。）`views/growth_charts.rs` 通过 `rune::canvas_with` 绘制自适应深浅色主题的矢量热力图；「学习」首页在主卡片下新增今日时长/词态目标进度条、未解决错题快捷回炉入口（`open_mistake_remediation`），并为非零基础或已跳过入门卡的用户提供轻量的音标/跟读进度条。
3. **精简「学习成长」与共享麦克风设置**：`views/stats.rs` 拆分为可复用区块（`render_export_feedback`、`render_error_banner`、`render_distributions_row`、`render_unresolved_mistakes_card`、`prompt_export`），由 `views/growth_settings.rs` 的 `render_overview` 统一包裹为单一「学习成长」页面，彻底去除重复的「连续学习天数」KPI 行与孤立「统计」标题，并新增 48 音标与跟读统计概览卡片。麦克风设备选择、刷新及虚拟设备一键切换抽取为 `views/common.rs::render_microphone_selector`，由跟读台与「成长与设置 → 学习与系统设置」（「有声与 TTS 语音引擎」卡片）共用，延续 [桌面异步录音 Starting 状态误判修复与物理麦克风切换](../../implemented/bug-fix/2026-12-26-async-recorder-starting-state.md) 的仅落本机 `config.toml` `[audio].input_device_id` 边界。 其中 `render_unresolved_mistakes_card` 后续实测发现短词错题因标签独占一行、`Paragraph` 默认边距及 14px 内边距被撑到约 107px 高，已改为胶囊标签与正文同行、纯 `text` 紧凑行（`py(6)`、列表 `gap(6)`、小号 `text_btn`），用 `english_core::mistake_display_tag_label` 输出中文标签（不再泄漏 `spelling` 等英文 `error_type`）与 `mistake_summary_text` 词义/短句映射，实测短词条行高降至 36px；`library.rs` 错题标签同样改用中文标签与 `Processing` 替代浅黄 `TagColor::Warning`（浅色文字对比度优化，见互链 [扩展词典标签与词形笔记](2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md)）。
4. **清除英文 slug、重复等级后缀与中文释义干扰项去重**：`crates/core/src/profile.rs` 新增 `goal_tag_label_zh` 与 `StageProfile::default_wordbook_title_zh`，消除引导第 2/3 步、课程卡与背词书卡上的原始 slug；`views/common.rs::format_wordbook_option_label` 仅在标题未包含对应等级范围时追加后缀。`crates/core/src/lexicon.rs` 新增 `zh_meanings_overlap`（剥离词性与括号注释后按分义项子串及实词二元 CJK bigram 判重）；`crates/core/src/warmup.rs` 与 `crates/app/src/wordbook_study.rs` 改为确定性洗牌候选池 + 两阶段去重（先语义判重，不足 4 项再退回精确字符串去重），消除 `habit` 选项中同时出现「日常安排」与「日程；安排」的问题。 此后进一步补上热身卡片脏元数据与选项语言一致性防线（详见主规格 `desktop-ui-workflows` 与 `v14_ui_polish_and_example_lookup` 测试）：`extract_warmup_card_meta` 的 `meaning_zh` 在 `card.back`/`item.translation`/`lexicon.zh_meaning` 中优先选含中文的候选（防止个别词卡 `back` 误存英英释义导致英文选项配中文干扰项），`item.note` 仅在非音标格式、不含 CJK 且 ≥2 词时才作 `example_en`，`cloze_example` 必须含 `____`；`build_choice_data` 的三个干扰池统一按 `has_cjk(t) == word_answer_is_zh` 预过滤（Pass 1/Pass 2 共用），保证选项绝不中英混排。
5. **音标工作台首屏密度与难点开关辨识度打磨**：`views/phonetics_diagrams.rs` 将非紧凑模式口腔剖面图从 `260×190` 等比收紧至 `216×158`；`views/phonetics.rs` 收紧详情卡纵向间距与例词行高以在默认 `860px` 窗口高度内完整呈现「示范例词（点击发音）」，并将「高亮中国学习者高频难点」由低调的 `CheckableTag` 替换为带边框高亮、显式 `Switch` 与「已开启 / 点击开启」状态徽标的复合开关（避免嵌套 `on_press` 导致双触发）。

## 关键不变量与边界

- **无 Schema 变更与数据隔离**：热力图、跟读统计与每日目标完全（must）基于既有 20 张表聚合（不新增统计表；现行 schema 为 v6、20 表不变：v5 扩 TTS 列、v6 扩 `learner_profile` 三偏好列，见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../../implemented/architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)）；麦克风设备 ID 绝不（never）进入 `user-data.db` 或导出 JSON，保持与 [多源错题自动归因、跨天回炉与离线影子跟读](../../implemented/feature/2026-12-26-mistake-attribution-and-shadowing.md) 及 [离线 48 音标、真人音素包与最小对立对辨音](../../implemented/feature/2026-12-26-offline-phonetics-and-minimal-pairs.md) 一致的模块与存储边界。
- **非阻塞与过期响应隔离**：快速查词的词典/CMUdict/短语检索与词态落库必须（must）运行在 `spawn_blocking` 中，UI 仅接受匹配最新 `request_seq` 的 `AppEvent::QuickDictReady` 结果。
- **Rune 弹性布局与文本折行不变量**：Rune 的 `flex-shrink` 默认为 `0`、`flex-basis` 默认为 `auto`，且 `text(...).wrap()` 按**文本元素自身宽度**折行；因此横向 `row()` 内的长文本容器必须带 `.grow(1.0).flex_basis(0.0).shrink().min_w(0.0)`、固定宽度的右侧按钮/徽章兄弟必须 `.shrink_by(0.0)`，且 `text(...)` 自身须 `.w_full()`（或 `.min_w(0.0).shrink_by(1.0)`），否则文本会按未折行整句宽度排版并穿透卡片边界、叠到相邻按钮上（分级精读简介与图例、弹窗标签行、热身选项与错题长句均已按此修复并用 `v14`/`v13` 的几何矩形断言覆盖）。
- **快捷键防冲突**：当快速查词抽屉打开时，除 `Ctrl+K`/`Cmd+K` 与 `Esc` 外，`handle_global_key` 必须（must）直接返回 `false`，禁止触发背景页的 `Space`、`1-4`、`R`、`B` 等单键快捷键。

## Alternatives considered

- **为学习活跃热力图新增 `daily_activity_log` 汇总表并升级至 SQLite v5** — 最强论据是查询 O(天数) 恒定，且能精确记录每次打开应用的累计停留秒数；但需要新增迁移脚本、备份回滚与导入导出兼容字段，而个人桌面库在数千至数万条记录量级下纯内存聚合耗时低于数毫秒，且现存 `reviews`、`speaking_sessions`、`shadowing_attempts`、`unit_progress` 已覆盖核心学习动作。因此保持 Schema v4 零变更。
- **使用内联弹出层或跳页至「分级精读」实现全局查词** — 最强论据是不引入 `Drawer` 覆盖层与焦点管理；但跳页会打断当前复习/背词/跟读上下文，内联面板也容易挤压主内容宽度。最终采用 `antd_rune::Drawer` 右侧抽屉，并借助 `focus_when_shown` 与 `keyboard(true)` 处理键盘进出与焦点归还。
- **引入中文分词/向量嵌入模型做选项干扰项语义去重** — 最强论据是能识别无共享字词的近义词（如「购买」与「买进」）；但会增加模型体积与外部依赖，违背零重依赖离线启动目标。最终采用轻量纯规则的 `zh_meanings_overlap`（词性剥离 + 分义项包含 + 实词 CJK bigram），精确拦截「日常安排 / 日程；安排」「计划 / 计划；打算」等高频重叠。
- **直接依赖 `CheckableTag` 改背景色强化音标难点开关** — 最强论据是代码改动最小；但未勾选态与普通静态标签几乎无异，学习者仍难识别其可点击性。改为带边框 `Switch` + 「已开启 / 点击开启」徽标的显式开关。

## Consequences

- **收益**：随时随地可通过 `Ctrl+K` 或侧边栏离线查词并衔接发音、四态追踪、FSRS 复习与跟读对比；「学习成长」去除了冗余 KPI 与孤立标题，补齐近 12 周矢量活跃热力图、48 音标与跟读统计；「学习」首页形成每日目标与错题回炉闭环；全站消除原始英文 slug 与重复词书等级后缀；背词书与热身选义不再出现明显重叠干扰项；麦克风设置集中且可与跟读台共享；音标页首屏信息更完整、`README.md` 与现状对齐。
- **代价与已知上限**：`daily_goal_progress` 的今日时长是基于复习耗时、`speaking_sessions`、`shadowing_attempts` 与单元进度的启发式估算而非精确前台计时；热力图、每日目标与跟读近 7 日在 App 中已改为按本机时区偏移 + 画像 `day_rollover_hour`（默认凌晨 4 点）学习日分桶（纯函数保留 `DayBoundary` 参数与 `DayBoundary::UTC` 默认包装，见互链 v6 笔记）；选项文本清洗与干扰项反蒙题分桶（后续实机反馈升级）：旧 `wordbook_study::short_meaning` 只按 28 字符截断加省略号，且直接暴露原始 `zh_meaning` 里的 `n.` 前缀，导致 `way` 出现 28 字长选项对 `去`/`小的` 的明显规律；现 `short_meaning` 已删除，词书与热身选义统一调用 `english_core::quiz_gloss_zh`（第一词性分组、去前缀/方括号注记、义项子串与语义去重后最多取 2 项 `、` 连接、≤10 字无省略号），词性与展示标签用 `primary_pos_label`/`pos_family`（优先按释义开头词性修正 ECDICT `pos` 列的次要词性如 `way` 的 `adv.`→`n.`），干扰池先按确定性种子打乱去重再按「长度差 ≤1 同词性 → 长度差 ≤2 → 长度带」分桶，语义去重逻辑不变。扩展词候选池改为按词条种子偏移取 1,200 词旋转窗口（不再固定取字母序前 160 个 `a...` 词）；词书 CEFR/词性徽章用 `subtle_tag_pill`，选项改为防溢出两列 flex 行。`zh_meanings_overlap` 仅捕获字面与二元字重叠的近义项，无法拦截完全无共同汉字的近义词；`list_all_shadowing_attempts()` 在启动快照中全量加载跟读元数据（不含音频文件字节）。**重访信号**：当单用户跟读记录突破数万条影响快照耗时、用户明确需要按本地时区划定热力图日界或要求精确前台学习时长计时器时重访。

## Verification

补充验证（紧凑错题卡与热身清洗）：`cargo test -p english-core --test warmup_meta_and_choice_consistency`（脏 `back`/音标 `note` 清洗与同语言选项池）、`v13_compact_mistakes`（实测短错题行高 `[36, 36, 36, 36]`）与 `v14_ui_polish_and_example_lookup` 全绿。

- `cargo test --workspace`（`CARGO_TARGET_DIR=E:\cargo-target-engez`）全量通过且零警告（`148 passed; 0 failed; 1 ignored`，忽略项为 `demo_seed`）：
  - `english-core` 单元测试（`56 passed`）：覆盖 `goal_tag_label_zh` 与 `StageProfile::default_wordbook_title_zh`、`zh_meanings_overlap` 中文近义重叠判定、`search_phrases` 三级排序与词形匹配、`lookup_cmu_pronunciation` GA 近似音标与重音模式、12 周活跃热力图四源聚合/未来日留空/分位等级、`compute_shadowing_summary` 与 `compute_daily_goal_progress`。
  - `crates/storage/tests/storage_v4_mistakes_shadowing.rs`（`4 passed`）：验证 `list_all_shadowing_attempts()` 返回完整 DESC 列表（15 条），表数维持 20 张（测试中的 `SCHEMA_VERSION` 断言已随批次更新至现行值，当时为 `4`，现行 v6）。
  - `crates/app` 单元测试（`2 passed`）：新增 `habit_choices_never_pair_overlapping_routine_and_schedule_glosses`，验证 `habit` 在 `a2-daily` + 内置词典下生成 4 个互不重叠选项且不会同时出现「日常安排」与「日程；安排」。
  - `crates/app/tests/v5_quick_dict_heatmap_polish.rs`（`3 passed`）：覆盖 `Ctrl+K` / `Esc` 快捷键与背景快捷键隔离、精确词/词形变化/短语/未命中快速查词、过期 `request_seq` 丢弃、LingQ 四态切换与入 FSRS 队列、送去跟读对比跨页跳转、12 周热力图四源聚合与深浅色画布渲染、集中麦克风设置仅落 `config.toml` 且不入备份 JSON、引导页/首页/背词书/学习成长/设置/音标/跟读全页面无头渲染，以及 `rune::Runtime` 无头布局回归测试（校验 `quick-dict-drawer/mask` 与 `quick-dict-drawer` 均位于 `44px` 标题栏下方、切换 `zzzzzz` → `pay by card` 无任何 `exiting` 残影节点、且精确匹配短语不重复显示）。
- `CARGO_TARGET_DIR=E:\cargo-target-engez cargo build -p english-app --bin english-studio` 编译通过且零警告，生成最新 `E:\cargo-target-engez\debug\english-studio.exe`。
- Agent Notes 三线门禁（`verify-agent-note-tree.ts`、`verify-agent-note-format.ts`、`verify-archived-agent-notes.ts`）通过（`ok: 4 note(s) tree and relative links verified`、`ok: 4 note(s) verified`、`ok: 0 archived note(s) verified`）。
