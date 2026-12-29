# offline-lexicon-and-wordbooks Specification

## Purpose
Provides zero-setup offline English-Chinese word lookups, optional external ECDICT dictionary attachment, automatic LingQ-style word familiarity tracking with vocabulary estimation, and ready-to-study graded wordbooks linked to spaced repetition.

## Requirements

### Requirement: Bundled compact offline lexicon
系统 SHALL 提供免配置的离线英汉词典：包含带双语例句的精选核心词库（约 510 词，存于 SQLite `lexicon_entries`）以及随二进制打包的高频与考试扩展词典（约 2.9 万词，gzip 压缩 9 列 TSV，前 7 列保持原序、第 8 列 `tag` 考试标签与第 9 列 `exchange` 词形变化串）。`LexiconEntry` 携带 `tag` 与 `exchange` 可选字段（`#[serde(default)]` 向后兼容），并为扩展词条提供基于内置课程/对话原句索引的上下文例句（命中时填充 `example_en`/`example_zh`）。快速查词卡片 MUST 在词条带有考试标签时显示对应标签徽章（如 `CET-4`/`CET-6`/`考研`），并在存在常用词形变化时展示词形信息；`tag`/`exchange` 属于内存内置静态数据，MUST NOT 要求为内置扩展词典升级 SQLite 表结构。

#### Scenario: Instant offline lookup without API key or network
- **WHEN** a learner clicks an English word while offline and without an AI API key
- **THEN** the system resolves and displays the word's phonetic symbol, part of speech, Chinese meaning, and CEFR tag from the local lexicon

#### Scenario:  Inflected word normalization matches base entry
- **WHEN** a learner clicks an inflected form such as `studies`, `running`, or `went`
- **THEN** the system normalizes the token to its base form (`study`, `run`, `go`) and returns the corresponding lexicon entry when an exact surface match is absent

#### Scenario: Exam tags and exchange forms enrich extended entries and lookup card badges
- **WHEN** 在离线状态点击扩展词典中的一个带 `cet4`/`cet6` 标签且含 `exchange` 词形变化的词（如 `abandon`）查看词条详情
- **THEN** 返回的 `LexiconEntry` 的 `tag` 含对应考试标签、`exchange` 非空且解析函数能提取过去式/过去分词等键值对，查词卡片显示对应的考试标签徽章文本（如 `CET-4`），且无需联网或 API Key

### Requirement: Optional external ECDICT attachment
The system SHALL allow learners to attach an existing external ECDICT SQLite database from Settings and query it seamlessly as a read-only fallback whenever a word is missing from the compact built-in lexicon.

#### Scenario: Attaching valid external dictionary expands coverage
- **WHEN** a learner selects a valid external ECDICT SQLite file in Settings
- **THEN** the system validates its readable dictionary schema, saves the path in local settings, and resolves rare words missing from the built-in lexicon from that external database

#### Scenario: Invalid external dictionary shows clear error
- **WHEN** a learner selects a file that is missing or lacks the expected dictionary columns
- **THEN** the system rejects the attachment with an actionable error message and continues using the built-in lexicon safely

### Requirement: Word familiarity state machine and vocabulary estimation
The system SHALL track per-word familiarity states (`New`, `Learning`, `Known`, `Ignored`) independently across all reading texts and compute an estimated active vocabulary count from known and learning entries.

#### Scenario: Clicking a word updates state and highlights across texts
- **WHEN** a learner marks `deliberate` as `Learning` in one lesson and opens another lesson containing `deliberate`
- **THEN** the system displays `deliberate` with the learning highlight color in both lessons and increments the learner's tracked vocabulary statistics

#### Scenario: Adding word to spaced repetition creates card cleanly
- **WHEN** a learner clicks "加入复习" inside a word lookup card
- **THEN** the system marks the word as `Learning` and creates or reuses a corresponding FSRS `word` review card without creating duplicates

### Requirement: Out-of-the-box graded wordbooks
系统 SHALL 内置 **9 本**开箱即用词书：原有 6 本分级/主题词书（生存 A1、日常 A2、中级 B1、四六级高频 B2、雅思 B2–C1、职场技术 B1–C1）以及 3 本基于 ECDICT 真实考试 `tag` 扩充的考试核心词书（四级核心 `cet4-core`、六级核心 `cet6-core`、考研核心 `ky-core`），每本扩充词表约 1,000–2,500 词（三本考试词书目标容量约 `2,000` 词）并接入每日新词批次与 FSRS 复习。三本新考试词书的扩充词条 MUST 来自扩展词典中 `tag` 以空格分隔词元包含对应考试标签（`cet4`/`cet6`/`ky`）的词条，按词频排名靠前优先选取；种子入库对 `wordbooks` 与 `wordbook_words` 使用幂等 `INSERT OR IGNORE`，不得覆盖或清空已有用户词态。

#### Scenario: Exam wordbooks are populated with genuinely exam-tagged words and preserve user word states on reseed
- **WHEN** 数据库完成种子导入后加载 `cet4-core`、`cet6-core` 与 `ky-core` 三本考试词书的扩充词表（每本取前数百个词校验），随后修改若干用户词态并再次调用 `seed_builtin_assets`
- **THEN** 三本词书均存在且词数在目标容量内，抽样的扩充词条在扩展词典中的 `tag` 分别包含 `cet4`/`cet6`/`ky`，再次执行种子后词书数量保持 `9` 且用户词态不被重置

#### Scenario: Enrolling in a wordbook serves daily new words immediately
- **WHEN** a learner selects a graded wordbook and sets a daily new-word target
- **THEN** the Wordbook practice mode immediately presents new words with definitions, example sentences, pronunciation playback, and one-click `认识` (`Known`) or `加入复习` (`Learning` + FSRS card) actions

### Requirement: Hash-pinned, pre-validated, atomic ECDICT download and install
完整 ECDICT 下载 MUST 由 `english-ai` 流式下载到临时文件（支持取消、进度与字节上限，失败清理临时文件），官方与内置镜像地址 MUST 通过钉死 SHA-256 与大小校验。ZIP 解压与 `stardict` schema/词条数预校验 MUST 在独立候选文件上、不持 `Storage` 锁且不 detach/覆盖旧词典的前提下完成。全部校验通过后才在短暂持锁内执行带 `.prev` 备份回滚的原子替换，失败恢复旧文件与旧挂载且界面状态与真实挂载一致。`english-app` 运行期 MUST NOT 直接依赖 `reqwest` 或 `zip`。

#### Scenario: Official download verified by pinned SHA-256 succeeds and replaces old file
- **WHEN** 用户点击下载内置官方或默认镜像 ECDICT（或测试向本地 mock HTTP 服务请求且提供匹配的 `expected_sha256` 与大小预算）
- **THEN** 流式下载完成且 SHA-256 校验通过，候选 SQLite 先经只读校验满足最低词条数后再替换挂载；成功后目标 `ecdict.sqlite` 为新文件、旧 `.prev` 备份已清理、状态报告新词条数

#### Scenario: Hash mismatch or corrupted/invalid SQLite candidate never removes existing working ECDICT
- **WHEN** 本机已挂载一个含特定词条的可用旧 `ecdict.sqlite` 时，发生 SHA-256 不匹配、ZIP 损坏、缺少 `.sqlite`/`.db` 条目、候选非 SQLite/schema 错误、或词条数低于下限
- **THEN** 安装返回清晰错误，原有旧 `ecdict.sqlite` 文件字节保持不变，原挂载连接仍然可用（查询旧词条仍命中），无残留候选临时文件，界面回传的 `attached/path/entry_count` 与真实旧挂载一致

#### Scenario: Cancel or byte-cap abort during download or extraction leaves partial files cleaned
- **WHEN** 下载流中用户取消（取消标志置位）或下载字节数超过 `max_bytes`，或解压阶段取消标志置位/超过 `max_uncompressed_bytes`
- **THEN** 操作迅速以取消或限额错误终止，部分下载临时文件与候选临时文件被删除，原挂载词典与文件完好，UI 下载中状态复位

#### Scenario: App crate no longer directly depends on reqwest or zip in normal dependencies
- **WHEN** 审查 `crates/app/Cargo.toml` 与执行 `cargo tree -p english-app --edges normal`
- **THEN** `english-app` 普通依赖中不包含 `reqwest`、`zip` 或 `rusqlite`，`crates/app/src/` 中无 `reqwest` 或 `zip::` 直接调用；下载网络请求由 `english-ai` 完成、解压与 SQLite 安装由 `english-storage` 完成

### Requirement: Lookup example translation, in-place example token drill-down, and readable tag pills
查词弹窗在展示英文例句时 SHALL 同时展示可获得的对应中文翻译（取自 `entry.example_zh`、相同文本的内置课程行译文或材料段落译文，不编造机器翻译），并把例句拆分为可点击单词词元；点击例句中的单词 SHALL 在当前弹窗锚点原地显示该词查词结果并提供返回原词入口，不得触发嵌套浮层错位或丢失原弹窗位置。弹窗内词性、CEFR、考试标签与学习状态标签 MUST 使用高对比色并自动换行，不得与「朗读」按钮重叠或超出弹窗内容宽度。

#### Scenario: Word example displays Chinese translation and supports clicking a word inside it
- **WHEN** 用户点击正文中某个词（如 `work`）打开查词弹窗，且词条带有英文例句与中文例句译文
- **THEN** 弹窗显示该英文例句及其下方中文翻译，例句中每个单词都是可点击词元，用户点击其中另一单词（如 `sales`）时弹窗不移动锚点而是切换显示该单词的词义并出现「返回原词」按钮，点击返回后恢复原词结果

#### Scenario: Word with many exam tags wraps tag pills inside narrow popover width
- **WHEN** 用户查一个词形标签很多的词（如 `awake` 带多个四六级/考研标签），弹窗可用宽度约 320–356px
- **THEN** 标签胶囊自动换行为多行、使用高对比配色，全部位于弹窗右边界以内且不压到「朗读」按钮或其他正文文字

### Requirement: Normalized quiz glosses and length/POS-matched distractors in choice drills
词书选义与热身单词选义 SHALL 通过统一的词典释义清洗函数生成选项文本（只取第一词性分组、剥离词性前缀与学科括号注记、去重后取最多 2 个义项，总长不超过 10 字且绝不带 `...`/`…` 截断省略号）。干扰项 SHALL 优先从与目标词主词性族一致且释义长度与正确项长度接近（优先长度差 ≤1 字、再 ≤2 字及长度带内）的候选中选取，并保留语义重叠去重与确定性洗牌。词条展示的主词性标签 SHALL 优先采用释义开头的真实词性（如释义以 `n.` 开头则显示 `n.`，不被 ECDICT `pos` 列的次要词性覆盖），选项与标签在常规卡片宽度内不得横向溢出。

#### Scenario: Way with long multi-sense gloss cannot be guessed as the longest option
- **WHEN** 目标词 `way` 的词典 `zh_meaning` 是带 `n.` 前缀并含多词性多义项的长串，而候选池包含 `去`、`小的` 等极短词与长度相近的其他名词
- **THEN** 正确选项被清洗为无 `n.` 前缀、无省略号的短中文释义（如 `路、方法`），干扰项也来自长度相近的中文释义且与正确项语义不重叠，正确项不再显著长于其他选项，词条词性标签显示为 `n.`
