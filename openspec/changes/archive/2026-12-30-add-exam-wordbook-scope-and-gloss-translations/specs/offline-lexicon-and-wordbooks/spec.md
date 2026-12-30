# Spec Delta

## MODIFIED Requirements

### Requirement: Out-of-the-box graded wordbooks
系统 SHALL 内置 **9 本**开箱即用词书：6 本分级/主题词书（生存 A1、日常 A2、中级 B1、四六级高频 B2、雅思 B2–C1、职场技术 B1–C1，扩充容量与规则保持 1,000–2,500 词原状不变）与 3 本按 ECDICT 考试标签扩充的词书（四级核心 `cet4-core`、六级核心 `cet6-core`、考研核心 `ky-core`）。三本考试词书各自独立支持「核心 2,000（默认）」与「完整考纲」两种范围并接入每日新词批次与 FSRS 复习；词条 MUST 来自扩展词库中 `tag` 以空白分隔词元精确含对应标签（`cet4`/`cet6`/`ky`）的词条，先放精选种子再按词频排名靠前优先。词表关联同步 MUST 用幂等追加添加并用单事务对齐目标范围，绝不删除或重置任何用户词态、卡片与复习进度。

#### Scenario: Exam wordbooks are populated with genuinely exam-tagged words and preserve user word states on reseed
- **WHEN** 数据库完成默认种子导入后加载 `cet4-core`、`cet6-core` 与 `ky-core` 三本考试词书的默认核心扩充词表（每本取前数百个词校验），随后修改若干用户词态并再次执行默认种子导入
- **THEN** 三本词书均存在，默认核心范围每本词数为 2,000（在核心容量内），抽样与全量扩充词条的 `tag` 按词元分别包含 `cet4`/`cet6`/`ky`，再次执行相同默认种子后词书数量保持 `9`、新增词书关联为 0 且用户词态不被重置

#### Scenario: Enrolling in a wordbook serves daily new words immediately
- **WHEN** a learner selects a graded wordbook and sets a daily new-word target
- **THEN** the Wordbook practice mode immediately presents new words with definitions, example sentences, pronunciation playback, and one-click actions to mark a word as known (“认识”) or add it to spaced-repetition review (“加入复习”, marking it as learning and creating or reusing a review card)

#### Scenario: Full exam syllabus scope matches measured counts and contains core prefix
- **WHEN** 将 `cet4-core`、`cet6-core`、`ky-core` 分别切换为完整考纲范围（配置或存储层应用对应范围）后查询词书列表、词书进度总数与词书关联表
- **THEN** 三本完整考纲词书的实际关联词数分别为精确 `3,846`（四级）、`5,406`（六级）与 `4,801`（考研），词书展示的总词数与进度总数均等于该实际关联行数
- **AND** 每本完整词表均无重复词、100% 词条带对应考试标签词元，且前 2,000 个按顺序展开的词与默认核心 2,000 逐词一致

#### Scenario: Switching scopes never resets word states, cards or reviews and is idempotent
- **WHEN** 学习者在默认核心范围下把若干核心词标为认识/学习中、累计出现与查询次数并加入 FSRS 复习产生复习记录，随后将该考试词书依次切到完整考纲、切回核心 2,000、再切回完整考纲，并在每次切换后重复执行相同范围一次
- **THEN** 每次切换后词表关联行数精确等于当前范围词数（核心 2,000 或对应完整词数），重复执行相同范围时新增关联数为 0 且移除关联数为 0
- **AND** 整个过程中用户词态表的全部状态、出现/查询计数与词条、卡片、复习记录数量和内容保持不变，已被标为认识的词即使重新关联到词表也不会作为未学新词出现在新词批次中
- **AND** 其余 6 本分级/主题词书的关联词数与词条顺序不受三本考试词书范围切换影响

## ADDED Requirements

### Requirement: Exam wordbook scope switch updates views asynchronously with last-request-wins
背词书界面 SHALL 在当前选中的词书为 `cet4-core`、`cet6-core` 或 `ky-core` 之一时提供该词书「核心 2,000（默认）」与「完整考纲」范围切换控件，清晰标注完整范围词数（分别 3,846、5,406、4,801 词）并展示当前选择；三本考试词书各自记忆独立选择，非考试词书不提供该开关且不受切换影响。切换 MUST 在后台非阻塞执行并带加载/防重入状态，数据库读取与写入及配置落盘 MUST NOT 在渲染闭包或 UI 事件回调内同步执行。快速连续切换 MUST 按请求先后串行落盘并以最新一次请求为最终结果，乱序或过期完成事件不得把界面与已持久化状态回滚为旧范围；切换成功后立即刷新词书总词数、词书进度与新词批次，失败时保持已持久化状态、回滚乐观显示并给出可重试提示。切换范围本身 MUST NOT 改写当前激活词书设置或学习画像。

#### Scenario: Toggling active exam wordbook scope refreshes count, progress and batch off the UI thread
- **WHEN** 用户选中 `cet4-core` 看到默认核心 2,000，点击「完整考纲」切换控件后在后台任务执行期间尝试交互，并用后台事件泵推进直至完成
- **THEN** 切换请求派发与等待期间界面保持响应且控件展示应用中状态，完成后词书选择卡与词书进度总数显示 3,846、当前范围高亮为完整考纲，新词批次重新加载且抽样词条均含 `cet4` 标签
- **AND** 当前激活词书标识与学习画像其余字段未被该切换改写，界面展示没有永久错误横幅

#### Scenario: Rapid consecutive scope toggles converge to the last requested scope
- **WHEN** 用户在极短时间内对同一考试词书连续触发「完整考纲 → 核心 → 完整考纲」（或反向序列）多次点击，随后后台任务按序执行并完成全部事件泵送
- **THEN** 最终磁盘持久化范围、数据库词表关联词数、已确认内存范围与界面高亮全部等于最后一次请求的范围（分别为对应完整词数或精确 2,000），不存在旧范围晚到覆盖新范围的情况

#### Scenario: Scope switch failure keeps prior persisted state and offers retry
- **WHEN** 因磁盘配置文件写入失败或数据库异常导致一次范围切换失败
- **THEN** 界面解除应用中状态，当前范围显示回滚到最后一次已确认成功的范围，词表仍对应已持久化范围，并展示非阻塞、可重试的错误提示

### Requirement: Exam wordbook scope preference persists atomically in local config outside backups
三本考试词书的范围选择 SHALL 按词书标识持久化到本机 `config.toml` 配置文件的词书学习偏好子表 `[study.exam_wordbook_scope]` 中（值为 `"core"` 或 `"full"`；缺省、缺失或无法识别的值按 `"core"` 默认处理），不包含任何机器路径或凭据。写入 MUST 在进程内共享锁保护下串行执行「重新读取磁盘最新文件 → 仅修改目标节中对应词书键 → 原子替换文件」，完整保留 `[ai]` 节（含 API Key、服务地址、模型、本地转写路径等全部键）、`[audio]` 节与所有其他自定义节/键；若已有非空文件不是合法 TOML 则 MUST 报错中止且绝不覆盖原文件字节。该偏好 SHALL 在下次启动首次生成词书快照与新词批次前读取并应用；MUST NOT 写入 SQLite 任何表，也 MUST NOT 出现在个人 JSON 备份或完整 ZIP 内 `backup.json` 中；跨机导入备份 MUST NOT 改动本机该偏好。

#### Scenario: Scope preference survives restart and applies before initial batch load
- **WHEN** 用户把 `cet6-core` 切为完整考纲（5,406 词）、保持 `cet4-core` 为默认核心 2,000，完全退出应用并在同一数据目录重新打开
- **THEN** 启动后词书列表中 `cet6-core` 词数为 5,406 且其进度与新词批次按完整范围加载，`cet4-core` 仍为 2,000，两本选择的持久化互不串扰

#### Scenario: Config patch preserves AI credentials, audio settings and unrelated sections
- **WHEN** 本机 `config.toml` 已含 `[ai]` 的 `api_key`、`base_url`、`model`、`whisper_cpp_bin` 与自定义键、`[audio]` 设备设置及额外自定义节，此时多次切换考试词书范围并与其他走同一共享锁的原子配置更新并发执行
- **THEN** 最终 `config.toml` 是合法 TOML，`[study.exam_wordbook_scope]` 反映最新选择，而 `[ai]`、`[audio]` 与自定义节中的所有原有键和值逐一保持不变，且配置文本不含新增机器绝对路径

#### Scenario: Corrupted non-empty config file is never clobbered by scope persistence
- **WHEN** 磁盘上的 `config.toml` 被预先写入内容损坏的 TOML 文本（非空且无法解析），此时触发一次词书范围切换或配置节更新
- **THEN** 原子更新返回错误且不修改磁盘上的原文件字节内容、不残留临时替换文件，数据库中的词书范围不因配置失败而被单边改写

#### Scenario: Scope preference is excluded from SQLite tables and JSON or ZIP backups
- **WHEN** 用户将某本考试词书范围设为非默认选择后，查询 SQLite 各表内容、导出个人 JSON 备份并导出完整 ZIP 读取其中 `backup.json` 文本，再向另一目录的数据库导入该备份
- **THEN** SQLite 表结构无需为本偏好新增任何表或列，JSON 备份与 ZIP 内 `backup.json` 文本均不包含 `exam_wordbook_scope` 键或字符串，跨机导入备份不改变导入目标机器原有的词书范围偏好选择

### Requirement: Reviewed Chinese translations backfill extended English examples offline with exact pairing
系统 SHALL 为带英文例句的内置扩展词条提供经核对来源的中文例句译文，来源仅限两类离线静态数据：① 与展示英文原句相同的内置双语课程行/剧本开场原译文；② 编译期打包进二进制的静态人工审核译文映射表（按规范化空白后的英文例句原文为键、对应审核中文译文为值）。回填 MUST 只填充中文例句译文而不改变原有英文例句选择结果，绝不调用运行时机器翻译、网络接口或 AI 生成译文，绝不写入 SQLite 静态词典列。中文译文 MUST 与它所属的那句英文原文严格配对：扩展层补齐译文字段或从扩展表丰富词条时，若词条已有不同的英文例句原文，MUST NOT 借用另一句英文的译文；原 510 个精选核心双语例句不被覆盖，译文空白视为无译文。

#### Scenario: Extended entry with known English-only curriculum example receives its matching reviewed translation
- **WHEN** 在完全离线且未配置任何 API Key 的环境查询扩展词条 `menu` 或 `cash`（其内置英文例句分别为角色扮演原句 `Could we see the menu for one more minute?` 与 `Can I pay with cash?`）
- **THEN** 返回词条的英文例句保持原句不变，中文例句译文非空、含中文字符且是对应这句英文原文的审核译文，整个查询过程不发起任何网络请求

#### Scenario: Enrichment never pairs a translation from a different English sentence
- **WHEN** 一个来自数据库的词条例目带有自定义英文例句（不同于该词在扩展词库中的例句）且缺少中文译文，执行扩展元数据丰富流程
- **THEN** 若两句英文原文规范化后不相同，该词条仍保持其自定义英文例句且中文译文保持缺省（绝不贴上另一句的译文）；若两句英文原文相同且扩展表有对应译文，则补入该同句译文；若词条原本没有英文例句，则英文例句与译文成套一并补齐

#### Scenario: Original core curated bilingual examples and packaged TSV remain unchanged
- **WHEN** 比对回填前后内置精选核心词库的词条例句与打包扩展词库压缩资源文件字节
- **THEN** 核心精选双语词条的人工例句与译文未被改写，扩展词库压缩资源仍为原 9 列格式与原文件字节（不因回填译文而重新压缩生成）

### Requirement: Extended example Chinese lines render only on verified hit with coverage floor
查词弹窗、背词书词卡与快速查词结果在展示词条英文例句时，当存在非空且已核对配对的对应中文译文（词条译文或同句课程/材料译文回退）SHALL 显示中文例句行；当译文缺失或仅为空白且所有同句回退均无命中时，MUST 只显示英文例句，不得渲染空白、占位或编造的机器中文行。随二进制打包的审核译文映射表 MUST 至少包含 100 条译文（当前基线对应 110 个不同英文-only 原句）、无重复键且每条键为扩展词库实际使用的英文例句原文、值为含中文字符的非空译文；带英文例句的扩展词条中具备非空中文译文的词条比例 MUST 不低于 95%，其中带词频排名子集的中文译文比例也 MUST 不低于 95%。

#### Scenario: Lookup popover and wordbook card render Chinese line on hit and English-only on miss
- **WHEN** 打开查词弹窗或背词书词卡查看一个已命中审核译文映射表的扩展词（如 `menu` 或 `latte`），随后构造展示一个英文例句在映射表、课程译文与材料译文中均无对应中文的测试词条（英文句使用不会命中内置课程的唯一测试句）
- **THEN** 命中时查词弹窗存在中文例句元素、背词书词卡存在对应中文例句元素且文本等于该句译文；未命中时查词弹窗不渲染中文例句容器、背词书词卡不渲染中文例句段落，仅显示英文例句且无空白中文文本节点

#### Scenario: Reviewed translation asset and extended example coverage meet floors offline
- **WHEN** 测试加载打包的审核译文映射表并遍历内存扩展词库全部词条统计英文例句与中文例句译文覆盖情况（无需网络、数据库迁移或 API Key）
- **THEN** 映射表解析无错误、条目数不少于 100、对象键数与解析后条目数一致（无重复键），每个键都是扩展词库中实际出现的英文例句、每个值非空且包含中文字符
- **AND** 所有带英文例句的扩展词条（当前基线 1,381 个、已有译文 1,060 个即 76.76%）中具备非空中文译文的比例不低于 95%（补齐当前 110 句时达到 1,381/1,381 即 100%），且带有效词频排名的带英文例句子集（当前基线 1,330 个中 1,021 个即 76.77%）译文比例同样不低于 95%（目标 1,330/1,330 即 100%）
