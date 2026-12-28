## Context

- 扩展离线词典不在 SQLite `lexicon_entries` 表内（该表只存 510 核心词），而是由 `seeds.rs` 通过 `include_bytes!` + `GzDecoder` 懒加载进进程级 `OnceLock<HashMap<String, LexiconEntry>>`；`Storage::lookup_lexicon` 与 `wordbook_next_new_words` 都已在查不到核心表行时回退到 `seeds::lookup_extended_lexicon_exact`。因此给扩展词条加 `tag`/`exchange`/例句无需修改 SQLite schema（`SCHEMA_VERSION` 保持 `6`），也不污染用户备份（`export_user_data` 本来就排除内置静态词典）。
- 本地 whisper 调用方式（`crates/ai/src/client.rs` `run_local_whisper_bounded`）为 `Command::new(bin)` 带参数 `-m <model> -f <wav> -nt`（stdin null、stdout/stderr piped、`kill_on_drop(true)`），并已有超时强杀与 `AtomicBool` 取消支持（第一批已完成）；`whisper-cli.exe` 与 Linux `whisper-cli` 完全兼容这组参数。

## Goals / Non-Goals

**Goals:**
- 全部 5×5 共 25 个 `(CEFR, LearnerGoal)` 组合至少有一个完整结构达标（7 行/6 词/4 题/2 开口）的内置单元；老库原地升级保留 `unit_progress`。
- `tag`/`exchange` 既是数据字段也在快速查词 UI 上真实可见可用（考试标签徽章 + 常用词形变化）；三本新考试词书的扩充词条全部来自带对应 ECDICT 考试 `tag` 的词条。
- 离线 ASR 组件默认从真实钉死 URL 一键安装并立即可用于离线转写（无需 API key）；任何失败/取消保留先前可用组件与 `config.toml` 配置。

**Non-Goals:**
- 不做 macOS 官方预编译自动下载（`v1.9.2` 无 macOS 预编译资产，只有 xcframework；macOS 用户在设置里看到清晰提示并继续使用手动选择 Homebrew/本地编译二进制路径的能力，或自定义 URL 测试接口）。macOS 上点击内置一键按钮给出明确说明而非下载 Windows/Linux 包。
- 不为 29,106 词逐词编造例句；例句来自仓库自有课程双语句与剧本原句索引（命中的词条获得真实上下文例句，未命中的 `example_en` 仍为 `None`）。

## Decisions

- **D1：推荐排序键**：对未 `Completed` 单元计算 `(far_band, goal_rank, in_progress_rank, level_dist, u.ord)`，其中 `far_band = i32::from(level_dist > 1)`。容差带（`level_dist <= 1`）内 `goal_rank`（目标匹配为 0）最优先；若所有未完成单元都在容差带外仍按 `far_band/goal_rank/...` 选出最近者（回退链不变）。
- **D2：单元 id 与种子升级**：`curriculum_units` 的 `id` 直接用 `slug`（现有 15 个种子全部如此，`unit_progress.unit_id` 外键引用 `curriculum_units.id`）。现有 `seed_builtin_assets` 在 `INSERT OR IGNORE` 未插入时执行 `UPDATE curriculum_units SET title, summary, est_minutes, payload_json WHERE id = ?1 AND origin = 'builtin'`——纯 UPDATE 不触发 `ON DELETE CASCADE`，老用户进度完全保留；新 11 个 slug 直接插入。
- **D3：9 列 TSV 与 `exchange`/`tag` 解析**：TSV 列序固定 `lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, tag, exchange`。`tag` 保留 ECDICT 空格分隔标签（小写、`[a-z0-9 ]` 过滤，`tag` 含 `cet4`/`cet6`/`ky`/`ielts`/`toefl`/`gre`/`zk`/`gk`）；`exchange` 保留 `k:v` 以 `/` 连接的原始词形串（过滤控制字符）。`core` 提供 `entry_tag_labels(entry) -> Vec<String>`（把 `cet4`→`CET-4`、`cet6`→`CET-6`、`ky`→`考研`、`zk`→`中考`、`gk`→`高考`、`ielts`→`雅思`、`toefl`→`托福`、`gre`→`GRE` 映射为短标签）与 `common_exchange_items(exchange) -> Vec<(&'static str, String)>`（解析 `p/d/i/s/3/r/t` 键为中文词形说明：过去式/过去分词/现在分词/复数或原形/三单/比较级/最高级，去重且最多取前 4 项）。
- **D4：课程例句索引**：`seeds.rs` 中 `OnceLock<HashMap<String, (String, Option<String>)>>` 在首次加载扩展词典前构建：第一轮收集 `units.json` 的 `lines`（英中对照）与剧本 `starter_line`/`starter_translation` 作为双语对，优先放入词索引；第二轮收集剧本 `offline_shadow_lines`/`sample_replies` 等英文原句作为 `example_zh = None` 的补充（仅填充尚未有双语例句的词）。对句中每个 ≥2 字母的英文 token 同时登记原 token 与 `lemmatize_candidates(token)` 的候选词根（先到先得、优先短句），使扩展词条按 lemma 查找时可命中包含其屈折形式的例句。
- **D5：考试词书选择器**：`wordbooks.json` 增加 3 个条目（`slug` = `cet4-core`/`cet6-core`/`ky-core`，`goal_tag = "exam"`，`cefr_range` 分别为 `"B1-B2"` / `"B2-C1"` / `"B2-C1"`，`lemmas` 精选核心种子全部从「510 核心词 ∩ 带对应考试 tag 扩展词」里选出（保证通过现有 `lemma_set` 断言且所有词都带对应 tag！））。`expanded_wordbook_lemmas` 为这 3 个 slug 增加 `tag` 选择器：检查 `e.tag` 分词集合包含目标 tag（严格按空格分隔 token 匹配，避免子串误判），按 `freq_rank` 非零升序（无 `freq_rank` 排后）取到 cap `2_000`。
- **D6：离线 ASR 分层安装（`english-storage/src/asr_install.rs`）**：
  - 二进制准备：`prepare_whisper_bundle_from_archive(archive_path, work_parent, expected_sha256: Option<&str>, expected_bytes: Option<u64>, format_hint, cancel_flag) -> Result<PreparedAsrBundle>` 在不接触 App 状态或任何旧安装目录的情况下解压到唯一 staging 目录（Windows/zip 与通用 zip 路径用 `zip` crate 直接解白名单文件；Linux `tar.gz` 先用系统 `tar -tzf` 校验所有条目无绝对路径/`..` 后用 `tar -xzf` 解到私有 staging，再只挑选普通文件 `whisper-cli` 复制并 chmod `0o755` 到 `bin/`，并处理 `lib*.so*` 版本库文件与符号链接复制/重建）。要求 staging 的 `bin/` 中存在非空的 `whisper-cli`（Windows `whisper-cli.exe`），校验声明与实际解压总量上限（防炸弹，如 ≤512 MiB）。RAII 结构体 Drop 在未消费时清理 staging 与临时 zip。
  - 原子提交：`commit_prepared_whisper_bin(asr_root, prepared) -> Result<PathBuf>`：把旧 `asr_root/bin` 改名为 `bin.prev-<uuid>`（若存在），把 staging `bin` `rename` 为 `asr_root/bin`（`bin` 不存在则直接 rename），验证新 exe 可读非空后删除 `.prev` 目录；任一步失败则把 `.prev` `rename` 回 `bin` 恢复原目录后返回 Err（绝不留下半套 DLL 与 exe 不匹配的组合！这就是为什么整目录交换优于逐文件覆盖）。
  - 模型安装：`install_verified_whisper_model(downloaded_model_tmp, asr_root, expected_sha256, expected_bytes, cancel_flag) -> Result<PathBuf>`：先流式重算 SHA-256 比对、核对精确字节数与首 4 字节魔数 `b"lmgg"`（GGML 小端魔数实测字节），通过后在 `asr_root/models/` 同目录 `rename` 原子替换目标模型文件（旧模型文件在验证阶段完全不动）；任一步失败删除候选临时文件，旧模型文件保持原字节不变。二进制与模型两步任一步失败时 App 都**不更新 `config.toml` 路径**，因此即便二进制已换新而模型下载失败，旧模型路径若指向旧文件也仍在 `models/` 下未被破坏（新二进制与旧模型同属 whisper.cpp 兼容的 ggml 格式，且失败时不改配置路径）。
  - `english-app` 编排 `asr_manager.rs`：`OfflineAsrInstallOptions` 公开结构体允许测试注入 `bin_url`/`model_url`/`expected_*`/`asr_root` 覆盖；生产默认 `OfflineAsrInstallOptions::official()` 按 `cfg!(windows)` / `cfg!(target_os = "linux")` 选对应官方包，其他平台返回友好提示。后台任务依次下载 bin 包 → 后台 `spawn_blocking` 准备与提交 bin（不持 `storage.lock()`）→ 下载模型 → `spawn_blocking` 安装模型 → 基于 `ai_config`（从 `storage` 无关的配置状态读取）克隆构造新 `AiConfig` 写入 `config.toml`（在后台线程做磁盘写入）→ 发 `AppEvent::AsrInstallFinished` 携带新的 `bin_path`/`model_path`/`message`，由 UI 线程 handler 重新 `AiConfig::load_with_sources` + `AiClient::from_config` 更新 `self.ai_config`/`self.ai`/`self.settings_draft` 对应 `TextEdit` 字段。进度事件 `AppEvent::AsrInstallProgress { percent, stage }` 节流自下载回调（512 KiB 粒度）。取消标志由 `AppState` 持有 `Arc<AtomicBool>`，`cancel_offline_asr_install()` 置位。
- **D7：Unix 共享库搜索路径**：在 `crates/ai/src/client.rs` `run_local_whisper_bounded` 的 `tokio::process::Command` 构建处加 `#[cfg(unix)]` 分支：把 `bin.parent()` 目录合并到子进程 `LD_LIBRARY_PATH` 最前面（保留已有值），这样 Linux 托管目录中平铺的 `libwhisper.so*`/`libggml*.so*` 无需用户手动 export 环境变量即可被动态加载器找到。`cmd.env(...)` 为安全 API，不触碰进程全局环境（核心库无 unsafe）。

## Risks / Trade-offs

- 课程例句索引按词根候选匹配可能出现跨词性句子（例如 `runs` 的名词例句配给动词 lemma）——所有例句都是该词形家族的真实英文句子且来自课程，远好于完全无例句；不加编造翻译，英文-only 句子 `example_zh = None` 时 UI 本来就不强制渲染中文行（已核实 `build_lookup_popover_body` 目前只渲染 `example_en`）。
- 官方 `v1.9.2` zip 中 `Release/` 下有约 20 个测试/演示 exe，只提取 `whisper-cli.exe` + 全部 `.dll` 后体积显著小于整包解压；Linux tar 同理只提取 `whisper-cli` 与 `lib*.so*` 相关文件到平铺 `bin/`。
- 新增两列文本进 `ecdict_core.tsv.gz` 会增加 `include_bytes!` 嵌入体积（实测记录压缩前后字节差并在笔记记录预算上限，设预算上限 ≤ 3.5 MiB，预期净增 <1 MiB）。
