# Agent Note: 多源错题自动归因、跨天回炉与离线影子跟读

Status: implemented

## Problem

既有错题模型将 `source` 限制在 `speaking | writing | listening` 且缺少结构化错误标签，导致 FSRS 复习点 `Again`、背词书选错/拼错、最小对立对辨音混淆以及精听具体错因无法统一沉淀；仅靠手动标记「已解决」也缺乏跨天巩固回炉与近期高频薄弱点洞察。与此同时，口语跟读缺少可跨男女声对比的波形与音高曲线、定时影子跟读流程以及漏读词到难点音素的定位——并且必须在 `english-audio` 强制 `#![forbid(unsafe_code)]`、零 C 工具链依赖以及本地 `rune::Speech` TTS 不输出原始 PCM 缓冲的约束下实现。

## Decision

1. **SQLite v4 单事务无损重建 `mistakes` 并新增 `shadowing_attempts`（全库 20 张表）**：`crates/storage/src/schema.rs` 在 v4 引入这些表时将 `SCHEMA_VERSION` 设为 `4`（现行 `SCHEMA_VERSION` 为 `6`：v5 增量加 TTS 两列并归一 `tts_mode`，v6 再加 `desired_retention`/`day_rollover_hour`/`listening_material_rate` 三列，表数始终 20 张不变，见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../../implemented/architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)；历史 v5 说明见 [在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移](../../implemented/bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md)）。从 v3 升级前，`Storage::migrate` 先执行 `PRAGMA wal_checkpoint(PASSIVE)` 并生成 `<db>.v3.bak`（保留 `.v1.bak` 与 `.v2.bak` 备份逻辑）。由于全库没有任何外键指向 `mistakes.id`，`MISTAKES_REBUILD_SQL_V4` 在单个事务内无损重建 `mistakes`：将 `source CHECK` 放宽至 7 类（`speaking | writing | listening | vocab | spelling | pronunciation | grammar`），补齐 8 个新列（`error_tag`、`phoneme_pair_key`、`detail_json`、`occurrence_count`、`correct_streak`、`last_practiced_day`、`last_drill_kind`、`updated_at`）与 3 个索引（`idx_mistakes_resolved_updated`、`idx_mistakes_source`、`idx_mistakes_tag`），并将既有 `resolved = 1` 记录初始化为 `correct_streak = 3`、`updated_at = created_at`。`MIGRATION_SQL_V4` 新增 `shadowing_attempts` 表。`DatabaseExport` 与 `Mistake` 为全部增量字段标注 `#[serde(default)]` 以兼容 v1/v2/v3 旧备份；`crates/app/src/views/stats.rs` 中的导出提示动态引用 `SCHEMA_VERSION` 并显示 20 张表。
2. **确定性归因、未解决去重与跨天换题型 3 次回炉**：`crates/core/src/mistakes.rs` 定义 13 个规范 `MistakeErrorTag` 与确定性拼写分类器 `classify_spelling_error`（识别相邻 Damerau 字母换位、漏字母、多字母与替换）。`Storage::record_or_bump_mistake`（`crates/storage/src/mistakes_v4.rs`）按 `(source, normalize_mistake_key(corrected), phoneme_pair_key)` 合并未解决重复错题，累加 `occurrence_count` 并归零 `correct_streak`。自动捕获挂钩覆盖 FSRS `Again`、背词书选择/拼写错误、最小对立对答错（写入 `canonical_pair_key`）、听写失败（面板提供 `没听出连读` / `弱读漏了` / `词不认识` / `语速太快` 4 个一键归因标签）及跟读漏读词。`compute_mistake_insights` 按 `occurrence_count` 加权统计近 7 日 Top 5 错因（App 现调用 `compute_mistake_insights_with_boundary` 按当前本地学习日界聚合；无参 `compute_mistake_insights` 保留 UTC 默认委托纯测试）。离线回炉引擎（`next_remediation_drill_kind` + `apply_remediation_transition`）主动避开 `last_drill_kind`（`Vocab`/`Spelling` 在 `Spelling ↔ Choice ↔ Dictation` 间轮换，`Listening`/`Speaking`/`Writing`/`Grammar` 在 `Dictation ↔ Choice` 间轮换，带音素对键的 `Pronunciation` 跳转 `MinimalPairLink`），按不同学习日（`YYYY-MM-DD` 本地学习日键）累计答对 3 次自动置 `resolved = true`（同一学习日重复答对不叠加，答错归零并累加 `occurrence_count`；App 自第三批起经 `apply_remediation_transition_with_date` 与 `Storage::record_mistake_remediation_with_boundary` 使用 `AppState::current_day_boundary()`，默认本机时区凌晨 `04:00` 切日，见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../../implemented/architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)）。
3. **纯 Rust 零 unsafe 解码、96 桶波形与半音归一化 YIN F0 声学管线**：`crates/audio/src/analysis.rs`（`#![forbid(unsafe_code)]`）对 `.wav` 优先走零依赖纯 Rust PCM/IEEE-float 解析器（支持 8/16/24/32-bit 整数与 32-bit 浮点，可选 `[start_ms, end_ms]` 片段裁切），对 MP3 或非标准 WAV 回退至最小特性集的 `symphonia = { version = "0.5", default-features = false, features = ["mp3", "pcm", "wav"] }`。`analyze_samples` 裁剪首尾静音（保留 40 ms 缓冲）、输出 96 桶归一化 RMS/峰值混合波形包络（`WAVEFORM_BIN_COUNT = 96`），并实现零依赖 YIN 基频估计（帧长 32 ms / 帧移 10 ms、75–500 Hz、自适应 RMS 门控 `max(0.08 * peak_rms, 0.008)`、CMNDF 阈值 `0.15` / 回退上限 `0.35`、抛物线插值与 3 点中值滤波）。有声帧相对于说话人中位基频归一化为 `semitone_rel = 12 * log2(f0 / median_f0)`（钳制至 `[-12.0, +12.0]`），消除男女声音域差异。`compare_contours` 重采样至 64 点计算 `score`（`0..=100`）、`duration_ratio` 与中文语调提示，在静音或有声帧不足时安全返回 `score = None`。
4. **纯本地 TTS 无 PCM 场景复用 CMUdict 重音/语调引导带**：存在本地参考音频文件（自导 MP3/WAV 或 OpenAI 在线缓存 TTS MP3（`speed = 1.0` 中性语速单份缓存，键解析与变速边界见 [在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移](../../implemented/bug-fix/2026-12-28-online-tts-rate-voice-isolation-and-schema-v5.md)））时对比真实双轨波形与 YIN 音高曲线；在无 PCM 缓冲的纯本地 `rune::Speech` TTS 模式下，`english-core::phonetics::build_intonation_guide` 复用 [离线 48 音标、真人音素包与最小对立对辨音](../../implemented/feature/2026-12-26-offline-phonetics-and-minimal-pairs.md) 引入的 `cmudict_core.tsv.gz` `0/1/2` 重音标记与句末标点升降调规则，生成离线重音柱与语调引导带。
5. **非阻塞定时器状态机、原生矢量画布与可选 Whisper 联动**：`crates/app/src/state_shadowing.rs` 在 `poll_media_timers()` 中统一推进 7 个显式 `ShadowingPhase` 状态（`Idle`、`PlayingRefForAb`、`AbGap` 350 ms、`PlayingUserForAb`、`WaitingRefEndForShadow`、`WaitingShadowDelay` 500 ms `AfterRef`/`Overlap`、`Recording`），禁止使用 `thread::sleep`。停录后在后台并发执行声学分析（`spawn_blocking`），且仅当 `has_asr_backend()` 为真时触发 Whisper 转写（复用 `compare_dictation`、红波浪线差异面板与 `extract_weak_phonemes_for_words`，提取最多 5 个中国学习者高频难点音素并关联最小对立对包）；未配置 ASR 时直接进入 `ShadowingAsrStatus::OfflineSelfCheck`，无报错弹窗。`crates/app/src/views/shadowing_charts.rs` 通过 `rune::canvas_with` 绘制 `dual_waveform_canvas` 与 `pitch_contour_canvas`，挂载于 `PhoneticsSubTab::Shadowing`（`跟读与语调` 第 4 子页签），维持 4 栏侧边栏与 6 项「专项练」顶栏不变，并从阶梯精听、自导听力与情景口语提供一键「送去跟读对比」。

## 关键不变量与边界

- **表重建无外键前提**：`MISTAKES_REBUILD_SQL_V4` 依赖当前全库无任何外键引用 `mistakes.id`；未来任何新增 `REFERENCES mistakes(id)` 的表都必须同步调整迁移策略，不得直接沿用删表重建 SQL。
- **零 unsafe 与最小特性集**：`english-audio` 必须保持 `#![forbid(unsafe_code)]`；`symphonia` 必须维持 `default-features = false` 并仅启用 `mp3`、`pcm`、`wav`，不引入 C 绑定。
- **非阻塞与无 ASR 静默降级**：错题落库、WAV/MP3 解码、YIN 分析与转写必须（must）异步执行并通过 `AppEvent` 回传；缺少 ASR 凭据时绝不（never）阻塞流程或弹出错误提示。配置了 ASR 时转写经可取消的 `transcribe_with_cancel` 执行，超时或用户取消同样回落到 `OfflineSelfCheck` 而不弹错误告警，其余错误显示于跟读自身的 `ShadowingAsrStatus::Error` 卡片（见 [本地 whisper.cpp 有界可取消执行与多流程转写序号槽](../../implemented/bug-fix/2026-12-28-bounded-cancellable-whisper-and-asr-slots.md)）。
- **规范混淆键共享**：`pronunciation` 错题保存与 `phoneme_confusion_stats` 一致的 `canonical_pair_key`，确保错题本与最小对立对训练台之间可确定性跳转。

## Alternatives considered

- **新建 `mistakes_v2` 扩展表而非重建 `mistakes` 表** — 最强论据是避免对存量表执行删表重建 DDL；但会让查询、领域结构与 JSON 备份导出长期分叉。鉴于 `mistakes.id` 无任何入站外键且升级前强制生成 `.v3.bak` 备份，单事务重建保持了单一真相源。
- **允许同一天连续答对 3 次即自动标为已解决** — 最强论据是无需跟踪 UTC 日期且即时反馈强；但同一次会话内的机械重复只测短期记忆而非稳固掌握。改为跨不同 UTC 日期去重计数并配合题型轮换，既防背选项位置又保持纯函数可测性。
- **调用 OS 私有接口（Windows SAPI / macOS AVFoundation 音频导出）抓取本地 TTS WAV** — 最强论据是离线系统 TTS 也能绘出真实参考 F0 曲线；但跨平台与语音包耦合脆弱，且违背 `english-audio` `#![forbid(unsafe_code)]` 约束。最终仅对本地真实音频文件计算参考 YIN 曲线，纯本地 TTS 模式改用 CMUdict 重音标记与标点启发式引导带。
- **引入 C/FFI 解码库（FFmpeg/libsndfile）或内置 ONNX wav2vec2 音素打分模型** — 最强论据是容器覆盖面最全且能给出直接音素级 GOP 分数；但 C 工具链抬高跨平台构建成本，ONNX 模型增加数十至数百 MB 随包体积。最终采用纯 Rust WAV + 最小 `symphonia` + 零依赖 YIN（静态资源增量 `0 B`），并以可选 Whisper 转写反查 CMUdict 弥补词汇到音素的定位。

## Consequences

- **收益**：打通 7 来源错题自动归因、近 7 天 Top 5 洞察与离线换题型跨天回炉，补齐波形/半音归一化 YIN 音高对比、定时影子跟读与可选 Whisper 漏读词难点音素联动；全程保持 `#![forbid(unsafe_code)]`、零 C 工具链依赖、`0 B` 内置静态资源增量与 v1/v2/v3 数据库及备份兼容。
- **代价与已知上限**：纯本地 `rune::Speech` TTS 模式展示启发式重音/语调引导带而非真实声学参考音高（真实双轨 YIN 需本地音频或缓存神经语音）；YIN 仅度量基频与节奏轮廓，不评估元音共振峰或辅音咬舌/清浊细节，强噪声或弱声下安全退化为 `score = None`；跨天连续计数在 App 中自第三批起使用本地时区 + 可配 `day_rollover_hour`（默认凌晨 `4` 点）学习日界（纯函数 `apply_remediation_transition` 无参包装保留 UTC 兼容基准单测，详见互链笔记）；`symphonia` 增加少量纯 Rust 首次编译耗时。**重访信号**：当用户明确需要离线音素级声学 GOP 评分、按本地时区划定跨天边界或导入 AAC/M4A 等额外容器格式时重访。

## Verification

- `cargo test --workspace` 全量通过（`137 passed; 0 failed; 1 ignored`，0 warnings，忽略项为 `demo_seed`；`crates/app/tests/v2_practice_modes.rs` 已加固异步错题捕获事件同步并连续 5 次通过），涵盖：
  - `english-core` 单元测试（49 passed：7 值 `MistakeSource`、拼写错误分类器、近 7 天加权 Top 5、同日不重复累加、3 天自动解决与答错归零、`build_intonation_guide`、`extract_weak_phonemes_for_words`）
  - `crates/storage/tests/storage_v4_mistakes_shadowing.rs`（4 passed：新建 v4 20 张表、v3→v4 与 `.v3.bak`、v2→v4、v1/v2/v3 旧 JSON 备份导入、去重累加、回炉持久化与跟读记录增删查）
  - `crates/audio/tests/analysis_tests.rs`（5 passed：220/440 Hz 合成 WAV 基频误差 ±2% 内、44.1 kHz 降采样与点击脉冲 p95 门控、八度偏移曲线相似度、静音无 NaN/Inf、`[start_ms, end_ms]` 裁切、真实解码 `phoneme_audio.zip` 中 MP3）
  - `crates/app/tests/v4_mistakes_and_shadowing.rs`（4 passed：多源自动捕获、离线回炉、`FakeMicrophone` 影子跟读状态机、`Overlap` 播放保留、中断分析、切换路由取消录音、`config.toml` 麦克风持久化与虚拟设备推荐、无头波形/音高画布渲染、Whisper 难点音素联动与快捷键）
- 独立 `--data-dir` 真实桌面端视觉验收通过（对应 `openspec/changes/mistakes-and-shadowing/tasks.md` 6.2）：覆盖升级版错题本（近 7 天 Top 5 洞察条、来源/错因/关键词筛选与已解决开关、`×N` / `连对 k/3 天` 标识、`去练对比音` 与离线换题型回炉面板及防剧透提示）、阶梯精听（红波浪线差异、4 个一键错因芯片的点击高亮与 SQLite 落库同步、「送去跟读对比」跨页跳转），以及 `专项练 → 音标与辨音 → 跟读与语调`（目标选择器与下拉菜单、重音高亮词条、影子跟读开关与触发模式选择、双轨波形与 CMUdict 语调引导画布、`真实参考音频对比` 状态徽标与近期跟读记录），均无遮挡、溢出或裁切。
- 后续在真机录音实测中修复了桌面异步 `RecorderState::Starting` 误判与虚拟麦克风劫持问题，详见 [桌面异步录音 Starting 状态误判修复与物理麦克风切换](../../implemented/bug-fix/2026-12-26-async-recorder-starting-state.md)。
