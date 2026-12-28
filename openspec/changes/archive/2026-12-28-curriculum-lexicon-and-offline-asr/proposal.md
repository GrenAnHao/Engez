## Why

内容覆盖与离线语音输入分发还有四处长期缺口：
1. `select_next_recommended_unit` 的排序元组为 `(level_dist, in_progress_rank, goal_rank, ord)`，`level_dist` 排在最前导致相差 1 级的强目标匹配单元输给同级非目标单元，学习者选了 Career/Exam 目标却被不断推去非目标课。
2. 内置 `units.json` 只有 15 个单元：A1 缺 career/exam/immersion、A2 缺 exam/immersion、B1–C1 各缺 daily/travel，导致 5×5 的 25 个 `CEFR×目标` 组合中有 11 个组合完全无内置课。
3. 精简离线扩展词典 `ecdict_core.tsv.gz` 只保留 7 列（丢掉了 ECDICT 的 `tag` 考试标签与 `exchange` 词形变化串），且 29,106 个扩展词条中除 510 个精选核心词外 `example_en`/`example_zh` 几乎全空；6 本词书全部按 CEFR/关键词归类，没有真正基于 ECDICT 考试标签的四级/六级/考研词书。
4. 本地离线 `whisper.cpp` 转写目前只能在设置里手动填二进制和模型路径，普通用户不会自己编译/下载 whisper.cpp 与 ggml 模型；一键下载托管缺少经过真实下载验证的固定版本、SHA-256 校验、进度/取消、原子安装回滚与路径隔离（路径只能写 `config.toml`，绝不能进数据库或备份）。

## What Changes

1. **推荐优先级修复**：在 1 个 CEFR 级别容差带内，把 `goal_rank`（目标是否匹配）排在 `level_dist` 前面；超过 1 级容差的单元归入外层 `far_band` 排在所有容差内候选之后，容差内顺序为「目标匹配 → 进行中优先 → 级别更接近 → `ord`」。
2. **内置课程补齐 25 组合**：新增 11 个完整人工撰写单元（每个 7 句双语行、6 个重点词组、4 道练习、2 个递进开口任务），补齐 A1 career/exam/immersion、A2 exam/immersion、B1–C1 daily/travel，使内置课程达 26 个且 5×5 全部 25 种组合全覆盖。新单元 `ord` 排在各级已有 `ord=1..3` 之后（`4` 起）；沿用 `id = slug` 的 `INSERT OR IGNORE` + 原地 `UPDATE payload`（不用 `REPLACE`），老库已学习的 `unit_progress` 完整保留，新增单元自动插入。
3. **离线词典 `tag`/`exchange` 与例句增强（不改 SQLite 表结构）**：`LexiconEntry` 增加 `tag: Option<String>` 与 `exchange: Option<String>`（`#[serde(default)]`）；`ecdict_core.tsv.gz` 扩为 **9 列**（前 7 列顺序不变，第 8 列 `tag`、第 9 列 `exchange`，从官方 ECDICT `stardict.db` 同源重新生成并实测字节预算）。为扩展词条构建基于内置课程双语句与剧本句的例句索引补充 `example_en`/`example_zh`；DB 510 核心词条在读取时也从内存扩展表补充缺失的 `tag`/`exchange`。快速查词弹窗展示考试标签徽章与常用词形变化行；提供纯函数解析 `exchange` 键值对与标签中文名。
4. **3 本真实考试词书**：新增 `cet4-core`（四级核心）、`cet6-core`（六级核心）、`ky-core`（考研核心），基于扩展词典 `tag` 中的真实 `cet4`/`cet6`/`ky` 标签词按词频排序扩充至各约 2,000 词；原 6 本保留，总词书达 **9 本**，增量 `INSERT OR IGNORE` 种子入库不覆盖用户词态。
5. **一键托管离线 whisper.cpp 与 ggml 模型**：
   - 钉死官方非预发布版 `v1.9.2`（`ggml-org/whisper.cpp`）：Windows x64 `whisper-bin-x64.zip`（`8,194,445` 字节，SHA-256 `49dcc16d…b674a`，包含 `Release/whisper-cli.exe` 与 14 个 DLL）；Linux x64 `whisper-bin-ubuntu-x64.tar.gz`（`9,497,583` 字节，SHA-256 `46811a3e…753b1`，包含 `whisper-cli` 与共享库）。模型钉死 HF `ggerganov/whisper.cpp` 不可变 commit `5359861c739e955e79d9a303bcbc70fb988958b1` 上的 `ggml-base.en.bin`（`147,964,211` 字节，SHA-256 `a03779c8…6d002`，与 HF LFS `oid` 交叉核对一致，文件魔数 `b"lmgg"`）。
   - 下载流复用 `english-ai::download_to_file_with_progress`（SHA/大小/取消/进度）；解压与安装层放 `english-storage` 新模块 `asr_install.rs`（`zip`/`tar` 安全校验、staging 目录 + `.prev` 备份原子目录交换与回滚、模型魔数+SHA 验证后临时文件原子替换）；`english-app` 只做异步编排与 `config.toml` `[ai]` 路径写入与 `AiClient` 热重载，`src` 中零 `reqwest`/`zip`/`tar`。Unix 子进程启动本地 whisper 时自动把二进制所在目录加入 `LD_LIBRARY_PATH` 使同级 `.so` 可加载。

## Capabilities

### New Capabilities

- `offline-asr-bundle-distribution`: 一键下载、SHA-256 与魔数验证、进度与取消、原子安装与回滚离线 `whisper.cpp` 二进制和 ggml 模型到 `<data_dir>/assets/asr/`，写入本地 `config.toml` 并立即热生效，且机器路径绝不进入数据库或备份。

### Modified Capabilities

- `graded-curriculum-and-guided-session`: 内置课程包要求扩充至覆盖全部 5×5 共 25 种 CEFR×目标组合的 26 个单元（老库升级保留进度），并新增容差内目标优先的推荐规则要求。
- `offline-lexicon-and-wordbooks`: 内置离线词典要求携带 `tag`/`exchange` 与扩充例句并在查词卡片展示；开箱词书要求从 6 本扩至含 3 本真实考试标签词书的 9 本。
