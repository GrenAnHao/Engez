# Proposal

## Why

Engez（English Studio）v2 已打通「自适应定级 → 分级微课 → FSRS 复习 → 阶梯精听 → 情景口语」的完整学习主线，但对零基础与薄弱发音学习者仍存在关键断层：

1. **音标仅作为静态文本显示，无法系统学习**：词典中的 `phonetic` 字段只是只读字符串，没有 48 音标总览、元音/辅音分类体系，也无法点击单音听真人示范。
2. **TTS 无法发好孤立音素，且缺少口型与中文对比指导**：本地系统 TTS 只能读完整单词，无法准确发出 `/θ/`、`/æ/`、`/ŋ/` 等单个音素；初学者看不到舌位、唇形、清浊声带振动差异，容易用中文近似音直接替代。
3. **缺少辨音训练与针对中国学习者的难点诊断**：最小对立对辨音（如 `ship/sheep`、`think/sink`、`light/right`）尚未建设，零基础用户在 Onboarding 阶段也缺少「先学音标与辨音，再进入单词和引导课」的起步路径。

本变更作为发音与入门交互演进的 **P0 阶段**，建设离线优先的「音标与辨音」模块，让零基础用户开箱就能听真人音素、看口型剖面、测发音盲区并做最小对立对辨音训练。

## What Changes

- **内置 48 英语音标体系与真人孤立音素音频**：
  - 随包提供结构化 48 音标元数据（`assets/phonetics/phonemes.json`，覆盖 12 单元音、8 双元音、24 基础辅音及 4 个教学常用连缀辅音 `/tr/ /dr/ /ts/ /dz/`，默认以美式 GA 音标为主并附英式 RP 差异对照），每条包含发音部位/方式、参数化口型与舌位数据、中文近音对比、常见误区及 3 个高频示范例词。
  - 随包内嵌 CC 授权真人孤立音素 MP3 音频归档（`assets/phonetics/phoneme_audio.zip`，约 0.5–3 MB，附完整溯源与授权清单 `assets/phonetics/NOTICE.md`），首次播放时幂等解压至 `<data_dir>/assets/phonetics/audio/`，复用现有 `AudioController` / `HybridAudioPlayer` 离线播放，音素文件异常时优雅回退例词朗读。
- **引入精简离线 CMUdict 与最小对立对生成引擎**：
  - 通过可复现构建脚本从 BSD-2-Clause 授权的 CMU Pronouncing Dictionary 提取与现有 29k `ecdict_core.tsv.gz` 交集的高频词条，压缩为 `assets/phonetics/cmudict_core.tsv.gz`（保留 ARPABET 音素序列与重音标记）。
  - 在 `english-core` 中实现 ARPABET ↔ 音素 ID 确定性映射与离线最小对立对检索/生成算法，并内置 **8 组中国学习者高频难点对比包**（`/θ/-/s/` 与 `/ð/-/z/`、`/v/-/w/`、`/l/-/n/` 与 `/l/-/r/`、`/ɪ/-/iː/`、`/æ/-/e/`、`/ʊ/-/uː/`、`/ʃ/-/s/` 与 `/tʃ/-/tr/`、词尾清浊爆破与防加 `/ə/`）。
- **发音难点快速诊断与 SQLite v3 无损迁移**：
  - 新增 5 题快速发音难点诊断（支持切换 8 题全量诊断），纯离线听音辨别最小对立对，输出薄弱对比包并推荐针对性训练。
  - SQLite 从 `SCHEMA_VERSION = 2` 无损升级至 **`SCHEMA_VERSION = 3`**（升级前自动备份 `user-data.db.v2.bak`）：新增 `phoneme_progress`、`phoneme_confusion_stats`、`phonetics_diagnostics` 3 张表，并为 `learner_profile` 增量添加 `phonetics_onboarding_done` 列；同步扩展 `DatabaseExport` 并向下兼容 v2 备份导入。
- **音标与辨音桌面工作台及「零基础发音入门」路径**：
  - 在「专项练」顶部切换栏新增「音标与辨音」标签页（保留现有 4 栏侧边栏布局），集成：
    - 可交互 **IPA 元音梯形图**（单/双元音滑动轨迹）与 **辅音发音部位 × 发音方式矩阵**；
    - 基于 `rune::canvas_with` 的**参数化口腔侧剖面矢量图**（展示舌位、唇形、软腭、清浊声带振动与气流方向），答错时并排对比混淆双音素；
    - **最小对立对辨音训练台**（支持 A/B 二选一与同异判断、难点包/任意双音素自定义/混淆错题巩固三种队列，支持 `Space` / `1-2` / `Enter` 全局快捷键）。
  - 在 Onboarding 与「学习」首页接入「零基础 / 发音入门」入口（Onboarding 支持勾选发音入门或在定级后完成可选 5 题发音快测；学习页为 A1/发音入门用户展示「音标 → 单词 → 引导课」前置引导卡片）。

## Capabilities

### New Capabilities

- `phoneme-catalog-and-audio`: 48 英语音标分类元数据（美式为主附英式对照）、口型/舌位参数与中文避坑说明、CC 授权真人孤立音素 MP3 归档的打包/溯源、惰性解压与离线播放回退。
- `cmudict-and-minimal-pairs`: 精简离线 CMUdict（`cmudict_core.tsv.gz`）加载、ARPABET 到内部音素映射、确定性最小对立对筛选生成引擎与 8 组中国学习者高频难点对比包。
- `phonetics-diagnostic-and-progress`: SQLite v3 无损增量迁移（音素学习进度、双音素混淆统计、诊断快照与画像标记）、发音难点快速诊断、辨音训练状态与薄弱项汇总、全表备份向下兼容。
- `phonetics-desktop-ui-and-onboarding`: 「专项练 → 音标与辨音」交互界面（IPA 元音梯形、辅音矩阵、参数化口腔侧剖面矢量图、辨音训练台与全局快捷键）及 Onboarding/学习页零基础发音入门路径衔接。

### Modified Capabilities

（无——`openspec/specs/` 当前尚无已归档主规格；本变更在完全兼容 `english-studio-v2` 全部现有页面、4 栏导航与 SQLite v2 数据结构的基础上做增量扩展。）

## Impact

- **受影响的 crate 与资产目录**：
  - `assets/phonetics/`（新增）：`phonemes.json`、`minimal_pair_packs.json`、`cmudict_core.tsv.gz`、`phoneme_audio.zip`、`NOTICE.md`。
  - `scripts/`：新增 `build_phonetics_assets.py`（拉取/规范化 CC 音素音频与构建 `cmudict_core.tsv.gz`）。
  - `crates/core`（`english-core`）：新增 `phonetics.rs`（音素目录类型、口型参数模型、ARPABET 映射、最小对立对生成与筛选、诊断引擎），扩展 `LearnerProfile` 增加 `phonetics_onboarding_done`。
  - `crates/storage`（`english-storage`）：`SCHEMA_VERSION` 升至 `3`，`schema.rs` 新增 `MIGRATION_SQL_V3` 与 `learner_profile` 幂等加列逻辑，`seeds.rs` 嵌入并解析音标与 CMUdict 种子，新增 `phonetics.rs` 读写与 `DatabaseExport` 扩展。
  - `crates/audio`（`english-audio`）：新增 `phoneme_audio.rs`（从内嵌归档惰性解压 MP3 至 `<data_dir>/assets/phonetics/audio/` 并通过 `HybridAudioPlayer` / `AudioController` 播放与优雅回退）。
  - `crates/app`（`english-app`）：扩展 `PracticeTab::Phonetics`、`AppPaths` 音素资产目录、全局快捷键、状态管理 `state_phonetics.rs` 及视图模块 `views/phonetics.rs`（含 `rune::canvas_with` 口腔剖面与元音梯形绘制），并在 `views/onboarding.rs` 与 `views/learn.rs` 接入零基础发音入门入口。
- **依赖与体积影响**：
  - 不引入新的重型第三方 Crate（复用现有 `flate2`、`zip`、`serde`、`rusqlite`、`rune`）。
  - 随包体积预计增加约 **1–3.5 MB**（真人音素 MP3 归档 + 压缩 CMUdict 高频词表），已获用户确认接受。
- **明确不做（Non-Goals，留待 P1–P3）**：
  - 本次不做音素级声学打分（wav2vec2 / GOP）、不改 `mistakes` 表 `source` 约束（留待 P1 错题本升级统一改造）。
  - 本次不做自然拼读（Phonics）规则课程、音节重音专项与连读/弱读标注（留待 P2/P3）。
  - 本次不做波形/音高（YIN）对比录音与影子跟读（留待 P1 发音训练）。
