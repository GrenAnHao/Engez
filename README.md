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
  <img src="https://img.shields.io/badge/Storage-SQLite_v4-003B57?style=flat-square&logo=sqlite" alt="SQLite v4" />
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
  - 内置 **`29,106` 词** 高频与考试离线英汉词典（由 [skywind3000/ECDICT](https://github.com/skywind3000/ECDICT) 精简压缩为 `1.59 MiB` 的 `ecdict_core.tsv.gz`，涵盖牛津 3000、柯林斯 1–5 星、中高考、四六级、考研、雅思、托福、GRE 与 BNC/COCA 高频词），叠加 **`510` 词** 带双语例句的课程精选词条，支持英文词形还原匹配。
  - 内置 **`6` 本** 基于 ECDICT 扩充的分级词书（每本 **1,000–2,500 词**）、**`15` 个** A1–C1 主题微课单元（每单元 **7 句** 对话/短文、**6 个** 重点词组、**4 道** 练习与 **2 个** 递进开口任务，支持老库无损原地升级）、**`30` 个** 真实情景口语剧本。
  - 支持在「成长与设置」中**一键下载、解压、校验并自动挂载**官方完整版 `ecdict.sqlite`（约 `340` 万词条，下载包约 `207 MB`，建议预留约 `900 MB` 临时磁盘空间），支持**取消下载、国内加速镜像一键切换**与自定义镜像源，也可手动选择本地文件挂载；并支持直接调整每日学习时长与每日新词目标。
- **15 分钟沉浸式引导课（Guided Session）**：无侧栏专注流程，单主线串联「**热身复习 → 听读输入 → 核心词组 → 阶梯练习 → 开口表达 → 本课结算**」；阶梯练习按 CEFR 阶段自动过滤适配，开口表达支持离线关键词覆盖度检查与可选 AI 表达点评（含一键存入错题本），结算练习得分 `< 60%` 时会提示返回巩固而非直接标满通关。
- **统一主动回忆复习引擎（热身复习 + 独立复习队列共用）**：告别只能点「显示答案」的木讷闪卡，支持四种交互模式、`Again` 自动回炉队尾、听力卡无本地音频自动回退 TTS，以及跨队列异步竞态隔离：
  - **智能混合**：根据卡片类型（单词/句子/听力/口语）自动轮换与特化题型。
  - **选义/选词**：确定性去重生成的 4 选 1 选项（单词优先同 CEFR/词性干扰项，并自动从 29k 词库补齐音标与词性）。
  - **拼写输入**：2 级渐进式字母提示，输入核对支持忽略大小写与标点差异。
  - **语音朗读**：配备**实时麦克风电平条**与本地录音回放对比示范自评；配置支持 Whisper 的接口或本地 `whisper.cpp`（自动识别并提示 DeepSeek / OpenRouter / Ollama 等纯对话接口不支持远端 Whisper）后可自动转写校验，并记录真实耗时回写 FSRS v6。
- **先测后学分级背词书与阶梯精听**：
  - 背词书默认采用「先测选义 / 拼写自测 / 速览模式」交互，测对推荐标记「认识」，测错推荐一键加入 FSRS 复习队列；词态追踪支持分页加载并内联显示词典释义，加入复习自动回填真实释义。
  - 阶梯精听选择题 4 项随机洗牌、盲听模式严防当前句泄露、挖空题同时兼容只填缺失词或写整句，并接入红色波浪线纠错面板。
- **全局离线快速查词（`Ctrl+K` / 侧边栏入口）**：随时呼出右侧查词抽屉（`Ctrl+K` 打开、`Esc` 关闭，自动避让输入框冲突），防抖或回车非阻塞检索本地 `29k` 词典、已挂载 ECDICT、CMUdict 音标/重音、词形还原与固定搭配；支持朗读发音、LingQ 四态切换、一键加入 FSRS 复习队列与一键「送去跟读对比」。
- **离线 48 音标工作台与最小对立对辨音**：采用美式 GA 主标并附英式 RP 对照，内置 `48` 个 CC/Public Domain 真人孤立音素录音（`phoneme_audio.zip`，惰性幂等解压）、GPU 原生矢量口腔舌位/唇形/声带图与元音舌位图、**`8` 组中国学习者高频难点对比包** + 基于精简 **CMUdict（`25,244` 词条）** 的任意双音素最小对立对生成与 `5/8` 题发音难点快速诊断；支持高亮中国学习者高频难点开关与一键例词发声。
- **多源错题自动归因与跨 3 天换题型回炉**：覆盖 `7` 类错题来源（口语、写作、听力、词汇、拼写、发音、语法）、`13` 个结构化错因标签与近 7 天 Top 5 洞察；自动捕获 FSRS `Again`、背词书选错/拼错、最小对立对答错（关联音素对键）、精听错因标签与跟读漏读词；离线回炉引擎主动轮换题型，按不同 UTC 日期累计答对 `3` 次自动结案。
- **离线双轨波形、YIN 音高跟读对比与集中麦克风设置**：`english-audio` 保持 `#![forbid(unsafe_code)]` 与零 C 依赖，内置纯 Rust WAV + 最小 `symphonia` 解码、96 桶双轨波形包络、降采样半音归一化 YIN 音高曲线（消除男女声音域差异）与定时影子跟读（`播完 0.5s` / `起播 0.5s`）；纯本地 TTS 模式复用 CMUdict 重音标记与标点规则生成语调引导带，配置 Whisper / `whisper.cpp` 后可进一步标出漏读词与关联难点音素。跟读台与「成长与设置 → 有声与 TTS 语音引擎」共用非阻塞麦克风设备选择、刷新及虚拟麦克风一键切换（仅落本机 `config.toml`，严禁入库或入备份）。
- **学习成长近 12 周活跃热力图与首页每日目标闭环**：不新增数据库表、不升 schema，原生矢量绘制（`rune::canvas_with`）近 12 周活跃热力图（自适应深浅色主题，聚合复习、口语、跟读与单元进度），精简整合单一成长总览 KPI、48 音标掌握度与跟读统计；「学习」首页提供今日时长/词态目标完成进度条、未解决错题快捷回炉直达与轻量的音标/跟读进度入口。
- **全局学习快捷键**：复习队列、引导课热身、背词书、阶梯精听、音标辨音/跟读与错题回炉支持 `Space` 播音、`1-4` 选择/评分、`Enter` 确认或采纳推荐、`H` 拼写提示、`R` 错题重练/跟读录音、`B` A/B 对比播放，以及全局 `Ctrl+K` 快速查词（自动避让输入框与组合键）。
- **红色波浪线实时纠错与词块组句**：
  - 阶梯练习与热身拼写均支持**输入框内 + 对照面板原生红色波浪线**精准标注错误/多余单词，改对后波浪线即时消失，同时以绿色加粗下划线标出缺失参考词。
  - 支持常见英文缩写对称等价（如 `I'd` ↔ `I would`、`don't` ↔ `do not`、`she's` ↔ `she is / has`）。
  - 组句题提供打乱的可点击词块（支持撤销/清空）；填空题提供候选词卡并同时兼容填写单词或整句；差异面板支持手动点击「忽略小错，标为通过」。
- **LingQ 式四态词汇追踪与语境固定搭配识别**：分级阅读与引导课文本按 `陌生 / 学习中 / 已掌握 / 已忽略` 自动着色，点击任意单词即可离线查词、发音并一键加入 FSRS 复习队列；引导课 Step 3 与分级精读均支持**一键将本课核心词组全部加入复习**（自动去重并汇总新增/已有数量）。同时自动识别句子中的本课词组与 100+ 高频动词短语/固定搭配（如 `pay by card`、`turn left`、`in terms of`），支持短语整组朗读与入库复习，实时估算词汇量。
- **混合有声引擎（离线优先 + 可选缓存）**：基于 `rune::Speech` 封装本地英语 TTS（支持 `0.5×–1.5×` 调速、音色选择与整段朗读队列）；可选 OpenAI 兼容 `/v1/audio/speech` 在线神经语音并本地缓存，断网或未配置时自动无感回退本地语音。
- **可选 AI 教练（BYOK，凭据不入库）**：内置 DeepSeek（默认）、DeepSeek R1、OpenAI、硅基流动、OpenRouter、Ollama 本地等预设，支持按已知词与错题生成 `i+1` 定制微课、多轮情景角色扮演（表达与语法改写，不做音素级发音评分）、AI 语境查词与长难句拆解；「专项练 → 我的素材」同样支持个人文章**无 AI 离线划词查词与搭配识别**，以及 MP3/WAV + SRT/VTT 听力材料的**红色波浪线听写标错与手动标为通过**。

## 项目结构

```text
Engez/
├── assets/
│   ├── branding/          # 应用图标 (icon.png / icon.ico) 与宣传海报 (poster.png)
│   ├── curriculum/        # 分级词书、主题微课、情景剧本、定级测验题库种子
│   ├── lexicon/           # 课程精选核心词典（510 词）+ ECDICT 精简扩展词库（29,106 词）及 NOTICE.md
│   ├── phonetics/         # 48 音标定义、8 组难点包、精简 CMUdict（25,244 词）与真人音素包 phoneme_audio.zip
│   └── seed/              # 示例阅读、字幕与口语话题素材
├── crates/
│   ├── core/              # english-core：FSRS v6 调度、CEFR 画像、分词还原、热身题型、音标/错因/热力图纯逻辑
│   ├── storage/           # english-storage：SQLite v4 20 表持久化、v1–v3 无损迁移、种子幂等导入、ECDICT 挂载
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
│   └── phonetics/
│       └── audio/                # 首次进入音标页惰性解压的 48 真人音素 MP3（可重建）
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
# 可选：启用本地 whisper.cpp 离线转写
# whisper_cpp_bin = "C:/path/to/whisper-cli.exe"
# whisper_cpp_model = "C:/path/to/ggml-base.en.bin"
timeout_secs = 30
```

支持的环境变量优先级覆盖：`ENGLISH_STUDIO_AI_API_KEY`、`DEEPSEEK_API_KEY`、`OPENAI_API_KEY`。

> Windows 本地离线英语语音需在系统「设置 → 时间和语言 → 语音」中安装 English (US) 等英文语音包。

## 数据安全、备份恢复与自动发布

- 全部学习记录、词态、课程进度、错题本、音标/辨音记录、跟读对比记录与对话历史保存在独立的 `user/user-data.db`（SQLite v4，20 张表），并兼容 v1/v2/v3 数据库与旧版目录的增量无损迁移（升级前自动生成 `.v1.bak` / `.v2.bak` / `.v3.bak`）。
- 可在「成长与设置」中一键导出**个人数据备份 JSON**（`BackupScope::UserData`：**自动剥离内置静态词典、内置词书、内置课程、本机外部词典路径及所有 AI API Key**），并支持**从 JSON 备份无损合并恢复**（兼容旧版全表备份，单事务原子写入、保护内置课程与外键子表不被级联清空，且保留目标设备已挂载的本地词典路径）。
- 推送 `v*` 标签或手动触发 [`.github/workflows/release.yml`](.github/workflows/release.yml) 会自动完成测试、Windows Release 构建、ZIP 打包与 `SHA-256` 校验文件发布。
- 所有本地数据库、缓存、`user/`、`dist/`、导出备份文件与 `config.toml` 均已在 `.gitignore` 中排除。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。内置精简扩展词库源自 [skywind3000/ECDICT](https://github.com/skywind3000/ECDICT)（MIT License），详见 [assets/lexicon/NOTICE.md](assets/lexicon/NOTICE.md)。
