# Agent Note: 考试词书双范围切换与扩展例句同句审核中文译文回填

Status: implemented

## Problem

1. 四级（`cet4-core`）、六级（`cet6-core`）、考研（`ky-core`）三本基于真实 ECDICT 考试标签的内置词书此前固定截取前 `2,000` 个高频词，完整考纲内的中低频词（实测分别 `3,846` / `5,406` / `4,801` 词）无法直接在词书模式内背诵；若在切换范围时暴力清空重建词书或 `wordbook_words`，既要防范外键级联误删，也要确保不改 SQLite schema、不丢用户词态与复习记录、且 UI 线程不阻塞。
2. 内存扩展词库中共有 `1,381` 个词条命中课程/剧本英文例句，其中 `1,060` 个（`76.76%`）来自双语课程/开场行、其余 `321` 个（对应 `110` 个不同角色扮演英文原句）没有中文译文；同时 `seeds::enrich_lexicon_entry_meta` 此前分别独立判断 `e.example_en.is_none()` 与 `e.example_zh.is_none()`，若某数据库词条自带不同的英文例句但缺少中文译文，会错误借用扩展词库另一句英文的中文译文。

## Decision

1. **三本考试词书双范围模型与核心前缀不变式（`crates/core/src/exam_wordbook.rs`、`crates/storage/src/seeds.rs`）**：
   - `english-core` 定义纯逻辑类型 `ExamWordbookScope { Core, Full }`（默认 `Core`，序列化 `"core"`/`"full"`，容错解析仅 `"full"` 大小写不敏感命中，其余一律回退 `Core`）、三本 slug 与标签映射常量（`cet4-core → cet4 / 3,846`、`cet6-core → cet6 / 5,406`、`ky-core → ky / 4,801`）及 `ExamWordbookScopes = BTreeMap<String, ExamWordbookScope>`，供 UI O(1) 读取词数，不在渲染闭包展开 29k 词表。
   - `expanded_wordbook_lemmas_for_scope(wb, scope)` 对非考试 6 本词书完全忽略 `scope` 保持原选择器与容量；对三本考试词书沿用「60 个精选种子去重保序 + 其余 `entry_has_tag` 词条按 `(freq_rank 非正记 999_999, lemma 字母序)` 升序」规则，仅将上限设为 `Core => 2_000` / `Full => usize::MAX`。`expanded_wordbook_lemmas(wb)` 保留原签名委托 `Core`。经测试验证，核心 `2,000` 严格是完整词表的逐词前缀，完整列表无重复且 `100%` 含对应考试标签。

2. **单事务 `INSERT OR IGNORE` + 临时表反连接修剪（零 schema 变更、零词态损失，`crates/storage/src/v2.rs`）**：
   - 不升级 `SCHEMA_VERSION`（保持 `6`）。`seed_builtin_assets_with_exam_scopes` 与 `apply_exam_wordbook_scopes` 在单个 `unchecked_transaction()` 内对齐三本考试词书：对 `wordbooks` 只用 `INSERT OR IGNORE`（绝不 `REPLACE`/删除，避免触发 `wordbook_words.wordbook_id ON DELETE CASCADE`）；成员追加只用 `INSERT OR IGNORE INTO wordbook_words`；当从完整切回核心时，在同一事务内创建 `CREATE TEMP TABLE IF NOT EXISTS exam_scope_target_lemmas (lemma TEXT PRIMARY KEY) WITHOUT ROWID` 写入目标词集，再用 `DELETE FROM wordbook_words WHERE wordbook_id = ?1 AND lemma NOT IN (SELECT lemma FROM temp.exam_scope_target_lemmas)` 精确剪除越界关联，最后按真实 `COUNT(*)` 更新 `wordbooks.word_count`。
   - `user_word_states` 以 `lemma` 为独立主键，与 `wordbook_words`、`items`、`cards`、`reviews` 均无删除级联外键关系；因此反复切换范围不会改动任何学习词态、计数或复习记录，已掌握词重入词表也不会再次作为新词返回。非考试 6 本词书绝不执行修剪块；`seed_builtin_assets` 保留签名并委托空映射（默认核心 `2,000`）。

3. **偏好仅存本机 `config.toml`、复用共享原子配置锁与后台串行 last-request-wins（`crates/ai/src/config.rs`、`crates/app/src/state_wordbook.rs`）**：
   - 三本考试词书范围持久化到本机 `config.toml` 的 `[study.exam_wordbook_scope]` 子表，绝不写入 SQLite 任何表、绝不进入个人 JSON 备份或完整 ZIP 的 `backup.json`，跨机导入备份不改本机范围。
   - 所有写入与失败补偿直接复用 [config.toml 原子并发更新与凭据保护笔记](../bug-fix/2026-12-29-config-toml-atomic-update-and-credential-protection.md) 的唯一共享锁入口 `english_ai::update_config_toml`（不新建第二把配置锁），完整保留 `[ai]`/`[audio]` 与其他节并在 TOML 损坏时拒绝覆盖原文件；`crates/ai/src/config.rs` 仅新增只读辅助 `read_config_string_subtable` 供启动加载。
   - `AppState::set_exam_wordbook_scope` 乐观更新内存并同步递增 `wordbook_scope_latest_seq` 与按词书记录的 `wordbook_scope_latest_seq_by_slug`，将任务同步压入单一 FIFO 后台消费协程（`tokio::sync::mpsc::unbounded_channel`，彻底杜绝多线程运行时并发抢锁导致的旧请求乱序覆写；同一词书的过期请求在执行前合并跳过，跨词书请求按入队顺序各自落盘）。每笔任务在 `spawn_blocking` 中以磁盘 `config.toml` 为单一事实源：先在 `update_config_toml` 闭包内记录写入前该键的真实旧值并取得写入后的完整 `ExamWordbookScopes`，再严格以该持久化范围调用 `st.apply_exam_wordbook_scopes`（若 DB 失败则把该键精确补偿还原为写入前的磁盘原值或删除）。`AppEvent::ExamWordbookScopeApplied` 回传完整 `applied_scopes` 实时推进 `applied_exam_wordbook_scopes`，在写回当前词书进度/批次时同步推进 `wordbook_batch_guard` 水位线、过滤 `wordbook_pending_known`，若切换期间用户切入该词书则自动补发 `load_wordbook_batch` 刷新。`AppState::refresh_all` 首次种子改调 `seed_builtin_assets_with_exam_scopes` 在首快照前对齐范围。

4. **静态人工审核译文映射表与 `enrich_lexicon_entry_meta` 同句配对守卫（`assets/lexicon/example_translations.json`、`crates/storage/src/seeds.rs`）**：
   - 保持 `ecdict_core.tsv.gz`（9 列、`29,146` 词）与 `core_lexicon.json`（`510` 词）字节不变。新增编译期 `include_str!` 静态映射 `assets/lexicon/example_translations.json`，键为扩展词库实际使用的 `110` 个规范化英文-only 剧本原句、值为人工审核中文译文，由纯标准库只读脚本 `scripts/verify_example_translations.py` 校验来源与格式，并在 `assets/lexicon/NOTICE.md` 声明资产归属与许可。
   - `parse_extended_lexicon` 保持英文例句选句不变，按「原双语译文 → 同句课程/开场原译文 → 静态审核映射表」优先级回填非空 `example_zh`，使扩展例句中文覆盖率从 `1,060/1,381`（`76.76%`）提升至 `1,381/1,381`（`100%`，带词频子集 `1,330/1,330 = 100%`），测试以 `≥95%` 为硬下限并锁定零孤儿键与零重复键。
   - `enrich_lexicon_entry_meta` 改为同句配对守卫：仅当词条 `example_en` 为空时成套拷贝 `(example_en, example_zh)`；若已有非空 `example_en`，仅在其空白规范化后与 `ext.example_en` 相等且原 `example_zh` 为空时才补入 `ext.example_zh`，绝不错配其他英文句的译文。背词卡、查词弹窗与快查抽屉对 `example_zh` 统一执行 `.map(str::trim).filter(|z| !z.is_empty())`，未命中或空白仅渲染英文例句。
   - 相关历史背景与先决决策见 [扩展词典 9 列 tag/exchange、课程原句例句索引与 3 本真实考试词书](2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md)（已同步其 `Consequences` 现状）。

## Alternatives considered

- **切换范围时只对 `wordbook_words` 做追加不做修剪** — 最强理由是实现最简单且完全没有 `DELETE` 语句；但用户从「完整考纲」切回「核心 2,000」后，`wordbook_progress.total` 仍显示 3,846/5,406/4,801 且新词批次仍会继续下发 2,000 名以后的生僻词，开关实质失效。采用同事务临时表反连接只修剪越界关联，既保证精确切回 2,000 又绝不触碰 `user_word_states`。
- **数据库始终存全量词表、在查询阶段由 Rust 层按范围过滤并重写分页** — 最强理由是切换零 SQL 写入；但 `wordbook_progress`、`wordbook_next_new_words` 与 `list_wordbooks`（`wordbooks.word_count`）全部依赖 SQL 聚合与 `LIMIT` 分页，运行时侧过滤会割裂 SQL 计数、破坏现有单测并迫使每条查询重复加载 29k 扩展词表。单事务重对齐让所有 SQL 统计与查询逻辑零分叉。
- **将考试词书范围存入 SQLite `learner_profile` 并随 JSON/ZIP 备份跨机同步** — 最强理由是换机器恢复备份时自动延续范围选择；但按本机词书学习节奏切换属于轻量本地配置，存库需升 schema 且跨机导入会静默改写目标设备本机偏好。存 `config.toml` `[study.exam_wordbook_scope]` 保持 schema v6 零迁移且备份隔离清晰。
- **在运行时对缺失中文例句调用在线 AI 翻译或重新生成 10 列 `ecdict_core.tsv.gz`** — 最强理由是前者无需维护静态文件、后者可把例句直接压进 TSV；但运行时翻译违背离线零配置与绝不编造译文约束，重生成 10 列 TSV 会打破 9 列向后兼容格式并把课程例句耦合进 ECDICT 词表构建。独立静态 `example_translations.json` 体积仅约 13 KiB、可逐句审计且零侵入既有 TSV。

## Consequences

- **收益**：四级/六级/考研三本词书支持按本独立在核心 2,000 与完整考纲（3,846 / 5,406 / 4,801）间非阻塞切换，双向往返幂等且 100% 保留词态与 FSRS 复习记录；配置写入复用共享原子锁保护凭据、损坏 TOML 不覆写、备份零泄漏；扩展词条英文例句 100% 具备经审核同句中文译文且离线开箱可用，`enrich_lexicon_entry_meta` 彻底消除跨句错配。
- **代价与已知上限**：范围切换涉及跨文件两步写（先原子更新 `config.toml`，再单事务更新 SQLite；DB 失败时尽力补偿回写 `config.toml`）——在极少数进程强杀崩溃恰好发生于两步之间时，磁盘配置与 DB 关联可能短暂相差一步，下次重启时 `refresh_all` 会以 `config.toml` 为准重新调用 `seed_builtin_assets_with_exam_scopes` 自动收敛对齐；单次全量切范围需在后台事务写入/修剪最多 3,406 行 `wordbook_words`（桌面 SQLite 耗时数毫秒，期间 UI 按钮置灰防重入）。**重访信号**：当内置剧本新增英文-only 例句导致覆盖率逼近 `95%` 下限时，执行 `scripts/verify_example_translations.py` 补充人工审核译文；若未来扩展至十余本可切换大词书，再评估是否用持久化范围元数据表替代逐本临时表全集比对。

## Verification

- `cargo test --locked -p english-core exam_`：核心范围枚举、默认/容错解析、三本 slug 与 `3,846`/`5,406`/`4,801` 常量映射及原始字符串过滤全绿。
- `cargo test --locked -p english-ai --test suite_ai section_config_patch_tests`：`update_config_toml` 跨节并发无丢键、损坏 TOML 拒绝覆盖与 `read_config_string_subtable` 只读辅助 4 项全绿。
- `cargo test --locked -p english-storage --lib seeds` & `cargo test --locked -p english-storage --test suite_storage_core exam_wordbook_scope_and_gloss`：双范围精确词数与核心前缀、双向往返幂等与词态/卡片/复习零丢失、`PRAGMA foreign_key_check` 0 违规、非考试 6 本不变、静态译文资产 `110` 句零重复/零孤儿与 `1,381/1,381`（100%）覆盖率、同句守卫离线查词全部通过。
- `cargo test --locked -p english-app --lib state_wordbook` & `cargo test --locked -p english-app --test suite_learning_v2 wordbook_scope_and_gloss_app`：状态事件序号守卫与错误回滚、App 级切换往返/重启持久化/连续点击最新获胜/损坏配置中止/SQLite 与 JSON+ZIP 备份零泄漏、无头 `rune::Runtime` 词书范围开关与三端（查词弹窗/背词卡/快查抽屉）命中显示与未命中空白抑制全部通过。
- `python3 scripts/verify_example_translations.py`、`python3 scripts/verify-workspace-boundaries.py`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 与 Agent Notes 三线门禁脚本全部通过。
