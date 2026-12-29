# Agent Note: 离线 48 音标、真人音素包与最小对立对辨音

Status: implemented

## Problem

离线词典中的 `phonetic` 字段只是静态文本，学习者既看不到 48 音标分类体系，也无法点击单个音素听示范音。系统本地 TTS（`rune::Speech`）面向完整单词朗读，无法准确发出 `/θ/`、`/æ/`、`/ŋ/` 等孤立音素，常把单音读成字母名或无意义杂音。同时缺乏可视化口腔舌位/唇形/清浊对比与最小对立对（如 `ship/sheep`、`think/sink`）辨音训练，导致初学者直接用中文近似音替代，进而拖累后续听力辨识、拼写与口语表达。

## Decision

1. **48 教学音标体系（美式 GA 主标 + 英式 RP 对照）**：`assets/phonetics/phonemes.json` 定义 48 个音标条目并使用稳定 ASCII ID（12 个单元音、8 个双元音、24 个核心辅音与 4 个教学常用连缀辅音 `/tr/ /dr/ /ts/ /dz/`）。主显示采用 `ipa_us`（与内置词典及默认 `en-US` TTS 一致），仅在英美存在差异时附注 `ipa_uk`，并通过 `arpabet` 字段映射到 1–2 个 ARPABET 符号供词典检索。
2. **CC 真人孤立音素 MP3 归档、惰性幂等解压与回退链路**：`scripts/build_phonetics_assets.py` 将 Wikimedia Commons 的 CC / Public Domain 真人录音统一规范为单声道 24 kHz、64 kbps MP3（`-16 LUFS` 响度归一化），将 48 个 `<id>.mp3` 与 `manifest.json` 打包为 `assets/phonetics/phoneme_audio.zip`（`472,854 B`），并生成逐条溯源清单 `assets/phonetics/NOTICE.md`。`english-audio` 在 `crates/audio/src/phoneme_audio.rs` 通过 `include_bytes!` 内嵌归档；`PhonemeAudioStore::ensure_extracted` 在 `spawn_blocking` 中将其解压至 `AppPaths::phonetics_audio_dir`（`<data_dir>/assets/phonetics/audio/`），依靠 `.manifest_marker` 与非空文件校验保证幂等，并用临时文件原子重命名写入。`HybridAudioPlayer::play_phoneme_clip` 优先走 `AudioController` 播放孤立音素 MP3，文件缺失或解码失败时优雅回退至 `TtsEngine::speak(fallback_word)` 并返回 `PhonemePlaybackOutcome { fell_back_to_word: true }`。
3. **精简离线 CMUdict 与 8 组精选难点包双轨辨音**：`scripts/build_phonetics_assets.py` 将 BSD-2-Clause 授权的 CMUdict 与 `assets/lexicon/ecdict_core.tsv.gz`、`assets/lexicon/core_lexicon.json` 取交集（排除专有名词与非纯字母词条，保留 `0/1/2` 重音数字），生成 `assets/phonetics/cmudict_core.tsv.gz`（`25,244` 词条，`194,987 B`），由 `crates/storage/src/seeds.rs` 以 `OnceLock` 惰性缓存（`cmudict_entries` / `cmudict_map`）。`english-core::phonetics::generate_minimal_pairs` 按音素长度分桶建哈希索引，并按词频/CEFR 确定性排序，支撑任意双音素最小对立对离线生成。同时 `assets/phonetics/minimal_pair_packs.json` 维护 8 组人工精选的中国学习者高频难点对比包（`/θ/-/s/` 与 `/ð/-/z/`、`/v/-/w/`、`/l/-/n/` 与 `/l/-/r/`、`/ɪ/-/iː/`、`/æ/-/e/`、`/ʊ/-/uː/`、`/ʃ/-/s/` 与 `/tʃ/-/tr/`、词尾清浊爆破音），驱动 `MinimalPairSession`（支持 A/B 听音选词与同异判断）以及 5/8 题 `PhoneticsDiagnosticEngine`。
4. **参数化原生 GPU 矢量图**：`crates/app/src/views/phonetics_diagrams.rs` 使用 `rune::canvas_with` 与 `Shape`/`Path` 实现 `vocal_tract_diagram`（大尺寸详图与答错并排紧凑对比图）和 `vowel_trapezoid_backdrop`，直接由 `ArticulationProfile`（舌位前后/高低、舌尖目标、唇形、软腭鼻音通道、声带振动波纹与双元音滑动轨迹）驱动绘制，并自动跟随深浅色主题换色。
5. **独立音素表增量迁移与非侵入式零基础入口**：`MIGRATION_SQL_V3` 新增 `phoneme_progress`、`phoneme_confusion_stats`（以 `canonical_pair_key(a, b)` 为规范主键）与 `phonetics_diagnostics` 3 张表，并幂等为 `learner_profile` 增量添加 `phonetics_onboarding_done` 列；`Storage::migrate` 在从 v2 升级前执行 `PRAGMA wal_checkpoint(PASSIVE)` 并备份 `<db>.v2.bak`，`DatabaseExport` 为新增表全部标注 `#[serde(default)]`。工作台挂载为「专项练」首位标签页 `PracticeTab::Phonetics`，保持 4 栏侧边栏不变；仅 A1 或主动勾选发音入门的学习者在 Onboarding 与「学习」首页看到可一键跳过的起步引导，不打扰存量 A2–C1 用户。

## 跨模块边界与不变量

- `english-core::phonetics` 与 `english-storage::{phonetics, seeds}` 绝不（never）依赖 `rune` 或 `antd-rune`；音频归档解压与 SQLite 读写必须（must）在 `spawn_blocking` 中执行并通过 `AppEvent` 回传刷新。
- `PhonemeAudioStore::ensure_extracted` 仅接受扁平 ASCII 字母/数字/下划线 `.mp3` 文件名（拒绝路径穿越），任意文件缺失或为零字节时触发修复解压；解压目录 `<data_dir>/assets/phonetics/audio/` 属于可重建静态资产，绝不（never）混入 `<user_dir>/` 或个人数据备份 JSON。当前幂等与修复细则（`crates/audio/src/phoneme_audio.rs`）：
  - `.manifest_marker` 匹配且全部 48 个 MP3 为非空普通文件时返回 `skipped_up_to_date = true`；`.manifest_marker` 匹配但有文件缺失/0 字节时**只补缺失或 0 字节文件**（跳过已完好的非空文件，`extracted_files` 计实际新写入数）；`.manifest_marker` 不匹配（如应用升级打包新音频）时**全量刷新全部 48 个 MP3** 并更新 marker（否则旧版非空文件会被误判为已最新而永远不升级）。
  - 临时文件为同目录唯一 `.{name}.{pid}-{seq}.tmp`（文件内 `static TMP_FILE_SEQ: AtomicU64` 生成，不加依赖），先完整写完临时文件再 rename；写临时文件失败清理临时文件，rename 遇到 Windows「不覆盖已存在目标」失败时在临时文件已落盘前提下 `remove_file(&dst)` 后重试一次，仍失败则清理临时文件并返回 `Err`（磁盘无残留半截 `.tmp`，下次重试可补齐）。
  - App 侧守卫 `AppState.phonetics.audio_extract_started` 表示「在途或已成功完成」防重入标记：`AppEvent::PhoneticsAudioReady { ready, notice }` 处理器必须（must）写 `self.phonetics.audio_extract_started = ready`——**成功（`ready=true`）保持 true 防重复解压，失败（`ready=false`）复位为 false 以允许下次进音素页/点音素重试**（MUST NOT 写成 `!ready`，那会在失败时把守卫置回 true 永久锁死本进程重试）。
- 音素掌握度在 `correct_count >= 3` 且正确率 `>= 80%` 时自动晋升为 `mastered`（允许用户手动覆写状态）。`phoneme_confusion_stats` 与 [多源错题自动归因、跨天回炉与离线影子跟读](../../implemented/feature/2026-12-26-mistake-attribution-and-shadowing.md) 中的发音错题共享同一 `canonical_pair_key`，保证混淆统计与错题跳转一一对应。

## Alternatives considered

- **仅内置 39 个纯 ARPABET 音素** — 最强论据是与 CMUdict 音素集一一对齐，无需连缀双符号展开或英美符号对照；但中国初学者普遍以 48 音标体系认知英语发音，缺失 `/ɪə/ /eə/ /ʊə/` 或 `/tr/ /dr/ /ts/ /dz/` 会被视为音标不全。最终采用 48 音标（美式 GA 主标 + 英式 RP 附注），同时兼顾 CMUdict/`en-US` TTS 一致性与教学熟悉度。
- **直接打包 Wikimedia 原始 `.ogg` 或用本地 TTS 朗读单音素** — 最强论据是省去转码管线或保持零音频资源增量；但 `rune-media-av` 默认关闭 `ogg-audio` 且 macOS AVFoundation 不原生支持 OGG 播放，而系统 TTS 无法发好孤立音素（易读成字母名或杂音）。改为转码打包单声道 MP3 并在异常时回退例词朗读。
- **手工维护 48 张静态 PNG/SVG 口型图或引入外部 SVG 渲染器** — 最强论据是静态插画易于精细雕刻解剖细节而无需编写几何插值逻辑；但 48 张静态图难以保持统一线宽与深浅色主题换色，也无法动态描绘双元音滑动轨迹或并排差异对比，外部 SVG 解析还会引入额外依赖。最终直接用 `rune::canvas_with` + `Shape`/`Path` 生成分辨率无关的矢量图。
- **完全依赖 CMUdict 自动生成全部辨音题，取消人工精选 8 包** — 最强论据是只维护单一生成引擎，无需人工整理词对 JSON；但按词频自动筛选的词对仍可能混入 `bath`/`can't`/`hot` 等英美读音分歧词或生僻词形，污染 5 题快速诊断准确性。因此采用「8 组人工精选王牌包 + CMUdict 任意双音素动态扩展」的双轨策略。

## Consequences

- **收益**：在零新增第三方重型 Crate 的前提下实现 100% 离线的 48 音标工作台、真人孤立音素播放、最小对立对生成与快速诊断；`assets/phonetics/` 实测总体积为 `752,146 B`（`0.72 MiB`，远低于 `4 MiB` 预算）；保留的 CMUdict `0/1/2` 重音数字直接复用于离线语调引导带。
- **代价与已知上限**：多说话人 CC 录音经 `-16 LUFS` 归一化与静音裁剪后仍可能存在轻微音色差异，4 个教学连缀辅音中 `ts`/`dz` 使用 Wikimedia CC BY-SA 3.0 单条真人录音（`Voiceless/Voiced_alveolar_sibilant_affricate.oga`），仅 `tr`/`dr` 由 Wikimedia CC `/t/ + /r/` 与 `/d/ + /r/` 真人录音衍生拼接（逐条溯源见 `assets/phonetics/NOTICE.md`）；参数化口腔图属于教学示意图而非医学解剖影像；不包含音素级声学打分（wav2vec2 / GOP）。**重访信号**：若多说话人音色差异明显干扰辨音判断，重访音频源并评估切换单一说话人 CC0 素材；若后续引入可选本地声学评分模型，重访资产包拆分策略。

## Verification

- `python scripts/build_phonetics_assets.py --verify` 通过：48 个音标条目、8 个经 CMUdict 校验的难点包、25,244 条 CMUdict 词条（`194,987 B`）、`phoneme_audio.zip`（`472,854 B`），`assets/phonetics/` 总计 `752,146 B`（`0.72 MiB`）。
- `cargo test --workspace` 覆盖并通过相关测试：`english-core` 单元测试（49 passed）、`crates/storage/tests/storage_v3_phonetics.rs`（4 passed：v2→v3 迁移与 `.v2.bak`、幂等重迁、音标仓库读写与 v2 JSON 备份兼容）、`english-audio` 单元测试与 `crates/audio/tests/tts_hybrid_tests.rs`（48 个 MP3 解压、`.manifest_marker` 跳过、缺失文件 TTS 回退与双词顺序播放）、`crates/app/tests/v3_phonetics.rs`（2 passed：48 音标无头矢量图渲染、工作台交互、Onboarding 入口与快捷键）。
