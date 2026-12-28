## 1. 课程推荐容差内目标优先

- [x] 1.1 修改 `crates/core/src/session.rs` `select_next_recommended_unit` 排序键为 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)`（`far_band = i32::from(level_dist > 1)`），更新函数文档注释
- [x] 1.2 新增核心单元测试覆盖容差内目标胜出（上下相邻级均测）、超容差不越级、容差内进行中优先于未开始、Completed 跳过，并跑既有 `session` 与 `v2_guided_session` 测试确认兼容

## 2. 内置课程 11 个新单元与 25 组合覆盖

- [x] 2.1 为 `assets/curriculum/units.json` 新增 11 个结构完整、内容不重复的内置单元（A1 career/exam/immersion、A2 exam/immersion、B1/B2/C1 各 daily/travel，`ord` 从各级 4 起，每单元 7 lines、6 key_vocab、4 exercises 混合题型且 ID 全局唯一、2 speaking_prompts），更新 `seeds.rs` 测试覆盖断言
- [x] 2.2 新增存储测试验证 5×5 全部 25 个组合在 SQLite 种子后均至少有 1 个 builtin 单元（总 26），老库模拟 15 单元库上给旧单元写 `unit_progress` 后再 `seed_builtin_assets`：旧进度不丢、`id` 不变、被改旧的 `payload_json` 原地刷新、新 11 单元补齐到 26 且无重复行，同步更新断言 `15` 的旧测试为 `26`

## 3. 词典 `tag`/`exchange`、例句扩充与 3 本考试词书

- [x] 3.1 修改 `scripts/build_ecdict_core.py` 支持 `--sqlite <stardict.db>` 从本地官方 SQLite 读取（保持原过滤与 29,106 词集合一致），输出 **9 列** TSV（前 7 列不变 + `tag` 清洗列 + `exchange` 清洗列）；用已验证官方 SHA 的 `/tmp/engez-tooling/ecdict-real/stardict.db` 重新生成 `assets/lexicon/ecdict_core.tsv.gz`，实测记录压缩前后字节大小并确认净增量在预算内（压缩文件 ≤ 3.5 MiB）
- [x] 3.2 `core/src/lexicon.rs` 的 `LexiconEntry` 增加 `tag: Option<String>`、`exchange: Option<String>`（`#[serde(default)]`）与纯辅助函数 `entry_tag_labels(entry)`、`common_exchange_items(exchange)`（含单元测试）；`seeds.rs` `parse_extended_lexicon` 读取第 8/9 列并从课程双语句/剧本原句索引填充扩展词条 `example_en`/`example_zh`；`v2.rs` 读取 DB 510 核心词时从扩展表补齐缺失 `tag`/`exchange`；补齐所有 `LexiconEntry` 字面量的新字段或 spread
- [x] 3.3 快速查词弹窗 `views/word_lookup.rs` 在 `meta_tags` 增加考试标签徽章（`entry_tag_labels`）并在例句附近增加常用词形变化行（`common_exchange_items`），更新/补充无头测试验证标签渲染
- [x] 3.4 新增 `cet4-core`/`cet6-core`/`ky-core` 三本考试词书到 `assets/curriculum/wordbooks.json`（`lemmas` 从核心 ∩ 对应 tag 交集选取，全部自带对应考试标签）并在 `seeds.rs` `expanded_wordbook_lemmas` 添加按 `tag` token 匹配 + `freq_rank` 排序的 2,000 词选择器；更新 `wordbooks` 视图副标题为动态 9 本；新增测试验证三本词书抽样扩充词条 100% 带对应 tag、目标词数达标、词书总数 9 且重跑种子不清用户词态，更新旧断言 `wordbooks.len() == 6` 为 `9`

## 4. 离线 whisper.cpp 与 ggml 模型下载安装托管

- [x] 4.1 新建 `crates/storage/src/asr_install.rs`（导出到 `lib.rs`）：定义常量（官方 `v1.9.2` Win/Linux 包 URL、SHA-256、字节数，HF 固定 commit 模型 URL、SHA-256、字节数、GGML 魔数 `b"lmgg"`、`OfficialAsrBundleUrls` 构造器）；实现 `prepare_whisper_bundle_from_archive`（SHA/大小/取消/炸弹预算验证 + zip 白名单 `whisper-cli`/`whisper-cli.exe` 与 `.dll` 提取到 staging、tar.gz 安全预检解到私有 staging 后挑选二进制与 `lib*.so*` 平铺到 staging `bin`、Unix 可执行权限）、`commit_prepared_whisper_bin`（旧 `bin` → `.prev` 目录改名备份、staging `bin` 原子改名落位、失败回滚 `.prev` 并清理）、`install_verified_whisper_model`（字节/SHA/魔数 `b"lmgg"` 验证后同目录临时文件 `rename` 原子替换，失败绝不动旧模型）；所有 staging 失败自动清理
- [x] 4.2 在 `crates/ai/src/client.rs` `run_local_whisper_bounded` 中为 Unix 子进程 `cmd.env("LD_LIBRARY_PATH", ...)` 合并二进制所在目录到最前（保留已有 `LD_LIBRARY_PATH`），使同级 `.so` 自动加载
- [x] 4.3 新建 `crates/app/src/asr_manager.rs`（`lib.rs` 导出模块）：定义公开 `OfflineAsrInstallOptions`（URL、可选期望 SHA/字节、`asr_root` 目录覆盖、格式覆盖等测试可注入）与 `official()` 按平台构造（macOS 等非官方支持平台返回清晰提示不下载错误包）；在 `AppState` 增加 `asr_installing`、`asr_install_pct`、`asr_install_stage`、`asr_install_notice`、`asr_cancel_flag` 状态字段（`state.rs` 初始化）及 `download_and_install_offline_asr`、`_with_options`、`cancel_offline_asr_install` 方法；事件 `AsrInstallProgress` 与 `AsrInstallFinished` 加到 `events.rs` 并在 `state.rs` `apply_event` 处理（完成时 `load_with_sources` 重载 `AiConfig`、重建 `AiClient`、更新 `self.ai` 与 `settings_draft` 的 whisper `TextEdit`，同时把新路径写入 `config.toml` 时保留原 `api_key` 与其他节）
- [x] 4.4 设置页 AI 语音配置区新增一键下载与取消按钮、进度条/百分比与阶段文本、成功/失败/取消提示以及目标目录与「路径仅存 config.toml、不入库不入备份」说明，key 分别为 `set-download-offline-asr` 与 `set-cancel-offline-asr` 并做无头浅色/深色渲染测试

## 5. 测试、验证、笔记、规格与 README 收尾

- [x] 5.1 新增存储 `asr_install` 测试（zip/tar 或 zip 主流程、哈希/字节/魔数错误、zip-slip、缺主程序、旧 bin 目录回滚、旧模型保留、staging 清理）与 App `v10_offline_asr_install.rs` 端到端测试（本地 mock HTTP 下载安装成功、重载 `AiClient` 离线可用、`config.toml` 写入且 `api_key`/`[audio]` 保留、哈希不符/坏魔数不改配置不损旧模型、慢流中途取消清理临时文件、JSON 与 ZIP 备份均不含 ASR 路径与键名）；用临时脚本对真实官方 `v1.9.2` 包与真实 HF 模型跑一遍我们 Rust 下载+安装代码的冒烟验证后删除临时脚本（真实上游数据也做端到端验证）
- [x] 5.2 跑通全量 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`python3 scripts/verify-workspace-boundaries.py`、`cargo test --workspace --locked`（含音频 GStreamer 环境）
- [x] 5.3 写第四批 Agent Notes（课程推荐与 25 组合扩充/种子进度保留、TSV `tag`/`exchange` 与考试词书及例句预算、离线 ASR 官方钉死与原子安装及路径隔离共 2–3 篇高浓度笔记），原地同步受影响旧笔记事实并互链，三线笔记门禁全过
- [x] 5.4 全面校准 README（26 内置单元覆盖 25 组合、9 本词书含四六级/考研、词典 tag/exchange/例句、一键离线 whisper.cpp 安装与 `assets/asr/` 目录说明、最终测试数量）
- [x] 5.5 勾选全部任务，运行 `openspec validate curriculum-lexicon-and-offline-asr --type change --strict --no-interactive` 与 `openspec archive curriculum-lexicon-and-offline-asr --yes`，为新能力填写非占位 `Purpose` 并确认 `openspec validate --specs --strict --no-interactive` 20+ 项全部 0 警告通过，复跑全量测试与笔记门禁，确认完成目标
