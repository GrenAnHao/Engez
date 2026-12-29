# Design

## Context

- 动机见 `proposal.md`（Why）。本设计只描述实现方式与边界，不改 `SCHEMA_VERSION`（保持 `6`）与 SQLite 表结构。
- 模型来源核实（以真实源码为准）：
  - `crates/storage/src/asr_install.rs:36-42` 现有 `WHISPER_MODEL_URL` 指向 **HuggingFace** `https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin`（不可变 commit，非 `main` 分支、也非 tag 名），`WHISPER_MODEL_FILENAME = "ggml-base.en.bin"`、`WHISPER_MODEL_BYTES = 147_964_211`、`WHISPER_MODEL_SHA256 = "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002"`，文件头魔数 `GGML_FILE_MAGIC = b"lmgg"`。
  - GitHub `ggml-org/whisper.cpp` `v1.9.2`（`WHISPER_OFFICIAL_RELEASE`）的 release asset 是预编译**程序包**（`whisper-bin-x64.zip` 8,194,445 字节、`whisper-bin-ubuntu-x64.tar.gz` 9,497,583 字节），**不含 `ggml-*.bin` 模型**；模型官方来源是 HuggingFace `ggerganov/whisper.cpp`（沿用既有笔记中已核实的 `ggml-org` 同名 HF 仓库返回 401 的事实）。因此档位模型 URL 继续走 HF 同仓库同 commit，绝不把模型 URL 拼到 GitHub release 下。
  - 字节数实测来源（2026-12-29 查询）：HuggingFace API `GET https://huggingface.co/api/models/ggerganov/whisper.cpp/tree/5359861c739e955e79d9a303bcbc70fb988958b1` 返回 `tree` 列表，其中 `ggml-tiny.en.bin` 的 `size == lfs.size == 77_704_715`（约 74.1 MiB / 77.7 MB，上游 README 标称约 75 MB），`ggml-base.en.bin` 的 `size == lfs.size == 147_964_211` 且 `lfs.oid` 与现有 `WHISPER_MODEL_SHA256` 逐字一致，`ggml-small.en.bin` 的 `size == lfs.size == 487_614_201`（约 465.0 MiB）。选择英文专用 `.en` 三档是为了与现有默认 `ggml-base.en.bin` 的语言定位一致，且实测大小与预估的 tiny ≈75 MB、base ≈141 MiB、small ≈466 MiB 同量级吻合。
- 现有安装与取消管线：
  - `crates/storage/src/asr_install.rs` 的 `install_verified_whisper_model(downloaded_model_file, asr_root, model_file_name, expected_sha256, expected_bytes, limits, cancel_flag)` 已经把目标模型文件名作为参数传入：校验安全单段文件名、大小范围（`[8, limits.max_model_bytes]`）与 `expected_bytes` → 首 4 字节 `b"lmgg"` 魔数 → 流式 SHA-256 并轮询取消 → 写 `<asr_root>/models/.model-<uuid>.tmp` → `.model.prev-<uuid>` 交换 `rename` 到 `<asr_root>/models/<model_file_name>`，失败回滚旧目标模型文件。`AsrBundleLimits::default().max_model_bytes` 为 `2 GiB`，远大于 `small` 的 `487,614,201` 字节，无需放宽预算。
  - `crates/app/src/asr_manager.rs` 的 `OfflineAsrInstallOptions` 与 `AppState::download_and_install_offline_asr_with_options` 已实现完整编排：`download_to_file_with_progress`（`max_bytes`、`timeout_secs`（bin 900s、model 1800s）、`cancel_flag`、进度回调 `tx.send(AppEvent::AsrInstallProgress)` + `waker`）→ `spawn_blocking` prepare/commit bin → `spawn_blocking` `install_verified_whisper_model` → `spawn_blocking` `patch_whisper_paths_in_config` → 无论成败删除两个 `.tmp` 下载临时文件并发 `AppEvent::AsrInstallFinished`。`AppState` 已有 `asr_installing`、`asr_install_pct`、`asr_install_stage`、`asr_install_notice`、`asr_cancel_flag`，重入守卫为 `if self.asr_installing { return; }`，`state.rs` 在 `AsrInstallFinished` 中重读 `AiConfig::load_with_sources`、重建 `AiClient`、同步 `settings_draft` 两个路径 `TextEdit` 与 `ai_config_sources`。
  - `crates/app/tests/v11_offline_asr_install.rs:155` 与 `:381` 存在 `OfflineAsrInstallOptions { ... }` 结构体字面量构造，给该 struct 增字段必须同步这两处测试夹具。
- 配置写入与超时来源核实：
  - 审计基线 `origin/main` `f837659` 的 `crates/ai/src/config.rs` 曾不存在 `english_ai::update_config_toml`（旧 `patch_whisper_paths_in_config` 无互斥锁且解析失败 `.unwrap_or_default()`，旧 `AiConfig::save_to_file` 直接 `std::fs::write` 非原子写全表）。**第二批 BUG-4（并行 [PR #4](https://github.com/GrenAnHao/Engez/pull/4)）已落地修复**：`english_ai::update_config_toml(config_path, update)`（进程级 `OnceLock<Mutex<()>>`、解析失败拒绝覆盖、同目录唯一 `.config-tmp-*` + `0o600` + `sync_all` + Unix 直接 `rename` 原子替换，闭包 `FnOnce(&mut toml::map::Map<String, toml::Value>) -> crate::Result<()>` 接收**根 table**）、`AiConfig::save_ai_settings_to_file(path, write_api_key, write_whisper_paths)`（按字段所有权写，旧 `save_to_file` 委托它），且 `patch_whisper_paths_in_config` 已改走同一锁内 `update_config_toml`。本变更**直接复用** PR #4 的锁与接口（前置 PR #4 先合入 `main`），绝不另建第二把互斥锁。
  - `crates/app/src/ecdict_manager.rs` 的 `save_and_test_ai_config`：PR #4 已把本地 TOML 写入切换到加锁原子的 `save_ai_settings_to_file`（保持**同步落盘**与 `AiConfigSaved` 事件契约、按 `whisper_paths_dirty`/基线决定写不写 whisper 路径、env key 默认不写盘、写失败进 Error 不弹假成功），与后台 ASR `patch_whisper_paths_in_config` 已通过 `english-ai` 内部共享锁互斥。本变更**保留这一同步设置保存契约**（既有 `v2_settings_and_export.rs` 测试依赖 `save_and_test_ai_config(false); drain_events();` 后同步断言磁盘 TOML），不改造成异步后台写 TOML。
  - `AiConfig` 的 `whisper_timeout_secs` 默认 `DEFAULT_WHISPER_TIMEOUT_SECS = 180`；`AiConfig::load_with_sources` 返回的 `AiConfigSources.whisper_timeout_secs` 已区分 `ConfigValueSource::Env`（`ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS`）、`File`（`config.toml` 显式设置且 `> 0`）与 `Default`（未自定义），可直接用于判定「用户是否已自定义」而无需猜测。

## Goals / Non-Goals

**Goals:**
- 提供 `tiny` / `base`（默认）/ `small` 三档钉死官方不可变 commit 的英文 ggml 模型选择，每档均具备钉死 URL、精确字节数与实测 SHA-256 三常量，并在字节数、SHA-256、GGML 魔数三重校验与原子替换全通过后才更新 `config.toml`。
- 完整复用现有一键安装的下载器、取消标志、staging/原子替换、临时文件清理与事件回传机制；macOS 无二进制官方包时可用同一条模型下载/校验/原子安装管线安装所选档位模型，与 Homebrew `whisper-cli` 二进制互不覆盖对方配置键。
- 显式区分「手填自定义模型路径」与「显式应用模型档位」，保证未显式切档安装时手填路径零覆盖，取消或失败时 `config.toml` 原路径逐字不变。
- 保证 `whisper_timeout_secs` 不被切档流程静默修改：已自定义（`File`/`Env`）仅给文字建议；未自定义（`Default`）给建议与显式确认按钮，点击后才原子写入 300 秒。
- macOS 提供非阻塞 Homebrew `whisper-cli` 自动检测，命中后立即热生效；所有写 `config.toml` 的路径经 `english-ai` 统一加锁原子更新入口串行化。
- 机器绝对路径仍严格只入 `config.toml` 与内存，不入 SQLite、不入 JSON/ZIP 备份；`english-core`/`english-storage` 不依赖 `rune`/`antd-rune`，`english-storage` 保持 `#![forbid(unsafe_code)]`。

**Non-Goals:**
- 不升级 `whisper.cpp` 二进制官方版本（仍为 `v1.9.2`），不为 Windows ARM64 / Linux ARM64 新增预编译包映射（上游无对应官方包）。
- 不支持 `medium` / `large-v3` / `turbo` 等更大档位，也不提供多语言非 `.en` 模型档位（后续如需另行提案实测）。
- 不自动删除 `<data_dir>/assets/asr/models/` 下旧档位已安装的 `ggml-*.en.bin` 文件（保留以便免重下切回与失败回退，磁盘清理交由用户手动处理）。
- 不引入第三方模型镜像或跳过哈希校验的「加速下载」开关；不把模型档位或机器路径持久化进 SQLite / `LearnerProfile`。
- 不改变远端 Whisper HTTP API 的 `whisper_model`（默认 `whisper-1`）语义，也不修改 `whisper_timeout_secs` 的默认值 180 秒与最小正整数解析规则。

## Decisions

### 1. 模型档位目录、三常量来源与钉死方式

- 在 `english-storage`（`crates/storage/src/asr_install.rs`）新增 `WhisperModelTier`（`#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]`，`#[default]` 为 `Base`，变体 `Tiny` / `Base` / `Small`），提供纯函数方法 `as_str()`（`"tiny"`/`"base"`/`"small"`）、`label_zh()`、`model_file_name()`、`model_url()`、`model_sha256()`、`model_bytes()`，以及 `infer_from_model_path(model_path: Option<&Path>) -> Option<Self>`（仅当路径文件名精确等于某一档 `ggml-*.en.bin` 时返回该档，否则 `None` 视为自定义路径）。
- 三档常量表（全部经 `WHISPER_HF_COMMIT = "5359861c739e955e79d9a303bcbc70fb988958b1"` 拼接/核对 URL，但源码中写全字面量常量便于审计与编译期固定）：
  - `tiny`：`WHISPER_TINY_EN_FILENAME = "ggml-tiny.en.bin"`、`WHISPER_TINY_EN_URL = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-tiny.en.bin"`、`WHISPER_TINY_EN_BYTES = 77_704_715`、`WHISPER_TINY_EN_SHA256`（实施任务 1.1 实测填入）。
  - `base`：直接复用既有 `WHISPER_MODEL_FILENAME` / `WHISPER_MODEL_URL` / `WHISPER_MODEL_BYTES` / `WHISPER_MODEL_SHA256`，原常量名称与值一个不删不改，保证既有外部引用与测试不破坏。
  - `small`：`WHISPER_SMALL_EN_FILENAME = "ggml-small.en.bin"`、`WHISPER_SMALL_EN_URL = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.en.bin"`、`WHISPER_SMALL_EN_BYTES = 487_614_201`、`WHISPER_SMALL_EN_SHA256`（实施任务 1.1 实测填入）。
- **SHA-256 填入纪律（严禁编造）**：规划阶段除 `base` 已有源码常量外，不写入任何未经本机实算的 `tiny`/`small` 哈希字符串（包括不从 API 抄来未下载核验就当作实测值填入文档冒充）。实施任务 1.1 必须从上述两条钉死 commit URL 用 HTTP 客户端真实下载完整文件到临时目录，断言实际字节数等于 `77_704_715` / `487_614_201`、首 4 字节为 `b"lmgg"`，流式计算 SHA-256，并与同一 HF API `tree` 接口返回的对应 `lfs.oid` 交叉核对完全一致后，才把该十六进制小写值写入 `WHISPER_TINY_EN_SHA256` / `WHISPER_SMALL_EN_SHA256`（下载临时文件在测量脚本/临时 example 跑完后删除，不进仓库、不进 git）。随后写编译期/单元测试：三档 SHA 均为 64 位小写 hex、非全 0、非 `"TODO"`/占位串，`model_url()` 以 `/resolve/<commit>/<model_file_name>` 结尾，且 `base` 与 `WHISPER_MODEL_*` 完全相等。离线单元测试本身不访问外网（网络实测步骤在任务 1.1 一次性执行并把常量固化进源码）。
- 模型安装目标路径为 `<data_dir>/assets/asr/models/<model_file_name>`，不同档位文件名不同，因此安装 `small` 时**不会覆盖或删除**已存在的 `ggml-base.en.bin`；只有全部校验通过并原子落盘后，才把 `config.toml` 的 `whisper_cpp_model` 指向新文件绝对路径。
- **对手方案（最强理由优先）**：
  - *改用 GitHub `ggml-org/whisper.cpp` release tag 下的 asset URL 下载模型* —— 最强理由：二进制包已在 GitHub release 下载成功，同一域名同一次 release 下载网络连通性与 TLS 栈更统一，用户少配一个域名。—— **被否**：经核实 `v1.9.2` release assets 根本没有 `ggml-*.en.bin` 文件，拼出来必然 404；HF `resolve/<commit>/` 内容寻址不可变且正是现有已验证可用的 `WHISPER_MODEL_URL` 来源。
  - *用 HuggingFace `main` 分支 URL 方便以后跟随上游更新模型* —— 最强理由：上游修复模型文件后无需改代码重发版即可自动拿到新版。—— **被否**：`main` 可变会导致精确字节数与 SHA-256 随时失效（用户下载到的文件与钉死哈希不符直接安装失败），且同一 commit 不可变 URL 是可复现安全校验的前提。

### 2. 安装管线复用与档位应用编排（含 macOS 仅模型安装）

- 扩展 `OfflineAsrInstallOptions` 增加字段 `pub model_only: bool`（`official` / 默认构造为 `false`；同步修复 `v11_offline_asr_install.rs` 两处字面量加 `model_only: false`）。新增构造器：
  - `OfflineAsrInstallOptions::official_for_tier(asr_root: PathBuf, tier: WhisperModelTier) -> Option<Self>`：内部先取 `official_bin_bundle_for_current_platform()?` 填充 `bin_*`，再用 `tier` 填充 `model_url`、`model_sha256`（`Some`）、`model_bytes`（`Some`）、`model_file_name`，`model_only: false`。保留原 `OfflineAsrInstallOptions::official(asr_root)` 委托 `official_for_tier(asr_root, WhisperModelTier::Base)`，签名与语义完全向后兼容。
  - `OfflineAsrInstallOptions::model_only_for_tier(asr_root: PathBuf, tier: WhisperModelTier) -> Self`：`model_only: true`，`bin_url` 填空字符串、`bin_sha256`/`bin_bytes` 为 `None`，模型字段取 `tier`（model-only 分支不校验 `bin_url` 的 http 前缀）。
- `AppState` 新增 `pub selected_whisper_model_tier: WhisperModelTier`（初始化：若 `ai_config.whisper_cpp_model` 的文件名能被 `WhisperModelTier::infer_from_model_path` 识别则取对应档位，否则取默认 `Base`）。`download_and_install_offline_asr()` 按当前平台分支：
  - `official_bin_bundle_for_current_platform()` 为 `Some`（Windows x64 / Linux x86_64）：沿用完整包管线（平台二进制 + `selected_whisper_model_tier` 对应模型），调用现有 `download_and_install_offline_asr_with_options(opts)`。
  - 为 `None`（macOS 等无官方 CLI 包平台）：调用新增的 `download_and_install_offline_asr_with_options` 内的 `model_only` 分支（或直接构造 `model_only_for_tier` 传入同一入口），跳过 bin 下载与 `prepare`/`commit`（进度直接从模型下载映射到 0%→94.5%），随后完全复用 `spawn_blocking` 调用 `install_verified_whisper_model` 和配置补丁。macOS 上即使尚未配置 `whisper_cpp_bin` 也允许先下载安装模型（模型文件跨平台通用），完成消息明确提示「模型已就绪，如未配置 whisper-cli 二进制请点击自动检测 Homebrew whisper-cli 或手动填写」。
- `download_and_install_offline_asr_with_options` 内保持：
  - 原有 `if self.asr_installing { return; }` 重入守卫、同一个 `asr_cancel_flag`、`asr_installing` / `asr_install_pct` / `asr_install_stage` / `asr_install_notice` 状态字段与 `AppEvent::AsrInstallProgress` / `AppEvent::AsrInstallFinished` 事件全部不变；取消按钮 `set-cancel-offline-asr` 与 `cancel_offline_asr_install()` 对两种模式同样生效。
  - `model_only` 分支第 6 步在 `spawn_blocking` 中调用新的 `english_ai::patch_whisper_model_in_config(&config_path, &installed_model)`（只改 `[ai].whisper_cpp_model`），**不动 `whisper_cpp_bin`**；完整包分支第 6 步改为调用内部基于 `update_config_toml` 的 `patch_whisper_paths_in_config`（同时写 `whisper_cpp_bin` 与 `whisper_cpp_model`），以保持原有「一键下载/修复组件」把两个托管路径一起就绪的语义。
- UI（`growth_settings.rs` 本地 whisper 区域，`set-whisper-cpp-model` 输入框下方）：
  - 新增 `Select::new("set-offline-whisper-tier", options)`（`options` 为 `tiny` / `base` / `small` 带中文标签与大小的列表，`.value(Some(selected_label))`、`.on_choose::<AppState>(...)` 只更新 `st.selected_whisper_model_tier` 并清空过期的超时建议提示状态，**绝不写配置或触发下载**）。
  - 档位 `Select` 旁/下方文案动态说明：「当前选择：`<档位>`（模型文件 `<ggml-*.en.bin>`，约 `<大小>`）。点击下载/应用会把本地模型路径切换为该托管模型；手动修改上方模型路径并保存不会被本选择覆盖。」并显示当前生效模型路径来源标签（`ConfigValueSource`）。主下载按钮在 macOS 显示「下载并应用所选模型档位」，Windows/Linux 显示「下载离线组件并应用所选模型」（保留 `key="set-download-offline-asr"` 以免破坏既有测试与肌肉记忆；另可加 `aria`/文案提示）。安装期间 `Select`、主按钮均 `disabled(s.asr_installing)`，保留 `Progress`、阶段文本、`Alert` 与取消按钮。
- **对手方案**：
  - *切档时只写 `config.toml` 指向尚未下载的文件路径，等用户下次转写失败再补下* —— 最强理由：切档零等待、立即响应。—— **被否**：把配置指向不存在的模型会让下一次本地转写直接启动失败，违反「原子安装 + 全通过才改配置」的既有安全契约（Agent Note 明确禁止配置指向未验证文件）。
  - *为档位选择另起一套独立的下载器与状态字段* —— 最强理由：可以和二进制下载并行、互不阻塞。—— **被否**：并行下载两个 ggml 模型会让磁盘临时峰值翻倍、取消按钮语义分裂；串行复用同一 `asr_cancel_flag` 与 `asr_installing` 管线可 100% 继承已测过的临时文件清理和原子替换保证。

### 3. 自定义 `whisper_cpp_model` 保护与 `whisper_timeout_secs` 建议规则

- **自定义路径保护不变量**：
  - `Select` 的 `on_choose` 只改 `selected_whisper_model_tier`，不改 `settings_draft.whisper_cpp_model_edit`、不写 `config.toml`。
  - 用户手改 `whisper_cpp_model_edit` 后点「仅保存配置」或「保存并测试连接」时，`save_and_test_ai_config` 照旧把文本框里的路径写进 `config.toml` 并热重载；保存完成后若该路径不是托管三档文件名之一，档位 `Select` 旁的说明文字显示「当前为自定义模型路径」，下拉框中的档位仅作为下次「下载并应用」的目标档位，不反向改写已保存路径。
  - 只有显式点击「下载并应用」且模型安装、校验、原子替换、配置原子补丁全部成功（`AsrInstallFinished { ok: true, .. }`）时，`config.toml` 的 `whisper_cpp_model` 才变为新托管模型绝对路径，并同步 `settings_draft.whisper_cpp_model_edit`。失败或 `cancelled == true` 时 `config.toml` 不写任何 whisper 路径（原有 `AsrInstallFinished` 分支逻辑已保证 `ok == false` 不改路径草稿，保持不变）。
- **`whisper_timeout_secs` 建议规则（绝不静默篡改）**：新增纯辅助方法 `AppState::whisper_timeout_advice(&self) -> Option<WhisperTimeoutAdvice>`，返回结构含 `current_secs: u64`、`recommended_secs: u64`（固定 `300`）、`can_apply_default: bool`：
  - 仅当 `selected_whisper_model_tier == WhisperModelTier::Small` 且当前有效 `self.ai_config.whisper_timeout_secs < 300` 时返回 `Some`（`tiny`/`base` 或有效值 `>= 300` 时返回 `None`）。
  - 按 `self.ai_config_sources.whisper_timeout_secs` 分支：
    - `ConfigValueSource::File`（用户已在 `config.toml` 显式自定义，如 120 或 180）：`can_apply_default = false`，UI 只显示被动文字提示「当前已自定义本地转写超时为 {current} 秒，small 模型建议 ≥300 秒；如需调整请在下方手动修改并保存」。切档与安装完成均**绝不写入或覆盖**该键，也不改动 `whisper_timeout_secs_edit`。
    - `ConfigValueSource::Env`（`ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS` 覆盖）：`can_apply_default = false`，UI 显示「当前超时由环境变量覆盖（{current} 秒），small 模型建议 ≥300 秒，请调整环境变量后重启生效」。绝不向 `config.toml` 写入 `whisper_timeout_secs`。
    - `ConfigValueSource::Default`（用户未自定义，当前有效值为默认 180）：`can_apply_default = true`，UI 显示建议 Alert 与按钮「采用建议超时 300 秒」（`key="set-apply-whisper-timeout-300"`）。切档和模型安装完成本身**仍不把该键写进 `config.toml`**；仅当用户显式点击该按钮时，通过 `update_config_toml` 在 `spawn_blocking` 中把 `[ai].whisper_timeout_secs = 300` 写入文件，成功后重读 `AiConfig::load_with_sources`、重建 `AiClient`、更新 `settings_draft.whisper_timeout_secs_edit` 并发送 `AiConfigSaved` 事件/toast；若点击后读取 `config.toml` 时发现该键已被外部并发写入非 300 值，`update_config_toml` 闭包内保留较新显式值或按最后一次用户点击生效（闭包在锁内执行，直接写 300 即最后点击者胜，且不会误伤 `api_key` 等其它键）。
- **对手方案**：
  - *选 `small` 档且来源为 `Default` 时自动把 `whisper_timeout_secs` 改成 300 并静默写盘* —— 最强理由：零点击、用户无感避免小模型默认超时在大模型上超时，体验顺滑。—— **被否**：即使用户没显式设置过超时，静默改写磁盘配置会让 `whisper_timeout_secs` 来源从 `Default` 变成 `File`，用户后续切回 `tiny` 也回不到默认 180 且难以察觉来源变化，违背「不静默篡改用户配置值」的硬要求。改为「提示 + 显式一键采用」只多一次点击，语义完全透明。

### 4. 复用 PR #4 的 `update_config_toml` 并新增模型单键补丁封装

- `english-ai` 已提供的加锁原子入口（PR #4 已落地，`crates/ai/src/config.rs` 实现并在 `lib.rs` 导出，本变更**不重复实现也不修改其签名**）：
  ```rust
  pub fn update_config_toml<F>(config_path: &Path, update: F) -> crate::Result<()>
  where
      F: FnOnce(&mut toml::map::Map<String, toml::Value>) -> crate::Result<()>;
  ```
  既有行为契约（直接沿用，本变更仅写闭包内容）：
  1. 进程级共享 `OnceLock<Mutex<()>>`（抗 poison）串行化「读文件 → TOML 解析 → 闭包修改 → 序列化 → 写临时文件 `sync_all` → 原子替换」全过程；非空文件解析失败返回 `Err` 且不写盘（绝不拿空表覆盖）。
  2. 闭包收到的是**根 table** `&mut toml::map::Map<String, Value>`（为访问 `[audio]` 或其他键留有余地，但本变更全部闭包只通过统一的取/建 `ai` 子表私有辅助写法操作 `ai` 子表，不改动根级其它键）：`let ai = root.entry("ai").or_insert_with(|| Value::Table(toml::map::Map::new())).as_table_mut().ok_or_else(|| ...)?;`（若已有 `ai` 不是 table 则安全报错不覆盖）。
  3. 写盘细节由 PR #4 统一负责：同目录唯一 `.config-tmp-*`（`create_new` + `0o600` + `sync_all`），Unix 直接 `rename` 原子覆盖（无 `config.toml` 暂缺窗口），Windows 直接 rename 失败时走带回滚的 `.config-prev-*` 保护并在成功清理，顺带清理超过 24 小时的陈旧临时文件。闭包在锁内读取的是磁盘最新 `ai` 内容（例如 Homebrew 检测写 `whisper_cpp_bin` 时检查最新 `whisper_cpp_model` 是否非空），避免用启动时的旧内存快照误判。
- 本变更在 `crates/ai/src/config.rs` **唯一新增**的函数并在 `lib.rs` 导出：
  - `pub fn patch_whisper_model_in_config(config_path: &Path, model: &Path) -> crate::Result<()>`：内部委托 `update_config_toml`，仅在上面的 `ai` 子表里写入 `whisper_cpp_model = Value::String(model.to_string_lossy().to_string())`（只改模型键，不动 `whisper_cpp_bin`/`api_key` 或其它键）供 model-only 档位安装使用；测试覆盖与 `patch_whisper_paths_in_config` 并发不丢键及损坏 TOML 不覆盖（`patch_whisper_paths_in_config` 已在 PR #4 内委托同一 `update_config_toml`，两封装天然共用同一把锁）。
- `ecdict_manager.rs` 的 `save_and_test_ai_config(run_test)` **保持 PR #4 现状不改写盘时机**：继续在本地通过 `save_ai_settings_to_file(path, write_api_key, write_whisper_paths)` 同步落盘几 KB TOML（进程锁与原子替换已保证并发安全，网络连接测试仍异步），保留 `AiConfigSaved` 成功事件、失败进 `AsyncStatus::Error` 并写日志、以及 `v2_settings_and_export.rs` 既有的同步磁盘断言契约（它按 `whisper_paths_dirty || draft != baseline` 写 whisper 路径，天然不会用陈旧未改草稿覆盖后台刚写入的新模型路径）。本变更只需保证**本变更新增的其它后台写盘入口**（model-only 安装、`patch_whisper_model_in_config`、Homebrew 检测、建议超时显式确认写入）在后台写盘成功后同样刷新 `settings_draft` 对应的 whisper 文本编辑框与 `whisper_paths_baseline` 基线，保持草稿与磁盘一致。
- **对手方案**：
  - *本变更在 `english-ai` 另写一套闭包只收 `ai` 子表的新函数并新建 `static CONFIG_UPDATE_LOCK`* —— 最强理由：闭包拿不到 `[audio]` 在类型层面更「防手滑」，且不必前置依赖 PR #4 先合并。—— **被否**：同一文件若存在两把不同的 `Mutex`（本提案新锁 vs PR #4 的 `OnceLock` 锁），它们之间**完全互斥不了**，两个入口并发写照样会互相覆盖丢键，原子性形同虚设。即使想给闭包传 `ai` 子表更防手滑，也必须在**已有 `update_config_toml` 之上用内层小闭包包一层**（提取 `ai` 子表借给内层闭包后放回根表，仍在同一外层锁内），绝不新建第二把独立锁。
  - *只在 `AppState` 加一个局部 `tokio::sync::Mutex` 保护档位安装与 Homebrew 检测* —— 最强理由：只动 `app` crate 不改 `english-ai` 公共 API。—— **被否**：手动设置保存、后台 `patch_whisper_paths_in_config` 与本变更新增的 `patch_whisper_model_in_config` 都可能跨模块/测试调用，`AppState` 局部锁互斥不了不经该 `AppState` 实例的调用方；必须复用 `english-ai` 已统一收口的那把进程级配置锁。
  - *在手动保存配置时也走 `update_config_toml` 绕过 `save_ai_settings_to_file`，或把保存改成异步后台写盘* —— 最强理由：形式上所有写入都直接调用同一个自由函数。—— **被否**：PR #4 的 `save_ai_settings_to_file` 已经内部委托 `update_config_toml`，已经共用同一把锁，再绕过它反而丢失「按 dirty/基线与环境变量来源决定写哪些键」的所有权规则；而改成后台异步写 TOML 会破坏 `v2_settings_and_export.rs` 等既有测试同步 `drain_events()` 后即断言磁盘的契约，属于无收益改测试。

### 5. macOS Homebrew `whisper-cli` 自动检测

- 纯阻塞探测函数放在 `english-storage`（`asr_install.rs` 并导出）：`pub fn probe_whisper_cli_candidates(candidates: &[PathBuf], probe_timeout: Duration, cancel_flag: Option<&AtomicBool>) -> (Option<PathBuf>, Vec<String>)`，以及常量 `HOMEBREW_WHISPER_CANDIDATES: [&str; 2] = ["/opt/homebrew/bin/whisper-cli", "/usr/local/bin/whisper-cli"]` 与默认 `HOMEBREW_PROBE_TIMEOUT: Duration = Duration::from_secs(3)`。
- 每个候选依次做三项检查（任一不过记录中文诊断原因到 `Vec<String>` 继续下一个，两个都不过返回 `(None, diagnostics)`）：
  1. **存在与目标类型**：用 `std::fs::metadata(candidate)`（跟随符号链接）确认解析后为普通文件（`is_file()`）。注意 Homebrew 的 `/opt/homebrew/bin/whisper-cli` 通常是指向 `../Cellar/whisper-cpp/<version>/bin/whisper-cli` 的**符号链接**，因此绝不能像 ZIP 审查那样拒绝 symlink 本身，只要求解析目标为非符号链接语义下的普通文件（`metadata` 已跟随链接，`is_file()` 即普通文件）；同时**保留候选路径本身**（`/opt/homebrew/bin/whisper-cli`）写入配置而不 canonicalize 成 `Cellar/<version>` 版本目录路径，避免 `brew upgrade` 后旧版本目录被清理导致配置失效。
  2. **可执行权限**：Unix 下 `std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0`（非 Unix 平台仅检查 `is_file()` 供跨平台单元测试调用纯函数，UI 按钮本身只在 macOS 编译）。
  3. **有界超时 `--help` 探测**：`std::process::Command::new(candidate).arg("--help").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())`（输出重定向到 `null` 防止 `--help` 输出超管道容量时撑满死锁，也避免捕获大输出）。`spawn()` 成功后以 20ms 间隔循环 `child.try_wait()`：正常退出则要求 `status.success()`（退出码 0）；超过 `probe_timeout` 未退出则立即 `let _ = child.kill(); let _ = child.wait();` 收割子进程并记「`--help` 探测超时已终止」；每次循环检查 `cancel_flag`（若调用方取消同样 kill+wait 后返回）。命中第一个通过全部检查的候选立即返回。
- `AppState` 新增 `pub homebrew_whisper_detecting: bool` 与 `AppEvent::HomebrewWhisperDetectFinished { bin_path: Option<PathBuf>, message: String }`（以及进行中复用 `asr_install_notice` 或独立 `homebrew_detect_notice` 展示结果）。`detect_homebrew_whisper_cli(&mut self)`：
  - 重入守卫 `if self.homebrew_whisper_detecting { return; }`；置 `true` 并清空旧提示；`self.runtime.spawn` 包裹 `tokio::task::spawn_blocking` 调用 `probe_whisper_cli_candidates`（使用默认两候选与 3 秒超时；为单测提供内部可注入候选列表与超时的变体方法），命中后在同一 `spawn_blocking` 内调用 `english_ai::update_config_toml` 执行**根 table 闭包**（闭包开头安全取/建 `ai` 子表可变引用）：写入 `ai["whisper_cpp_bin"] = 命中路径字符串`；随后检查**闭包内刚读到的磁盘最新** `ai["whisper_cpp_model"]`——若已存在非空字符串则原样保留；若缺失/为空则检查 `<asr_root>/models/<selected_tier 模型文件名>` 是否为存在的普通文件，是则写入该托管模型绝对路径，否则不写模型键（闭包外拼好消息说明「已写入二进制路径，请继续下载所选模型档位以补齐模型路径」）。配置补丁成功后再在事件里回传实际生效的 `whisper_cpp_model`。
  - `state.rs` 处理 `HomebrewWhisperDetectFinished`：复位 `homebrew_whisper_detecting = false`，若 `ok`（`bin_path` 为 `Some` 且配置已写入）则 `AiConfig::load_with_sources` 重读配置与来源、`AiClient::from_config` 重建 `self.ai`（立即本地离线转写，无需重启）、同步 `settings_draft.whisper_cpp_bin_edit` 与（若写入/更新了模型路径）`settings_draft.whisper_cpp_model_edit`、`self.ai_config` / `ai_config_sources`，显示成功 toast/Alert 并写 `AppLogger`；未命中或写配置失败保持 `config.toml` 和内存配置原样，显示包含候选诊断与 `brew install whisper-cpp` 指引的警告信息。
- UI（`growth_settings.rs`）：用独立 `#[cfg(target_os = "macos")]` 辅助函数（或块）渲染 `Button::new("自动检测 Homebrew whisper-cli").key("set-detect-homebrew-whisper")`，`disabled(s.homebrew_whisper_detecting || s.asr_installing)`，检测中显示 loading 文案与禁止重复点击；非 macOS 编译目标不生成该 key。按钮下方固定说明：「按序检测 /opt/homebrew/bin/whisper-cli 与 /usr/local/bin/whisper-cli，写入 config.toml 立即生效；路径不会进入数据库或备份。」

## Risks / Trade-offs

- [实施者图省事用猜测/网络二手哈希填入 tiny/small SHA-256 常量导致下载永远失败或安全风险] → 在 `tasks.md` 1.1 把「真实下载钉死 commit URL → 核对精确字节与 `b"lmgg"` → 实算 SHA-256 并与 HF LFS `oid` 双向核对 → 删除临时下载物 → 写入常量」列为前置硬步骤，并加常量格式与 URL/字节一致性单测；在代码评审中核对三常量齐全。
- [Windows/Linux 切档仍下载一遍约 8–9.5 MB 二进制包或用户误以为旧模型会被删] → 保留完整包默认管线以复用既有修复语义，多下不到 10 MB 成本很小（模型本身 74–465 MB）；UI 文案写明「旧模型文件保留在 assets/asr/models 不自动删除，仅切换当前使用路径」，并在 Risks 中记录多档位并存最大磁盘占用约 710 MB（77.7 + 148.0 + 487.6 MB 模型本体 ≈ 713 MB 十进制 / 680 MiB，加 bin 约 17 MB）。
- [`whisper-small` 在弱 CPU 上推理超过 300 秒仍可能超时] → 300 秒只是友好建议而非上限承诺；超时已有 `ai-and-asr-client` 契约保证强杀子进程、不遗留孤儿进程，跟读页超时回落到平静的离线自评，用户仍可手动调大超时秒数。
- [本提案若改动 `save_and_test_ai_config` 的同步落盘时序或为配置另建一把锁，既会打破 `v2_settings_and_export.rs` 同步磁盘断言测试，又会让两把锁形同虚设] → 明确不改 `save_and_test_ai_config` 的同步 `save_ai_settings_to_file` 落盘契约与测试断言时机；本提案所有新配置写盘入口（`patch_whisper_model_in_config`、Homebrew、建议超时写入）全部走 PR #4 同一个 `update_config_toml`（同一把锁），并在任务 3.4 加跨入口并发不丢键测试与 PR #4 `config_atomic_tests` 回归门禁。
- [macOS Homebrew 探测的子进程 `--help` 在异常环境下挂起或退出码非 0] → 固定 3 秒硬超时 + `kill()`/`wait()` 收割 + `stdin/stdout/stderr` 全部 `Stdio::null()` 防管道死锁；非 0 退出视为不可用并尝试下一候选，全部失败不改配置；若个别 Homebrew 版本 `--help` 返回非 0 导致误判，重访信号是用户反馈误报时改为「超时内正常退出（或输出含 usage 标识）即通过」并补实测。
- [Homebrew 自动检测覆盖用户当前已生效的自定义 `whisper_cpp_bin`] → 按钮是用户显式点击才执行；成功提示明确写出新写入的路径。为降低误点风险，按钮文案保持「自动检测 Homebrew whisper-cli」并放在本地二进制输入框下方而非自动触发，绝不在启动时静默检测并改写配置。
- [同时点击「下载并应用档位」与「保存配置」时表单里旧的 `whisper_cpp_model_edit` 晚于安装完成保存，把刚写入的模型路径覆盖回旧草稿路径] → 安装完成事件（`AsrInstallFinished`）与 Homebrew 完成事件都会同步刷新 `settings_draft` 对应 `TextEdit`；若用户在安装期间手动编辑了草稿，给草稿文本框编辑计数或提示「安装完成后已更新模型路径，如需保留手填路径请重新保存」——简单拍板：安装期间（`asr_installing` 为 `true`）禁用 `set-whisper-cpp-model` 与「仅保存配置」按钮（加入现有 `disabled` 条件），从 UI 上消除并发反向覆盖窗口，剩余非 UI 竞态由 `update_config_toml` 锁内串行化保证不丢 `api_key` 等其它键。

## Migration Plan

1. **代码与常量落地（无数据库迁移）**：前置依赖第二批 BUG-4 [PR #4](https://github.com/GrenAnHao/Engez/pull/4) 先合入 `main`（提供 `update_config_toml`、`save_ai_settings_to_file` 与共享锁），随后落 `english-storage` 档位表与实测三常量（任务 1.1）与 `english-ai` 单键封装 `patch_whisper_model_in_config`（任务 2.1），再接 `english-app` 编排、事件与 UI（任务 3.x、4.x）。旧用户升级后 `selected_whisper_model_tier` 按现有 `whisper_cpp_model` 推断：原来一键装过 `base` 的仍为 `base`，行为与今天完全一致；自定义路径用户不会被自动改写。
2. **配置兼容与回滚**：`config.toml` 格式不新增必需键，不改动 `whisper_cpp_bin`/`whisper_cpp_model`/`whisper_timeout_secs` 的键名和类型。每次写入由 PR #4 的 `update_config_toml` 统一执行同目录临时文件写入与原子替换（Unix 直接 `rename`，Windows 走带回滚保护的临时备份改名替换）；若应用回滚到旧版本二进制，旧版本照常读取 `config.toml` 中的 `whisper_cpp_model` 绝对路径（包括 `ggml-tiny.en.bin` 或 `ggml-small.en.bin`），`whisper-cli v1.9.2` 同样支持这三种 ggml 模型，无需迁移配置。若需人工撤销一次档位切换，用户在模型路径输入框改回原模型文件路径（如 `<data_dir>/assets/asr/models/ggml-base.en.bin`）并保存即可（旧模型文件默认保留未删）。
3. **验证与上线门禁**：实施阶段先跑 `english-storage`、`english-ai`、`english-app` 相关定向测试（mock HTTP/脚本/假 ggml 魔数字节，测试套件不依赖外网与真实模型下载），再跑 `cargo test --workspace`、依赖边界检查、三个 Agent Notes 校验脚本与 `openspec validate add-offline-whisper-model-tiers --type change --strict --no-interactive`。规划文件本身不修改 `openspec/specs/` 主规格，归档同步时再合并 delta。
