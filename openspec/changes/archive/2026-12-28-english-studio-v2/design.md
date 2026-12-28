# Design

## Context

`english-studio` v1.0 已建立 5 个独立 crate（`english-core`、`english-storage`、`english-ai`、`english-audio`、`english-app`），基于 `rusqlite = "0.44"`（bundled）、`fsrs = "6"`、`tokio`、`reqwest 0.12` 与本地 `../antd-rune`（`rune` rev `2f12e32`，已开启 `speech` feature）。v1.0 的问题与 v2.0 动机见 [proposal.md](proposal.md)，行为契约见 `specs/*/spec.md`。

现有关键约束：
- `core` 与 `storage` 不依赖 `rune` 或 `antd-rune`，必须支持独立 `cargo test -p english-core -p english-storage`。
- `app` 渲染闭包内禁止同步 SQL 或 HTTP；所有数据库操作经 `spawn_blocking`、AI/TTS 网络请求经 `tokio::spawn` 回传消息通道，由 `AppSpec::poll` 刷新 UI。
- 用户数据统一存放在 `<data_local_dir>/english-studio/`（支持 `--data-dir` 覆盖），音频位于 `<data_dir>/audio/`，AI/TTS/外接词典路径配置位于 `<data_dir>/config.toml`，绝不将 API Key 写入 SQLite。
- `../antd-rune` 已具备 `DensityProfile::Standard`、`ScrollArea`（通用 `Live` 浮层滚动条）、`Menu::bordered(false)` 以及修正齐边的 24 栏 `Row`/`Col`。

## Goals / Non-Goals

**Goals:**
- 以零配置离线资产 + 增量 v2 schema 消除冷启动空壳，确保无网、无 API Key 时 100% 可走通引导、分级词书、精读、精听、跟读与 FSRS 复习。
- 用统一的 `CefrLevel` / `StageProfile` 驱动 A1–C1 的题型、默认语速、阅读脚手架与口语提示。
- 复用 `rune::Speech` 与 `AudioController` 构建混合有声引擎，支持本地发声、在线神经 TTS 本地缓存及无感回退。
- 通过 `english-ai` 扩展按水平生成 `i+1` 定制课、多轮情景角色扮演与界面内 `config.toml` 配置闭环。
- 保持 v1 全部 7 张表与历史数据无损升级至 v2。

**Non-Goals:**
- 不做多用户/云同步/排行榜/商城。
- 不做音素级声学发音评分或 FSRS 优化器训练。
- 不在仓库二进制内嵌数百 MB 完整 ECDICT（仅内置精简核心词典，完整库通过设置页只读挂载）。
- 不做强制字幕时间轴对齐。

## Decisions

### D1. 资产分层：内嵌轻量种子 + 外部只读 `ecdict.sqlite`
- **选择**：在 `assets/` 下存放：
  - `assets/lexicon/core_lexicon.json`（目标 5,000–8,000 核心 A1–C1 词条，含音标、词性、中文释义、CEFR 等级、词频排名、常见不规则变形映射），编译期通过 `include_str!` 或运行期启动校验加载进 `lexicon_entries`。
  - `assets/curriculum/wordbooks.json`（6 本分级词书元数据与词表关联）。
  - `assets/curriculum/units.json`（≥15 个 A1–C1 主题微课单元，覆盖全部 5 类学习目标；每单元包含双语行、核心词组、阶梯练习题、口语提示与分层脚手架）。
  - `assets/curriculum/roleplay_scenarios.json`（≥30 个真实情景剧本，含角色、目标、开场白、推荐句型与离线跟读句）。
  - `assets/curriculum/placement_bank.json`（自适应定级题库，覆盖 A1–C1 的词汇/听音/语境三类题型）。
- **外部词典挂载**：`Storage` 可选持有第二个只读 SQLite `Connection`（`OpenFlags::SQLITE_OPEN_READ_ONLY`）指向用户在设置页选择的 `ecdict.sqlite`，查询先命中内置 `lexicon_entries`（含词形还原），未命中则回退查询外部 `stardict` 表（`word, phonetic, definition, translation, pos, collins, oxford, frq, bnc`）。
- **备选方案与取舍**：
  - *放弃*直接打包完整 80–200MB `ecdict.sqlite`：仓库与安装包体积爆炸，拖慢编译与分发。
  - *放弃*纯靠 AI 实时查词：无网/无 Key 时阅读器不可用且延迟高。

### D2. SQLite v2 增量迁移（`SCHEMA_VERSION = 2`）
- **版本追踪**：使用 SQLite `PRAGMA user_version` 记录当前版本（无该值且已有 v1 表则视为 v1），迁移脚本全部使用 `CREATE TABLE IF NOT EXISTS` 与幂等检查，事务内执行。
- **保留 v1 全部 7 表**：`materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`。
- **新增 9 张 v2 表**：
  ```sql
  CREATE TABLE IF NOT EXISTS learner_profile (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    goals_json TEXT NOT NULL,            -- ["daily","travel","career","exam","immersion"]
    cefr_level TEXT NOT NULL CHECK(cefr_level IN ('A1','A2','B1','B2','C1')),
    daily_minutes INTEGER NOT NULL DEFAULT 20,
    active_wordbook_id TEXT,
    daily_new_words INTEGER NOT NULL DEFAULT 15,
    placement_vocab_est INTEGER,
    onboarding_completed INTEGER NOT NULL DEFAULT 0,
    tts_mode TEXT NOT NULL DEFAULT 'local' CHECK(tts_mode IN ('local','openai','edge')),
    tts_voice TEXT,
    tts_rate REAL NOT NULL DEFAULT 1.0,
    external_ecdict_path TEXT,
    updated_at INTEGER NOT NULL
  );

  CREATE TABLE IF NOT EXISTS lexicon_entries (
    lemma TEXT PRIMARY KEY,
    phonetic TEXT,
    pos TEXT,
    zh_meaning TEXT NOT NULL,
    en_brief TEXT,
    cefr TEXT CHECK(cefr IN ('A1','A2','B1','B2','C1')),
    freq_rank INTEGER,
    example_en TEXT,
    example_zh TEXT
  );
  CREATE INDEX IF NOT EXISTS idx_lexicon_cefr ON lexicon_entries(cefr, freq_rank);

  CREATE TABLE IF NOT EXISTS user_word_states (
    lemma TEXT PRIMARY KEY,
    surface_sample TEXT,
    state TEXT NOT NULL CHECK(state IN ('new','learning','known','ignored')),
    seen_count INTEGER NOT NULL DEFAULT 0,
    lookup_count INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_word_states_state ON user_word_states(state);

  CREATE TABLE IF NOT EXISTS wordbooks (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    cefr_range TEXT NOT NULL,
    goal_tag TEXT NOT NULL,
    word_count INTEGER NOT NULL
  );

  CREATE TABLE IF NOT EXISTS wordbook_words (
    wordbook_id TEXT NOT NULL REFERENCES wordbooks(id) ON DELETE CASCADE,
    lemma TEXT NOT NULL,
    ord INTEGER NOT NULL,
    PRIMARY KEY (wordbook_id, lemma)
  );

  CREATE TABLE IF NOT EXISTS curriculum_units (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    cefr TEXT NOT NULL CHECK(cefr IN ('A1','A2','B1','B2','C1')),
    goal_tag TEXT NOT NULL,
    ord INTEGER NOT NULL,
    est_minutes INTEGER NOT NULL DEFAULT 12,
    origin TEXT NOT NULL CHECK(origin IN ('builtin','ai_generated')),
    summary TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_units_cefr ON curriculum_units(cefr, ord);

  CREATE TABLE IF NOT EXISTS unit_progress (
    unit_id TEXT PRIMARY KEY REFERENCES curriculum_units(id) ON DELETE CASCADE,
    stage TEXT NOT NULL CHECK(stage IN ('not_started','in_progress','completed')),
    best_score INTEGER,
    last_step_idx INTEGER NOT NULL DEFAULT 0,
    completed_at INTEGER,
    updated_at INTEGER NOT NULL
  );

  CREATE TABLE IF NOT EXISTS dialogue_sessions (
    id TEXT PRIMARY KEY,
    scenario_id TEXT NOT NULL,
    scenario_title TEXT NOT NULL,
    cefr TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('ai_roleplay','offline_shadow')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
  );

  CREATE TABLE IF NOT EXISTS dialogue_turns (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES dialogue_sessions(id) ON DELETE CASCADE,
    turn_idx INTEGER NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('user','assistant')),
    text TEXT NOT NULL,
    translation TEXT,
    natural_rewrite TEXT,
    issues_json TEXT,
    hints_json TEXT,
    audio_path TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, turn_idx)
  );
  ```
- **安全边界**：`external_ecdict_path` 与 `tts_mode` 等非敏感偏好入库；`api_key`、`base_url`、`model`、`whisper_*` 仍只存 `<data_dir>/config.toml`，绝不出现在 SQLite 或 `DatabaseExport` JSON 中。
- **幂等种子**：内置资产通过 `slug` / `lemma` `INSERT OR IGNORE` 写入（不覆盖用户进度），升级已有 v1 库后仅新增空表与种子，所有 v1 `materials`/`cards`/`reviews`/`mistakes` 完整保留。

### D3. `english-core` 新增领域模块（保持零 UI 依赖）
- `profile.rs`：
  - `LearnerGoal`、`CefrLevel`（`A1..=C1` 有序枚举）、`TtsMode`（`Local`/`OpenAi`/`Edge`）、`LearnerProfile`。
  - `StageProfile::for_level(cefr: CefrLevel)` 返回确定性自适应矩阵（默认语速：`A1=0.75, A2=0.85, B1=1.0, B2=1.05, C1=1.15`；默认听力题型：`Choice`/`Cloze`/`Dictation`；阅读是否默认展示中文翻译与高亮级别；口语提示等级：`Template`/`Keywords`/`Open`）。
  - `PlacementEngine`：维护 10 题自适应状态机（初始 `A2/B1` 边界，连续答对升档、答错降档，按加权得分输出 `CefrLevel` 与估算词汇量）。
- `lexicon.rs`：
  - `WordFamiliarity`（`New`/`Learning`/`Known`/`Ignored`）。
  - 英文分词器 `tokenize_for_reading(&str) -> Vec<TextToken>`（保留原始标点、空白与单词切片，确保阅读排版不丢字符）。
  - 规则词形还原 `lemmatize_candidates(&str) -> Vec<String>`（小写、去首尾标点、`ies->y`、`es/s`、`ed`、`ing` 双写还原、内置高频不规则动词/名词表），依次查内置词典和外接 ECDICT。
  - `estimate_vocab_size(states, lexicon_stats, placement_est)` 计算当前估算词汇量。
- `curriculum.rs`：
  - `Wordbook`、`CurriculumUnit`、`UnitPayload`（`lines`、`key_vocab`、`exercises`、`speaking_prompts`）、`Exercise`（`MultipleChoice` / `Cloze` / `WordOrder` / `Dictation`）、`RoleplayScenario`。
- `session.rs`：
  - `GuidedSession`：给定 `DailyPlan`、当前未完成单元与 `StageProfile`，构建有序步骤序列（`WarmupReview`（若到期/新卡>0）→ `UnitListenRead` → `UnitVocab` → `UnitDrill` → `UnitSpeaking` → `Summary`），推进完成状态并计算下一推荐单元。

### D4. 混合有声引擎（`english-audio` + `english-ai`）
- **`english-audio` `TtsEngine`**：
  - 封装既有 `rune::Speech`（Windows SAPI 5 / OneCore），支持：`list_english_voices()`（按语言前缀 `en-` 筛选，兼容无英文音色提示）、`set_voice(id)`、`set_rate(f64)`（映射 `0.5×–1.5×` 至 `SpeechOptions::rate`）、`speak_text(text)`、`speak_queue(lines)`、`stop()`、以及轮询 `SpeechEvent`（输出当前朗读句子索引与 UTF-8 字节范围，驱动 UI 逐词/逐句高亮）。
  - 抽象 `HybridAudioPlayer` 协调器：若传入已缓存神经语音文件路径且文件存在 → 交给既有 `AudioController`（`rune::Player`）播放；否则交给 `TtsEngine` 本地朗读。所有播放仅由用户点击触发。
- **`english-ai` TTS 扩展**：
  - 新增 `synthesize_speech_openai(text, voice, speed)`（调用 `{base_url}/audio/speech`，返回 MP3 字节）。
  - 可选 `edge-tts` 支持放在独立模块与 Cargo feature（默认关闭或轻量可选，避免脆弱的第三方非官方协议拖垮主干）；具体通过 WebSocket 协议请求，若未启用或失败则直接返回结构化错误，由 `app` 层回退 `TtsEngine` 本地朗读。
  - **缓存键**：使用 `(provider, voice, normalized_text, quantized_rate)` 的确定性 SHA-256 哈希（轻量 `sha2` crate，纯 Rust 无 C 依赖），落盘 `<data_dir>/audio/tts_cache/<hash>.mp3`。
- **备选方案与取舍**：
  - *放弃*强制依赖 Edge-TTS 作为唯一语音源：非官方端点可能波动或断网失效；以 `rune::Speech` 本地兜底能保证 100% 离线可用。

### D5. `english-ai` 扩展与 `config.toml` 持久化
- `AiClient::generate_custom_unit(&self, req: &CustomUnitRequest) -> Result<GeneratedUnitPayload>`：严格 JSON Schema 校验后转为 `CurriculumUnit`（`origin = 'ai_generated'`），提示词注入 CEFR、目标、已知词样本与未解决错误样本。
- `AiClient::reply_roleplay(&self, req: &RoleplayTurnRequest) -> Result<RoleplayTurnResponse>`：返回 `{ assistant_reply, assistant_translation, natural_rewrite, issues: Vec<SpeakingIssue>, suggested_next_hints: Vec<String> }`（明确约束不做音素评分）。
- `AiClient::test_connection(&self) -> Result<ConnectionTestResult>`：发送极简 chat ping 或 `/models` 探活，返回耗时 `latency_ms` 与状态。
- `AiConfig::save_to_file(&self, path: &Path) -> Result<()>`：读写 `[ai]`、`[tts]`、`[paths]` 段（不覆盖无关字段）；`AiConfig::load_with_sources` 返回各字段来源（`Env` / `File` / `Default`），以便设置页准确提示“当前由环境变量覆盖”。

### D6. `english-app` 信息架构与 UI 实施要点
- **导航重塑**：
  - `NavRoute` 演进为：
    - `Onboarding`（无侧栏，60s 向导 + 10 题自适应测验）
    - `Learn`（主线首页：等级/词汇量/进度/连胜 + 单主按钮「继续今日学习」+ 课程路线图 + AI 一句话定制课）
    - `GuidedSession`（无侧栏沉浸式 15 分钟流程，底部显式退出按钮）
    - `Practice(PracticeTab)`：`Wordbook` / `GradedReader` / `Listening` / `Speaking` / `MyMaterials`（保留 v1 自导文章与 MP3+SRT，作为选配次级入口）
    - `Library`（统一管理词态筛选、收藏词句、错题本与「消灭错题」）
    - `GrowthSettings`（成长统计看板 + 水平重测/切级/词书/ECDICT/AI 凭据与测试/TTS 音色试听/JSON 导出）
- **LingQ 式可点击染色分词阅读器**：
  - 将段落拆为 `TextToken`，按换行折排（避免单行过长溢出），每个英文单词为可点击轻量元素：
    - `New` → 淡蓝底高亮
    - `Learning` → 淡琥珀底高亮
    - `Known` / `Ignored` → 普通正文无底色
  - 点击单词打开 `Popover` / 侧栏详情：展示音标、词性、释义、CEFR、朗读、`认识 / 学习中 / 忽略`、`加入复习`（自动创建/复用 FSRS `word` 卡）、`AI 语境深解`（可选）。
- **外壳与滚动条规范**：
  - 沿用 `DensityProfile::Standard`、`TitleBar`（`CaptionStyle::None` + Windows 11 原生按钮）、`Menu::bordered(false)`、24 栏齐边 `Row`/`Col` 及 `ScrollArea`。
  - 严格保持 `tokio` + `spawn_blocking` + `mpsc` + `AppSpec::poll` 非阻塞架构。

## Risks / Trade-offs

- **[Windows 系统缺少英文 OneCore/SAPI 语音包]** → `TtsEngine::list_english_voices()` 主动检测，空列表时在界面给出安装 Windows 英文语音包指引及切换在线 TTS 按钮，不 panic 不静默失败。
- **[Edge-TTS 非官方协议变动或限流]** → 设为可选 feature（默认优先稳定本地 `rune::Speech` 与官方兼容 OpenAI TTS），任意失败均自动无感回退本地 `rune::Speech` 并提示原因。
- **[内置精简词典难以覆盖 C1 生僻词]** → 支持在设置页一键挂载本地 `ecdict.sqlite`（只读、零拷贝），并保留可选 `AI 语境深解`。
- **[`antd-rune` 折行流式可点击单词性能]** → 对长文章按段落渲染，每个单词仅绑定轻量点击回调，并避免每帧重建词典查询（按段落缓存 `lemma -> state` 映射）。
- **[v1 → v2 迁移或导航重构破坏既有端到端测试]** → 保留 v1 全部 `Storage` 公共方法与 7 张表结构，迁移采用 `PRAGMA user_version` + `IF NOT EXISTS`；分阶段更新 `shell_smoke` 与集成测试，逐阶段保证 `cargo test --workspace` 全绿。
- **[上游 `rune` 原生三按钮最大化动画抖动]** → 属于上游 `anomalyco/rune` 缺陷（不在本变更修改范围内），后续随上游版本升级消解。

## Migration Plan

1. 首次启动检测到 `PRAGMA user_version < 2` 时，先在事务内执行 v2 增量建表并将 `user_version` 设为 `2`（建议启动升级前自动备份 `english-studio.db.v1.bak` 一次，防止异常丢失）。
2. 幂等导入 `core_lexicon.json`、`wordbooks.json`、`units.json`、`roleplay_scenarios.json`。
3. 对老 v1 数据库（已有历史学习记录但无 `learner_profile`）：展示轻量级 Onboarding，提示“保留全部历史卡片与记录，选择等级即可开启 v2 学习路线”。
4. 若需回滚：还原 `english-studio.db.v1.bak` 即可切回 v1 二进制（v2 增量表不破坏 v1 原始 7 表数据）。
