# Proposal

## Why

Engez（English Studio）已完成 P0 `phonetics-and-minimal-pairs`（48 音标总览、真人孤立音素音频、CMUdict 最小对立对与 5/8 题发音难点快测），但在「错题闭环」与「跟读发音反馈」上仍存在两处明显断层：

1. **错题本来源过窄且缺少错误归因与自动回炉**：`mistakes` 表目前 `source` 仅允许 `speaking | writing | listening`，FSRS 复习点 `Again`、背词书选错/拼错、最小对立对辨音选错，以及听写中的具体错因（连读、弱读、生词、语速）均无法统一沉淀；同时只能手动点「标为已解决」，缺少跨天 3 次换题型自动回炉与每周 Top 5 错因统计。
2. **缺少离线跟读声学对比与单词级发音反馈**：现有口语录音只能盲目回放，看不到波形包络与音高（F0）语调曲线，也缺少「播放示范 → 延迟 0.5 秒自动录音」的影子跟读（Shadowing）流程；已配置 Whisper（本地 `whisper.cpp` 或 OpenAI 兼容接口）的用户也缺少「逐词标绿/标红 + 漏读词自动关联 CMUdict 难点音素」的训练闭环。

本变更作为演进路线的 **P1 阶段**，在保持 100% 离线优先与 4 栏桌面导航不变的前提下，打通「多源错题自动归因 → 换题型跨天回炉 → 离线波形/YIN 音高跟读对比 → 可选 Whisper 单词级反馈」。

## What Changes

- **错题本全面升级（7 来源、结构化归因、自动沉淀与离线换题型回炉）**：
  - 扩展 `MistakeSource` 为 `speaking | writing | listening | vocab | spelling | pronunciation | grammar`，并为 `Mistake` 增加 `error_tag`、`phoneme_pair_key`、`detail_json`、`occurrence_count`、`correct_streak`、`last_practiced_day`、`last_drill_kind`、`updated_at` 字段；自动合并同源未解决重复错题并累加 `occurrence_count`。
  - 自动捕获挂钩：FSRS 复习选 `Again`、背词书选择答错/拼写出错（自动识别字母换位如 `receive↔recieve`、漏字母、多字母、替换模式）、最小对立对辨音选错（关联 `canonical_pair_key`）、阶梯精听/自导音频听写失败（在红波浪线差异面板直接提供 1 键错因标签：`没听出连读` / `弱读漏了` / `词不认识` / `语速太快`）、跟读漏读词 1 键入库。
  - 离线错题洞察与专项回炉：新增「近 7 天最常错 Top 5」统计、多维筛选（来源 / 错因标签 / 关键词 / 已解决开关），以及**纯离线换题型专项回炉引擎**（避免重复同一题型，例如选择错题回炉改考拼写/听写；跨不同 UTC 日期累计答对 3 次自动标记 `resolved = true`，保留手动解决按钮与现有 FSRS / AI 定制微课入口）。
- **SQLite v3 → v4 无损迁移与影子跟读持久化**：
  - `SCHEMA_VERSION` 升至 `4`，升级前自动执行 WAL checkpoint 并生成 `user-data.db.v3.bak`（完整保留 `.v1.bak` / `.v2.bak` 备份机制）。
  - 在单个事务内以标准 SQLite 表重建方式无损升级 `mistakes` 表（放宽 `source CHECK` 约束至 7 值并补齐 8 个新列与索引），新增 `shadowing_attempts` 表（共 20 张表）。
  - 扩展 `DatabaseExport` 并向下兼容 v1/v2/v3 JSON 备份导入；同步修正导出成功提示文案中的版本号与表数量。
- **离线声学分析引擎（波形包络 + YIN F0 音高曲线）**：
  - 在 `english-audio` 新增 `#![forbid(unsafe_code)]` 的 `analysis.rs`：内置纯 Rust PCM WAV 解码器（8/16/24/32-bit 整数与浮点，支持 `[start_ms, end_ms]` 片段裁切），并引入纯 Rust `symphonia`（仅启 `mp3`、`pcm`、`wav` 特性，零 C 工具链）解码 MP3 参考音频（覆盖自导 MP3 精听片段、OpenAI 缓存 TTS 与内置音素音频）。
  - 本地零依赖实现 **YIN 基频（F0）算法**（75–500 Hz、能量门控、抛物线插值、3 点中值滤波、相对说话人中位音高的**半音归一化** `semitone_rel`，消除男女声基频差异），输出归一化波形包络、音高曲线、语速/静音比，以及当参考音频文件存在时的曲线相似度评分与中文语调提示。
  - 无参考音频文件时（纯本地 `rune::Speech` TTS 离线模式），利用 P0 已内置的 `cmudict_core.tsv.gz`（含 `0/1/2` 重音标记）与句末标点离线生成**重音与语调参考引导带**，与学习者真实 YIN 曲线叠加展示。
- **跟读与语调工作台（影子跟读 + A/B 对比 + 可选 Whisper 单词级反馈）**：
  - 保持 4 栏侧边栏与 6 项「专项练」顶栏不变，在 `专项练 → 音标与辨音` 内新增第 4 子页签 **`跟读与语调`**；并在「阶梯精听」「自导听力」「情景口语」提供一键「送去跟读对比」入口（保留原音频路径与时间戳）。
  - 支持示范/录音 **A/B 交替对比回放**、**影子跟读（Shadowing）**（支持播完后 0.5s 自动开录或起播 0.5s 后同步跟读）、`rune::canvas_with` 双轨矢量波形与 YIN 音高曲线图。
  - 配置本地 `whisper.cpp` 或 Whisper API 时，停录后自动转写并复用 `compare_dictation` + 红色波浪线差异面板逐词标绿/标红，同时反查 `cmudict_core.tsv.gz` 提取漏读词包含的中国学习者高频难点音素，支持一键跳转对应最小对立对包或记入错题本；未配置 ASR 时保持无报错的离线声学自检体验。

## Capabilities

### New Capabilities

- `mistake-notebook-and-attribution`: 扩展 7 类错题来源、结构化错误归因（含拼写换位/漏字母/多字母/替换自动分类与听写错因标签）、重复错题去重累加、近 7 天 Top 5 洞察、多维筛选，以及纯离线换题型跨天 3 次掌握自动回炉。
- `sqlite-v4-migration-and-storage`: SQLite `SCHEMA_VERSION = 3 → 4` 无损增量迁移（含 `.v3.bak` 自动备份、`mistakes` 表重建与 `shadowing_attempts` 新表）、错题归因与跟读记录持久化接口，以及 v1/v2/v3/v4 JSON 备份向下兼容。
- `audio-waveform-and-yin-pitch`: 零 unsafe 离线 WAV/MP3 解码（含片段裁切）、归一化 RMS/峰值波形包络、零依赖 YIN F0 音高曲线提取与半音归一化相似度对比，以及无参考音频文件时的 CMUdict 句重音/语调引导带生成。
- `pronunciation-shadowing-and-word-feedback`: 「专项练 → 音标与辨音 → 跟读与语调」工作台、跨模块一键送去跟读、A/B 交替对比与定时影子跟读状态机、`rune::canvas_with` 双轨波形/音高矢量图，以及可选 Whisper 逐词标红/标绿与难点音素联动。

### Modified Capabilities

（无——`openspec/specs/` 当前尚无已归档主规格；本变更在完全兼容 `english-studio-v2` 与 `phonetics-and-minimal-pairs` 全部既有功能与数据结构的基础上做增量扩展。）

## Impact

- **受影响的 crate 与模块**：
  - `crates/core`（`english-core`）：扩展 `Mistake` / `MistakeSource` 并新增 `ShadowingAttempt` 与 `ShadowingSourceKind`（`model.rs`），新增 `mistakes.rs`（错因标签、拼写分类、去重键、Top 5 洞察、离线换题型回炉引擎），在 `phonetics.rs` 新增 `build_intonation_guide` 与 `extract_weak_phonemes_for_words`。
  - `crates/storage`（`english-storage`）：`SCHEMA_VERSION` 升至 `4`，`schema.rs` 新增 `MIGRATION_SQL_V4`（`shadowing_attempts`），`lib.rs` 增加 `.v3.bak` 备份与事务内 `mistakes` 表无损重建并扩展 `DatabaseExport` / 导入逻辑，新增 `mistakes_v4.rs`（或 `mistakes.rs` + `shadowing.rs`）持久化方法。
  - `crates/audio`（`english-audio`）：根目录 `Cargo.toml` 与 `crates/audio/Cargo.toml` 引入纯 Rust `symphonia`（`mp3`、`pcm`、`wav`），新增 `analysis.rs` 实现 WAV/MP3 解码、波形包络、YIN F0 与曲线对比。
  - `crates/app`（`english-app`）：新增 `state_mistakes.rs`、`state_shadowing.rs` 与 `views/shadowing_charts.rs`，升级 `views/library.rs` 错题本、在 `views/phonetics.rs` 集成第 4 子页签 `跟读与语调`，在 `views/graded_listening.rs` / `views/listening.rs` 增加听写错因标签芯片与送去跟读入口，在 `views/roleplay.rs` 增加送去跟读入口，同步挂钩自动错题捕获、全局快捷键与导出提示文案。
- **依赖与体积影响**：
  - 仅新增纯 Rust `symphonia = { version = "0.5", default-features = false, features = ["mp3", "pcm", "wav"] }`，无 C 工具链依赖，不引入新的内置音频/模型二进制资产（随包静态资源增量 **0 B**）。
- **明确不做（Non-Goals，留待 P2/P3）**：
  - 不引入 ONNX / wav2vec2 音素级 GOP 声学打分（留待 P3 可选下载包）。
  - 不做自然拼读（Phonics）规则课程与独立词重音专项（留待 P2）。
  - 不做连读弧线/弱读标注与口语替换操练游戏（留待 P2/P3）。
  - 不做依赖操作系统 COM/SAPI 的 TTS 离线导出 WAV hack（纯本地 TTS 场景使用 CMUdict 重音与语调引导带替代）。
