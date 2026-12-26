# Design

## Context

Engez（English Studio）当前采用 5 crate 工作区架构（`english-core`、`english-storage`、`english-audio`、`english-ai`、`english-app`），核心动机与范围见 [proposal.md](proposal.md)，行为契约见 `specs/*/spec.md`。

影响本设计的现有技术约束如下：
- **纯逻辑分层**：`english-core` 与 `english-storage` 不依赖 `rune` 或 `antd-rune`，必须保持独立可测（`cargo test -p english-core -p english-storage`）。
- **非阻塞 UI**：`english-app` 视图构建与渲染回调禁止同步 SQLite 或阻塞磁盘 IO；数据库操作走 `tokio::task::spawn_blocking`，结果通过 `AppEvent` 回传并在 `AppSpec::poll` 刷新 UI。
- **跨平台音频解码边界**：经检查 `rune-media-av` 默认特性配置，Windows 走 Media Foundation（`windows-media`）、macOS 走 AVFoundation（`macos-media`），`ogg-audio` 默认关闭（AVFoundation 不原生支持 OGG）。**MP3** 与 **WAV** 为全平台原生通吃格式，且 `AudioController::load_audio(&Path)` 从本地文件路径加载音频。
- **原生矢量渲染能力**：`rune` 已内置 `rune::canvas_with` 及 `rune-shape`（`Shape`、`Path::move_to`/`line_to`/`quad_to`/`cubic_to`、`fill`/`stroke`/`rounded_rect`/`ellipse`），可直接 GPU 绘制分辨率无关且跟随主题配色的矢量图形，无需外接图片解码或外部渲染库。
- **分离式文件布局**：`AppPaths` 已将静态资产目录（`<data_dir>/assets/`）、缓存目录（`<data_dir>/cache/`）与用户数据目录（`<user_dir>/user-data.db`）分离，且工作区根 `Cargo.toml` 已包含 `flate2` 与 `zip`（`deflate`）。

## Goals / Non-Goals

**Goals:**
- 以 **100% 离线、零新重型依赖、增量体积 ≤ 4 MB** 的方案，完整支撑 48 音标真人发音、口型剖面可视化、CMUdict 最小对立对生成与高频难点诊断。
- 复用现有 `HybridAudioPlayer` / `AudioController` 播放链路与 `AppPaths::assets_dir` 目录体系。
- 实现 SQLite `SCHEMA_VERSION = 2 → 3` 事务内幂等无损迁移（附 `.v2.bak` 自动备份）及旧备份向下兼容。
- 保持 4 栏侧边栏与 `antd-rune` Standard 密度桌面体验，不破坏任何已有 v2 工作流和快捷键。

**Non-Goals:**
- 不引入 ONNX / wav2vec2 声学模型，不做音素级声学打分（留待 P3 可选下载包）。
- 不修改现有 `mistakes` 表的 `CHECK(source IN ('speaking','writing','listening'))` 约束（避免 SQLite 表重建风险；待 P1 错题本升级统一改造，本阶段以独立 `phoneme_confusion_stats` 表承接辨音错误归因）。
- 不做音频实时波形/音高（YIN）对比或影子跟读（留待 P1）。
- 不做自然拼读（Phonics）规则引擎与词重音专项（留待 P2，但保留 CMUdict 的 `0/1/2` 重音数字供 P2 直接复用）。

## Decisions

### D1. 48 音标体系与美式 GA / 英式 RP 对齐策略
- **选择**：在 `assets/phonetics/phonemes.json` 中定义完整的 **48 个教学音标条目**（每条带稳定 ASCII `id`，如 `iy`, `ih`, `ae`, `th`, `dh`, `tr`），分为 4 组：
  - `monophthong`（12 个单元音）：`/iː/ /ɪ/ /e/ /æ/ /ɑː/ /ɒ/(GA /ɑː/) /ɔː/ /ʊ/ /uː/ /ʌ/ /ɜː/(GA /ɝː/) /ə/`
  - `diphthong`（8 个双元音）：`/eɪ/ /aɪ/ /ɔɪ/ /oʊ/(RP /əʊ/) /aʊ/ /ɪr/(RP /ɪə/) /er/(RP /eə/) /ʊr/(RP /ʊə/)`
  - `consonant`（24 个标准辅音）：按发音部位（Bilabial / Labiodental / Dental / Alveolar / Postalveolar / Palatal / Velar / Glottal）× 发音方式（Plosive / Fricative / Affricate / Nasal / Lateral / Approximant）组织，明确记录 `voiced: bool` 与清浊配对 `pair_id: Option<String>`。
  - `cluster`（4 个教学常见连缀辅音）：`/tr/ /dr/ /ts/ /dz/`，在矩阵下方单独一行标注为「常见辅音连缀」，避免与 24 核心单辅音混淆。
- **美式为主、英式附注**：每条记录存 `ipa_us`（默认主显示，与现有 `core_lexicon.json` 的 `/həˈloʊ/` 风格及 Windows 默认美式 TTS 一致）、`ipa_uk`（仅在英美有差异时提供）及 `arpabet: Vec<String>`（对应 1 个或 2 个 ARPABET 音素，如 `tr -> ["T", "R"]`，`iy -> ["IY"]`）。
- **备选方案与取舍**：
  - *放弃*只做 39 个纯 ARPABET 音素：中国初学者普遍熟悉学校教材中的 48 音标体系，缺失 `/ɪə/ /eə/ /ʊə/` 或 `/tr/ /dr/` 会让新手以为“音标不全”。
  - *放弃*纯英式 RP 体系：CMUdict 为美式词典且 Windows 默认语音多为 `en-US`，纯 RP 会导致音标符号和朗读声音不匹配。

### D2. 真人孤立音素音频：CC 采集脚本 + MP3 归档 + 惰性解压播放
- **音频来源与构建管线**：
  - 新增 `scripts/build_phonetics_assets.py`，从 Wikimedia Commons 公开 CC-BY-SA / CC0 / Public Domain IPA 音素真人发音文件（辅以公开 CC0 音素素材补齐美式卷舌/连缀音）按白名单映射下载，使用 `ffmpeg` 统一标准化为 **单声道、24 kHz、64 kbps MP3**，裁剪首尾多余静音（保留约 40 ms 缓冲）、响度归一化（`-16 LUFS`），打包写入 `assets/phonetics/phoneme_audio.zip`（48 条文件 `<id>.mp3` + `manifest.json` 含 SHA-256 与版本号 `v1`），同时生成 `assets/phonetics/NOTICE.md` 记录每条音频的原始文件名、作者、来源 URL 与 CC 协议。
  - 总压缩包体积预计 **0.5–1.5 MB**（即使调高至 96 kbps 也 < 2.2 MB），远低于 2–5 MB 预算。
- **运行期打包与播放**：
  - 在 `english-audio`（添加 `zip.workspace = true`，零新增外部 crate）新增 `phoneme_audio.rs`，通过 `include_bytes!("../../../assets/phonetics/phoneme_audio.zip")` 嵌入归档。
  - `AppPaths` 新增 `phonetics_audio_dir`（`<data_dir>/assets/phonetics/audio/`）。
  - 提供 `PhonemeAudioStore::ensure_extracted(&self, target_dir: &Path) -> Result<()>`：检查目标目录下 `.manifest_hash` 与内置归档版本是否一致；首次使用或版本更新时一次性解压 48 个小 MP3 文件（耗时 < 30 ms，在 `spawn_blocking` 中执行），之后直接命中磁盘路径。
  - 播放接口 `HybridAudioPlayer::play_phoneme_clip(&mut self, clip_path: &Path, fallback_word: &str) -> Result<PlaybackBackend>`：优先走 `AudioController::load_audio(clip_path)` + `play()`（继承当前语速）；若文件缺失/解码失败，自动降级调用 `TtsEngine::speak(fallback_word)` 并返回降级标志供 UI 弹出非阻塞提示。
- **备选方案与取舍**：
  - *放弃*直接打包 `.ogg`：如 Context 所述，`rune-media-av` 默认不启用 `ogg-audio`，macOS AVFoundation 与部分 Windows 环境无法播放 OGG。
  - *放弃* 48 个裸文件分别 `include_bytes!`：代码冗长、版本校验分散且仓库管理不如单一 zip + 清单整洁。
  - *放弃*用 TTS 拼单音素：系统 TTS 会把孤立音素读成字母名或无意义杂音（如把 `/θ/` 读成 “t-h”）。

### D3. 精简离线 CMUdict 与确定性最小对立对生成算法
- **资产格式与压缩**：
  - `scripts/build_phonetics_assets.py` 同时下载/读取官方 BSD-2-Clause `cmudict.dict`，与 `assets/lexicon/ecdict_core.tsv.gz`（29,106 词）及 `core_lexicon.json` 取交集，过滤掉专有名词（全大写或词典仅有专名释义）、含撇号/连字符的复合词及纯单字母，保留主读音（及必要异读），输出为 `assets/phonetics/cmudict_core.tsv.gz`（每行：`word\tARPABET tokens` 如 `sheep\tSH IY1 P`，预计覆盖 18,000–24,000 常用词，gzip 体积约 **160–240 KB**）。
  - `english-storage/src/seeds.rs` 以与 `ECDICT_CORE_TSV_GZ` 相同的 `OnceLock` 惰性解压模式暴露 `cmudict_entries()`，保留 `0/1/2` 重音数字供 P2 音节重音训练复用，同时在查询最小对立对时剥离重音号做音素身份比对。
- **最小对立对生成算法（`english-core::phonetics`）**：
  - 给定任意两个不同音素 `(p_a, p_b)` 对应的规范 ARPABET 符号 `(a, b)`（单音素对应单符号；连缀如 `tr` 可展开为两符号序列匹配）：
    1. 将候选词（要求在内置词典中存在非空中文释义、全小写纯字母、长度 2–12）按音素序列长度分桶。
    2. 对包含 `a` 的词 `w1`，枚举 `w1` 中每个等于 `a` 的位置 `i`，将位置 `i` 替换为 `b` 生成查询键 `sig_b`，在同桶哈希索引中 `O(1)` 查找是否存在词 `w2`。
    3. 过滤条件：`w1 != w2`，两者发音严格仅在位置 `i` 不同，排除同形/同音词，并按联合词频分（优先 CEFR A1/A2、高频 `freq_rank` 靠前且拼写直观的词对）确定性排序并去重。
    4. 生成每对结果 `MinimalPairItem { word_a, ipa_a, zh_a, word_b, ipa_b, zh_b, diff_pos, phoneme_a, phoneme_b, pack_id }`。
  - **性能**：20k 词哈希索引单次双音素查询耗时 < 2 ms，完全满足 UI 点击即时切换。
- **8 组中国学习者高频难点对比包（`assets/phonetics/minimal_pair_packs.json`）**：
  - 人工精选每包 **10–14 组** 高频、生活化、无歧义的王牌最小对立对（同时提供中英文对比要点与口腔差异提示），确保零基础用户上手看到的永远是 `ship/sheep`、`think/sink`、`bad/bed`、`light/right` 等最经典的词对；若用户希望继续刷更多题，再由 CMUdict 引擎自动向下扩充。
  - 8 个对比包 ID 与覆盖范围：
    1. `cn-dental-fricative`: `/θ/-/s/` & `/ð/-/z/`（咬舌齿间音 vs 平舌摩擦音）
    2. `cn-labiodental-v-w`: `/v/-/w/`（咬唇浊摩擦 vs 圆唇半元音）
    3. `cn-liquid-l-n-r`: `/l/-/n/` & `/l/-/r/`（边音、鼻音与卷舌近音）
    4. `cn-vowel-ih-iy`: `/ɪ/-/iː/`（松短前高元音 vs 紧长前高元音）
    5. `cn-vowel-ae-e`: `/æ/-/e/`（大口前低元音 vs 半开前元音）
    6. `cn-vowel-uh-uw`: `/ʊ/-/uː/`（松短后高元音 vs 紧长圆唇后元音）
    7. `cn-sibilant-sh-s-ch`: `/ʃ/-/s/` & `/tʃ/-/tr/`（龈后摩擦/破擦混淆）
    8. `cn-final-stops`: 词尾清/浊爆破音（`bat/bad`、`cap/cab`、`back/bag`，防词尾赘加 `/ə/`）

### D4. 离线发音难点诊断与辨音训练引擎
- **诊断引擎（`PhoneticsDiagnosticEngine`，位于 `english-core::phonetics`）**：
  - 默认 **5 题快速诊断**（覆盖中国学习者出现率最高的 5 个核心包：`cn-dental-fricative`, `cn-labiodental-v-w`, `cn-liquid-l-n-r`, `cn-vowel-ih-iy`, `cn-vowel-ae-e`），并支持切换 **8 题全量诊断**（覆盖全部 8 包，每包 1 题）。
  - 每题随机（可注入确定性种子便于单测）选中对立对中的 `A` 或 `B` 作为播音目标，用户听音二选一（隐藏读音提示，仅展示词形+中文释义以聚焦语音辨别）。
  - 完成后输出 `DiagnosticSummary { total_questions, correct_count, weak_pack_ids, per_pack_results }` 并落库 `phonetics_diagnostics`。
- **辨音训练模式（`MinimalPairSession`）**：
  - 三种题源：
    1. `CuratedPack(pack_id)`：先走该包精选词对，可一键追加 CMUdict 扩展对。
    2. `CustomPair(phoneme_a, phoneme_b)`：实时调用 CMUdict 最小对立对生成器组卷。
    3. `WeakConfusionReview`：按 `phoneme_confusion_stats` 中 `wrong DESC, accuracy ASC` 排序抽取最常混淆的音素对（若无历史错误，提示先完成诊断或选择难点包）。
  - 两种交互题型：
    - **A/B 听音选词**：播放目标词，选择正确单词（`1` / `2` 快捷键）。
    - **同异判断（Same / Different）**：通过播音队列连续播放两词（间隔 450 ms），判断读音「相同 (1)」或「不同 (2)」。
  - **掌握度推进规则**：每次练习更新涉及音素的 `play_count` / `correct_count` / `wrong_count` 与混淆对统计；当某音素满足 `correct_count >= 3` 且 `correct_count / (correct_count + wrong_count) >= 0.8` 时自动从 `unseen`/`learning` 晋升为 `mastered`（同时支持用户在音标卡上手动标记状态）。

### D5. SQLite v3 无损增量迁移（`SCHEMA_VERSION = 3`）
- **版本升级与备份策略**：
  - `crates/storage/src/schema.rs` 将 `SCHEMA_VERSION` 由 `2` 升至 `3`。
  - `Storage::migrate()` 检查 `current_ver < SCHEMA_VERSION`：
    - 当 `current_ver == 1` 且存在 `materials` 表时沿用 `.v1.bak` 备份；
    - 当 `current_ver == 2` 且存在 `learner_profile` 表时先执行 `PRAGMA wal_checkpoint(PASSIVE)` 并复制生成 `<db>.v2.bak`（若尚未存在）。
  - 在单个事务内依次执行 `MIGRATION_SQL_V1`、`MIGRATION_SQL_V2`、`MIGRATION_SQL_V3`，并检查 `PRAGMA table_info(learner_profile)` 中是否存在 `phonetics_onboarding_done` 列，不存在则执行 `ALTER TABLE learner_profile ADD COLUMN phonetics_onboarding_done INTEGER NOT NULL DEFAULT 0;`，最后写入 `PRAGMA user_version = 3`。
- **新增 3 张表（`MIGRATION_SQL_V3`）**：
  ```sql
  CREATE TABLE IF NOT EXISTS phoneme_progress (
    phoneme_id TEXT PRIMARY KEY,
    status TEXT NOT NULL DEFAULT 'unseen' CHECK(status IN ('unseen','learning','mastered')),
    play_count INTEGER NOT NULL DEFAULT 0,
    correct_count INTEGER NOT NULL DEFAULT 0,
    wrong_count INTEGER NOT NULL DEFAULT 0,
    last_practiced_at INTEGER
  );

  CREATE TABLE IF NOT EXISTS phoneme_confusion_stats (
    pair_key TEXT PRIMARY KEY,           -- 规范化有序键，如 "ih|iy" (min|max)
    phoneme_a TEXT NOT NULL,
    phoneme_b TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    correct INTEGER NOT NULL DEFAULT 0,
    wrong INTEGER NOT NULL DEFAULT 0,
    streak INTEGER NOT NULL DEFAULT 0,
    last_practiced_at INTEGER
  );
  CREATE INDEX IF NOT EXISTS idx_phoneme_confusion_wrong
    ON phoneme_confusion_stats(wrong DESC, attempts DESC);

  CREATE TABLE IF NOT EXISTS phonetics_diagnostics (
    id TEXT PRIMARY KEY,
    total_questions INTEGER NOT NULL,
    correct_count INTEGER NOT NULL,
    weak_packs_json TEXT NOT NULL,
    answers_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_phonetics_diag_created
    ON phonetics_diagnostics(created_at DESC);
  ```
- **备份兼容性**：`DatabaseExport` 新增 3 个 `#[serde(default)]` 字段（`phoneme_progress`、`phoneme_confusion_stats`、`phonetics_diagnostics`），`LearnerProfile` 的 `phonetics_onboarding_done` 也标记 `#[serde(default)]`，保证历史 v2 JSON 备份可 100% 无报错导入。

### D6. 参数化矢量口腔侧剖面图 & 交互式 IPA 元音梯形图
- **选择**：在 `crates/app/src/views/phonetics_diagrams.rs` 中基于 `rune::canvas_with` + `rune::Shape` / `rune::Path` 实现两个纯矢量组件：
  1. **参数化口腔侧剖面发音图（`vocal_tract_diagram`）**：
     - 静态解剖底图（柔和中性线条，自适应 `theme.color_border` / `theme.color_text_secondary`）：鼻腔轮廓、上唇与下唇、上门牙与下门牙、齿龈（alveolar ridge）、硬腭、咽壁与喉部声带区。
     - 动态发音层（由 `ArticulationProfile` 驱动，高亮使用 `theme.primary.base` / `theme.warning.base` / `theme.error.base`）：
       - **舌体贝塞尔曲线**：由 `(tongue_front: f32, tongue_height: f32)` 与 `tongue_tip_target`（如 `interdental` 舌尖微伸出齿间、`alveolar` 抵上齿龈、`retroflex` 舌尖微卷、`velar` 舌后部抬高抵软腭）动态插值生成。
       - **唇形**：根据 `LipShape`（`Spread` 展唇、`Neutral`、`Rounded` 圆唇、`Labiodental` 上齿轻咬下唇、`Closed` 双唇闭合）调整上下唇绘制形状。
       - **软腭与气流路线**：鼻音（`nasal = true`）时软腭下垂，用虚线箭头沿鼻腔绘出气流；口腔音时软腭抬起封闭鼻通道，气流沿口腔标出爆破点（星标/阻塞段）或摩擦窄缝（波浪虚线）。
       - **清/浊声带指示器**：喉部声带区在 `voiced = true` 时绘制高亮正弦振动波纹并标「声带振动（浊）」；`voiced = false` 时绘静止虚线并标「声带不振（清）」。
       - **双元音滑动轨迹**：当 `glide_to: Option<(f32, f32)>` 存在时，额外绘出起始虚线舌位与指向终点舌位的曲线箭头。
     - 同一组件支持「大尺寸详图（260×200，用于音标详情卡）」和「紧凑对比图（180×140，用于辨音答错后的双音素并排对照）」。
  2. **交互式 IPA 元音梯形图（`vowel_trapezoid`）**：
     - 底层用 `rune::canvas_with` 绘制标准 IPA 倒梯形网格（顶边前→后宽、底边前→后收窄，含高/半高/半低/低横参考线与前/央/后纵参考线；双元音模式叠加滑动箭头）。
     - 节点采用与底图坐标精确对齐的轻量交互按钮层（或按标准 IPA 四行网格映射至梯形视觉定位），每个节点显示 IPA 符号、掌握状态小圆点及「高频难点」角标，点击即触发选中 + 播放孤立音素录音。
- **备选方案与取舍**：
  - *放弃*手工维护 48 张静态 PNG/SVG 文件：48 张图很难保证线条粗细/风格统一、不支持随深浅色主题换色，且无法高亮双元音滑动或并排差异重点。
  - *放弃*引入重型 SVG 解析/光栅化管线：直接用 `rune::Shape`/`Path` 原生 GPU 绘制更清晰、体积近乎 0 KB，且完全支持 headless 单元测试。

### D7. 导航布局、Onboarding 联动与快捷键集成
- **主工作台入口**：
  - 保留现有 4 栏侧边栏（`学习 / 专项练 / 词库与错题 / 成长与设置`）不变。
  - 扩展 `PracticeTab` 枚举，新增 `PracticeTab::Phonetics`（置于「专项练」`Segmented` 切换器首位：`音标与辨音 | 背词书 | 分级精读 | 阶梯精听 | 情景口语 | 我的素材`）。
  - 工作台内提供 3 个子视图（`Segmented`）：`48 音标总览`、`最小对立对辨音`、`5 题难点诊断`。
- **零基础发音入门路径（音标 → 单词 → 句子 → 引导课）**：
  - **Onboarding Step 1**：当用户选择 `A1 零基础` 时，卡片下方自动展示勾选框「先从零基础音标与辨音起步（推荐）」（A1 默认勾选，A2–C1 默认不勾选但可手动开启）；自适应定级测验完成后，在结果页额外提供可选按钮「顺手做 5 题发音难点快测（30 秒）」与「直接继续」。
  - **Learn 首页**：若 `profile.cefr_level == A1` 或尚未完成发音入门且 `!profile.phonetics_onboarding_done`，在「今日推荐」上方展示紧凑的「零基础发音入门」引导卡（含进度条 `已学 X/48 音标` + 主按钮「进入音标与辨音」/「做 5 题难点诊断」+ 次按钮「已完成 / 跳过」），点击完成后写回 `phonetics_onboarding_done = true` 并折叠卡片，无缝过渡回日常引导课。
- **全局快捷键**：
  - 扩展 `crates/app/src/shortcuts.rs`，在 `NavRoute::Practice(PracticeTab::Phonetics)` 且处于辨音训练或诊断子视图（无输入框聚焦）时响应：`Space` 重播当前题目音频、`1` / `2` 选择选项、`Enter` 提交后进入下一题、`R` 立即重听对比双词。

## Risks / Trade-offs

- **[CC 孤立音素音频收集不一致风险]** 不同 Wikimedia 录音者可能存在语速、音量、底噪或英/美口音差异 → **Mitigation**：在 `scripts/build_phonetics_assets.py` 中统一响度归一化（`-16 LUFS`）、静音裁剪、高通滤波去底噪，并优先挑选同一批高质量 CC 录音源；构建脚本校验全部 48 个 `<id>.mp3` 存在、非空且时长在 `0.25s–2.5s` 之间，确保质量一致。
- **[4 个教学连缀辅音 `/tr/ /dr/ /ts/ /dz/` 在标准 IPA 单音素库中无单条录音]** → **Mitigation**：明确在采集脚本中为这 4 条提供标准连缀真人录音（或 CC0 公开音素拼接规范源并在 `NOTICE.md` 如实注明），且在 CMUdict 映射中将其展开为双 ARPABET 序列匹配。
- **[CMUdict 美式读音与国内学生习惯的个别英式词音差异（如 `can't`, `bath`, `hot`）]** → **Mitigation**：8 组中国学习者高频难点包采用人工精选的英美读音一致核心最小对立对（如 `ship/sheep`、`think/sink`、`bad/bed`、`light/right`、`vine/wine`、`full/fool`），避免在核心包里放入受英美差异干扰的词对；同时在音标卡上清晰展示美式主标与英式对应。
- **[首次解压 48 个 MP3 对冷启动或首播的延迟]** → **Mitigation**：不阻塞应用冷启动；首次打开「音标与辨音」页时在后台 `spawn_blocking` 预热解压（< 30 ms），点击播放时若仍未就绪则同步等待或临时回退例词 TTS。
- **[SQLite 跨版本迁移或用户导入旧备份失败]** → **Mitigation**：严格先做 WAL checkpoint + `.v2.bak` 文件备份再执行事务内幂等迁移；所有新增结构字段均使用 `#[serde(default)]` 并通过 v1→v3、v2→v3 自动化迁移测试和旧备份导入单测覆盖。

## Migration Plan

1. **数据库自动无损升级**：用户启动新版本时，`Storage::migrate()` 检测到 `PRAGMA user_version == 2`（或 `1`），先备份原有数据库至 `user-data.db.v2.bak`，在事务内创建 3 张新表并为 `learner_profile` 增量添加 `phonetics_onboarding_done` 列（默认值 `0`），将 `user_version` 置为 `3`。
2. **存量 A2–C1 老用户无打扰**：升级后，已存在且 `onboarding_completed = 1` 的 A2–C1 用户不会弹出强制引导，仅可通过「专项练 → 音标与辨音」自由使用；仅 A1 用户或新建零基础用户会在「学习」页看到可一键跳过的发音入门卡。
3. **回滚方案**：若升级异常，用户可直接将 `user-data.db.v2.bak` 恢复为 `user-data.db` 并退回旧版二进制，且静态解压目录 `<data_dir>/assets/phonetics/` 为可随时清空重建的只读资产，不影响任何用户个人数据。
