# Design

## Context

以下事实均已亲自阅读源码、脚本与资产，并用真实 Rust 程序与 Python `gzip` 双重核对（测量程序在 `/tmp` 独立目录运行，未改动仓库任何文件）：

- **扩展词库与标签实测**：`assets/lexicon/ecdict_core.tsv.gz` 当前大小 **1,905,908** 字节，解压后 **29,146 行**（无表头，每行 9 列）。`english-storage` 的 `seeds::extended_lexicon()`（`OnceLock<HashMap<String, LexiconEntry>>` 懒加载内存层，`seeds.rs:283`）解析后也是 **29,146** 个词条（`parse_extended_lexicon` 在 `seeds.rs:224-263` 把 `lemma` 转小写作为键，列 8 原样填入 `tag`，列 9 填入 `exchange`）。`entry_has_tag` 定义在 `english-core`（`seeds.rs:8` 导入），对 `entry.tag` 按 `split_whitespace()` 做大小写不敏感的完整词元精确匹配。实测第 8 列含对应考试标签词元的词条数（行唯一且全为小写唯一 lemma）为：
  - `cet4`：**3,846** 词（其中 16 词无正 `freq_rank`；与 `cet6` 重叠 3,450、与 `ky` 重叠 3,425；与 510 精选核心词交集 207）；
  - `cet6`：**5,406** 词（24 词无正 `freq_rank`；与 `ky` 重叠 4,112；与 510 核心词交集 249）；
  - `ky`：**4,801** 词（2 词无正 `freq_rank`；与 510 核心词交集 275）。
  三本标签集合存在大量交叉（`cet6` 包含大量四级词），各自独立按本标签选词，互不影响对方词书。
- **种子与词书扩充现状（`seeds.rs` 与 `v2.rs`）**：
  - `crates/storage/src/seeds.rs:383-499` 的 `expanded_wordbook_lemmas(wb: &WordbookSeed) -> Vec<String>`：先把 `wb.lemmas`（三本考试词书各 60 个种子，来自 `assets/curriculum/wordbooks.json`）转小写去重保序放入 `out` 和 `seen`；随后匹配 `wb.slug` 取 `(cap, selector)`——三本考试词书（412–420 行）分别写死 `cap = 2_000` 与 `entry_has_tag(e, "cet4"/"cet6"/"ky").then(|| (0, e.freq_rank.filter(|&r| r > 0).unwrap_or(999_999)))`；原 6 本分别为 `1_000`/`1_500`/`2_000`/`2_500`/`2_500`/`1_500` cap（含各自 CEFR/桶选择器）。若 `out.len() >= cap` 直接返回，否则收集 `!seen.contains(&e.lemma)` 的候选按 `(rank_tuple, lemma)` 字典序升序排序后逐个补足至 `cap`。
  - `seed_builtin_assets` **不在 `seeds.rs`，而在 `crates/storage/src/v2.rs:130`**。其中词书段（`v2.rs:165-207`）在单个 `unchecked_transaction()` 内：对 `wordbooks` 执行 `INSERT OR IGNORE`（`id = wb.slug`），对 `expanded_wordbook_lemmas(wb)` 的 `(idx, lemma)` 执行 `INSERT OR IGNORE INTO wordbook_words (wordbook_id, lemma, ord) VALUES (?1, ?2, ?3)`，然后 `SELECT COUNT(*) FROM wordbook_words WHERE wordbook_id = ?1` 用 `UPDATE wordbooks SET word_count = ?2 WHERE id = ?1 AND word_count != ?2` 更新 `word_count`。**现有种子从不删除 `wordbook_words` 行**——因此如果只加新词条而不做精确成员对齐，用户从「核心 2,000」切到「完整」再切回「核心 2,000」时，`wordbook_words` 会停留在完整大池子，切不回 2,000！
  - `wordbook_words` 表定义（`schema.rs:137-142`）：`PRIMARY KEY (wordbook_id, lemma)`，`wordbook_id TEXT NOT NULL REFERENCES wordbooks(id) ON DELETE CASCADE`，`lemma TEXT NOT NULL`。没有任何其他表以 `wordbook_words` 为外键目标；`user_word_states`（`schema.rs:117-125`）以 `lemma TEXT PRIMARY KEY` 独立存储熟悉度状态与计数，与 `wordbook_words` 之间**没有外键约束**，只是查询时 `LEFT JOIN user_word_states u ON u.lemma = w.lemma`。
  - 查询直接基于 `wordbook_words`：`wordbook_progress`（`v2.rs:666-697`）直接对 `wordbook_words` 做 `COUNT(*)` 和 `LEFT JOIN user_word_states` 统计 `total/known/learning/ignored/remaining`；`wordbook_next_new_words`（`v2.rs:606-665`）用 `WHERE w.wordbook_id = ?1 AND (u.state IS NULL OR u.state = 'new') ORDER BY w.ord ASC LIMIT ?2` 选新词批次——核心 510 词从 `lexicon_entries` 读并 `enrich_lexicon_entry_meta`，其余扩展词在 SQL 返回 `l.lemma IS NULL` 后调 `seeds::lookup_extended_lexicon_exact(&lemma)` 从内存扩展表补齐。这说明要让 `total` 和批次真正反映所选范围，**`wordbook_words` 成员本身必须与当前范围一致**（纯查询期过滤在 SQL `LIMIT` 之前无法对内存扩展表标签生效，需把分页全部拉到 Rust 重写，复杂且破坏排序）。
  - 应用侧种子与快照：`crates/app/src/state.rs:1975-2048` 的 `refresh_all` 在 `self.runtime.spawn` + `spawn_blocking` 内先 `if !seeded_once.swap(true, Ordering::SeqCst) { st.seed_builtin_assets(now_ms)?; }`，随后在同一闭包内读 `list_wordbooks()`、`wordbook_progress()`、`wordbook_next_new_words()` 组装 `AppSnapshot`——只要把首次种子调用替换为带本机配置范围的接口，启动首批快照就自然带上正确词数和批次。`state_v2.rs:2308` 的 `select_wordbook` 会持久化画像 `active_wordbook_id` 并 `enroll_wordbook`（改画像 `updated_at`），`enroll_wordbook` 本身也会改画像的 `active_wordbook_id`/`updated_at`（`v2.rs:591-604`）——因此范围切换方法**不能调用 `enroll_wordbook`**。
- **UI 现状与相关规格**：
  - 词书选择 UI 有两处：`views/wordbook.rs:21-109` 的「选择分级词书」卡片网格（9 张卡 `wb-card-{id}` 点击调 `select_wordbook`，卡上展示 `wb.word_count`、`wb.title`、`wb.description`、`wb.cefr_range`）与 `views/growth_settings.rs:442` 设置页的 `Select::new("set-wordbook-select", wb_options)`。`wordbook.rs:83` 渲染 `"{} 词 · 目标：{}"`；`wordbook.rs:620` 副标题写死 `"9 本内置词书（6 本分级主题 + 3 本四六级/考研考试词书），扩充至 1,000–2,500 词，先测再记、一键入库 FSRS"`；`wordbook.rs:528-533` 已用 `word.example_zh.as_deref()` 渲染 `wb-example-zh-<lemma>`（但未过滤空白字符串）。
  - 查词弹窗 `views/word_lookup.rs:494-526,617-627` 按顺序取中文译文：`entry.example_zh`（trim 非空）→ 当前已加载 `curriculum_units` 中 `text` 与例句完全相同的行的 `translation` → `segments_by_material` 中 `text` 完全相同段落的 `translation`，有才渲染 key `pop-ex-zh-{lemma}` 的容器与中文文本，没有则只渲染英文可点击词元。
  - 快速查词抽屉 `views/quick_dict.rs:440-462` 直接渲染 `entry.example_zh.as_deref()`（未过滤空白字符串，中文无固定 key）；热身 `warmup.rs:268,273` 已通过 `non_empty_trimmed` 取 `example_zh`。
  - 主 spec `openspec/specs/offline-lexicon-and-wordbooks/spec.md` 的 `Out-of-the-box graded wordbooks`（第 45–54 行）写死考试词书「每本扩充词表约 1,000–2,500 词（三本考试词书目标容量约 `2,000` 词）」——范围切换后必须 MODIFIED 精确替换该标题全文与全部场景。`Lookup example translation...`（第 75 行起）已规定「取自 `entry.example_zh`、相同文本的内置课程行译文或材料段落译文，不编造机器翻译」——我们回填后的中文译文正是装入 `entry.example_zh` 的同句译文，原条款行为完全兼容，故对例句译文只 ADDED 新条款（覆盖率、静态审核映射表来源、精确同句配对、背词卡/快查一致显示），不修改该标题。`desktop-ui-workflows` 主 spec 的 12 条 Requirement 中没有词书 Requirement（`Today's Plan view` 等与本开关无关），因此遵循最小扩张原则只改 `offline-lexicon-and-wordbooks`。
- **例句译文真实基线（用真实 Rust 程序链接 `english-storage` 调 `seeds::extended_lexicon()` 实测）**：
  - 29,146 个扩展词条中，`example_en` 非空的共 **1,381** 个（其中课程首轮双语命中 **1,060** 个，已有 `example_zh` 非空，占 **76.76%**；英文-only 无译文 **321** 个，占 23.24%，其中 **309** 个有正 `freq_rank`）。
  - 这 321 个英文-only 词条共用 **110 个不同的英文句子**；经 Python 集合核对，这 110 个句子全部 ⊆ 角色扮演 JSON 的 `offline_shadow_lines`（90 句）与 `sample_replies`（60 句）中符合长度过滤的规范化英文原句（合计 150 行、规范化去重后 149 个不同句）——即全部是仓库自有剧本原句，不是外部抓取句子。典型样本（真实 Rust 输出）：`menu` → `Could we see the menu for one more minute?`，`cash` → `Can I pay with cash?`，`deadline` → `Could we confirm the deadline for design review?`，`latte` → `Can I have an iced latte?`，`vegetarian` → `Do you have vegetarian options?`，`peanut` → `I am allergic to peanuts.`，`receipt` → `Here is my receipt.`。
  - 按词频排名 `freq_rank.is_some()` 统计的高频子集：带英文例句 **1,330** 个，其中带中文译文 **1,021** 个（**76.77%**），英文-only **309** 个。
  - 因同一句子被多个 lemma/屈折候选共享，若按词条覆盖率排最共享的句子翻译，只需翻译 **58 个不同句子**即可把总体与高频子集覆盖率都推过 95%（`1,313/1,381 = 95.08%` 与 `1,264/1,330 = 95.04%`）；若把当前实际命中的全部 **110 个不同句子**都人工审核补齐，则两口径均达 **100%（1,381/1,381 与 1,330/1,330）**。110 句规模对人工撰写/审核非常小，完全可控。
  - 造成英文-only 的直接原因（`seeds.rs:109-188` `curriculum_examples()`）：第一轮收集 26 单元的 182 句 `lines`（非空 `translation`）+ 30 个剧本的 30 个 `starter_line`（共 212 条双语对，按英文长度升序）注册进 map 并带 `Some(zh)`；第二轮收集 `offline_shadow_lines` 与 `sample_replies`（150 行）以 `register(&s, None)` 用 `entry.or_insert_with` 只填第一轮没占用的键，所以命中第二轮的 lemma 拿到英文原句但 `zh = None`。此外若某词条经 `lemmatize_candidates` 回退命中，也是同一键对应的唯一 `(en, Option<zh>)`。
- **现有 `enrich_lexicon_entry_meta` 的错配隐患（`seeds.rs:191-205`）**：它分别判断 `if e.example_en.is_none() { e.example_en = ext.example_en; }` 和 `if e.example_zh.is_none() { e.example_zh = ext.example_zh; }`。若某数据库核心词条自带英文句 A 但译文为 NULL，而扩展表同 lemma 的英文句是 B 且有译文，现行代码会把 B 的中文译文挂到 A 下面！目前核心 510 词在 `core_lexicon.json` 中 510 个 `example_en` 与 510 个 `example_zh` 全部非空（实测 510/510），平时不触发，但一旦给扩展表回填大量新 `example_zh` 就会放大这个隐患，必须顺手加同句守卫。
- **`config.toml` 原子写入与共享锁现状（已对齐并行代码 PR）**：审计基线 `f837659` 的 `config.rs` 原本只有非原子/无锁的 `AiConfig::save_to_file` 与 `patch_whisper_paths_in_config`，公开 Issue BUG-4 要求统一「加锁原子更新 + 解析失败不覆盖」。该工作**已由第二批并行 [PR #4](https://github.com/GrenAnHao/Engez/pull/4) 落地**：`english-ai` 导出 `pub fn update_config_toml(config_path, update: F) -> crate::Result<()> where F: FnOnce(&mut toml::map::Map<String, toml::Value>) -> crate::Result<()>`（闭包接收根 table，内部进程级 `OnceLock<Mutex<()>>`、损坏 TOML 拒绝覆盖、`0o600` 临时文件 `sync_all` 与原子替换），且 `patch_whisper_paths_in_config`、`save_input_device_id`、`save_to_file`/`save_ai_settings_to_file` 均已收敛到同一锁。本变更**前置 PR #4 合入 `main`**，直接调用 `update_config_toml` 写 `root["study"]["exam_wordbook_scope"]`，**不新建第二把锁也不另写一套写盘函数**。`english-ai` 的 `Cargo.toml` 不依赖 `english-core`（本变更只用标准库与 `toml`），`english-app` 普通依赖已含 `toml`（`crates/app/Cargo.toml`），App 层在闭包内构造 `toml::Value` 即可，无需在 `english-ai` 引入词书领域类型。
- **测试环境事实**：本 Linux 容器可 source `/home/agent/.dsh/tooling-cache/env.sh` 使用缓存 Rust 工具链运行 `english-core`/`english-storage`（`english-ai` 纯 HTTP/配置也可直接跑）；`english-app` 的无头 `rune::Runtime` 测试在本环境配置好 GStreamer 路径后亦可运行（CI 中 `english-app` 全量仍在 Windows runner 跑）。应用测试已有成熟无头模式：`rune::Runtime::new(state, root_fn, (w, h), rune::Env::default())`、`rt.frame(t)`、`rt.presented(key)`、`rt.elements()`、`common::wait_until` 条件等待，以及 `crates/app` dev-dependencies 中的 `rusqlite`（仅测试可用，`src/` 禁用）。

## Goals / Non-Goals

**Goals:**
- 三本考试词书按本独立支持核心 2,000（默认，完全向后兼容）与完整考纲（四级 3,846、六级 5,406、考研 4,801）精确切换，全部词条 100% 携带对应官方标签词元，核心词表为完整词表前缀。
- 范围切换在单事务内安全同步 `wordbook_words` 成员与 `wordbooks.word_count`，绝不丢失、重置或篡改 `user_word_states` 词态、词条、卡片、复习记录与画像其他偏好；重复应用幂等；非考试 6 本词书零改动。
- 每本范围选择持久化到本机 `config.toml` 非凭据偏好节，采用共享锁原子更新保留全部无关节与键，损坏配置拒绝覆盖；不进 SQLite、不进 JSON/ZIP 备份、不含机器路径，重启后生效一致。
- 用经核对的课程精确句译文 + 打包静态人工审核译文映射表补齐扩展英文-only 例句中文译文，离线零运行时机器翻译、严格同句配对；覆盖率达到 ≥95% 硬下限（当前资产目标 100%）；三个展示界面命中才显示中文行，未命中只显示英文。
- 修正 README `29,106`/`29,146` 不一致与词数/译文说明，同步 Agent Notes 与数据说明。

**Non-Goals:**
- 不修改 6 本非考试词书的选词规则或容量；不新增第 10 本词书；不改外部完整 ECDICT 挂载/下载流程。
- 不升级 SQLite schema、不新增表/列、不修改 `user_word_states` 表结构或熟悉度状态机、不改 `best_score`/`unit_progress` 等无关表。
- 不把 29,146 个扩展词写进 SQLite `lexicon_entries` 表，也不修改 `ecdict_core.tsv.gz`（保持 9 列、字节数、压缩包哈希不变）。
- 不为全部 29,146 个扩展词强行「每词配一句」或抓取外部语料库（如 Tatoeba）；不接入任何在线/本地运行时机器翻译引擎来生成例句译文。
- 不把本机 `config.toml` 里的词书范围偏好同步进跨机备份（它是机器本地阅读偏好，恢复备份不应改掉目标设备的选择）；不在本变更中顺带重写 `AiConfig::save_to_file` 或 `paths.rs::save_input_device_id` 的全部既有调用方（避免越界抢占 BUG-4/并行提案范围，仅让我们的新写入路径使用正确的共享锁原子接口并完整保留所有无关节键）。

## Decisions

### D1：范围选择与词表展开（Core 默认与 Full 精确词数、前缀关系与 O(1) 渲染计数）

- 在 `english-core` 新文件 `crates/core/src/exam_wordbook.rs`（`lib.rs` 声明 `pub mod exam_wordbook;` 并导出）定义：
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)] #[serde(rename_all = "lowercase")] pub enum ExamWordbookScope { #[default] Core, Full }`：
    - `as_str(self) -> &'static str`：`Core → "core"`、`Full → "full"`；
    - `from_config_str(s: &str) -> Self`：忽略大小写与首尾空白，仅 `"full"` 映射为 `Full`，其余一切（含 `"core"`、空串、乱写值）安全回退 `Core`（永不因配置值写错导致启动失败）。
  - 常量：`EXAM_WORDBOOK_SLUGS: [&str; 3] = ["cet4-core", "cet6-core", "ky-core"]`、`EXAM_WORDBOOK_CORE_CAP: usize = 2_000`、`EXAM_WORDBOOK_CET4_FULL_COUNT: usize = 3_846`、`EXAM_WORDBOOK_CET6_FULL_COUNT: usize = 5_406`、`EXAM_WORDBOOK_KY_FULL_COUNT: usize = 4_801`；纯函数 `exam_tag_for_wordbook_slug(slug: &str) -> Option<&'static str>`（`cet4-core → Some("cet4")` 等）与 `is_exam_wordbook_slug(slug: &str) -> bool`、`exam_full_word_count(slug: &str) -> Option<usize>`（O(1) 常量查询，供 UI 标签文案使用——**绝不在视图渲染函数里临时跑 29k 词过滤/排序来算完整词数**）。
  - `pub type ExamWordbookScopes = std::collections::BTreeMap<String, ExamWordbookScope>;` 与纯函数 `effective_exam_wordbook_scope(scopes: &ExamWordbookScopes, slug: &str) -> ExamWordbookScope`（非考试 slug 或缺键返回 `Core`）、`exam_wordbook_scopes_from_raw_strings(raw: &BTreeMap<String, String>) -> ExamWordbookScopes`（只保留 `is_exam_wordbook_slug` 为真的键，用 `from_config_str` 解析值；把非考试键丢弃防止污染内存状态）。
- 在 `seeds.rs` 新增 `pub fn expanded_wordbook_lemmas_for_scope(wb: &WordbookSeed, scope: ExamWordbookScope) -> Vec<String>`：
  - 对非考试 slug：完全忽略传入 `scope`，执行与原函数相同的展开逻辑（原 6 本容量/选择器分毫不动）。
  - 对考试 slug：复用同一个 `wb.lemmas` 前缀构建与同一个 `entry_has_tag` 标签选择器，只有 `cap` 随 `scope` 变化——`Core → EXAM_WORDBOOK_CORE_CAP (2_000)`，`Full → usize::MAX`（不截断池子）。
  - 把原 `expanded_wordbook_lemmas(wb)` 改为薄委托 `expanded_wordbook_lemmas_for_scope(wb, ExamWordbookScope::Core)`——公开签名不变，`seeds.rs` 现有测试 `extended_lexicon_has_tags_exchange_examples_and_three_real_exam_wordbooks` 断言长度 1,500–2,500 与 100% 标签无需修改即可继续通过。
- **实测前缀性质（已在真实 Rust 程序中验证）**：由于两种范围共享完全相同的 60 个种子前缀与完全相同的候选排序，Core 2,000 严格等于 Full 列表的前 2,000 项（`full.starts_with(&core)` 对三本均为 `true`），Full 长度精确为 `3_846` / `5_406` / `4_801`，无重复、100% 标签匹配。由此带来：
  - 从 Core 切 Full 时新词条全是「追加在后面的低频考纲词」（目标 `ord` 索引从 2,000 起），`INSERT OR IGNORE` 插入的新行 `ord` 与完整展开索引天然吻合，既有 2,000 行 `ord` 原封不动；核心高频词依然排在完整词书最前面，符合「先核心后扩展」学习顺序；
  - 从 Full 切回 Core 时留下的恰好是原 2,000 行（位置与 `ord` 完全不变），成员精确回到核心 2,000。
- 测试中用精确常量断言三本 Core 为 `2_000`、Full 为 `3_846`/`5_406`/`4_801`（当前打包资产是固定文件，实测精确可复现；比宽松区间更能防止选择器或 `tag` 解析被误改后静默漏词）。

### D2：`wordbook_words` 安全重展开算法（为什么用 `INSERT OR IGNORE` + 事务内目标集反连接修剪）

- **先厘清真实 FK 关系**（`schema.rs:117-142`）：`wordbook_words` 是叶子关联表——它自己有指向 `wordbooks(id)` 的 `ON DELETE CASCADE` 外键，但**没有任何表外键引用 `wordbook_words`**，`user_word_states` 是按 `lemma` 主键独立存在的全局词态表，卡片/复习记录外键链在 `items → cards → reviews` 上，也与 `wordbook_words` 无关。
- 因此真正危险的操作是：`DELETE FROM wordbooks` 或 `INSERT OR REPLACE INTO wordbooks`（会触发 `ON DELETE CASCADE` 把该词书全部 `wordbook_words` 瞬间删掉）、以及无差别 `DELETE FROM user_word_states` 或改动 `user_word_states` 列值；而无条件 `DELETE FROM wordbook_words WHERE wordbook_id = ?` 后重插虽然不会级联删词态，但会导致每次启动都把几千行删掉重插（写放大、自增/计数报告失真、且在中途失败时丢失整本词表映射），违反用户明确的「不要先 DELETE 清空」红线。
- 拍板的事务内重对齐算法（放在 `Storage` 内部共享私有辅助函数 `reconcile_wordbooks_in_tx(tx, scopes, report) -> Result<()>`，供种子接口与显式范围应用接口共同调用）：
  1. 对 9 本词书逐一处理：考试词书 `scope` 取 `scopes` 中该 slug 的值（缺省 `Core`），非考试词书始终按其固定展开规则。`INSERT OR IGNORE INTO wordbooks (...)`（与原代码一致的 `id = slug`，绝不 REPLACE，绝不 DELETE `wordbooks`；同时可用纯 `UPDATE wordbooks SET title = ?2, description = ?3 WHERE id = ?1` 保持标题/说明随包更新且不触碰主键与 `word_count`——可选非必需，保持最小改动则沿用原 `INSERT OR IGNORE` + `word_count` 更新即可，拍板**沿用原有 `wb_stmt` 与 `count_update_stmt` 语句形状**，只改数据源 `expanded_lemmas` 与增加考试书成员对齐，回归风险最小）。
  2. **添加阶段**：对目标列表 `(idx, lemma)` 用现有 `link_stmt`（`INSERT OR IGNORE INTO wordbook_words (wordbook_id, lemma, ord) VALUES (?1, ?2, ?3)`）逐条插入，累加 `report.wordbook_words_inserted`（第二次执行同一范围必为 0）。
  3. **成员对齐阶段（仅三本考试词书执行；非考试 6 本直接跳过此步、绝不 DELETE）**：若需要切窄范围（或确保启动配置对齐），在事务内先建临时表并清理本词书上一轮临时数据：
     - `CREATE TEMP TABLE IF NOT EXISTS exam_scope_target_lemmas (lemma TEXT PRIMARY KEY) WITHOUT ROWID;`
     - `DELETE FROM temp.exam_scope_target_lemmas;`
     - 用 `INSERT OR IGNORE INTO temp.exam_scope_target_lemmas (lemma) VALUES (?1)` 把该考试词书本次目标 `lemmas` 全量写入临时表；
     - 执行修剪 SQL：`DELETE FROM wordbook_words WHERE wordbook_id = ?1 AND lemma NOT IN (SELECT lemma FROM temp.exam_scope_target_lemmas);`，用返回的 `usize` 累加新增的 `report.wordbook_words_pruned`（在 `SeedReport` 中新增该字段，`#[derive(Default)]` 已覆盖，现有测试只断言 `wordbook_words_inserted` 等原字段不受影响）；
     - 再 `DELETE FROM temp.exam_scope_target_lemmas;` 清空临时表供下一本使用。
     - **为什么用临时表而不是 `NOT IN (?1, ?2, ...)` 拼 5,406 个占位符**：虽然现代 SQLite 默认变量上限 32,766 勉强够用，但临时表 `PRIMARY KEY` 走索引半连接（`NOT IN (SELECT ...)`）无需绑定数千参数、不受不同构建 `SQLITE_MAX_VARIABLE_NUMBER` 差异影响，且在同一个 SQLite 事务里执行——若后续任一步报错，整个事务回滚，`wordbook_words` 成员、`word_count` 和临时表内容一起回滚到对齐前状态（SQLite 临时表 DDL/DML 同样受事务回滚保护）。如果目标范围已经是 Full（池内所有词条都在目标列表中），反连接 `DELETE` 自然删除 0 行；如果目标 Core 2,000 当前库里也是精确 Core 2,000，同样删除 0 行——天然幂等！
  4. **同步 `word_count`**：沿用现有 `SELECT COUNT(*) FROM wordbook_words WHERE wordbook_id = ?1` 查询并执行 `count_update_stmt`，使 `wordbooks.word_count` 与 `wordbook_progress().total` 的 `COUNT(*)` 永远一致（Core = 2,000，Full = 3,846/5,406/4,801）。
- **用户词态与复习数据零触碰证明**：整个词书同步 SQL 只涉及 `lexicon_entries`（`INSERT OR IGNORE`）、`wordbooks`（`INSERT OR IGNORE` 与 `word_count` UPDATE）、`wordbook_words` 和上述 `temp.` 临时表；**没有任何 SQL 语句读写 `user_word_states`、`items`、`cards`、`reviews`、`learner_profile`**。用 `PRAGMA foreign_key_check`（返回 0 行）与测试前后全量对比 `SELECT * FROM user_word_states ORDER BY lemma`、`cards` 和 `reviews` 计数及关键字段来硬证明。
- 公开存储接口设计：
  - 新增 `pub fn seed_builtin_assets_with_exam_scopes(&self, now_ms: i64, exam_scopes: &ExamWordbookScopes) -> Result<SeedReport>`：把现有 `seed_builtin_assets` 的事务体原样移入私有/内部实现并调用 `reconcile_wordbooks_in_tx(tx, exam_scopes, &mut report)`（非考试书与非词书部分逻辑逐行不变）；原 `pub fn seed_builtin_assets(&self, now_ms: i64) -> Result<SeedReport>` 保留原签名并委托 `self.seed_builtin_assets_with_exam_scopes(now_ms, &ExamWordbookScopes::new())`（空映射默认核心 2,000，与现有默认行为完全一致）。
  - 新增 `pub fn apply_exam_wordbook_scopes(&self, exam_scopes: &ExamWordbookScopes) -> Result<ExamWordbookScopeSummary>`（或返回 `Vec<(String, ExamWordbookScope, usize, usize, usize)>` + 列表）：在单个 `unchecked_transaction()` 内只对 3 本考试词书执行上述添加 + 反连接修剪 + `word_count` 同步（不重跑单元/剧本/画像种子，切换更轻量），提交后查询 `list_wordbooks()` 供 App 直接刷新全部 9 本卡片显示，返回结构携带每本最终 `(slug, scope, total, inserted, pruned)` 便于测试断言幂等（第二次应用同范围时 `inserted == 0 && pruned == 0`）。仅接受考试 slug 键，非考试 slug 即使混入 map 也直接忽略、绝不修剪。
- 启动默认兼容：`AppState::build` 从 `config.toml` 读出 `exam_scopes` 存进 `AppState`；`refresh_all` 的首次 `seeded_once` 分支改调 `st.seed_builtin_assets_with_exam_scopes(now_ms, &exam_scopes)`，确保启动一次性对齐到本机保存的范围后再读快照列表/进度/批次。其他只调旧 `seed_builtin_assets` 的存储测试全部按默认 Core 2,000 运行，不受范围切换影响。

- **对手方案 A「永远只 `INSERT OR IGNORE` 追加、从不删除 `wordbook_words` 任何行，切回 Core 时保留大池子」**：
  - 最强理由：一行 `DELETE` 都没有，绝对没有任何误删关联的可能，最贴近「只增不删」的字面直觉。
  - 否定理由：由于 `wordbook_progress` 与 `wordbook_next_new_words` 直接统计/分页 `wordbook_words`，用户切回「核心 2,000」后看到的总词数仍是 3,846/5,406/4,801，背词新词也会继续出完整范围的低频词——「核心 2,000」开关名存实亡。只删「本考试书内且不属于目标集」的叶子关联行（有 `NOT IN` 限定且只在单事务内），既不触碰共享词态表，又让两个档位各自名副其实。
- **对手方案 B「`wordbook_words` 只增不删保持并集，修改 `wordbook_progress` 和 `wordbook_next_new_words` 在 Rust 层按范围过滤后再分页」**：
  - 最强理由：数据库里始终只加不删，连叶子关联行都一行不删，切来切去不用重建关联。
  - 否定理由：`wordbook_progress` 需要精确 `total` 和 `known/learning/ignored/remaining` 分类计数，`wordbook_next_new_words` 需要按 `ord` 跳过已学词并支持任意 `limit`；但扩展 2.9 万词不在 SQLite `lexicon_entries` 里，SQL 无法直接算 `entry_has_tag` 与核心 2,000 边界，必须把所有关联词拉到 Rust 逐词查内存 HashMap 后再聚合/分页——每次背词加载都要处理几千词，还要改写两个稳定 SQL 接口与全部现有测试语义，复杂度与回归面远大于在单事务内对叶子关联表做一次索引反连接修剪。

### D3：范围持久化放在本机 `config.toml`（不进 SQLite、不进备份）与单锁原子更新协调

- 存储位置与格式（拍板）：
  - 文件：`<data_dir>/config.toml`（`AppPaths.config_path` 现成路径，与 AI 凭据和 `[audio]` 偏好同文件但独立 `study` 节）。
  - 结构：
    ```toml
    [study.exam_wordbook_scope]
    cet4-core = "core"
    cet6-core = "full"
    ky-core = "core"
    ```
    值为字符串 `"core"` 或 `"full"`。只含枚举词，不含任何路径或密钥。三本可各自独立不同（例如四级已背熟选完整考纲、考研仍背核心 2,000）。
  - 为什么默认只写显式值还是省默认值均可：拍板写入时显式写该词书当前选择的 `"core"` 或 `"full"`（用户切回核心后也明确写 `"core"`，配置可读、自解释）；读取时缺键/非考试键/非法值都回退默认 `Core`，文件不存在或内容为空时视为全默认 `Core`（不报错、不写盘）。
- `english-ai` 侧通用配置原语（不含任何词书领域符号，保持 `english-ai` 不依赖 `english-core`）：
  - **写入口直接复用 PR #4 已落地的 `english_ai::update_config_toml`（不在本变更中新增写函数或锁）**：
    - PR #4 已提供 `pub fn update_config_toml<F>(config_path: &Path, update: F) -> crate::Result<()> where F: FnOnce(&mut toml::map::Map<String, toml::Value>) -> crate::Result<()>`（闭包接收**根 table**），内部只有一把进程级共享 `OnceLock<Mutex<()>>`（抗 poison），锁内读最新磁盘文件、非空解析失败直接返回 `Err` 不覆盖，并统一完成 `.config-tmp-*`（`0o600`）+ `sync_all` + Unix 直接 `rename` 原子替换（Windows 失败走带恢复的回滚保护）。`patch_whisper_paths_in_config`、`paths::save_input_device_id`、`save_to_file`/`save_ai_settings_to_file` 在 PR #4 中均已委托这一同一入口，天然与本变更的 `[study]` 写入互斥。
    - 本变更在闭包里只操作 `study` -> `exam_wordbook_scope` 路径下的目标 `slug` 键（安全取/建 `toml::Value::Table` 子表，绝不整体替换整个 `study` 或根表），闭包内不写 SQLite、不调 `storage`，保证配置锁不在 DB IO 期间持有。
  - 本变更在 `english-ai` **唯一新增**的函数是纯只读辅助（`lib.rs` 导出）：`pub fn read_config_string_subtable(config_path: &Path, outer_section: &str, inner_key: &str) -> std::collections::BTreeMap<String, String>`：只读文件并解析 TOML，提取 `root[outer_section][inner_key]` 表下值为 `Value::String` 的键值对；文件不存在、IO 失败或 TOML 损坏时返回空 `BTreeMap`（只读路径宽容降级默认 Core，但绝不触发写盘修复或覆盖原文件）。
  - App 侧 `config.toml` 适配（`english-app` 有 `toml` 普通依赖）：
    - 读取：`exam_wordbook_scopes_from_raw_strings(&english_ai::read_config_string_subtable(&paths.config_path, "study", "exam_wordbook_scope"))`，在 `AppState::build` 中执行一次得到 `self.exam_wordbook_scopes` 与 `self.applied_exam_wordbook_scopes`（后者记录「最近一次已确认持久化到配置与 DB 的范围」，用于失败回滚）。
    - 写入（在后台 `spawn_blocking` 内执行，不在 UI 线程执行）：调用 PR #4 已提供的 `english_ai::update_config_toml(&config_path, |root| { ... })`，在根 `root` 闭包内安全取/建 `study` 子表，再取/建 `study["exam_wordbook_scope"]` 为 `toml::Value::Table` 子表，只对其中单个键 `slug` 插入 `Value::String(scope.as_str().to_owned())`——不碰 `study` 下其他未知键，更不碰根表 `[ai]`/`[audio]` 等其他节。
- **为什么放 `config.toml` 而不是 SQLite 或画像字段**：
  - **对手方案 A「存进 SQLite（`learner_profile` 加列或新建偏好表）并随 JSON/ZIP 备份跨机同步」**：
    - 最强理由：与词书数据、词态存在同一数据库里，查询配置和词表一次 SQL 搞定，跨机恢复备份后目标电脑自动继承源电脑背到哪一档。
    - 否定理由：① 直接违背本任务「不升 SQLite schema、选择放本机 `config.toml` 非凭据偏好或论证的等价方案」以及项目「跨机备份只携带通用学习成果、机器/本机使用偏好不互相污染」的既有隔离方向（例如当前激活词书若在 A 机是四级、B 机恢复后是考研备考场景，本机偏好与通用词态分离更合理）；② 加列即要求 v8 schema 与另一批 Schema v7 活跃计时迁移强耦合排序；③ 画像表加列要改 4 处 18 列 SQL/元组映射与时间戳冲突裁决，为一个纯词书展示范围大动干戈。
  - **对手方案 B「放 `localStorage`/前端 WidgetStore 或内存会话状态，不写 `config.toml`」**：
    - 最强理由：完全不碰 `config.toml` 并发写问题，实现 10 行代码搞定。
    - 否定理由：`AppState` 的 `WidgetStore` 是 Rune 控件状态非学习偏好存储，重启后未显式持久化或生命周期不可控；内存态更是重启即丢，用户明明选了完整考纲，第二天打开又回到 2,000 词，违背用户「持久化选择」明确要求。

### D4：非阻塞范围切换、串行执行与 last-request-wins、失败回滚

- UI 交互位置与组件（`crates/app/src/views/wordbook.rs`）：
  - 在 `wb-selector-card`（key 不变 `"wb-selector-card"`）内部 `wb_cols` 网格上方新增一行范围控制条（仅当 `active_wb_id` 满足 `is_exam_wordbook_slug` 时渲染；非考试词书激活时不渲染范围控制条，但所有考试卡片上都可显示一个小范围徽标帮助识别）：
    - 行容器 `el().key(format!("wb-scope-bar-{active_wb_id}")).w_full().flex_wrap().gap(8.0)`，内含：
      - 标签文本 `"词书范围："`；
      - 按钮 1：`.key(format!("wb-scope-core-{active_wb_id}"))` 文案 `"核心 2,000"`，当前内存选择为 `Core` 时 `.primary()`，`disabled` 条件为 `s.wordbook_scope_applying`（或当前已是该范围且不在 applying 时仍可点但 setter 早退防重复写——拍板按钮在 `s.wordbook_scope_applying` 时禁用防连点，同值重复点击由 setter 早退忽略）；
      - 按钮 2：`.key(format!("wb-scope-full-{active_wb_id}"))` 文案 `format!("完整考纲（{} 词）", english_core::exam_full_word_count(active_wb_id).unwrap_or(0))`（渲染出 `"完整考纲（3,846 词）"`、`"完整考纲（5,406 词）"`、`"完整考纲（4,801 词）"`），`primary` 高亮逻辑同理；
      - 当前生效状态/加载指示：applying 时渲染带 key `wb-scope-applying` 的 `Spin` 或小号 `"应用中…"` 文本，否则渲染小号说明文本（如 `"当前词书共 N 词 · 切换保留全部词态与复习进度"`，N 取该词书最新 `wb.word_count`）。
    - 在 `wb-card-{id}` 卡片内对考试词书追加一行小胶囊/文本（key `format!("wb-scope-badge-{id}")`）显示该考试词书当前选择（`核心 2,000` 或 `完整考纲`），非考试卡不变。
    - 布局遵守笔记中的 flex 不变量：长文本放 `col` 或带 `.min_w(0.0).shrink()` 容器内，固定宽按钮 `.shrink_by(0.0)`，320–1360px 宽度下不溢出卡片。
  - `views/wordbook.rs:620` 副标题改为 `"9 本内置词书（6 本分级主题词书 + 3 本四六级/考研考试词书支持核心 2,000 / 完整考纲切换），先测再记、一键入库 FSRS"`（不再让「1,000–2,500 词」误导切了完整考纲的用户）。
- `AppState` 状态与方法（建议放 `crates/app/src/state_wordbook.rs` 新模块，`lib.rs` 导出，减少 `state_v2.rs` 继续膨胀）：
  - 新增字段（在 `AppState` 定义处声明，`state.rs::build` 初始化）：
    - `pub exam_wordbook_scopes: ExamWordbookScopes`（当前用户期望/乐观内存范围，UI 高亮与展示立即用它），
    - `applied_exam_wordbook_scopes: ExamWordbookScopes`（最后一次确认持久化成功的范围，初始等于启动从 `config.toml` 读出的值），
    - `pub wordbook_scope_applying: bool`（是否有尚未完成的范围切换请求批次），
    - `wordbook_scope_latest_seq: u64`（已派发的最新单调请求号）、`wordbook_scope_applied_seq: u64`（已应用到内存的最新事件请求号），
    - `wordbook_scope_serial_lock: Arc<tokio::sync::Mutex<()>>`（FIFO 串行化后台配置写+DB 写执行顺序）。
  - 公开方法 `pub fn set_exam_wordbook_scope(&mut self, slug: String, scope: ExamWordbookScope)`：
    1. 前置校验：若 `!is_exam_wordbook_slug(&slug)` 直接返回（不执行任何副作用）；若未在 applying 且当前 `effective_exam_wordbook_scope(&self.exam_wordbook_scopes, &slug) == scope` 且内存范围已等于该值，直接返回（同值重复点击幂等无写盘）。
    2. 内存乐观更新 `self.exam_wordbook_scopes.insert(slug.clone(), scope);`、`self.wordbook_scope_latest_seq = self.wordbook_scope_latest_seq.saturating_add(1)`、`req_seq = self.wordbook_scope_latest_seq`、`self.wordbook_scope_applying = true`。UI 线程到此结束——零文件写、零 SQL。
    3. 克隆 `config_path = self.paths.config_path.clone()`、`storage = Arc::clone(&self.storage)`、`serial_lock = Arc::clone(&self.wordbook_scope_serial_lock)`、`event_tx`、`waker` 与当前 `daily_new`（`self.profile.daily_new_words.max(1) as usize`）及当前 `active_wb_id = self.profile.active_wordbook_id.clone()`，在 `self.runtime.spawn(async move { ... })` 中：
       - `let _permit = serial_lock.lock().await;`（`tokio::sync::Mutex` FIFO 保证先点击的先拿锁先执行——DB 和 `config.toml` 按点击顺序串行落盘，第 N+1 次请求绝不会先于第 N 次落盘）；
       - `let res = tokio::task::spawn_blocking(move || -> Result<ExamWordbookScopeAppliedPayload, String> { ... }).await` 内部：
         a) 先在后台闭包内调 `english_ai::update_config_toml(&config_path, |root| { ... })`：在 `root` 闭包内安全取/建 `study` 子表与其中 `exam_wordbook_scope` 子表，只把 `[slug]` 键设为 `scope.as_str()`。**配置写成功前绝不碰数据库**；若配置写失败（例如磁盘 `config.toml` 被外部改成损坏 TOML）`update_config_toml` 直接返回 `Err` 且不落盘，本函数返回 `Err(message)`，DB 完全未动；
         b) `update_config_toml` 返回（其内部配置锁已随函数返回释放）后，才锁 `storage`（绝不把 DB 操作放进 `update_config_toml` 闭包内，避免配置锁与 storage 锁交叉持锁）调 `st.apply_exam_wordbook_scopes(&single_scope_map)` 对齐该词书成员（内部单事务提交），并查出 `wordbooks = st.list_wordbooks()`；若 `slug == active_wb_id` 同时查出 `progress = st.wordbook_progress(&slug).ok()` 与 `batch = st.wordbook_next_new_words(&slug, daily_new).unwrap_or_default()`（包成 `Some((progress, batch))`），否则为 `None`；
         c) 若 b 步 DB 写失败，在释放 `storage` 锁后做**补偿回写**：再调一次 `english_ai::update_config_toml` 把 `config.toml` 中该 slug 键恢复为本次请求前的持久化值后返回 `Err`（保证配置与 DB 不因单边失败长期分裂，且补偿写与所有其他配置写方仍互斥）。
       - `spawn_blocking` 结束后把 `AppEvent::ExamWordbookScopeApplied { req_seq, slug, result: res.map(|...| ...).map_err(|e| e.to_string()) }` 发到 `event_tx` 并触发 `waker`。注意 `serial_lock` 的 guard 在任务结束（事件已发送）后才释放——保证事件入队顺序与执行顺序一致。
  - `apply_event` 处理 `AppEvent::ExamWordbookScopeApplied { req_seq, slug, result }`（放在 `state.rs`）：
    - 若 `req_seq < self.wordbook_scope_applied_seq`：直接忽略该过期事件（不修改任何状态、不清 applying）。
    - 记录 `self.wordbook_scope_applied_seq = req_seq`；更新 `applied_exam_wordbook_scopes` 中该 `slug` 的已确认值：成功时为新 `scope`，失败时保持/恢复为请求前基线（可用 `applied_exam_wordbook_scopes.get(&slug)` 当前已确认值）。
    - 若 `req_seq == self.wordbook_scope_latest_seq`（是最新一次请求的结果）：置 `self.wordbook_scope_applying = false`；
      - `Ok(data)`：`self.exam_wordbook_scopes.insert(slug.clone(), data.scope)`、`applied_exam_wordbook_scopes` 同步插入、用 `data.wordbooks` 替换 `self.wordbooks`（9 本卡片上的 `word_count` 立即准确），若 `slug == self.profile.active_wordbook_id` 且 `data.active` 为 `Some((progress, batch))` 则更新 `self.active_wordbook_progress = Some(progress)`、`self.active_wordbook_batch = batch` 并调用 `self.sync_wordbook_quiz_for_current()`（与 `WordbookBatchLoaded` 分支保持相同收尾动作，避免选义题还停在旧词卡上）；调用 `self.toast_keyed("exam-wordbook-scope", NoticeKind::Success, format!("{词书名}已切换为{范围中文}（共 N 词），词态与进度已保留"))`（用 `toast_keyed` 避免快速切换堆叠多个横幅）。
      - `Err(message)`：把 `self.exam_wordbook_scopes` 中该 `slug` 回滚为 `applied_exam_wordbook_scopes` 的旧已确认值，设置可重试错误状态（发 `AppEvent::Error` 同款处理或直接 `self.last_error = Some((ErrorScope::Wordbook, format!("切换词书范围失败：{message}"), true)); self.last_error` 渲染处已有重试按钮或用户可直接再点范围按钮重试，并写 `self.logger.error`），同时保持 DB 未变（或已补偿回滚）与界面已确认范围一致。
    - 若 `req_seq < self.wordbook_scope_latest_seq`（晚到的旧请求结果，但因 FIFO 串行实际很少见）：只更新 `wordbooks` 若其不覆盖更新范围？简化起见：**非最新 `req_seq` 一律只推进 `wordbook_scope_applied_seq` 后忽略主体状态更新**（因为最新一次请求的串行执行紧接着会在毫秒后发出自己的完成事件并写入最终正确状态），这样绝不会用旧批次覆盖新选择。
- **对手方案「并发不串行化多个切换任务，只在 UI 事件回来时比 `req_seq` 丢弃旧响应」**：
  - 最强理由：后台任务并发跑吞吐高、不需要 `tokio::sync::Mutex`，代码少两行。
  - 否定理由：只在 UI 丢弃旧响应拦不住「副作用顺序颠倒」——点击 1（Full）的后台线程若比点击 2（Core）的后台线程更晚拿到 `Storage` 锁或更晚写 `config.toml`，那么虽然 UI 显示了 Core，**数据库 `wordbook_words` 和磁盘 `config.toml` 里却停在了 Full**！重启后立刻露馅。用 `tokio::sync::Mutex` 在后台任务外层串行化「写配置 + 改 DB」整个临界段，让落盘顺序严格等于用户点击顺序，才是真正意义上的 last-request-wins。

### D5：范围偏好不入备份、不改 `user_word_states`、跨机恢复语义

- 由于范围选择只存在 `<data_dir>/config.toml` 的 `[study.exam_wordbook_scope]`，`DatabaseExport`（`study_active_days` 无关）与 `sanitize_user_export` 完全不涉及它，`export_user_data_json` 与 `export_user_data_zip` 内 `backup.json` 自然**不含** `exam_wordbook_scope` 字符串、不含 `study.exam_wordbook_scope` 键（测试直接用 `str.contains("exam_wordbook_scope")` 断言为 `false` 做强校验——注意别和词书表 `wordbook_words` 混淆，键名 `exam_wordbook_scope` 在 SQLite 中也不存在，故 SQLite 全库导出 JSON 也不含它）。
- 导入另一台机器的个人 JSON/ZIP 备份时只合并 SQLite 表，不触碰本机 `config.toml`，因此本机所选词书范围保持不变；导入后的 `refresh_all` 也不会重新触发 `seeded_once` 分支去覆盖用户刚选的 `wordbook_words`（`seeded_once` 在进程内已经 `true`，范围重对齐只在用户显式切换或下次启动按本机 `config.toml` 执行）。这一点要写进测试防止后人「优化备份恢复」时误加全量重置词书成员逻辑。
- 用户在切换范围前已标记 `Known` 或 `Learning` 的词：即使从 Core 切到 Full 新增了 1,846 个四级词，新词批次 SQL `LEFT JOIN user_word_states ... WHERE u.state IS NULL OR u.state = 'new'` 依然跳过这些已学词，只从剩余真正未学词里按 `ord` 出题；切回 Core 又切回 Full 后依然如此。`wordbook_progress.known` 在 Core 下可能因部分 Known 词落在核心 2,000 之外而变小——这是**词书范围内统计口径**的正常结果（`total` 与 `known` 都是「当前所选词表内」的数量），而不是词态数据被删了！要在 spec 与 UI 提示中写清楚，避免测试误以为 `known` 永不变化就是保护词态（真正不变的是 `user_word_states` 表中的行与状态值）。

### D6：例句中文译文方案——精确句索引审核映射表 + 课程同句译文回填（不改 TSV、不运行时乱翻）

- **新增静态审核译文映射资产** `assets/lexicon/example_translations.json`：
  - 文件内容格式为扁平 JSON 对象：`{ "<规范化空白后的英文原句>": "<人工撰写并审核的中文译文>", ... }`（例如 `"Can I pay with cash?" : "我可以用现金支付吗？"`、`"Can I have an iced latte?" : "我可以来一杯冰拿铁吗？"`、`"Could we see the menu for one more minute?" : "能让我们再看一分钟菜单吗？"`，其余句子由实施者基于 `roleplay_scenarios.json` 原句上下文逐句撰写并通读审核，严禁直接跑机器翻译后不经审校入库）。
  - 收录目标：当前扩展词库实际用作 `example_en` 的全部 **110 个不同英文-only 句子**（它们已经由 Rust 实测确认 100% 来自仓库 `roleplay_scenarios.json` 的英文-only 行）。允许额外收录其余同池未命中句吗？拍板测试断言 `orphan_keys == 0`（所有键必须是 `extended_lexicon()` 某词条实际持有的 `example_en` 之一），因此**只收录当前实际使用的句子**最干净（目标恰为 **110 条**，测试下限设 `map.len() >= 100` 与 `orphan_keys == 0` 双保险：只要 0 孤儿键且键来自英文-only 集合，要满足 ≥100 基本等价于覆盖全部或几乎全部 110 句，加上整体 ≥95% 覆盖率断言共同兜底）。
  - 为什么**按英文句子原文做键**而不是按 lemma（`word`）做键：
    - 一个句子通常被 2–8 个 lemma 共享（实测最多一句 8 个词共享），按句存一份译文只占约 110 个键（约 15–20 KB JSON 源码），若按 321 个 lemma 存会产生 3 倍重复冗余；
    - 更关键的是**防错配**：lemma 的英文例句将来可能因课程索引调整换成另一句，按 lemma 存的译文就会「文不对题」；按规范化英文原句做键，查到的译文在数学上只属于这句英文原文，永远不会把别的句子的中文贴上来。
- **精确课程译文映射与加载流程（`seeds.rs`）**：
  - `pub const EXAMPLE_TRANSLATIONS_JSON: &str = include_str!("../../../assets/lexicon/example_translations.json");`
  - 新增 `static EXAMPLE_TRANSLATIONS: OnceLock<HashMap<String, String>>`：解析 JSON 为 `BTreeMap<String, String>`（解析失败时先 `unwrap_or_default()` 保底不 panic 启动，但专门测试 `example_translations_asset_loads_and_has_no_duplicate_keys_or_orphans` 会直接 `expect` 解析成功并验证条目数与合法性，保证任何语法/重复键问题在测试阶段立刻爆红）。把键按 `split_whitespace().join(" ")` 规范化、值 `trim()` 去空白且只收非空值。
  - 新增 `fn course_exact_translations() -> &'static HashMap<String, String>`（`OnceLock`）：遍历 `load_builtin_units()` 所有 `payload.lines`（`translation` trim 非空）与 `load_builtin_scenarios()` 所有非空 `starter_translation` 的 `starter_line`，把 `(规范化空白英文原句, 中文译文 trim)` 存入 map（同一英文句出现多次时按与课程索引一致的顺序取较短/先见——统一按英文长度升序后 `entry.or_insert` 即可，同一英文句的译文本就对应同一句话，即使有微调差异也都是该句真实课程译文）。
  - 在 `parse_extended_lexicon` 末尾现有循环（`seeds.rs:266-277`）中**保持 `examples.get(...)` 选句逻辑与 `entry.example_en` 完全不变**（确保带英文例句数仍为实测的 **1,381** 不变、所有英文例句字符串与现行版本一字不差）：
    ```rust
    let course_zh_map = course_exact_translations();
    let reviewed_map = example_translations();
    for entry in map.values_mut() {
        let hit = examples.get(&entry.lemma).or_else(|| { /* 原 lemmatize_candidates 回退原样保留 */ });
        if let Some((en, zh)) = hit {
            entry.example_en = Some(en.clone());
            // 优先级：原课程索引同句译文 -> 精确课程同句译文 -> 静态审核映射表同句译文；全部非空过滤
            let zh_resolved = zh
                .as_deref()
                .map(str::trim)
                .filter(|z| !z.is_empty())
                .map(str::to_owned)
                .or_else(|| course_zh_map.get(en).cloned())
                .or_else(|| reviewed_map.get(en).cloned())
                .filter(|z| !z.trim().is_empty());
            entry.example_zh = zh_resolved;
        } else {
            entry.example_en = None;
            entry.example_zh = None;
        }
    }
    ```
  - 优先级中第 2 步（`course_zh_map.get(en)`）在当前资产下额外命中为 0（因为第一轮双语句已经优先注册进了 `examples`，凡课程有双语句的 lemma 早在第 1 步就有 `Some(zh)`），但作为结构性保障保留它成本极低、且在未来课程句新增后能提供无审核表也准确的自动同句回填。
  - 该实现 100% 离线：`OnceLock` 进程内懒加载一次构建小 `HashMap`（110 项内存可忽略），之后每次查词仍是原有 O(1) `HashMap` 查 `LexiconEntry`，运行时零网络请求、零文件读取（`include_str!` 编译期嵌入二进制）、零 AI 调用。
- **修复 `enrich_lexicon_entry_meta` 同句守卫**（替换 `seeds.rs:199-204` 两段独立 `if`）：
  - 若 `e.example_en` 为 `None` 或 trim 后为空：成套拷贝 `e.example_en = ext.example_en` 与 `e.example_zh = ext.example_zh`（英文和译文永远一起来自扩展层同一句，不会拆开错配）；
  - 否则（`e` 已有英文例句）：若 `e.example_zh` 为 `None`/空白，则比较 `e.example_en` 与 `ext.example_en` 规范化空白后的字符串——**完全相等**才把 `ext.example_zh` 拷给 `e.example_zh`，不相等则保持 `None`；
  - 原有 `tag`/`exchange` 的 `is_none()` 补齐逻辑完全不动（它们与例句无关）。
- **UI 展示过滤与一致性（不编造、命中才显示、未命中只英文）**：
  - `word_lookup.rs`：保持现有 `entry.example_zh`（trim 非空）→ 同句课程行 → 同句材料段落的优先链不变；因为 `entry.example_zh` 回填后覆盖 100% 当前课程/剧本例句，扩展词几乎都会在第一跳就拿到精确译文，key `pop-ex-zh-{lemma}` 自然出现。外部未覆盖例句（如无扩展译文的词条）继续走原同句回退或只显示英文。
  - `wordbook.rs:528`：改为 `word.example_zh.as_deref().map(str::trim).filter(|z| !z.is_empty()).map(|ez| Paragraph::new(ez).key(format!("wb-example-zh-{}", word.lemma)).secondary().build(ui))`——`wordbook_next_new_words` 对扩展词调 `lookup_extended_lexicon_exact` 返回带 `example_zh` 的 `LexiconEntry`，对核心词走 DB + `enrich_lexicon_entry_meta`（已加同句守卫），所以背词卡自动获得准确中文例句。
  - `quick_dict.rs:458`：对 `entry.example_zh.as_deref().map(str::trim).filter(|z| !z.is_empty())` 过滤后再渲染中文 `text`（快速查词走 `Storage::lookup_lexicon` → `lookup_extended_lexicon_exact` 同样拿到回填后的 `example_zh`）。`active_recall` 热身路径 `warmup.rs` 已做 `non_empty_trimmed` 且也从 `LexiconEntry.example_zh` 取值，自动受益无需改动。
- **验收覆盖率硬指标（写进 spec 与测试断言）**：
  1. 静态映射表解析后条目数 `>= 100`（当前 110 目标值），且把 JSON 先用 `serde_json::Value` 解析检查对象键数等于反序列化 `BTreeMap` 长度（抓重复键静默覆盖），每个键规范化后都属于 `extended_lexicon()` 中所有 `example_en` 的集合（`orphan_keys == 0`），每个值 trim 非空、含 `\u{4e00}..=\u{9fff}` 中文字符、长度 `2..=200` 字符。
  2. 扩展词库总体译文覆盖率：统计所有 `example_en` 非空的词条 `total_with_en`，再统计其中 `example_zh` trim 非空的数量 `with_zh`，断言 **`with_zh * 100 >= 95 * total_with_en`**（整数百分比避免浮点边界误差；基线 `1,060 * 100 = 106,000 < 131,345` 未达标，补齐 110 句后 `1,381/1,381 = 100%` 达标）。
  3. 高频子集覆盖率：只统计 `freq_rank.is_some()` 的词条，断言 **`freq_with_zh * 100 >= 95 * freq_total_with_en`**（基线 `1,021/1,330 = 76.77%` 不达标，目标 `1,330/1,330 = 100%`）。
  4. 实测样本点查断言：`lookup_extended_lexicon_exact` 与 `Storage::lookup_lexicon`（无需网络与 API Key）对 `menu`、`cash`、`deadline`、`latte`、`vegetarian`、`peanut`、`receipt` 返回的 `example_en` 保持不变（仍等于上面 Context 列出的原句）且 `example_zh` 非空、含中文、等于映射表中该英文句对应的值；同时核心词 `study`（若 510 核心表中有）或任选 510 核心词原有 `example_zh` 未被扩展层覆盖改动。
- **对手方案 A「重新生成 `ecdict_core.tsv.gz` 加第 10 列译文列」**：
  - 最强理由：例句与译文放在同一行 TSV 里，解析时不用建第二张 `HashMap` 也不用二次查找，概念上「一词一行」最整齐。
  - 否定理由：要改 `scripts/build_ecdict_core.py` 输出格式、重跑 340 万行源数据筛选、`include_bytes!` 打包的新 gzip 字节数与大小改变（需同步核对多处文档/体积断言），为了只覆盖 110 个不同句子却要重写整个 1.8 MB 压缩包；而且 TSV 行是按词组织的，110 个句子分散到 321 行会重复存 321 份中文译文，git diff 也无法像小 JSON 文件那样一目了然地逐句 review。独立小 JSON 映射表用 `include_str!` 打包只增加约 15–20 KB 未压缩体积，TSV 完全不动。
- **对手方案 B「运行时调用 AI / 在线翻译接口或本地机器翻译模型实时翻译未命中英文例句」**：
  - 最强理由：理论上覆盖率能逼近 100%，未来新增课程例句也不用人工写译文，全自动扩展。
  - 否定理由：① 直接违反主 spec 与笔记「不编造机器翻译」和用户明确「不运行时机器乱翻」要求——机器直译常出错（否定、虚拟语气、习语错译），学习者会背错中文意思；② 查词/背词是核心交互路径，等 AI HTTP 请求返回会增加几百毫秒到数秒延迟且引入失败态与配额费用，离线用户完全不可用；③ 若落 SQLite 缓存又违反不升 schema/静态内容不入库边界。静态人工审核表在编译期确定、可 git diff 审校、离线零延迟、永不幻觉，完胜运行时机器翻译。

### D7：文档、NOTICE 与 Agent Notes 处理

- `README.md`：
  - 第 72 行 `（29,106 词）` → `（29,146 词）`（消除与第 37 行及资产实测的不一致）。
  - 第 37 行扩展词库介绍末尾补充：课程/剧本原句索引提供的英文例句中，扩展词条的中文译文由课程同句译文与随包人工审核译文映射表回填，离线展示（当前带英文例句的扩展词条中文译文覆盖率达 100%，硬验收下限 95%）。
  - 第 38 行三本考试词书描述从「每本 **1,000–2,500 词**」改为「6 本分级/主题词书每本 1,000–2,500 词；3 本考试词书（四级 `cet4-core`、六级 `cet6-core`、考研 `ky-core`）支持『核心 2,000（默认）/ 完整考纲（分别 3,846 / 5,406 / 4,801 词）』按本独立切换，范围仅存本机 `config.toml` 且切换不重置任何词态与复习进度」。
- `assets/lexicon/NOTICE.md`：保留原 ECDICT MIT License 全文不动；新增一节说明 `example_translations.json` 是随仓库发布的静态人工审核中文译文资产（对应原句来自仓库自有 `assets/curriculum/roleplay_scenarios.json` 角色扮演英文行；部分精确句译文来自同仓库 `units.json` 与 `starter_translation` 双语课程原句），随二进制分发、不运行时机器生成；原句与译文版权随仓库许可与内容条款，ECDICT 词表部分仍按上文 MIT License 致谢。注意 `NOTICE.md` 第 3 行原有 `约 3 万–4 万词条` 不改（笼统描述成立）或顺手精确为 `29,146 个词条`（原地精确化更好，改掉模糊数）。
- Agent Notes（严格守「禁止把 `## Decision` 改成反面」红线）：
  - `2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md` 的核心 Decision（`tag`/`exchange` 只在内存层不入 SQLite、不升 schema、选词按真实考试标签与词频、不编造机器翻译）**没有被翻转**：本变更继续不升 schema、继续把静态词库放内存层、继续用 `entry_has_tag`、译文是人工审核真实译文不是机器编造——它恰好实现了该笔记 `Consequences` 第 50 行写下的两个**重访信号**（例句中文人工补充译文、词书页「核心 2,000 / 完整考纲」切换）。因此处理方式是：
    - 原地同步该笔记的非 Decision 现行事实（如 `Consequences` 中「当前英文-only 补充例句不显示中文」和「三本新考试词书各 2,000 词…完整考纲可通过挂载完整 ECDICT 查词」两处已知上限更新为现行事实并互链新笔记；`Decision` 第 5 条里描述当时 `cap = 2_000` 的表述旁加一句「后续范围切换见互链新笔记，默认核心容量不变」的非翻转事实补充，或保持 `Decision` 原貌只在 `Consequences` 同步事实——拍板采用**保持 `## Decision` 原文不动、只更新 `Consequences` 代价与重访信号小节的事实状态并互链**，最稳妥过门禁与审计）；
    - 新开 `.agents/notes/implemented/feature/2026-12-29-exam-wordbook-scope-and-gloss-translations.md` 记录完整决策（范围存 `config.toml` 单事务反连接对齐、单锁节级原子配置接口与并行锁协调、静态按英文句索引审核映射表与 `enrich` 同句守卫）与放弃的备选（全 `INSERT OR IGNORE` 只增不删导致切不回核心、运行时机器翻译、重生成 10 列 TSV、存 SQLite/画像随备份同步，先写最强理由再否定），并当场审计 `config.toml`、`example_zh`、词书相关活跃笔记补互链。

## Risks / Trade-offs

- [全量范围词数（3,846–5,406）比核心大 1.4–2.7 倍，用户背词压力变大] → 默认仍为「核心 2,000」向后兼容且只在用户主动点击时切完整；UI 按钮文案直接写明「完整考纲（N 词）」让用户切之前知道总量；范围内已标 Known 的词不会作为新词重复出现。
- [Full → Core 切换后 `wordbook_progress.known` 等「词书内进度条」数值变小被用户误解为词态丢失] → 在切换完成 toast 与 `design`/`spec` 中明确「词态与复习进度已全部保留，进度条统计当前所选词表范围」；测试直接校验 `user_word_states` 表行数与状态字段 100% 不变来兜底。
- [若为本节偏好另建一把独立 Mutex 或新建平行配置写函数，会与 PR #4 已落地的配置写锁不互斥，造成同文件两把锁] → 直接复用 PR #4 已实现的 `english_ai::update_config_toml`（根 table 闭包，内部只有它自己的一把进程级锁），本变更**不新增任何配置写函数、不新建任何配置 Mutex**；用并发测试同时写 `[ai]`、`[audio]`、`[study]` 不同键证明跨节零丢失。
- [外部脚本或编辑器在应用运行期间直接改写 `config.toml`] → 本变更所有写 `config.toml` 都通过 `english_ai::update_config_toml` 在其进程内共享锁与原子替换内完成，同目录临时文件 `rename` 保证外部读者不会读到半截文件；PR #4 已把 App 内 `paths::save_input_device_id`、`patch_whisper_paths_in_config`、`AiConfig::save_to_file`/`save_ai_settings_to_file` 全部收敛到这一同一锁内入口，App 进程内所有写方均互斥。
- [人工审核译文由实施者撰写，个别句子语气或词义贴近度仍可能有人为主观偏差] → 映射表按精确英文句作键、独立小 JSON 文件便于逐行 PR review 与后续单句热更新（只改 JSON 重编译即可，不动 1.8MB TSV）；测试强制每条含中文字符且非英文复写、`NOTICE.md` 标明人工审核资产来源。
- [DB 同步与 `config.toml` 跨文件无法做单 SQLite 事务式原子提交] → 在 `spawn_blocking` 内先写原子配置（配置失败则 DB 完全不写）再开单事务写 DB，DB 失败时在 `spawn_blocking` 内补偿回写旧配置并返回可重试错误；即使进程在极窄两步之间崩溃，下次启动以 `config.toml` 为准在首次种子时自动把 DB 词表重对齐到配置值（自愈收敛，无永久不一致）。

## Migration Plan

1. **实施顺序（无 SQLite schema 迁移）**：
   - 第一步：`english-core` 新增 `exam_wordbook.rs`（枚举、常量、映射与纯转换）及单测。
   - 第二步：前置确认 PR #4 已合入 `main`（`english_ai::update_config_toml` 已提供并在 `lib.rs` 导出）；`english-ai` 只新增只读辅助 `read_config_string_subtable` 并导出，写配置全部直接调用 PR #4 的 `update_config_toml`，补跨节并发与只读解析测试。
   - 第三步：`english-storage` 实现 `expanded_wordbook_lemmas_for_scope`（旧函数委托 Core）、`seed_builtin_assets_with_exam_scopes`、单事务 `apply_exam_wordbook_scopes` 与 `SeedReport.wordbook_words_pruned`；撰写并人工审核 `assets/lexicon/example_translations.json`（用辅助 Python 只读脚本列出当前 110 个待译英文句逐个核对），接入 `parse_extended_lexicon` 与 `enrich_lexicon_entry_meta` 同句守卫，更新 `NOTICE.md`；配齐容量/幂等/词态与卡片复习零丢失/覆盖率与同句配对测试。
   - 第四步：`english-app` 接入启动读取与首次种子带范围、后台串行 `set_exam_wordbook_scope` 与 `AppEvent` 处理、词书 UI 开关与徽标/副标题/空白过滤，配齐非阻塞/last-request-wins/重启持久化/备份隔离/无头 UI 命中与未命中测试。
   - 第五步：修正 README 第 37、38、72 行表述，同步并新建互链 Agent Notes，跑全仓测试、clippy/fmt/boundaries 与笔记三线脚本，OpenSpec 严格校验后按规则同步 `openspec/specs/offline-lexicon-and-wordbooks/spec.md` 并归档。
2. **部署路径与首次启动行为**：
   - 本变更不改 SQLite 表结构和 `PRAGMA user_version`（与并行的 Schema v7 前台计时变更解耦——无论数据库当前 `user_version` 是 6 还是 7 都原样工作）。
   - 老用户（从未设置过 `[study.exam_wordbook_scope]`）：启动读取得到空 map → 默认全 `Core` → 首次种子与现行 `2,000` 输出逐词一致，`wordbook_words` 对齐结果为 0 新增 0 删除（无感升级）。
   - 用户切换过范围后：选择已原子写入 `config.toml`；下次重启 `AppState::build` 读出保存范围，`refresh_all` 首次后台种子在 `spawn_blocking` 内先调 `seed_builtin_assets_with_exam_scopes` 对齐三本考试词书成员，再读取 `wordbooks`/`wordbook_progress`/`wordbook_next_new_words`——UI 首屏即显示保存的范围词数与新词批次，不闪跳。
3. **回滚策略**：
   - 回滚代码到旧版本二进制：因为本变更不升 schema，`config.toml` 中多出的 `[study.exam_wordbook_scope]` 节对旧版所有配置解析器（`toml::from_str::<toml::Value>` 取指定节、`AiConfig` 读 `ai` 节）都是无害的未知节，会被忽略且不会被删除（旧 `save_to_file` 与 `save_input_device_id` 都是读根表再写回对应节，保留未知根节）。若用户在 Full 范围下回滚到旧版代码，旧版 `seed_builtin_assets` 只 `INSERT OR IGNORE` 核心 2,000 不删多余行，因此 DB 词表可能保留比 2,000 多的链接（这是旧版「只增不删」的固有行为），但**用户词态与复习记录 100% 完好无损**。若希望回滚后词表立即恢复精确 2,000，可在回滚前切回核心 2,000 或在回滚后用任意新版二进制切回核心 2,000 一次即可幂等修剪。
   - 如需单独回退某本词书范围，用户无需改数据库：直接删除 `config.toml` 中对应 slug 行（或改回 `"core"`）并在应用内切换一次即可精确重对齐；手动删 `config.toml` 中该节对应用安全无其他影响。
