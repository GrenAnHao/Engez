# Agent Note: 扩展词典 9 列 `tag`/`exchange`、课程原句例句索引与 3 本真实考试词书

Status: implemented

## Problem

内置离线词典分两层：SQLite `lexicon_entries` 里的 510 词精选核心词（带人工双语例句）与打包在二进制里的 gzip TSV 扩展词库（`seeds::extended_lexicon()` 懒加载内存 `HashMap`）。此前扩展词库有三大内容缺口：

1. `ecdict_core.tsv.gz` 只有 **7 列**（`lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank`），生成脚本 `scripts/build_ecdict_core.py` 虽然读取了 ECDICT 的 `tag` 和 `exchange` 用于筛选和词形过滤，却在写出 TSV 时把它们丢弃了——结果离线查词看不到该词属于四级/六级/考研哪类考试词汇，也看不到过去式/过去分词/现在分词等真实词形变化（虽然内置词形还原函数只服务查词映射，没有把变化形式展示给用户）。
2. 29k 扩展词条的 `example_en`/`example_zh` 几乎全是 `None`（仅 510 核心词在 SQLite 有例句），用户在阅读或查扩展词时缺乏语境。
3. 6 本内置词书全部按 `cefr` 等级或中英关键词字符串匹配扩充（如 `b2-exam` 只是筛 `B2` 的 CEFR 推断词，里面混着未必属于四六级/考研考纲的词），没有真正按 ECDICT 官方 `cet4`/`cet6`/`ky` 考试标签划定的考试核心词书。

## Decision

1. **`tag` 与 `exchange` 只加在扩展内存层与 `LexiconEntry` 结构体上，绝不升级 SQLite 表结构**：
   - 关键架构事实：`Storage::lookup_lexicon` 按「SQLite `lexicon_entries` 精确 → 内存 `extended_lexicon()` 精确 → 外部 ECDICT 精确 → 内置核心词形还原 → 内置扩展词形还原 → 外部词形还原候选」查询（精确阶段内置扩展层必须（must）排在外部 ECDICT 之前：内置 29,146 词条带精选 `tag`/`exchange`/清洗释义/例句，而 `lookup_stardict_exact` 返回的外接行不带这些富化字段；本层顺序在后续 PERF-1 优化中明确保留并用测试锁定）；`wordbook_next_new_words` 对核心表查不到的词也回退到 `seeds::lookup_extended_lexicon_exact`。扩展词库本来就**不落 SQLite**（且 `export_user_data` 特意排除内置静态词典，跨机备份只备份用户数据）。因此加 `tag`/`exchange` 不需要 `ALTER TABLE lexicon_entries`、不需要升 `SCHEMA_VERSION`（继续保持 `6`）、不影响用户备份。
   - `core/src/lexicon.rs` 的 `LexiconEntry` 新增 `#[serde(default)] pub tag: Option<String>` 与 `#[serde(default)] pub exchange: Option<String>`（`core_lexicon.json`、外部 ECDICT 映射等所有 JSON 反序列化向后兼容；所有显式构造 `LexiconEntry` 的代码字面量补齐 `tag`/`exchange` 字段）。对于 SQLite 查出的 510 核心词条，`Storage::lookup_lexicon_exact` 与 `wordbook_next_new_words` 在返回前调用 `seeds::enrich_lexicon_entry_meta(&mut e)`，用内存扩展表的 `HashMap` O(1) 查找补齐缺失的 `tag`/`exchange`（核心词原有精选例句不变）。
2. **9 列 TSV 重新生成与二进制体积预算**：
   - `scripts/build_ecdict_core.py` 新增 `--sqlite <stardict.db>` 选项（从本地官方 `stardict.db` 以只读 URI `mode=ro` 流式游标读取 340 万行，无需重新下载 CSV；不传 `--sqlite` 时保持原下载 `ecdict.csv` 逻辑不变）与 `--out` 输出路径参数，并把 `parse_positive_int` 改为兼容 SQLite INTEGER 列与 CSV 字符串列。
   - 筛选规则（牛津 3000、Collins 1–5、考试标签集、BNC/COCA 前 25,000、中文释义过滤、非纯词形交叉引用剔除、同词形优先级 `priority_score` 择优）与原逻辑完全一致。输出 **9 列**：前 7 列顺序与格式严格不变（旧读取器按位置读前 7 列仍兼容），第 8 列 `clean_tag`（保留 ECDICT 原始空格分隔小写标签 token 序列，过滤非法字符、上限 48 字符整词截断），第 9 列 `clean_exchange`（只保留符合 `k:v` 合法模式的键值段，以 `/` 连接，整段不截断到半个词、总上限 140 字符）。
   - 用已经验证过 SHA-256 的官方 1.0.28 `stardict.db` 生成：`3,402,564` 行筛出 **29,146** 个精选词条（比 CSV 源时代的 29,106 多 40 个，因 SQLite 与 CSV 源中少数字段格式微调，属同一筛选规则下的正常源差异，文档与 README 统一更新为 `29,146`）。实测压缩包从原 `1,662,469` 字节（1.59 MiB）变为 **`1,905,908` 字节（1.818 MiB）**，**净增仅 `243,439` 字节（约 237.7 KiB，+14.6%）**——因为 `gzip -9` 对大量重复的 `d:/p:/i:/s:` 词形前后缀压缩率极高，远低于 3.5 MiB 二进制预算上限。解压后 TSV 文本约 4.49 MB（进程内 `OnceLock` 懒加载时才解析，不打开词典不占这部分内存）。
3. **真实词形与标签纯函数（供 UI 和词书选择共用）**：
   - `entry_has_tag(entry, tag)`：对 `entry.tag` 按 `split_whitespace()` 做**完整词元**精确匹配（大小写不敏感），杜绝用 `"cet4" in tag` 子串把别的标签误判进来。
   - `entry_tag_labels(entry)`：按固定学习顺序输出已知标签徽章文本：`中考(zk)`、`高考(gk)`、`CET-4(cet4)`、`CET-6(cet6)`、`考研(ky)`、`雅思(ielts)`、`托福(toefl)`、`GRE(gre)`，只映射这些可信学习标签，避免把未知标签噪声堆进卡片。
   - `common_exchange_items(exchange)`：解析 `k:v` 键，按固定优先级 `p`(过去式) → `d`(过去分词) → `i`(现在分词) → `3`(三单) → `s`(复数) → `r`(比较级) → `t`(最高级) 排序（已核实真实 ECDICT 中 `p` 是过去式、`d` 是过去分词，两者不可混为同一标签），忽略 `0`/`1` 元数据键，最多返回 **4** 项 `(中文标签, 词形)`。
   - 查词卡片 `views/word_lookup.rs` 的 `build_lookup_popover_body`（现为 `pub`）：在 `meta_tags` 中 CEFR 标签之后追加所有 `entry_tag_labels` 徽章——初版用 `TagColor::Warning` 琥珀色，实机渲染发现当前主题下 `Warning` 是浅黄字配浅黄底几乎不可读、且一排标签与右侧「朗读」按钮在 340px 弹窗内互相重叠溢出，现已统一改用 `views/common.rs::subtle_tag_pill`（`theme.primary.bg/border/text` 高对比蓝胶囊）与 `subtle_state_pill`（中性灰状态胶囊），用纯 Taffy `row().flex_wrap()` 自动换行（不用测量宽度会溢出的非收缩子项），`Popover.width` 从 `340.0` 调为 `380.0`（内层正文宽约 356px）；在释义下方用带 key `lookup-exchange-<lemma>` 的 `Paragraph` 显示 `"词形：过去式 abandoned · 过去分词 abandoned · 现在分词 abandoning..."`（没有常用词形时不渲染该行）。注意：词典分层是「精确表面词优先」，因此查询 `abandoned` 会命中独立形容词词条 `abandoned`（它的 ECDICT 标签只有 `toefl`、无动词 exchange），而查询 `abandon` 才显示 `cet4` 徽章与过去式变化——这是正确的词典词条区分行为（测试已专门区分二者）。
4. **基于仓库自有课程原句的例句索引（真实句子，绝不编造）**：
   - `seeds.rs` 新增 `OnceLock<HashMap<String, (String, Option<String>)>>` 的 `curriculum_examples()`：第一轮收集 `units.json`（扩充后 26 单元共 182 句双语行）中译文非空的句子与 30 个剧本 `starter_line`/`starter_translation` 双语对，按英文长度升序优先入库（更短更清晰的句子优先）；第二轮收集剧本 `offline_shadow_lines`（90 句英文原句）与 `sample_replies` 英文原句作补充（中文翻译不编造，填 `None`）。
   - 每句规范化空白、要求长度 12–180 字符且至少 3 个单词，抽取长度 ≥3 的纯字母 token 并跳过约 30 个超高频虚词（the/and/have/what/can 等）；每个 token 同时登记原始小写形式与 `lemmatize_candidates(token)` 给出的候选词根（先到先得 `entry.or_insert_with`），使扩展词条按 lemma 查找时能命中包含其屈折形式（如 `running` 之于 `run`）的例句。随后在 `parse_extended_lexicon` 末尾为所有 `example_en` 为空的扩展词条填入命中的 `(example_en, example_zh)`（`example_zh` 可能为 `None`，UI 当前只展示英文 `example_en` 行）。测试实测命中 ≥1,000 个扩展词条获得真实上下文例句（下限断言为 1,000）。
5. **新增 3 本基于真实 ECDICT 考试 `tag` 的词书（总数 6 → 9）**：
   - 在 `assets/curriculum/wordbooks.json` 追加 `cet4-core`（四级核心词书 CET-4，`cefr_range: "B1-B2"`）、`cet6-core`（六级核心词书 CET-6，`cefr_range: "B2-C1"`）、`ky-core`（考研英语核心词书，`cefr_range: "B2-C1"`），`goal_tag` 均为 `"exam"`。每本的 60 个精选核心种子 `lemmas` 专门从「510 核心词集合 ∩ 扩展词带对应考试 tag 的集合」交集中按词频升序选出——交集实测分别为 **207（cet4）/ 249（cet6）/ 275（ky）** 个核心词，充足且保证通过原有「`wb.lemmas` 必须全部存在于 510 核心词 JSON」的种子校验断言，同时**连 60 个种子自身也都带对应考试标签**！
   - `expanded_wordbook_lemmas` 新增 3 个非捕获选择器：用 `entry_has_tag(e, "cet4"/"cet6"/"ky")` 严格匹配标签词元，目标容量 `cap = 2_000`，排序键 `(0, freq_rank 非零值否则 999_999)`（`freq_rank` 升序即越常用越靠前，平级按字母序），因此三本词书最终扩充词表分别为 2,000 词且**100% 的词条（含种子）都带对应官方考试标签**。
   - 种子入库 `seed_builtin_assets` 对 `wordbooks` 与 `wordbook_words` 使用以 `slug` 为 ID 的 `INSERT OR IGNORE`，并在每个进程首次加载时执行——因此**老用户升级后启动应用即自动多出这 3 本新词书（6 → 9）**，原有 6 本与学习词态不受影响；UI `wordbooks` 副标题文案同步更新为「9 本内置词书（6 本分级主题 + 3 本四六级/考研考试词书）…」，测试中 `wordbooks.len() == 6` 的断言同步改为 `9`（`export_all` 全表导出测试 `decoded.wordbooks.len()` 也同步为 9）。

6. **例句双语展示、例句内点词原地查义与「返回原词」（后续用户反馈补齐）**：原弹窗例句只是一整行 `Paragraph`（只支持整句复制、无中文翻译），而用户在正文里习惯了点词查义。现在 `build_lookup_popover_body` 的例句块改为：
   - 顶部「例句（点单词可查词义）」说明与小号 `朗读例句` 按钮（保留 key `pop-ex-tts-<lemma>`）；英文部分用 `row().w_full().flex_wrap()` 渲染可点击词元（key `pop-ex-<lemma>-w<tok_idx>`，当前词用 `theme.primary.bg` 淡色高亮）；
   - 中文翻译只在有真实来源时展示（优先级：`entry.example_zh` → `curriculum_units` 中相同英文行的 `translation` → `segments_by_material` 中相同 `text` 的 `translation`，绝不为英文-only 补充例句编造译文），带 key `pop-ex-zh-<lemma>`；
   - 点击例句中某单词调用 `AppState::lookup_example_word_in_popover(word, example_context)`（`crates/app/src/lexicon/mod.rs`）：复用内部 `lookup_word_token_keep_return` 并沿用当前弹窗的 `(line_idx, tok_idx)` 锚点发异步查询（不开嵌套 `Popover`），通过 `LexiconEvent::LexiconLookupReady` 原地替换弹窗内容（弹窗不跳到别的单词上）；首次从父词跳走时用 `AppState.lexicon.lookup_return_to: Option<(String, String)>` 记下原词 `(surface, context)` 并在弹窗顶部显示「返回 `<原词>`」按钮（key `pop-back-to-parent` → `restore_lookup_parent()`），直接点正文单词（`lookup_word_token` 清 `lookup_return_to`）或关闭弹窗时清空该历史。跨篇互链：紧凑错题卡与热身选义清洗见 [快速查词与桌面体验笔记](2026-12-26-quick-dictionary-heatmap-and-polish.md)，TTS 失败提示优化见 [在线 TTS 笔记](../bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md)。

## Alternatives considered

- **为 `lexicon_entries` 表加 `tag`/`exchange` 列并把 29,146 个扩展词全部 `INSERT` 进 SQLite** — 最强论据是所有词典数据统一在一张 SQL 表里，查询可以走 SQL `WHERE tag LIKE ...`；但这会把原本懒加载于内存的静态只读词典持久化进每个用户的 `user-data.db`（膨胀用户库十几 MB、拖慢迁移和备份导出扫描，违背 AGENTS.md「静态内置词典与用户个人数据严格分离、用户备份剥离静态词典」的核心设计！）。既然扩展词库已经是内存 `HashMap` 层且查词链路已自动回退到它，在内存层扩充字段与词书选择既零数据库体积膨胀又零 schema 升级风险。
- **为 29k 扩展词接入外部例句语料库或下载额外句子包来“凑齐每词一句”** — 最强论据是例句覆盖率能从几千词拉到接近每词一句；但外部语料（如 Tatoeba）体积动辄数十到数百 MB，显著增大仓库与二进制，且机器抓取句子难度/质量参差，也可能引入许可署名负担。仓库自身的 26 个微课单元（182 句精修双语对话/短文）与 30 个口语剧本原句都是已经过审、版权干净的真实语境句子，给其中高频出现的词配上这些真实例句远好于假句或臃肿语料。
- **直接修改现有 `b2-exam` 词书改用 `cet4`/`cet6` 标签过滤而不新增词书** — 最强论据是不改变词书数量、UI 不需要改文案；但存量老用户可能已经把 `b2-exam` 设为主词书、产生了部分词条进度与 `wordbook_words` 关联，悄悄换掉整本书的词条列表会让正在背的词序和进度映射变得混乱。保留原 6 本不动，新增 3 本独立考试词书让真正备考四级/六级/考研的用户主动选择，完全不打扰存量用户。
- **只存 `tag` 字符串而不写 `common_exchange_items` 解析器，把原始 `p:.../d:...` 串直接丢给用户看** — 最强论据是少写 40 行解析代码；但 ECDICT 的 `p/d/i/s/3` 单字母键代码普通学习者根本看不懂，且 `p` 与 `d` 顺序在原始串里常是 `d` 在前。写统一解析器排序并用中文标签展示最多 4 个常用变化，才是真正可用的产品功能。

## Consequences

- **收益**：扩展离线词典在不升级 SQLite schema、不膨胀用户数据库和备份的前提下新增了考试标签与真实词形变化；查词弹窗能直观看到 `CET-4`/`CET-6`/`考研` 等琥珀色考试标签徽章与中文标注的词形变化；超过 1,000 个扩展词获得了来自课程真实语境的例句；四级、六级、考研三本词书的词条 100% 对应 ECDICT 官方标签（告别把普通 B2 词当四级词的伪考试词书），老库自动增量获得新词书且用户词态不受影响；TSV 压缩包只增加约 238 KiB，二进制体积代价极小。
- **代价与已知上限**：内存 `LexiconEntry` 新增两个 `Option<String>` 字段使 `29,146` 条扩展词条首次加载时多占约 4–5 MB 常驻内存（仅在第一次查扩展词时懒加载发生）；课程例句索引按词根候选匹配，例句可能来自该词的另一种词性用法（例如名词例句配给动词 lemma），但句子本身 100% 是包含该词形家族的真实英语原句。后续已落地两项配套演进（详见 [考试词书双范围切换与扩展例句同句审核中文译文回填](2026-12-30-exam-wordbook-scope-and-gloss-translations.md)）：三本考试词书保留默认「核心 2,000」不变，并支持在背词书界面按本独立切换「完整考纲」（分别 `3,846` / `5,406` / `4,801` 词，单事务幂等重对齐且绝不重置用户词态）；扩展英文例句已通过同句课程译文与编译期静态审核映射表补齐中文译文（硬下限 `≥95%`，当前资产 `1,381/1,381 = 100%`），未命中或空白仍仅显示英文原句。**重访信号**：当未来新增更多角色扮演剧本带来未映射英文-only 原句使覆盖率接近 `95%` 下限时，运行 `scripts/verify_example_translations.py` 增量人工补译；当用户反馈某目标考试标签解释不熟时可在查词标签 hover 上加完整标签名说明。

## Verification

弹窗点词与防溢出验证（`v14_ui_polish_and_example_lookup`）：`lookup_popover_tags_wrap_without_overflow_and_example_shows_translation_and_clickable_tokens`（全部文本右边界在卡片内、`pop-ex-zh-work` 译文存在、例句词元可点击）、`many_tag_popover_body_in_320px_width_never_overlaps_tts_button_or_overflows`（320px 极窄宽度下 `awake` 多标签不压 `pop-tts-awake` 按钮、不越界）、`example_word_click_updates_popover_in_place_and_restore_bar_renders` 与 `restore_lookup_parent_returns_to_original_word_and_clears_history`（原地锚点不变、返回原词）。

- `cargo test -p english-core`：`lexicon::tag_exchange_tests` 的 `exam_tag_labels_and_token_matching_are_exact`（验证 `cet4` 精确词元匹配、`CET6` 大小写不敏感、`cet` 子串不误匹配，以及固定顺序中文/英文标签映射数组）与 `exchange_parser_orders_common_keys_and_caps_four`（验证 `p` 过去式排在 `d` 过去分词前、忽略 `0:` 键、最多 4 项、空/非法输入返回空数组）全过。
- `cargo test -p english-storage`：`seeds::tests::extended_lexicon_has_tags_exchange_examples_and_three_real_exam_wordbooks`（扩展词库 `29,146` 词条加载、`abandon` 带 `cet4` 与 `p:abandoned`、≥1,000 词获得例句、9 本词书、三本考试词书各自长度 1,500–2,500 且 100% 词条带对应 tag）与 `builtin_assets_parse_and_meet_v2_coverage_requirements` 通过；`crates/storage/tests/storage_lexicon_exam_wordbooks.rs` 的 `lookup_returns_tags_exchange_examples_and_exam_wordbooks_filter_by_real_tags` 通过（`lookup_lexicon("abandon")` 标签/词形可解析、DB 核心词 `study` 经 enrich 也有 `tag`、三本考试词书各抽 400 个批次词条 100% `entry_has_tag` 成立、写词态后重复种子仍为 9 本且词态 `known`/计数不变）。
- `cargo test -p english-app`：`crates/app/tests/v10_lexicon_and_curriculum.rs` 的 `offline_lookup_card_renders_exam_tags_and_exchange_forms_for_extended_entry` 通过——用真实 `rune::Runtime` 渲染查词卡片，断言元素树 `text`/`label` 中出现 `CET-4` 徽章文本且存在 key 为 `lookup-exchange-abandon` 且包含「过去式」的段落元素（开发中曾用 `"abandoned"` 查询，因词典精确表面优先返回了标签只有 `托福` 的形容词词条 `abandoned`，据此核实了正确的分层语义并改用原形 `"abandon"` 验证通过）。
