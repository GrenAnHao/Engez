# Delta Spec: offline-lexicon-and-wordbooks

## MODIFIED Requirements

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

### Requirement: Out-of-the-box graded wordbooks
系统 SHALL 内置 **9 本**开箱即用词书：原有 6 本分级/主题词书（生存 A1、日常 A2、中级 B1、四六级高频 B2、雅思 B2–C1、职场技术 B1–C1）以及 3 本基于 ECDICT 真实考试 `tag` 扩充的考试核心词书（四级核心 `cet4-core`、六级核心 `cet6-core`、考研核心 `ky-core`），每本扩充词表约 1,000–2,500 词（三本考试词书目标容量约 `2,000` 词）并接入每日新词批次与 FSRS 复习。三本新考试词书的扩充词条 MUST 来自扩展词典中 `tag` 以空格分隔词元包含对应考试标签（`cet4`/`cet6`/`ky`）的词条，按词频排名靠前优先选取；种子入库对 `wordbooks` 与 `wordbook_words` 使用幂等 `INSERT OR IGNORE`，不得覆盖或清空已有用户词态。

#### Scenario: Exam wordbooks are populated with genuinely exam-tagged words and preserve user word states on reseed
- **WHEN** 数据库完成种子导入后加载 `cet4-core`、`cet6-core` 与 `ky-core` 三本考试词书的扩充词表（每本取前数百个词校验），随后修改若干用户词态并再次调用 `seed_builtin_assets`
- **THEN** 三本词书均存在且词数在目标容量内，抽样的扩充词条在扩展词典中的 `tag` 分别包含 `cet4`/`cet6`/`ky`，再次执行种子后词书数量保持 `9` 且用户词态不被重置

#### Scenario: Enrolling in a wordbook serves daily new words immediately
- **WHEN** a learner selects a graded wordbook and sets a daily new-word target
- **THEN** the Wordbook practice mode immediately presents new words with definitions, example sentences, pronunciation playback, and one-click `认识` (`Known`) or `加入复习` (`Learning` + FSRS card) actions
