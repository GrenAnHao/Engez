<div align="center">

![Engez - English Studio 宣传海报](assets/branding/poster.png)

<br />

<img src="assets/branding/icon.png" width="76" alt="Engez 图标" />

# Engez（English Studio）

**本地优先 · 全阶段英语桌面学习工作室**

基于 Rust + [Rune](https://github.com/anomalyco/rune) + [rune-antd-kit](https://github.com/GrenAnHao/rune-antd-kit) 构建 · 面向 CEFR A1–C1 学习者 · 开箱即用且完全支持离线学习

<p>
  <img src="https://img.shields.io/badge/Rust-2024-DEA584?style=flat-square&logo=rust" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/SRS-FSRS_v6-3B5BDB?style=flat-square" alt="FSRS v6" />
  <img src="https://img.shields.io/badge/CEFR-A1%E2%80%93C1-08979C?style=flat-square" alt="CEFR A1-C1" />
  <img src="https://img.shields.io/badge/Storage-SQLite_v7-003B57?style=flat-square&logo=sqlite" alt="SQLite v7" />
  <img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" />
</p>

</div>

---

## 项目简介

**Engez（English Studio）** 是一款原生桌面英语学习软件，把「自适应定级 → 分级微课 → 间隔重复复习 → 有声精听精读 → 交互纠错 → 情景口语对练」收进同一条学习主线。

无需账号登录、无需先找文章和音频素材，打开即可跟着内置课程与本地语音开始学习；配置兼容 OpenAI 格式的 API Key 后，还能解锁 `i+1` 定制微课、多轮情景角色扮演、在线神经语音缓存与语境深解。

## 核心特性

- **60 秒冷启动与 CEFR 自适应**：首次启动可选择学习目标、每日时长，支持直接自选 `A1–C1` 或通过 `25` 题题库驱动的自适应定级测验定位当前水平。默认语速、听力题型、阅读译文与口语提示均随 CEFR 阶段自动适配。
- **开箱即用的离线内容与词典**：
  - 内置 **`29,146` 词** 高频与考试离线英汉词典（由 [skywind3000/ECDICT](https://github.com/skywind3000/ECDICT) 精简压缩为约 `1.82 MiB` 的 9 列 `ecdict_core.tsv.gz`，涵盖牛津 3000、柯林斯 1–5 星、中高考、四六级、考研、雅思、托福、GRE 与 BNC/COCA 高频词，保留 **`tag` 考试标签** 与 **`exchange` 词形变化串** 并在查词卡片展示 `CET-4`/`考研` 等徽章与常用词形；带英文例句的扩展词条配有经核对课程译文与人工审核静态译文回填的中文翻译（覆盖率 ≥95%，当前资产达 100%），离线查词/背词命中即显示），叠加 **`510` 词** 带人工双语例句的课程精选词条，支持英文词形还原匹配。
  - 内置 **`9` 本** 基于 ECDICT 扩充的词书（6 本分级/主题词书每本 **1,000–2,500 词**；3 本严格按 ECDICT `cet4`/`cet6`/`ky` 考试标签与词频筛选的四级核心 `cet4-core`、六级核心 `cet6-core`、考研核心 `ky-core` 词书支持「核心 2,000（默认）/ 完整考纲（分别 **3,846 / 5,406 / 4,801 词**）」按本独立切换，切换只影响词表关联、绝不重置用户词态与复习进度）、**`26` 个** A1–C1 主题微课单元（**覆盖 5 个级别 × 5 个学习目标的全部 25 种组合**，每单元 **7 句** 对话/短文、**6 个** 重点词组、**4 道** 练习与 **2 个** 递进开口任务，老库升级原地刷新内容并完整保留 `unit_progress` 进度）、**`30` 个** 真实情景口语剧本；微课推荐在相差不超过 1 级的容差带内**优先匹配用户学习目标**（同目标下优先继续进行中课程），不会为凑目标跨跳多级；26 门内置单元全部完成后按避开最近 3 课、未熟练（历史最高分 `< 80` 或无分）优先与最久未学顺序确定性轮换重练课（纯本地计算、不改动已有进度）。
  - 支持在「成长与设置」中**一键下载、解压、校验并自动挂载**官方完整版 `ecdict.sqlite`（实测 `3,402,564` 词条，下载包精确 `216,765,132` 字节 ≈ `206.8 MiB`，解压后约 `851 MB`，替换峰值建议预留约 `2 GB` 可用磁盘空间）。官方地址与默认国内加速镜像均通过钉死的 **SHA-256 与精确字节数双校验**（下载上限 `512 MB`、解压上限 `1.5 GB` 防 ZIP 炸弹）；先流式下载到唯一临时文件并在后台无锁解压校验 `stardict` schema 与词条数，通过后才在极短持锁内做带 `.prev` 备份回滚的原子替换——下载失败、哈希不符或候选无效时**原有词典文件与挂载完整保留**，取消或失败自动清理临时文件。自定义镜像源可不钉官方哈希但同样受大小与结构/词条数校验；也可手动选择本地文件挂载。
- **15 分钟沉浸式引导课（Guided Session）**：无侧栏专注流程，单主线串联「**热身复习 → 听读输入 → 核心词组 → 阶梯练习 → 开口表达 → 本课结算**」；阶梯练习按 CEFR 阶段自动过滤适配，开口表达支持离线关键词覆盖度检查与可选 AI 表达点评（含一键存入错题本），结算练习得分 `< 60%` 时会提示返回巩固而非直接标满通关。
- **统一主动回忆复习引擎（热身复习 + 独立复习队列共用）**：告别只能点「显示答案」的木讷闪卡，支持四种交互模式、`Again` 自动回炉队尾、听力卡无本地音频自动回退 TTS，以及跨队列异步竞态隔离：
  - **智能混合**：根据卡片类型（单词/句子/听力/口语）自动轮换与特化题型。
  - **选义/选词**：确定性去重生成的 4 选 1 选项（单词优先同 CEFR/词性干扰项，并自动从 29k 词库补齐音标与词性）。
  - **拼写输入**：2 级渐进式字母提示，输入核对支持忽略大小写与标点差异。
  - **语音朗读**：配备**实时麦克风电平条**与本地录音回放对比示范自评；配置支持 Whisper 的接口或在设置页**一键下载本地 `whisper.cpp` 离线组件**（也可手动选择本地二进制与模型路径；自动识别并提示 DeepSeek / OpenRouter / Ollama 等纯对话接口不支持远端 Whisper）后可自动转写校验，并记录真实耗时回写 FSRS v6。
- **先测后学分级背词书与阶梯精听**：
  - 背词书默认采用「先测选义 / 拼写自测 / 速览模式」交互，测对推荐标记「认识」，测错推荐一键加入 FSRS 复习队列；词态追踪支持分页加载并内联显示词典释义，加入复习自动回填真实释义。
  - 阶梯精听选择题 4 项随机洗牌、盲听模式严防当前句泄露、挖空题同时兼容只填缺失词或写整句，并接入红色波浪线纠错面板。
- **全局离线快速查词（`Ctrl+K` / 侧边栏入口）**：随时呼出右侧查词抽屉（`Ctrl+K` 打开、`Esc` 关闭，自动避让输入框冲突），防抖或回车非阻塞检索本地 `29k` 词典、已挂载 ECDICT、CMUdict 音标/重音、词形还原与固定搭配；支持朗读发音、LingQ 四态切换、一键加入 FSRS 复习队列与一键「送去跟读对比」。
- **离线 48 音标工作台与最小对立对辨音**：采用美式 GA 主标并附英式 RP 对照，内置 `48` 个 CC/Public Domain 真人孤立音素录音（`phoneme_audio.zip`，惰性幂等解压）、GPU 原生矢量口腔舌位/唇形/声带图与元音舌位图、**`8` 组中国学习者高频难点对比包** + 基于精简 **CMUdict（`25,244` 词条）** 的任意双音素最小对立对生成与 `5/8` 题发音难点快速诊断；支持高亮中国学习者高频难点开关与一键例词发声。
- **多源错题自动归因与跨 3 天换题型回炉**：覆盖 `7` 类错题来源（口语、写作、听力、词汇、拼写、发音、语法）、`13` 个结构化错因标签与近 7 个本地学习日 Top 5 洞察；自动捕获 FSRS `Again`、背词书选错/拼错、最小对立对答错（关联音素对键）、精听错因标签与跟读漏读词；离线回炉引擎主动轮换题型，按不同本地学习日累计答对 `3` 次自动结案。
- **离线双轨波形、YIN 音高跟读对比与集中麦克风设置**：`english-audio` 保持 `#![forbid(unsafe_code)]` 与零 C 依赖，内置纯 Rust WAV + 最小 `symphonia` 解码、96 桶双轨波形包络、降采样半音归一化 YIN 音高曲线（消除男女声音域差异）与定时影子跟读（`播完 0.5s` / `起播 0.5s`）；纯本地 TTS 模式复用 CMUdict 重音标记与标点规则生成语调引导带，配置 Whisper / `whisper.cpp` 后可进一步标出漏读词与关联难点音素。跟读台与「成长与设置 → 有声与 TTS 语音引擎」共用非阻塞麦克风设备选择、刷新及虚拟麦克风一键切换（仅落本机 `config.toml`，严禁入库或入备份）。
- **学习成长近 12 周活跃热力图与首页每日目标闭环**：不新增数据库表、不升 schema，原生矢量绘制（`rune::canvas_with`）近 12 周活跃热力图（自适应深浅色主题，聚合复习、口语、跟读与单元进度），精简整合单一成长总览 KPI、48 音标掌握度与跟读统计；「学习」首页提供今日时长/词态目标完成进度条、未解决错题快捷回炉直达与轻量的音标/跟读进度入口。
- **全局学习快捷键**：复习队列、引导课热身、背词书、阶梯精听、音标辨音/跟读与错题回炉支持 `Space` 播音、`1-4` 选择/评分、`Enter` 确认或采纳推荐、`H` 拼写提示、`R` 错题重练/跟读录音、`B` A/B 对比播放，以及全局 `Ctrl+K` 快速查词（自动避让输入框与组合键）。
- **红色波浪线实时纠错与词块组句**：
  - 阶梯练习与热身拼写均支持**输入框内 + 对照面板原生红色波浪线**精准标注错误/多余单词，改对后波浪线即时消失，同时以绿色加粗下划线标出缺失参考词。
  - 支持常见英文缩写对称等价（如 `I'd` ↔ `I would`、`don't` ↔ `do not`、`she's` ↔ `she is / has`）。
  - 组句题提供打乱的可点击词块（支持撤销/清空）；填空题提供候选词卡并同时兼容填写单词或整句；差异面板支持手动点击「忽略小错，标为通过」。
- **LingQ 式四态词汇追踪与语境固定搭配识别**：分级阅读与引导课文本按 `陌生 / 学习中 / 已掌握 / 已忽略` 自动着色，点击任意单词即可离线查词、发音并一键加入 FSRS 复习队列；引导课 Step 3 与分级精读均支持**一键将本课核心词组全部加入复习**（自动去重并汇总新增/已有数量）。同时自动识别句子中的本课词组与 100+ 高频动词短语/固定搭配（如 `pay by card`、`turn left`、`in terms of`），支持短语整组朗读与入库复习，实时估算词汇量。
- **混合有声引擎（离线优先 + 可选缓存）**：基于 `rune::Speech` 封装本地英语 TTS（支持 `0.5×–1.5×` 调速、音色选择与整段朗读队列）；可选 OpenAI 兼容 `/v1/audio/speech` 在线神经语音（独立选择在线音色与模型，支持 `tts-1` / `tts-1-hd` / `gpt-4o-mini-tts` 等）。在线合成固定以 `1.0×` 生成单份缓存、播放时由本地播放器应用一次目标语速（改语速无需重复请求合成），本地系统音色与在线音色独立保存互不串扰；TTS 语速（`tts_rate`）与听力材料语速（`listening_material_rate`）独立设置、各自持久化互不干扰；断网或未配置时自动无感回退本地语音。TTS 缓存清理由后台任务执行，不阻塞界面。
- **本地学习日与个性化复习参数**：默认按**本地时区凌晨 `04:00` 切日**（熬夜到凌晨 4 点前的学习计入前一天），可在设置改为 `00:00`（午夜）至 `23:00` 任意整点切日；12 周热力图、连续学习天数、今日/本周复习与口语统计、每日目标进度、错题近 7 日洞察与错题 3 天跨日连对全部统一使用本地学习日。FSRS **期望记忆保持率 `desired_retention`** 可在 `75%–95%`（默认 `90%`）间调节并真实作用于每次复习评分。
- **一键托管离线 `whisper.cpp` 语音识别（免 API Key，三档模型可选）**：「成长与设置 → AI 对话与语音接口」支持按需选择 `tiny.en`（约 74.1 MiB / `77,704,715` 字节，最快）、`base.en`（约 141.1 MiB / `147,964,211` 字节，默认均衡）、`small.en`（约 465.0 MiB / `487,614,201` 字节，更高精度）三档钉死于 HuggingFace 不可变提交的官方 `ggml` 模型，并搭配官方正式版 `ggml-org/whisper.cpp` `v1.9.2` 预编译包（Windows x64 `whisper-bin-x64.zip` 约 8.2 MB / Linux x64 `whisper-bin-ubuntu-x64.tar.gz` 约 9.5 MB；macOS 提供「自动检测 Homebrew `whisper-cli`」入口按序探测 `/opt/homebrew/bin/whisper-cli` 与 `/usr/local/bin/whisper-cli`，并支持仅模型下载）。所有程序包与模型均经 **SHA-256、精确字节与 `b"lmgg"` 魔数** 三重校验后原子替换到 `<data_dir>/assets/asr/`（不同档位模型互不删除）；下拉切档不覆盖自定义模型路径，仅显式点击「下载并应用」成功后才经加锁原子写更新 `config.toml`（路径绝不入库或入备份）；选择 `small.en` 时不静默改写本地转写超时，仅在默认超时 `< 300s` 时提供显式确认应用建议按钮。提供进度条、阶段提示与中途取消，Unix 子进程自动加载同级 `.so` 共享库。
- **可选 AI 教练（BYOK，凭据不入库）**：内置 DeepSeek（默认）、DeepSeek R1、OpenAI、硅基流动、OpenRouter、Ollama 本地等预设，支持按已知词与错题生成 `i+1` 定制微课、多轮情景角色扮演（表达与语法改写，不做音素级发音评分）、AI 语境查词与长难句拆解；「专项练 → 我的素材」同样支持个人文章**无 AI 离线划词查词与搭配识别**，以及 MP3/WAV + SRT/VTT 听力材料的**红色波浪线听写标错与手动标为通过**。阅读/听力材料、词句条目与单张卡片、跟读历史均支持二次确认后的非阻塞删除：仅自动回收应用个人音频目录内无其他引用且以 UUID 命名的文件，绝不删除外部原始音频、共享引用音频或参考音频。

## 项目结构

```text
Engez/
├── assets/
│   ├── branding/          # 应用图标 (icon.png / icon.ico) 与宣传海报 (poster.png)
│   ├── curriculum/        # 分级词书、主题微课、情景剧本、定级测验题库种子
│   ├── lexicon/           # 课程精选核心词典（510 词）+ ECDICT 精简扩展词库（29,146 词）、静态例句译文及 NOTICE.md
│   ├── phonetics/         # 48 音标定义、8 组难点包、精简 CMUdict（25,244 词）与真人音素包 phoneme_audio.zip
│   └── seed/              # 示例阅读、字幕与口语话题素材
├── crates/
│   ├── core/              # english-core：FSRS v6 调度、CEFR 画像、分词还原、热身题型、音标/错因/热力图纯逻辑
│   ├── storage/           # english-storage：SQLite v7 21 表持久化、v1–v6 无损迁移、种子导入、安全备份与 ECDICT 原子挂载
│   ├── audio/             # english-audio：rune::Speech 离线 TTS、真人音素解压、纯 Rust 波形/YIN 分析、录音与麦克风管理
│   ├── ai/                # english-ai：OpenAI 兼容 API、定制微课、角色扮演、TTS 与 Whisper 转写
│   └── app/               # english-app：Rune + antd-rune 桌面壳与全页面交互（二进制：english-studio）
└── openspec/              # 产品规格与架构设计文档
```

## 快速开始

### 环境要求

- **Rust 工具链**（支持 `edition = "2024"`）
- **开箱即编**：`antd-rune` 已通过公开 Git 仓库固定 `rev` 引入，无需手动克隆同级目录；Windows 构建会自动通过 `build.rs` 将 `assets/branding/icon.ico` 嵌入 `english-studio.exe`。

```bash
git clone https://github.com/GrenAnHao/Engez.git
cd Engez
```

### 运行应用

```bash
# 启动桌面端（默认存放在系统 LocalAppData/english-studio）
cargo run -p english-app

# 可选：指定自定义根目录与独立的个人数据目录（彻底分离应用资源与个人学习数据）
cargo run -p english-app -- --data-dir ./my-engez-app --user-dir ./my-engez-user
```

## 本地目录结构与数据分离

应用运行时严格区分「**个人学习数据**」「**可清理缓存**」「**可重下静态资源**」与「**本地凭据配置**」，绝不混入代码仓库：

```text
<LocalAppData>/english-studio/    # 可通过 --data-dir 指定
├── user/                         # 个人学习数据（可通过 --user-dir 或 ENGLISH_STUDIO_USER_DIR 单独迁移/同步）
│   ├── user-data.db              # 个人 SQLite 学习数据库
│   ├── audio/                    # 个人录音与导入音频
│   └── backups/                  # 建议存放个人 JSON 备份
├── cache/
│   └── tts/                      # 在线神经语音缓存（设置页一键清理，不影响个人数据）
├── assets/
│   ├── dict/
│   │   └── ecdict.sqlite         # 可选下载的完整 ECDICT 静态词典（~340 万词）
│   ├── phonetics/
│   │   └── audio/                # 首次进入音标页惰性解压的 48 真人音素 MP3（可重建）
│   └── asr/                      # 一键托管的离线语音转写组件（bin/ 下 whisper-cli 与依赖库 + models/ggml-*.en.bin）
│       ├── bin/                  # whisper-cli(.exe) 与同级 .dll / .so*（Unix 自动加入子进程 LD_LIBRARY_PATH）
│       └── models/               # 校验后的 ggml-{tiny,base,small}.en.bin 语音模型（不入用户数据库或备份）
└── config.toml                   # 本地 AI API Key（[ai]）与麦克风设备绑定（[audio].input_device_id），与个人数据与备份隔离
```

> 老版本若在根目录存在 `english-studio.db`、`audio/tts_cache/` 或 `dict/ecdict.sqlite`，首次启动会自动无损迁移至上述分层目录（保留原 `audio/` 录音文件不动以确保历史绝对路径可播放）。

### 运行测试

```bash
cargo test --workspace
```

## AI 与语音配置

无需配置文件即可使用全部内置课程、词书、词典、本地 TTS、录音回放自评与 FSRS 复习。

如需启用在线 AI 能力，推荐直接在应用内 **「成长与设置」** 页面选择预设并填写保存（写入本地 `config.toml`，绝不写入 SQLite 数据库），也可通过环境变量覆盖：

```toml
# <数据目录>/config.toml（示例，请勿提交到仓库）
[ai]
base_url = "https://api.deepseek.com/v1"
chat_path = "/chat/completions"
api_key = "your-api-key"
model = "deepseek-chat"
whisper_model = "whisper-1"
# 可选：启用本地 whisper.cpp 离线转写（推荐直接在设置页点击「一键下载离线转写组件」自动下载并写入这两行路径）
# whisper_cpp_bin = "C:/path/to/whisper-cli.exe"
# whisper_cpp_model = "C:/path/to/ggml-base.en.bin"
timeout_secs = 30
# 本地 whisper.cpp 转写专用超时秒数（独立于 HTTP timeout_secs，支持超时强杀与取消）
whisper_timeout_secs = 180
```

支持的环境变量优先级覆盖：`ENGLISH_STUDIO_AI_API_KEY`、`DEEPSEEK_API_KEY`、`OPENAI_API_KEY`。

> Windows 本地离线英语语音需在系统「设置 → 时间和语言 → 语音」中安装 English (US) 等英文语音包。

## 数据安全、备份恢复与自动发布

- 全部学习记录、词态、课程进度、错题本、音标/辨音记录、跟读对比记录、前台活跃日时长与对话历史保存在独立的 `user/user-data.db`（SQLite v7，21 张表，`learner_profile` 18 列含 `desired_retention`/`day_rollover_hour`/`listening_material_rate`，并新增独立 `study_active_days` 表记录按本地学习日分桶的真实前台活跃毫秒数），并兼容 v1/v2/v3/v4/v5/v6 数据库与旧版目录的增量无损迁移（升级前按源版本自动生成对应的 `.v1.bak` / `.v2.bak` / `.v3.bak` / `.v4.bak` / `.v5.bak` / `.v6.bak` 备份）。本地 `whisper.cpp` 转写具备独立超时强杀与用户取消能力；跟读转写超时或取消会平静回落到离线波形自评。
- **可移植路径存储**：`<user_dir>/audio/` 内的个人音频文件路径在 SQLite 各音频列与听力卡 `front` JSON 中一律以相对路径 `"audio/<文件名>"` 存储，读取时解析回当前机器 `user_dir` 下的绝对路径（旧库迁移自动原地规范化，把 `user/` 目录整体迁移或放同步盘到其他机器也能正确定位音频）。
- **双模式备份导出**：在「成长与设置」可导出**个人数据备份 JSON**（不含音频二进制文件，轻量文本）或**完整 ZIP 备份（含 `user/audio/` 下全部个人音频文件）**（默认布局为 `backup.json` + 扁平 `audio/<文件名>`，与旧版完全双向兼容）。两者均为 `BackupScope::UserData`：**自动剥离内置静态词典/词书/课程、本机外部词典路径、外部原文件绝对路径、`source_uri` 本机文件路径、TTS 缓存路径及所有 AI API Key**，用户音频引用只保留 `"audio/..."` 相对路径。备份卡片另提供**会话内开关「包含引用的外部音频副本」**（默认关闭、每次启动重置为关闭，不写入配置或数据库）：开启后会以只读方式将引用的外部普通音频复制进 `external_audio/<序号-安全名>`（不移动/修改原文件，超预算或不可读自动跳过并在结果报告跳过数，清单同样零绝对路径泄漏）；恢复时落盘为 `<user_dir>/audio/<内容哈希UUID>.<扩展名>` 受管文件并在单事务内映射引用（含外部副本的 ZIP 仅新版可完整恢复，旧版会因非预期条目在快照与写库前拒绝导入）。
- **安全合并恢复**：统一的恢复选择器同时接受 `.json` 与 `.zip` 并按扩展名自动分流（兼容旧版 v1–v6 备份 JSON）。每次恢复在写库前先用 `VACUUM INTO` 自动生成独立的 **`<db>.pre-import.bak` 导入前快照**（快照失败则中止导入不动数据，可随时用该文件回滚最近一次导入）。恢复在单事务内合并：按最后复习/更新时间戳裁决冲突（**旧备份绝不回滚本机较新的复习进度、词态熟悉度状态、单元进度、错题与画像**，词态出现/查询计数与每日活跃时长均取最大值合并）；本机已挂载的外部词典路径保留；本机现存有效的音频文件不会被备份里的失效路径覆盖；ZIP 中的同名本地音频文件跳过不覆盖，并严格拒绝 zip-slip、符号链接与超大小预算的条目。
- **本地诊断与崩溃日志**：在 `<data_dir>/logs/` 下自动写入 UTF-8 滚动日志 `english-studio.log`（单文件默认 5 MiB、最多保留 3 个滚动备份即 `english-studio.log.1`–`.3`、总文件数不超过 4 个，相同消息 2 秒内去重，写入前自动脱敏 `sk-...` API Key 与 `Bearer` 令牌；目录不可写时静默降级绝不影响应用）。二进制启动时安装 panic hook，崩溃时另写独立的 `logs/panic-<时间戳>.log` 并保留默认 panic 输出；设置页路径卡片可直接查看日志目录。
- **CI 质量与边界门禁**：[`.github/workflows/ci.yml`](.github/workflows/ci.yml) 包含 `fmt`（`cargo fmt --all -- --check`）、`clippy`（Windows 全目标 `cargo clippy --workspace --all-targets --locked -- -D warnings`）、`boundaries`（先跑 [`scripts/verify-workspace-boundaries.py`](scripts/verify-workspace-boundaries.py) 的自测 fixture，再按依赖种类与 `cargo tree --target all` 断言 `core`/`storage` 不依赖 `rune`/`antd-rune`、`app` 普通/build 依赖不含 `rusqlite`/`reqwest`/`zip` 且 dev 依赖不含 `reqwest`、`app` 的 `src` 与 `build.rs` 无相关调用（含 `use zip as` 别名/空白路径，剥注释与字符串后再扫描）、`english-audio` 无 C 绑定依赖、五个工作区 crate 均带真实 `#![forbid(unsafe_code)]` 属性）、`test-cross`（Ubuntu + macOS 矩阵测试 `core`/`storage`/`ai` 三个纯 crate）、`audit`（RustSec `cargo audit` 阻断漏洞），以及通过前置门禁后在 `windows-latest` 执行的 `cargo test --workspace --locked`。另有 `verify-notes.yml` 自动执行 Agent Notes 三线门禁；[`.github/workflows/audit-scheduled.yml`](.github/workflows/audit-scheduled.yml) 每日 UTC 02:17 定时跑 `cargo audit`，失败自动建/更新带 `security-audit` 标签的 Issue，恢复通过后自动关闭。本地可运行同一套检查（含 `python3 scripts/verify-workspace-boundaries.py --self-test`）。
- **需要仓库所有者手动完成的分支保护**：GitHub 仓库设置（Settings → Branches → `main`）需由仓库所有者手动开启保护，并把 `fmt`、`verify`、`clippy`、`boundaries`、`audit`、`test-cross`、`test` 设为必需检查（若希望保留直推习惯，至少将 `test` 与 `audit` 设为 required checks）；CI 与定时审计工作流不会通过 API 自动修改仓库治理设置。
- **Release 版本与签名式打包校验**：[`.github/workflows/release.yml`](.github/workflows/release.yml) 在推送符合 `^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$` 的 `v*` 标签（或手动触发）时执行。发版前需在 `main` 上用普通提交把 `Cargo.toml`（`[workspace.package] version`）与 `Cargo.lock` 同步到目标版本再打 tag，CI 不再于构建时改写 `Cargo.toml`：[`scripts/check-release-version.py`](scripts/check-release-version.py) 校验 tag 与 `Cargo.toml`/`Cargo.lock` 五个工作区 crate 版本完全一致、tag 提交已包含在 `main` 中；随后 `quality`（fmt、边界脚本自测+校验、Agent Notes 三线门禁、`cargo audit`）、`test`（Windows `clippy --locked` + `cargo test --workspace --locked --no-fail-fast`）与 `build-windows`（`cargo build --release --locked`，`build.rs` 通过 `winresource` 嵌入 `FileVersion`（`X.Y.Z.0`）和 `ProductVersion`（`X.Y.Z`），PowerShell 读取 exe `VersionInfo` 自检一致后打包并生成 `SHA-256`）三个 job 并行；tag 推送在全部通过后由 `publish-release` 校验 `SHA-256` 创建 GitHub Release（手动触发只做校验与打包、不发 Release）。
- 所有本地数据库、缓存、`user/`、`dist/`、导出备份文件与 `config.toml` 均已在 `.gitignore` 中排除。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。内置精简扩展词库源自 [skywind3000/ECDICT](https://github.com/skywind3000/ECDICT)（MIT License），详见 [assets/lexicon/NOTICE.md](assets/lexicon/NOTICE.md)。
