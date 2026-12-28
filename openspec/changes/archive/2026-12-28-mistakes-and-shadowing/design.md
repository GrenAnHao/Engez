# Design

## Context

Engez（English Studio）采用 5 crate 工作区架构（`english-core`、`english-storage`、`english-audio`、`english-ai`、`english-app`），核心动机与范围见 [proposal.md](proposal.md)，行为契约见 `specs/*/spec.md`。

影响本设计的现有技术约束如下：
- **纯逻辑分层与零 unsafe 要求**：`english-core` 与 `english-storage` 不依赖 `rune` 或 `antd-rune`；`english-audio` 顶层声明 `#![forbid(unsafe_code)]`，所有音频解码与 DSP 计算必须保持纯 Rust、零 unsafe。
- **非阻塞 UI 与事件回传**：`english-app` 视图渲染与回调禁止阻塞磁盘 IO、SQLite 或 DSP 计算；数据库读写、WAV/MP3 解码、YIN 分析和 Whisper 转写均通过 `tokio::task::spawn_blocking` / `runtime.spawn` 执行，通过 `AppEvent` 回传并在 `AppSpec::poll` 更新状态。
- **现有音频与录音链路**：`AudioController` 基于 `rune::Player` / `rune::Recorder`（录音格式固定为 PCM `RecordFormat::Wav`）；`HybridAudioPlayer` 在纯本地 TTS 模式下调用 `rune::Speech`，**不会**暴露原始 PCM 音频缓冲，但自导精听材料（MP3/WAV）与 OpenAI 在线缓存 TTS（`<tts_cache_dir>/<sha256>.mp3`）以及内置音素音频均为本地磁盘音频文件。
- **现有数据库约束**：当前 `SCHEMA_VERSION = 3`（共 19 张表），`mistakes` 表存在 `source CHECK(source IN ('speaking','writing','listening'))` 约束，且全库**无任何外键指向 `mistakes.id`**，可安全在单事务内通过标准 SQLite 表重建无损扩宽约束与列。
- **可复用既有资产与组件**：P0 的 `assets/phonetics/cmudict_core.tsv.gz` 已保留 `0/1/2` 重音数字并由 `english_storage::seeds` 缓存；`english-core::compare_dictation` 与 `views/common.rs::render_wavy_diff_panel` 已支持逐词差异与红色波浪线标注；`rune::canvas_with` + `Shape`/`Path` 已在 `views/phonetics_diagrams.rs` 验证可用于 GPU 矢量绘制；`crates/app/src/views/stats.rs` 中导出成功提示仍写死为「v2 JSON 备份（16 张表）」，需在本次迁移中一并修正。

## Goals / Non-Goals

**Goals:**
- 在 **零 C 工具链依赖、零新增内置二进制资产体积** 的前提下，完整交付 7 来源错题归因与跨天换题型回炉、离线 WAV/MP3 波形与 YIN F0 音高对比，以及可选 Whisper 逐词反馈与 CMUdict 难点音素联动。
- 实现 SQLite `SCHEMA_VERSION = 3 → 4` 事务内无损重建升级（附 `.v3.bak` 自动备份），并保持对 v1/v2/v3 旧备份的完全兼容。
- 保持 4 栏侧边栏与 6 项「专项练」顶栏布局不变，所有交互支持键盘快捷键与无阻塞状态切换。

**Non-Goals:**
- 不引入 ONNX / wav2vec2 音素级 GOP 声学打分（留待 P3 可选下载包）。
- 不实现操作系统特定的 COM / SAPI TTS 离线导出 WAV hack（纯本地 `rune::Speech` 场景统一使用离线 CMUdict 句重音与语调引导带替代）。
- 不建设独立的自然拼读（Phonics）规则课程、词重音专项或连读弧线/弱读标注课程（留待 P2/P3）。
- 不在 `english-audio` 中新增 `unsafe` 代码或 C 绑定音频库。

## Decisions

### D1. SQLite v3 → v4 无损迁移与 `mistakes` 表重建
- **版本与备份策略**：
  - `crates/storage/src/schema.rs` 将 `SCHEMA_VERSION` 从 `3` 升至 `4`。
  - `Storage::migrate()` 沿用既有检查点策略：在 `current_ver == 3` 且存在 `phoneme_progress` 表时，先执行 `PRAGMA wal_checkpoint(PASSIVE)` 并复制生成 `<db>.v3.bak`（若尚未存在）；同时完整保留 `current_ver < 2` 的 `.v1.bak` 与 `current_ver == 2` 的 `.v2.bak` 备份逻辑。
- **`mistakes` 无损表重建 DDL**：
  - 在单个事务内检测 `sqlite_master` 中 `mistakes` 建表 SQL 是否包含 `'pronunciation'` 或 `PRAGMA table_info(mistakes)` 是否缺少 `occurrence_count`。若为旧结构：
    ```sql
    CREATE TABLE mistakes_new (
      id TEXT PRIMARY KEY,
      original TEXT NOT NULL,
      corrected TEXT NOT NULL,
      error_type TEXT,
      source TEXT CHECK(source IN ('speaking','writing','listening','vocab','spelling','pronunciation','grammar')),
      material_id TEXT,
      created_at INTEGER NOT NULL,
      resolved INTEGER NOT NULL DEFAULT 0,
      error_tag TEXT,
      phoneme_pair_key TEXT,
      detail_json TEXT,
      occurrence_count INTEGER NOT NULL DEFAULT 1,
      correct_streak INTEGER NOT NULL DEFAULT 0,
      last_practiced_day TEXT,
      last_drill_kind TEXT,
      updated_at INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO mistakes_new (
      id, original, corrected, error_type, source, material_id, created_at, resolved,
      error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
      last_practiced_day, last_drill_kind, updated_at
    )
    SELECT
      id, original, corrected, error_type, source, material_id, created_at, resolved,
      NULL, NULL, NULL, 1,
      CASE WHEN resolved = 1 THEN 3 ELSE 0 END,
      NULL, NULL, created_at
    FROM mistakes;
    DROP TABLE mistakes;
    ALTER TABLE mistakes_new RENAME TO mistakes;
    ```
  - 同时创建索引：`idx_mistakes_resolved_updated(resolved, updated_at DESC)`、`idx_mistakes_source(source)`、`idx_mistakes_tag(error_tag)`。
- **新增 `shadowing_attempts` 表（`MIGRATION_SQL_V4`，全库共 20 张表）**：
  ```sql
  CREATE TABLE IF NOT EXISTS shadowing_attempts (
    id TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL CHECK(source_kind IN ('unit','roleplay','listening','mistake','custom')),
    target_text TEXT NOT NULL,
    ref_audio_path TEXT,
    ref_start_ms INTEGER,
    ref_end_ms INTEGER,
    user_audio_path TEXT NOT NULL,
    contour_score INTEGER,
    duration_ratio REAL,
    voiced_ratio REAL,
    transcript TEXT,
    missed_words_json TEXT,
    created_at INTEGER NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_shadowing_created ON shadowing_attempts(created_at DESC);
  ```
- **备份兼容性**：`DatabaseExport` 新增 `#[serde(default)] pub shadowing_attempts: Vec<ShadowingAttempt>`；`Mistake` 的 8 个新字段均标注 `#[serde(default)]`（其中 `occurrence_count` 默认 `1`，导入旧备份时若 `resolved == true && correct_streak == 0` 自动补 `3`，`updated_at == 0` 自动回填 `created_at`）。UI 导出提示文案改为动态读取 `SCHEMA_VERSION` 与 `20 张表`。
- **备选方案与取舍**：
  - *放弃*另建 `mistakes_v2` 新表并用视图拼接：会让查询、备份导出与已有 `Mistake` 类型长期分叉，且 `mistakes` 无入站外键，单事务重建风险极低并有 `.v3.bak` 兜底。

### D2. 错题分类体系、拼写归因算法与跨天 3 次换题型回炉规则
- **扩展领域模型（`english-core::model` & `english-core::mistakes`）**：
  - `MistakeSource` 扩展为 7 个值：`Speaking`、`Writing`、`Listening`、`Vocab`、`Spelling`、`Pronunciation`、`Grammar`。
  - `MistakeErrorTag` 定义规范化字符串常量与中文展示标签：
    - 拼写类：`spelling_transposition`（字母换位，如 `receive ↔ recieve`）、`spelling_omission`（漏字母）、`spelling_extra_letter`（多字母）、`spelling_substitution`（字母替换）
    - 听力类：`listening_linking`（没听出连读）、`listening_weak_form`（弱读漏了）、`listening_unknown_word`（词不认识）、`listening_too_fast`（语速太快）
    - 词汇/发音/口语类：`vocab_meaning`（词义混淆）、`pronunciation_minimal_pair`（音标混淆）、`speaking_missed_word`（跟读漏读/误读）、`speaking_expression`（表达不自然）、`grammar_usage`（语法错误）
- **确定性拼写分类器 `classify_spelling_error(expected, actual)`**：
  - 先统一转小写并去除首尾空白；若长度相等且仅存在一对相邻字符互换（Damerau 相邻换位）→ `spelling_transposition`。
  - 若 `actual.len() + 1 == expected.len()` 且删除 `expected` 一个字符可得 `actual`（或编辑距离为删/漏为主）→ `spelling_omission`。
  - 若 `actual.len() == expected.len() + 1` 且删除 `actual` 一个字符可得 `expected` → `spelling_extra_letter`。
  - 其余拼写不匹配 → `spelling_substitution`（在 `detail_json` 保存 `{ "expected": ..., "attempt": ... }`）。
- **未解决错题去重键**：
  - 对未解决记录按 `(source, normalize_key(corrected), phoneme_pair_key.unwrap_or(""))` 查找已存在记录（`resolved = 0`）；命中时仅更新：`occurrence_count += 1`、`correct_streak = 0`、更新 `original`/`detail_json`/`error_tag`（若新值非空）与 `updated_at`，不新增重复行。
- **近 7 天 Top 5 洞察**：
  - 纯函数 `compute_mistake_insights(mistakes, now_ms)` 过滤 `updated_at`（或 `created_at`）落在 `[today - 6d, today]` UTC 窗口内的记录，按 `error_tag`（回退 `error_type` 或 `source`）聚合 `occurrence_count` 之和并取降序前 5 名。
- **离线换题型回炉引擎 `MistakeRemediationSession`**：
  - 每种 `MistakeSource` 维护可用题型集合 `RemediationDrillKind`（`Choice`、`Spelling`、`Dictation`、`MinimalPairLink`）：
    - `Vocab` / `Spelling`：轮换顺序 `Choice ↔ Spelling ↔ Dictation`（避开 `last_drill_kind`）。
    - `Listening`：轮换顺序 `Dictation ↔ Choice`。
    - `Speaking` / `Writing` / `Grammar`：轮换顺序 `Dictation ↔ Choice`。
    - `Pronunciation`：直接显示 `前往音标与辨音` 跳转按钮并携带 `phoneme_pair_key`。
  - **跨天 3 次掌握规则**：设 `today = utc_date_from_ms(now_ms).to_string()`（`YYYY-MM-DD`）：
    - 答对且 `last_practiced_day.as_deref() != Some(&today)` → `correct_streak += 1`、`last_practiced_day = Some(today)`；若 `correct_streak >= 3` → `resolved = true`。
    - 答对且当天已计过一次 → 仅更新 `last_drill_kind` 与 `updated_at`，不重复叠加 `correct_streak`。
    - 答错 → `correct_streak = 0`、`last_practiced_day = Some(today)`、`resolved = false`、`occurrence_count += 1`。
  - **备选方案与取舍**：
    - *放弃*同一天连刷 3 次即标解决：短期机械重复不能代表真正掌握，按 UTC 日期去重既简单可测又符合间隔巩固直觉。

### D3. 零 unsafe 音频解码与 YIN F0 声学分析管线（`english-audio::analysis`）
- **依赖选择**：
  - 根 `Cargo.toml` 与 `crates/audio/Cargo.toml` 增加 `symphonia = { version = "0.5", default-features = false, features = ["mp3", "pcm", "wav"] }`（纯 Rust、零 C 工具链、禁用其余无用格式以控制编译时间）。
- **解码与裁切**：
  - `decode_audio_mono(path, bounds_ms: Option<(u64, u64)>) -> Result<DecodedAudio>`：
    - `.wav` 文件优先走零依赖纯 Rust PCM/IEEE-float WAV 解析器（支持 8/16/24/32-bit int 与 32-bit float、任意声道等权混音为单声道 `f32` `[-1.0, 1.0]`，准确处理 `RIFF` chunk 跳过非 `fmt `/`data` 扩展块），确保 `Recorder` 产出的 WAV 文件 100% 快速可靠解码。
    - `.mp3` 文件（及 WAV 非标准子格式回退）交由 `symphonia` 解码并混音为单声道，按 `[start_ms, end_ms]` 裁切采样点。
    - 缺失文件、空文件或不支持格式返回 `AudioError::AnalysisUnsupported` / `FileNotFound` 等类型化非致命错误。
- **波形包络与 YIN F0 参数**：
  - **波形包络**：首尾做轻度能量裁切（保留约 40 ms 缓冲），均匀分成 `96` 个时间桶，每桶记录归一化 RMS（或峰值混合）值并缩放到 `[0.0, 1.0]`。
  - **YIN 基频估计**：
    - 帧长 `frame_ms = 32`、帧移 `hop_ms = 10`（降采样或限制搜索滞后 `tau` 至 `[sample_rate / 500, sample_rate / 75]`，覆盖 75–500 Hz）。
    - 计算差分函数 $d(\tau)$ 与累积均值归一化差分函数 $d'(\tau)$；阈值 `threshold = 0.15` 取首个局部极小谷值（无低于阈值则取全局最小并仅在 `< 0.35` 时接受）。
    - 抛物线插值精细化 `tau`，换算 $f_0 = \text{sr} / \tau$；静音能量门控（帧 RMS 低于全局峰值 `8%` 或 `< 0.008` 判定为无声帧 `voiced = false`）。
    - 对有声帧执行 3 点中值滤波去除八度跳变噪声。
    - **半音归一化**：计算所有有声帧 `f0` 的中位数 `median_f0`，每帧输出 `semitone_rel = 12.0 * (f0 / median_f0).log2()`（钳制到 `[-12.0, +12.0]`），彻底消除男女声或成人/儿童音域基频差异。
- **曲线对比 `compare_contours(reference, learner)`**：
  - 将双方有声时间轴重采样至 `64` 个归一化时间点（仅对双方同时有声区间或线性插值后的曲线计算），结合皮尔逊相关系数与归一化 L1 偏差映射为 `contour_score`（`0..=100`），同时输出 `duration_ratio` 与简明中文语调提示（例如「语调起伏很接近」「句尾略平，可再上扬一些」「语速偏慢，试着连贯一些」）。
  - 静音或有声帧过少时安全返回 `contour_score = None`，避免误报低分或出现 `NaN`。
- **离线 CMUdict 重音与语调引导带（`english-core::phonetics::build_intonation_guide`）**：
  - 当参考源无本地音频文件（纯 `rune::Speech` TTS 离线模式）时，按空白拆分句子，查 `cmudict_core.tsv.gz` 获取每个词的最高重音等级（`1` 主重音、`2` 次重音、`0` 无重音/未命中），结合句末标点判断预期句尾走势（一般疑问句/以 `?` 结尾且非典型 `wh-` 疑问词 → 上扬 `Rising`；陈述句/`!` → 降调 `Falling`），生成确定性的 `IntonationGuide { words, trailing_direction }` 供画布叠加展示。

### D4. 非阻塞 A/B 对比与定时影子跟读状态机（`state_shadowing.rs`）
- 定义显式状态枚举 `ShadowingPhase`：
  - `Idle`
  - `PlayingRefForAb`
  - `AbGap { until_ms: i64 }`（默认 350 ms 间隔）
  - `PlayingUserForAb`
  - `WaitingShadowDelay { start_at_ms: i64, mode: ShadowingTriggerMode }`（`AfterRef`：参考播完后等待 `500 ms` 开录；`Overlap`：起播后 `500 ms` 自动开录）
  - `Recording`
- 在 `AppState::poll_media_timers()` 中统一推进上述时间戳状态转换，**绝不使用 `std::thread::sleep`**，保证 UI 流畅且在单元测试中可通过注入时钟/虚拟时间确定性验证。
- 停止录音后并发分发两类非阻塞任务：
  1. `spawn_blocking` 执行 WAV/MP3 解码、`analyze_audio` 与 `compare_contours`，返回 `AppEvent::ShadowingAnalysisReady`。
  2. 若 `self.ai.has_asr_backend()` 为真，异步调用 `ai.transcribe(&user_wav)`，返回 `AppEvent::ShadowingTranscribed`；若无 ASR 后端，直接置为 `ShadowingAsrStatus::OfflineSelfCheck`，绝不弹出错误提示。
- 收到转写结果后，复用 `compare_dictation(&target_text, &transcript)` 计算逐词差异，并调用 `extract_weak_phonemes_for_words(&diff.missing_words, ...)` 反查 CMUdict，按中国学习者高频难点优先级输出最多 5 个关联音素及其所属对比包 ID。

### D5. 原生矢量波形与音高曲线画布（`views/shadowing_charts.rs`）
- 使用 `rune::canvas_with` + `Shape`/`Path` 绘制两块主题自适应画布：
  1. **双轨波形包络图**：上轨参考波形（`theme.info.base` 半透明填充，无参考音频文件时改为提示「本地 TTS 模式 · 仅展示你的真实波形」），下轨学习者波形（`theme.primary.base`），居中绘制基线。
  2. **半音归一化音高曲线图**：Y 轴固定 `-8 st .. +8 st`（虚线标注 `0 st` 中位线），X 轴归一化时间 `0%..100%`；有声连续帧之间绘制平滑折线，遇到无声帧断开路径不跨段连线；若有参考曲线则叠加浅蓝参考线（`theme.info.base`），否则在底部渲染 CMUdict 重音柱（主重音高亮、次重音中等）与句尾 `↗`/`↘` 趋势引导弧线。
- 所有几何坐标经 `is_finite()` 防护，最小宽高由父容器固定（如波形高 `96.0`，音高高 `148.0`），避免零尺寸布局崩溃。

### D6. UI 信息架构与快捷键
- **导航约束**：保持左侧 4 栏侧边栏与「专项练」6 项顶栏完全不变。
- **`专项练 → 音标与辨音` 新增第 4 子页签 `跟读与语调`**（`PhoneticsSubTab::Shadowing`）：
  - 顶部：目标句来源选择器（内置微课 / 情景口语 / 自导听力片段 / 未解决错题 / 自定义输入）+ 语速（`0.75×` / `0.85×` / `1.0×`）+ 影子跟读开关与触发模式（`播完 0.5s 后录` / `起播 0.5s 同步跟读`）。
  - 主操作栏：`播放参考` / `开始录音 (停止录音)` / `回放录音` / `A/B 对比播放`。
  - 中部：波形包络 + YIN 音高曲线双画布、相似度评分与中文语调提示、录音电平条。
  - 下部：可选 Whisper 逐词差异面板（复用 `render_wavy_diff_panel`）+ 关联难点音素标签（一键跳至对应最小对立对包）+ `保存漏读词到错题本` + 最近跟读历史。
- **跨模块入口与听写错因标签**：
  - 在 `views/graded_listening.rs`、`views/listening.rs` 的失败听写差异面板底部新增 4 个一键错因芯片：`没听出连读` / `弱读漏了` / `词不认识` / `语速太快`，点击即调用 `update_mistake_error_tag`。
  - 在 `views/graded_listening.rs`、`views/listening.rs`、`views/roleplay.rs` 当前练习句/回合操作区增加 `送去跟读对比` 按钮（自导听力同时携带 `audio_path` 与 `[start_ms, end_ms]`）。
- **错题本升级（`views/library.rs` 的 `Mistakes` 标签页）**：
  - 顶部新增「近 7 天最常错 Top 5」紧凑统计条（点击标签即筛选该错因）。
  - 筛选栏：来源 `Select`（全部 + 7 类来源）、错因标签 `Select`、关键词 `Input`、`显示已解决` 开关。
  - 列表行新增：重复次数 `×N`、跨天连对进度 `k/3 天`、音标错题专属 `去练对比音` 按钮。
  - 内嵌「离线错题专项回炉」卡片：无 AI Key 也能按轮换题型逐题练习（`Choice` / `Spelling` / `Dictation`），并保留原 `FSRS 定向巩固` 与 `标为已解决`。
- **快捷键（`crates/app/src/shortcuts.rs`）**：
  - 处于 `NavRoute::Practice(PracticeTab::Phonetics)` 且 `sub_tab == PhoneticsSubTab::Shadowing` 时（避开聚焦输入框与修饰键）：`Space` 播放参考音、`R` 开始/停止录音、`B` A/B 对比播放。
  - 处于 `NavRoute::Library` 错题专项回炉活跃状态时：`1`/`2`/`3`/`4` 选择选择题选项、`Enter` 提交/下一题。

## Risks / Trade-offs

- **[Risk] `mistakes` 表重建可能因异常中断或旧数据脏值失败** → 迁移前强制生成 `.v3.bak`（WAL checkpoint），重建全程包裹在单个 SQLite 事务中；针对 `v1→v4`、`v2→v4`、`v3→v4` 和幂等重复执行编写集成测试。
- **[Risk] 纯本地 `rune::Speech` TTS 不输出 PCM，无法直接绘制真实参考音高曲线** → 仅对本地可解码文件（自导 MP3/WAV、OpenAI 缓存 TTS MP3）绘制真实参考 YIN 曲线；纯本地 TTS 场景使用 P0 CMUdict 重音标记与标点走势生成离线引导带，并清晰标注模式，不做脆弱的 OS 私有 SAPI/AVFoundation 导出 hack。
- **[Risk] 环境底噪或弱声可能导致 YIN 基频抖动或八度跳变** → 联合使用自适应 RMS 能量门控、累积均值归一化阈值 `0.15`、抛物线插值与 3 点中值滤波，并在有声帧不足时降级为不评分的自检提示。
- **[Risk] 新增 `symphonia` 增加首次编译时间与二进制体积** → 严格设置 `default-features = false, features = ["mp3", "pcm", "wav"]`，零 C 依赖且仅增加少量纯 Rust 解码代码。
- **[Risk] Whisper 转写依赖用户自行配置本地 `whisper.cpp` 或 API Key** → 未配置时完全不显示错误弹窗，界面保持完整的离线波形、音高对比与自检体验。

## Migration Plan

1. 应用启动执行 `Storage::migrate()`：若当前版本为 `3` 且已有 `phoneme_progress` 表，自动生成 `user-data.db.v3.bak`（v1/v2 分别保留 `.v1.bak`/`.v2.bak`）。
2. 在单个事务内无损重建 `mistakes` 表（补齐 8 列、放宽 7 值 `source CHECK`、保留全部既有数据与解决状态），建新表 `shadowing_attempts`，写入 `PRAGMA user_version = 4`。
3. **回滚策略**：若升级后用户需退回旧版本，可直接关闭应用并将 `user-data.db.v3.bak` 还原为 `user-data.db`（新版本亦兼容导入历史 v1/v2/v3 JSON 备份）。
