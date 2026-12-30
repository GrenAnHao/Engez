# Agent Note: 容差带内目标优先的课程推荐与 5×5 全组合内置课程扩充

Status: implemented

## Problem

学习者在入门问卷里选择了自己的学习目标（如「职场与技术」「考试提分」「原版阅读听力」），但首页「推荐微课」常常推来不符合所选目标的课。原因有二：

1. `crates/core/src/session.rs` 的 `select_next_recommended_unit` 排序元组写作 `(level_dist, in_progress_rank, goal_rank, u.ord)`：`level_dist`（与当前 CEFR 级别差绝对值）排在第一优先级，`goal_rank`（目标不匹配惩罚）排在第三位。只要当前级别有一个非目标单元而相邻级别有一个正对目标单元，系统总是选非目标单元——目标轨道形同虚设。
2. 内置 `assets/curriculum/units.json` 只有 15 个单元：A1 只有 daily/travel（且 travel 有 2 个），A2 只有 daily/travel/career，B1–C1 只有 immersion/career/exam。对照 5 个 CEFR（A1–C1）× 5 个目标（daily/travel/career/exam/immersion）的 25 种组合，整整 **11 种组合完全没有内置微课**，导致特定目标的学习者即使修复了排序元组也挑不到本级别的对口内容。

## Decision

1. **排序元组改为 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)`**（仅作用于未 `Completed` 候选，原 `.or_else` 全部完成时的回退链保持不变；当前实现里该排序主体位于 `session.rs` 的 `select_next_recommended_unit_by(units, stage_of: impl Fn(&str) -> UnitStage, profile)`，原 `select_next_recommended_unit(units, progress, profile)` 签名不变并委托 `stage_of` 线性查找闭包，App `AppState::recommended_unit()` 则传 `self.unit_progress.get(id)` 的 `HashMap` O(1) 闭包避免每帧深拷贝 `unit_progress` Vec）：
   - `far_band = i32::from(level_dist > 1)` 是最外层分带：`0` 表示距离画像 CEFR ≤ 1 级（容差带内），`1` 表示距离超过 1 级（容差带外）。所有容差带内单元永远排在带外单元之前——既允许为了目标向上下浮动一级，又杜绝把 A1 学习者直接推进 C1 目标课这类跨级跳跃。
   - 容差带内部顺序：`goal_rank`（`goal_tag` 命中 `profile.goals` 为 `0` 否则为 `1`）最优先，其次 `in_progress_rank`（`InProgress` 为 `0`、`NotStarted` 为 `1`，方便继续未完成的同目标课），再其次 `level_dist`（同目标同进度时优先贴合本级），最后用稳定的 `u.ord` 打破平局保证确定性。
2. **手工撰写补齐缺失的 11 个组合单元（总数 15 → 26，覆盖全部 25 个组合且 A1 travel 保留原有 2 个）**：
   - 新增 slug 与组合（`ord` 均排在各级已有 `ord=1..3` 之后，从 `4` 开始递增，保证原有同级单元 `ord` 优先级不被动摇）：
     - A1（`ord` 4–6，`est_minutes = 10`）：`a1-first-job-intro`（career，第一天上班自我介绍与问分工/午餐）、`a1-classroom-instructions`（exam，听懂翻页/听题/选择/书写/检查姓名指令）、`a1-weather-poster`（immersion，读懂英文活动海报时间/天气/免费信息）。
     - A2（`ord` 4–5，`est_minutes = 11`）：`a2-listening-exam-tips`（exam，听力考试预读题干/圈时间价格关键词/抓主旨策略）、`a2-lost-wallet-story`（immersion，过去时原版短篇小故事「捡到的钱包」理解与复述）。
     - B1（`ord` 4–5，`est_minutes = 13`）：`b1-shared-flat-bills`（daily，合租电费账单分摊/借工具与归还约定）、`b1-missed-connection`（travel，中转误机后的免费改签与行李自动转运沟通）。
     - B2（`ord` 4–5，`est_minutes = 15`）：`b2-moving-tradeoffs`（daily，市中心通勤 vs 房租噪音权衡、列 must-have 实地看房）、`b2-travel-disruption-plan`（travel，铁路罢工与民宿超订双重突发下的备选交通与退款索赔）。
     - C1（`ord` 4–5，`est_minutes = 16`）：`c1-habit-and-energy-loops`（daily，自律迷思/环境摩擦/微小启动仪式与精力管理的抽象讨论）、`c1-slow-travel-misunderstandings`（travel，慢旅行中的礼仪误读、替代善意动机推断与习俗核实）。
   - 每个新单元严格遵守统一深度契约：**7 句**双语 `lines`（`speaker`/`text`/`translation`）、**6 个** `key_vocab`（真实基础词 `lemma` 可回查内置词典，`phrase`/`meaning`/`note`）、**4 道** `exercises`（混合 `multiple_choice`/`cloze`/`word_order`/`dictation`，`id` 以 `<slug>-ex-<n>` 生成，全部 104 个内置练习题 ID 全局唯一，`word_order` 的 `options` 拼接严格等于 `answer`，`cloze` 含 `____` 且答案在选项内，`dictation` 的 `options = []` 且 `answer` 等于朗读文本）与 **2 个** `speaking_prompts`（`prompt_zh`/`prompt_en`/`template_a1`/`keywords_a2`/`hint_b1`）。
   - 存量测试断言同步更新：`seeds.rs` 的 `builtin_assets_parse_and_meet_v2_coverage_requirements` 改为断言 `units.len() == 26` 且逐一枚举 5×5 全部 25 种组合均存在；`storage_v2_integration.rs` 的 `15`、`15+1=16` 硬编码更新为 `26` 与 `26+1=27`。
3. **老库原地升级与 `unit_progress` 完整保留（复用既有 `seed_builtin_assets` 语义，零 SQL 改动）**：`curriculum_units.id` 就是 `slug`（字符串主键），`unit_progress.unit_id` 外键引用该 `id`。`seed_builtin_assets` 对单元先用 `INSERT OR IGNORE`：对新增的 11 个 slug 直接插入新行；对已存在的 15 个 slug 走专门的 `UPDATE curriculum_units SET title, summary, est_minutes, payload_json WHERE id = ?1 AND origin = 'builtin' AND payload_json != ?5`——**不用 `INSERT OR REPLACE`、不删除行**（`REPLACE` 或 `DELETE` 会触发 `ON DELETE CASCADE` 把用户的 `unit_progress` 一并删掉！）。因此老库启动种子后旧 15 个 `id` 不变、进度行原样保留、若内容与新版有差异原地刷新，同时自动补齐 11 个新单元（老 15 → 26，`units_inserted = 11`）。

## Alternatives considered

- **纯按目标匹配排序（完全不设 `far_band` 容差带）** — 最强论据是选了「考试提分」就只推考试课最纯粹；但如果用户处在 A1 却选了 Exam，或某目标在本级附近资源耗尽时直接跳到 `C1`（跨 3 级）的考试长文，挫败感会极强。引入 `level_dist <= 1` 容差带后既保证目标意图在相邻一级内优先于非目标，又用 `far_band` 把跨 2 级以上的内容压在所有邻近内容之后。
- **把 `in_progress_rank` 放在 `goal_rank` 前面（延续旧版「优先继续当前进度」的顺序）** — 最强论据是任何情况下用户进行中的课都不会因为目标调整被打断；但当用户主动在目标列表中只勾选 Career、而系统里挂着一门很久以前开始一半且已经过时的 Travel `InProgress` 课时，继续优先推那门非目标旧课会让新目标迟迟不被推荐。让目标匹配排在进度状态前，同目标内仍优先继续 `InProgress`，兼顾主动目标意图与断点续学。
- **扩充单元时按当前固定 5×5 每格恰好 1 个重构并删掉重复的 `a1-hotel-checkin`** — 最强论据是内置单元恰好 25 个、结构对称漂亮；但删掉老单元 `a1-hotel-checkin` 会破坏已经学过该单元的用户的 `curriculum_units` 行或使其孤立（`unit_progress` 外键级联），违背「内置内容扩充不得破坏已有学习进度」原则。保留全部 15 个原有单元只新增缺失组合得到 26 个，历史进度零损失。
- **为 11 个新单元写 Python 随机模板拼接句子生成** — 最强论据是生成 77 句对话更快；但模板拼出的句子常出现语义不连贯、选项与答案不相关或上下文脱节，影响引导课练习质量。11 个单元全部人工按场景撰写自然对话、真实译文与语义合理的干扰项。

## Consequences

- **收益**：用户选择的学习目标在相邻一级内真正决定推荐微课，不会出现「选职场却推旅游、选考试却推日常」的目标错位；5×5 共 25 种 CEFR×目标组合全部有本级别（±1 级容差内）对口的原生内置微课，且推荐优先级确定可复现；老用户升级应用后已完成的课时进度和进行中状态 100% 保留，无迁移新增表、schema 版本仍为 v6。
- **代价与已知上限**：`units.json` 与嵌入二进制的原始 JSON 体积增大约 26%（15→26 个单元，未压缩 JSON 增加约 55 KB，编译进二进制 `.rodata` 占用极小）；内容扩充带来的 `key_vocab` 与 `example` 例句索引也会覆盖更多课程例句（正面效应，见词典扩充笔记）；全部 26 个内置单元都完成后原固定回退返回同级首个单元的局限已升级为基于 `UnitProgress` 分数与最近学习时间的确定性轮换（见 [全部课程完成后的确定性重练轮换推荐](2026-12-30-post-completion-unit-deterministic-rotation.md)，未完成候选的 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)` 规则继续不变）。**重访信号**：最近 3 课去重轮换重访信号已落地（详见上述互链笔记）；当后续支持用户自定义目标标签时需在目标匹配函数中保持 `goal_tag` 精确比对。

## Verification

- `cargo test -p english-core`：`session::tests` 中新增的 `goal_match_beats_level_dist_within_one_level_tolerance_both_directions`（验证 B1 目标 Career 时 B2/A2 的 Career 单元都胜过 B1 的 Daily 非目标单元）与 `far_band_prevents_jumping_two_levels_and_in_progress_breaks_goal_ties`（验证距离 2 级的目标单元输给距离 1 级的非目标单元、目标相同时 `InProgress` 优先于 `NotStarted` 且 `Completed` 被跳过），以及既有 `recommended_unit_prefers_level_and_skips_completed` 均通过。
- `cargo test -p english-storage`：`crates/storage/tests/storage_curriculum_expansion.rs` 的 `all_25_cefr_goal_combinations_present_in_sqlite_and_reseed_preserves_progress` 通过——首次种子插入 26 个单元；模拟只含旧 15 个 slug 的老库（删除其余 11 个并把 `a1-first-cafe` 的 `payload_json` 改成陈旧值、同时给该单元写入 `InProgress`/`best_score=77`/`updated_at=5000` 的进度）再次种子：恰好只新增 11 行（`units_inserted == 11`），总数 26，`a1-first-cafe.id` 未变且陈旧的 `payload_json` 被原地刷新为 7 句新内容，`unit_progress` 原样保留，第三次种子 `units_inserted == 0` 完全幂等。`storage_v2_integration` 与 `seeds` 单元测试（25 组合断言与每单元 7/6/4/2 深度断言）全绿。
- `cargo test -p english-app`：`crates/app/tests/v10_lexicon_and_curriculum.rs` 的 `expanded_curriculum_recommends_matching_goal_and_exam_wordbooks_serve_words_in_app` 通过（真实 `AppState` 在 26 单元下为 A1 Immersion / A1 Career 目标推荐对应目标轨道单元，及异步加载考试词书批次成功）。
