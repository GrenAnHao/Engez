# Proposal

## Why

四级、六级、考研三本基于真实考试标签扩充的词书目前固定每本截取前 `2,000` 个高频词，考纲内的中低频词（四级完整标签共 **3,846** 词、六级 **5,406** 词、考研 **4,801** 词）无法纳入词书背诵，而复习笔记已把「核心 2,000 / 完整考纲」切换列为明确重访信号。同时扩展词库中有 **1,381** 个词条带有来自课程/剧本的真实英文例句，但其中只有 **1,060** 个（**76.76%**）带中文译文，其余 **321** 个（英文-only，对应仅 **110 个不同英文原句**）在查词、背词与快速查词时缺少中文解释；此外 `README.md` 目录结构说明第 72 行仍把扩展词库写成旧的 `29,106`（与实际及第 37 行的 `29,146` 不一致）。公开审计 Issue [GrenAnHao/Engez#2](https://github.com/GrenAnHao/Engez/issues/2) 已将「完整考纲切换与例句译文」列为产品方向，用户要求在无 schema 升级、不丢词态进度、不运行时乱翻的前提下一次补齐。

## What Changes

- **三本考试词书支持「核心 2,000（默认）/ 完整考纲」切换（容量与标签实测值）**：
  - 三本考试词书 `cet4-core`（四级，`cet4` 标签）、`cet6-core`（六级，`cet6` 标签）、`ky-core`（考研，`ky` 标签）各自独立支持两种范围：默认 `核心 2,000`（每本恰好 **2,000** 词，与现行输出逐词一致）与 `完整考纲`（按实测标签词元匹配扩展词库后分别为 **`cet4-core` 3,846 词、`cet6-core` 5,406 词、`ky-core` 4,801 词**；`tag` 按空白分隔词元精确匹配复用 `entry_has_tag` 规则，禁止子串误判）。
  - 选词顺序保持现有规则：每本先放 60 个精选种子 `lemmas`（去重小写保序），再从扩展词库其余带对应标签词条中按 `(freq_rank 非正或缺失记 999_999, lemma 字母序)` 升序补齐至上限（完整范围上限取不截断全池）。实测并已用 Rust 验证：**核心 2,000 严格是完整词表的前缀**（前 2,000 个位置与 `ord` 完全一致），三本词书完整列表无重复且 **100% 词条带对应官方考试标签**。原有其余 6 本分级/主题词书容量、成员与顺序完全不变。
  - **安全重展开 `wordbook_words` 与词态保护（实测源码后拍板）**：不升级 SQLite 结构版本、不改表结构。词表关联同步在单个 SQLite 事务内完成：对 `wordbooks` 只用既有 `INSERT OR IGNORE`（绝不 `INSERT OR REPLACE` 或删除词书行，避免 `ON DELETE CASCADE` 清空关联）；添加新词条只用 `INSERT OR IGNORE INTO wordbook_words`（绝不先按词书无条件 `DELETE` 清空再插）；当从完整范围切回较窄的核心范围时，仅为使词书进度总数与新词批次真正反映当前范围，在同一事务内用临时目标词表反连接删除「该考试词书内且不在目标词表内」的多余关联行（其他仍在范围内的既有行原样保留），非考试 6 本词书绝不执行任何删除；最后把 `wordbooks.word_count` 更新为该词书实际 `COUNT(*)`。用户词态表（按 `lemma` 独立主键、无外键指向词表关联）中的熟悉度状态、`seen_count`/`lookup_count`、关联的词条/卡片/复习记录**一律不删除、不重置、不回滚**：从核心切完整再切回核心后，已标认识的词即使再次关联回来也不会作为 `new` 新词重复出现。相同范围重复执行幂等（新增 0 行、删除 0 行、`wordbook_words_inserted` 保持 0）。默认种子入口仍以核心 2,000 为默认，应用启动种子按本机配置范围对三本考试词书做精确对齐。
- **范围切换的非阻塞 UI 与偏好持久化（只进 `config.toml`，不进库/备份）**：
  - 在「专项练 → 背词书」词书选择区提供范围开关：当选中 `cet4-core`/`cet6-core`/`ky-core` 任一本时，展示「核心 2,000」与「完整考纲（3,846 / 5,406 / 4,801 词）」切换控件与当前范围徽标（三本各自独立记忆选择，非考试词书不显示该开关且不受其影响）。切换在 `spawn_blocking` 后台执行，期间控件显示加载态防重入，完成后非阻塞刷新词书列表 `word_count`、词书进度与新词批次；快速连续点击采用串行化执行与单调请求序号守卫（last-request-wins），乱序晚到事件不能回滚较新的范围；失败时不改变已持久化状态、回滚乐观内存范围并给出可重试错误提示，全程 UI 线程零 SQLite/文件写阻塞。切换词书范围本身不改变 `active_wordbook_id` 学习画像设置。
  - 选择结果持久化到本机 `config.toml` 的非凭据偏好节 `[study.exam_wordbook_scope]`（键为词书 slug，值为 `"core"` 或 `"full"`），缺失或非法值回退 `"core"` 默认。写入**直接复用第二批 BUG-4（[PR #4](https://github.com/GrenAnHao/Engez/pull/4)，前置先合入 `main`）已在 `english-ai` 落地的 `english_ai::update_config_toml`**（进程内唯一共享锁、根 table 闭包、`0o600` 临时文件原子替换、非空损坏 TOML 拒绝覆盖）在锁内只改目标节目标键完成，不新建第二把锁也不自建新写函数，完整保留 `[ai]` 的 `api_key`/`base_url`/`model` 等全部键、`[audio]` 与其他自定义节键。写入值不含机器路径、不含任何凭据；**绝不写入 SQLite 任何表、不出现在导出的 JSON 或 ZIP `backup.json` 中**（跨机恢复个人备份也不会覆盖本机这一界面范围偏好）。应用启动在首次生成词书快照/新词批次前读取该配置并对齐三本考试词书成员，重启后选择与词数保持一致。
- **扩展英文例句的中文译文回填（经核对课程译文 + 静态人工审核映射表，绝不运行时机器乱翻）**：
  - 打包新增静态审核译文映射资产 `assets/lexicon/example_translations.json`（JSON 对象：规范化空白后的英文原句 → 人工撰写/审核的中文译文），用 `include_str!` 嵌入二进制并以 `OnceLock` 懒加载一次；键**按英文例句原文（规范化空白）索引而非按词根索引**，从数据结构上保证「中文译文一定对应上方展示的这句英文原文」。同时构建「内置双语课程行与剧本开场双语对」的**精确英文句 → 课程原译文**映射用于按句回填。扩展词库加载逻辑保持**英文例句选择与 29,146 行 9 列 `ecdict_core.tsv.gz` 完全不变**（不重生成 gzip、不改列数、不改文件大小与哈希），只在 `example_en` 已确定后按「已有课程双语译文 → 相同英文句的精确课程译文 → 静态审核映射表同句译文」顺序填充 `example_zh`（过滤空白串），未命中保持 `None`；核心 510 个人工双语例句永不被覆盖。
  - 修复 `seeds.rs` 现有 `enrich_lexicon_entry_meta` 独立填充 `example_en` 与 `example_zh` 的潜在错配隐患：若数据库核心词条已有自己的英文例句但缺译文，只有当它的英文例句与扩展层英文例句为同一句原文时才允许借用扩展层译文，否则保持 `example_zh = None`（或连同英文例句一起成套补齐），确保全链路中文译文与英文原句严格同句配对。
  - 覆盖目标与验收下限（基于 Rust 实测基线）：补齐当前实际被引用的全部 **110 个不同英文-only 句子**（静态映射表计划收录 110 条、测试下限 `≥ 100` 条且孤儿键数为 0），使带英文例句扩展词条的中文译文覆盖率从基线 `1,060 / 1,381 = 76.76%` 提升至预期 **100%（1,381 / 1,381）**；测试硬断言下限为：带英文例句扩展词条的中文译文覆盖率 **≥ 95%**，且其中带有效词频排名（`freq_rank` 非空）子集的译文覆盖率同样 **≥ 95%**（基线 `1,021 / 1,330 = 76.77%`，预期 100% = 1,330 / 1,330）；映射表内每条中文译文非空、含中文字符、键都是扩展词库实际使用的英文例句原文，且 JSON 无重复键。完全不联网、无需 API Key、零运行时机器翻译。
  - UI 命中才显示中文行、未命中只显示英文：查词弹窗（`word_lookup.rs`）、背词书词卡（`wordbook.rs`）与快速查词抽屉（`quick_dict.rs`）在词条存在非空中文例句译文（或查词弹窗已有的同句课程/材料精确译文回退）时展示中文行，缺失或空白时**只展示英文例句、不渲染空白或占位中文行**（补齐 `wordbook.rs` 与 `quick_dict.rs` 对空白字符串的过滤）。查询实测英文-only 例句的代表词（如 `menu`、`cash`、`latte`、`receipt`、`peanut` 等）后中文行直接出现。
- **文档与笔记一致性修正**：修正 `README.md` 第 72 行 `29,106` → `29,146`（与第 37 行及实测行数统一），同步第 37–38 行扩展词库例句译文说明与三本考试词书「核心 2,000（默认）/ 完整考纲」容量表述；更新 `views/wordbook.rs` 副标题中「扩充至 1,000–2,500 词」对全 9 本的一概而论文案；在 `assets/lexicon/NOTICE.md` 补充静态审核译文来源与版权说明（句子原文来自本仓库自有剧本/课程内容，译文为随仓库人工审核资产，基础 ECDICT MIT 许可声明保持不变）；按 Agent Notes 契约新开互链笔记并原地同步现行事实、当场审计重叠笔记。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `offline-lexicon-and-wordbooks`: 更新 `Out-of-the-box graded wordbooks`（MODIFIED 原标题与全部场景）使三本考试词书从固定约 2,000 词改为支持核心 2,000（默认）与完整考纲（3,846/5,406/4,801 词）双范围并保留安全幂等同步、词态与学习进度保护；新增范围切换的非阻塞 UI/串行守卫行为、仅存本机配置且不进出库备份的原子持久化契约，以及扩展英文例句中文译文的审核来源/精确同句配对/离线回填与 UI 命中显示规则和覆盖率下限要求。（已核对主 spec：`desktop-ui-workflows` 不含词书 Requirement，词书与例句展示契约均在 `offline-lexicon-and-wordbooks`，故只改这一个真实能力路径，不做无关扩张。）

## Impact

- **`crates/core`**：新增纯领域模块（如 `crates/core/src/exam_wordbook.rs`）定义 `ExamWordbookScope { Core, Full }`（默认 `Core`，`"core"`/`"full"` 序列化与容错解析）、三本考试词书 slug 与标签映射（`cet4-core→cet4`、`cet6-core→cet6`、`ky-core→ky`）、精确核心容量常量 `2_000` 与实测完整容量常量 `3_846`/`5_406`/`4_801`（供 UI 文案 O(1) 读取、不在渲染中展开 29k 词表）、类型别名 `ExamWordbookScopes = BTreeMap<String, ExamWordbookScope>` 及纯转换/默认值辅助函数；`lib.rs` 导出。不加 `toml` 依赖、不改 `Cargo.toml`。
- **`crates/ai`**（零新增依赖、不依赖 `english-core`）：前置 PR #4 已合入 `main`，直接复用其已落地的 `english_ai::update_config_toml` 根 table 闭包入口写 `[study.exam_wordbook_scope]`（不新增配置写函数、不建第二把锁）；仅在 `crates/ai/src/config.rs` 新增纯只读辅助 `read_config_string_subtable` 并在 `lib.rs` 导出，附跨节并发写与损坏 TOML 拒绝覆盖测试。
- **`crates/storage`**：`seeds.rs` 新增 `example_translations` 静态映射与精确课程句译文映射，`parse_extended_lexicon` 按同句回填非空 `example_zh`，修复 `enrich_lexicon_entry_meta` 的同句配对守卫；新增 `expanded_wordbook_lemmas_for_scope(wb, scope)` 并让原 `expanded_wordbook_lemmas(wb)` 委托默认核心范围（签名向后兼容）；`v2.rs` 新增带考试范围映射的种子接口（原 `seed_builtin_assets` 保持签名并委托默认核心范围）与考试词书范围单事务重对齐接口（`INSERT OR IGNORE` 添加 + 临时表反连接只删越界关联 + 实际 `COUNT(*)` 更新 `word_count`，临时表 `WITHOUT ROWID` 避免 SQL 变量上限），`SeedReport` 增加 `wordbook_words_pruned` 计数字段（含 `Default`）。`SCHEMA_VERSION` 与数据库表结构不改。
- **资产**：新增 `assets/lexicon/example_translations.json`（人工撰写/审核的中文译文，键为当前英文-only 例句规范化原文；目标 110 条覆盖当前全部 110 个不同英文-only 句子，测试下限 ≥100 条）；`assets/lexicon/ecdict_core.tsv.gz` 与 `core_lexicon.json` 字节不变；更新 `assets/lexicon/NOTICE.md` 来源说明。可新增一个只读校验脚本 `scripts/verify_example_translations.py`（列出当前未覆盖的英文-only 句与键合法性）辅助人工维护（不接入运行时）。
- **`crates/app`**：`state_v2.rs`（或新 `state_wordbook.rs` 模块）新增 `set_exam_wordbook_scope` 与串行 `tokio::sync::Mutex` 锁、单调 `req_seq`、应用状态字段（本机选择映射、已持久化基线映射、应用中标志、序号）；`AppState::build` 从 `paths.config_path` 读取保存的范围初始化内存；`refresh_all` 首次种子改调带范围参数的种子接口（在 `list_wordbooks`/`wordbook_progress`/`wordbook_next_new_words` 之前完成对齐）；`events.rs` 新增携带 `req_seq` 与结果的 `AppEvent::ExamWordbookScopeApplied` 并在 `state.rs::apply_event` 做最新序号守卫、更新 `wordbooks`/`active_wordbook_progress`/`active_wordbook_batch`/范围映射并 toast；`views/wordbook.rs` 增加考试词书范围切换行与卡片范围徽标、过滤空白中文译文、更新副标题；`views/quick_dict.rs` 增加中文译文非空过滤；`word_lookup.rs` 保持现有 `entry.example_zh` 优先逻辑（因回填后已有 `Some` 译文直接命中）。
- **测试、文档与规格**：更新/新增 `english-core`、`english-ai`、`english-storage`（含 SQLite 事务内词态/卡片/复习零丢失、双向往返与幂等、精确词数、同句配对与覆盖率硬断言）与 `english-app`（含无头 UI 渲染命中/未命中与开关 key、后台切换泵事件与快速连点最新获胜、`config.toml` 重启恢复、JSON/ZIP 备份与 SQLite 零泄漏、损坏配置保护）测试；修正 `README.md` 数字与容量/译文说明；同步 `2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md` 笔记非 Decision 现行事实并新开互链笔记、当场审计 `config.toml` 相关活跃笔记；实施完成后同步 `openspec/specs/offline-lexicon-and-wordbooks/spec.md` 并归档。
