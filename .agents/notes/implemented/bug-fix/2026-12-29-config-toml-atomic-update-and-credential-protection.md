# Agent Note: config.toml 共享锁原子更新、解析失败拒绝覆盖与凭据落盘保护契约

Status: implemented

## Problem

`config.toml` 同时存 AI 凭据（`[ai].api_key`）、本地转写配置与机器本地麦克风偏好（`[audio].input_device_id`），但此前存在三路跨线程并发读改写（优化报告 BUG-4）：

1. **多路无锁读改写 + 非原子直写 + 解析失败静默清空**：
   - 保存 AI 设置 `save_and_test_ai_config` 在 UI 回调同步调 `AiConfig::save_to_file`；切麦克风 `select_audio_input_device` 在 `spawn_blocking` 调 `paths::save_input_device_id`；离线 ASR 安装完成在后台调 `patch_whisper_paths_in_config`。
   - `save_to_file` 与 `save_input_device_id` 都是 `toml::from_str(...).ok()...unwrap_or_default()` 后 `std::fs::write` 直接截断写最终文件：一方截断途中被另一方读到半截 TOML → 解析失败被当空表 → 写出只剩自己那一小节，**永久抹掉文件里的 `api_key`、`[audio]` 等其他全部配置**。`patch_whisper_paths_in_config` 虽走临时文件 rename，但同样无锁、`unwrap_or_default()`，且先把旧文件 rename 成 `.config-prev-*.toml` 再 rename 新文件——**两步之间 `config.toml` 短暂不存在**。
2. **字段所有权互相覆盖与假成功提示**：`save_to_file` 把草稿里的 `whisper_cpp_bin`/`whisper_cpp_model` 一并写回，在 ASR 已落盘但 UI 草稿尚未刷新的窗口点保存会把新装路径覆盖回旧值/空值；`select_audio_input_device` 用 `let _ =` 忽略写盘结果并在 `spawn` 前直接弹「已切换麦克风」成功提示，写失败界面仍显示成功。设置页 `test_status` 在保存失败与导入状态猜测间也可能混淆。
3. **凭据与权限面**：
   - 环境变量提供的 API Key（`ENGLISH_STUDIO_AI_API_KEY`/`DEEPSEEK_API_KEY`/`OPENAI_API_KEY`）经 `load_with_sources` 装进 `SettingsDraft.api_key_edit`（`TextEdit::new(&cfg.api_key)`），用户只改模型或超时保存就会把 env 里的明文密钥写进 `config.toml`——违背既有 [离线 Whisper 一键安装笔记](../feature/2026-12-28-offline-whisper-bundle-verified-install-and-config-only-paths.md) 拒绝方案的理由。
   - Unix 下文件从创建起不设 `0600`（常见 umask `022` 得 `0644`，同机其他用户可读明文 key）；临时文件 rename 会把用户手动 `chmod 600` 过的权限重置回 umask；崩溃残留 `.config-prev-*.toml` 含明文 key 且无任何清理。`AiConfig` 与 `SettingsDraft` 派生 `Debug` 含明文 `api_key`/`api_key_edit`。

## Decision

1. **唯一入口 `english_ai::update_config_toml`（`crates/ai/src/config.rs`，从 `english_ai` 根导出）**：
   - 签名 `pub fn update_config_toml<F>(config_path: &Path, update: F) -> english_ai::Result<()>`（`F: FnOnce(&mut toml::map::Map<String, toml::Value>) -> english_ai::Result<()>`）。
   - **进程级共享 `Mutex<()>`**：`static CONFIG_LOCK: OnceLock<Mutex<()>>`，`lock().unwrap_or_else(|e| e.into_inner())` 抗 poison（闭包 panic 展开后后续保存仍能正常获取锁）——「读文件 → TOML 解析校验 → 执行闭包 → 序列化 → 写唯一临时文件 → `sync_all` → 原子替换」全程在锁内串行执行。
   - **解析失败绝不覆盖原文件**：文件存在且非空白（`raw.trim()` 非空）时，`toml::from_str::<Value>` 必须成功且根为 `Value::Table`；解析报错或根非 table 立即返回 `Err(AiError::Io("config.toml 解析失败，拒绝覆盖原文件：…"))`，不写临时文件、不改原文件字节。文件不存在或纯空白才以空表起步（仅文件不存在时建父目录）。闭包返回 `Err` 或 panic 也绝不写盘。
   - **原子写与 `0600`**：同目录唯一临时名 `.config-tmp-<pid>-<nanos>-<counter>.toml`（`AtomicU64` 计数器防同纳秒撞名），`OpenOptions::create_new(true)` + Unix `OpenOptionsExt::mode(0o600)` 创建，`write_all` 后 `sync_all()` 并关闭；Unix 上 rename 前显式 `set_permissions(0o600)`（覆盖宽松 umask，旧 `0644` 升级后也变 `0600`）。
     - Unix：直接 `std::fs::rename(&tmp, config_path)` 一步原子替换目标（无 `.prev` 中转、无「config 不存在」窗口），rename 后尽力 `sync_all` 父目录（失败忽略）；rename 失败只清理临时文件。
     - Windows：先直接 `rename(&tmp, config_path)`；失败且目标存在时才把旧文件 rename 到唯一 `.config-prev-<pid>-<nanos>-<counter>.toml` 再 rename 临时文件，成功删 `prev`，第二步失败尽力把 `prev` 恢复回 `config_path`、清理 `tmp` 后报错（绝不留无配置状态、绝不删唯一有效旧副本）。
   - **陈旧临时文件清理**：进程首次进入 `update_config_toml` 时经 `static CLEANUP_ONCE: Once` 清理一次配置目录里名字以 `.config-prev-` 或 `.config-tmp-` 开头且以 `.toml` 结尾、且 `modified` 距今 **超过 24 小时**的文件（只删陈旧文件，不碰其他运行中实例正在写的近期临时文件，IO 错误静默忽略）。
2. **按字段所有权选择写入范围**：
   - `AiConfig::save_ai_settings_to_file(&self, config_path, write_api_key: bool, write_whisper_paths: bool)`（`crates/ai`）：始终更新 `base_url`/`chat_path`/`model`/`whisper_model`/`timeout_secs`/`whisper_timeout_secs`（沿用原 `save_to_file` 的 trim/空值规则）；仅当 `write_api_key=true` 时才写/删 `api_key`；仅当 `write_whisper_paths=true` 时才写/删 `whisper_cpp_bin`/`whisper_cpp_model`；为 `false` 时对应键完全不动。
   - 既有 `AiConfig::save_to_file` 保留签名与「全量写 `[ai]` 字段」语义（兼容直接调用方），内部委托 `save_ai_settings_to_file(..., true, true)` 走 `update_config_toml`；doc 明确 UI 设置页保存优先用 `save_ai_settings_to_file`。
   - `patch_whisper_paths_in_config` 改为 `update_config_toml` 闭包只改 `whisper_cpp_bin`/`whisper_cpp_model` 两键（删掉旧的无锁两步 rename 实现）。
   - `paths::save_input_device_id`（`crates/app/src/paths.rs`）改为 `english_ai::update_config_toml` 闭包只改 `[audio].input_device_id`（保留原 `None`/空白时删键且 `audio` 表变空则移除空 `audio` 节的规则），`AiError` 映射为 `io::Error`（含「解析失败」用 `ErrorKind::InvalidData`，其余 `ErrorKind::Other` 经 `io::Error::other`）。
3. **设置页草稿脏标志与环境变量 key 保护（`SettingsDraft` 在 `crates/app/src/settings/mod.rs`）**：
   - 新增 `pub` 字段：`api_key_dirty: bool`、`api_key_from_env: bool`、`whisper_paths_dirty: bool`、`whisper_paths_baseline: (Option<PathBuf>, Option<PathBuf>)`。`from_config` 初始化标志全 `false`、whisper 基线取传入 `cfg` 的 whisper 路径（`from_config` 本身保持原签名，兼容既有测试调用）。
   - `apply_api_key_source(&mut self, sources)`（在 `AppState::build` 构造草稿后调用）：`api_key_from_env = sources.api_key == ConfigValueSource::Env`；为 true 时把 `api_key_edit` 清空为 `""`（env 明文不放进 UI 草稿文本），`api_key_dirty=false`。
   - 设置视图（`views/growth_settings.rs`）：`set-ai-key` 的 `.on_edit` 置 `api_key_dirty = true`；当 `api_key_from_env && api_key_edit.text.trim().is_empty()` 时 placeholder 显示 `"由环境变量提供（保存不会写入文件）"`（外层 `config_field` 既有 `环境变量覆盖` 徽章不变），否则保持原 placeholder。`set-whisper-bin`（`whisper_cpp_bin_edit`）与 `set-whisper-cpp-model`（`whisper_cpp_model_edit`）的 `.on_edit` 各置 `whisper_paths_dirty = true`（注意区分远端模型名输入 `set-whisper-model`/`whisper_model_edit`，后者不改 whisper 文件路径守卫）。
   - `should_write_api_key(&self, cfg_key) = self.api_key_dirty || !self.api_key_from_env || !cfg_key.trim().is_empty()`：
     - 非 env 来源恒为 `true`（完整保留旧写/清空行为，含测试直接给 `api_key_edit` 赋值的场景）；
     - env 来源且用户未编辑（`api_key_edit` 空、`dirty=false`）为 `false` → 文件里既有 `api_key` 保留或仍缺省，绝不把 env key 写进文件；
     - env 来源下用户手动输入非空或显式清空（`dirty=true`）为 `true` → 按用户意图写/删文件 `api_key`。
   - whisper 路径写入条件：`whisper_paths_dirty || draft_paths != whisper_paths_baseline`（`current_whisper_paths()` 把 trim 文本转 `Option<PathBuf>`）。这同时满足：① 用户手动改输入框或测试程序化改 `whisper_cpp_*_edit` 能保存；② ASR 后台刚落盘新路径、草稿未动时保存聊天设置不会覆盖文件里的新路径。
   - `apply_ai_preset` 仅在填入预设默认占位 key（如 Ollama 的公开占位 `"ollama"`）时置 `api_key_dirty = true`（公开非敏感默认占位，允许落盘）。保存成功后若 `write_whisper=false`，用 `AiConfig::load_with_lookup(Some(&path), |_| None)`（纯文件值，排除 env 覆盖）把文件的最新 whisper 路径同步回 `settings_draft` 文本与 `whisper_paths_baseline` 并清 `whisper_paths_dirty`；若 `true` 则更新基线为本次草稿写入值。
   - `mark_ai_config_saved_sync`（`AiConfigSaved` 处理器调用）：刷新 `api_key_from_env`、清两个 dirty 标志，`api_key_from_env` 时清空 `api_key_edit` 保持 placeholder 提示，whisper 基线对齐当前草稿。
4. **保存流程与失败如实上报（`ecdict_manager.rs`、`state.rs`、`events.rs`）**：
   - `save_and_test_ai_config` **保持本地 `config.toml` 写入同步完成**（本地几 KB TOML 锁内原子 rename 属毫秒级轻量配置写，非 AGENTS.md 禁止的「磁盘重 IO」；且既有测试 `v2_settings_and_export` 在 `save_and_test_ai_config(false)` 后立即 `drain_events()` 同步断言磁盘文件已写入）。成功路径同步更新 `self.ai` 客户端句柄并发 `AppEvent::AiConfigSaved { config, sources }`（字段不变）；`AiConfigSaved` 处理器也同步用 `AiClient::from_config` 重建 `self.ai`（保证手动注入该事件或正常保存后 `self.ai` 与 `ai_config` 一致），保留清 TTS cooldown/notice 与成功 toast。
   - 保存失败（含 TOML 解析失败拒绝覆盖）：设 `settings_draft.test_status = AsyncStatus::Error { message: format!("写入 config.toml 失败：{e}"), retryable: false }`、写 `logger.error` 并直接 return——**不发 `AiConfigSaved`、不弹「已保存」成功 toast、不发起连接测试**。`run_test=true` 的连接测试本身保持原异步 `test_connection().await` 逻辑。
   - 麦克风切换 `select_audio_input_device`：内存切换（`selected_input_device_id` 与 `AudioController::set_input_device`）仍立即执行不阻塞音频使用；`spawn_blocking` 执行 `save_input_device_id`，按结果（含 `JoinError` 映射）发送新事件 `AppEvent::AudioInputDeviceSaveResult(Result<String, String>)`（`Ok` 为成功提示文案，`Err` 为错误原因）并 `waker()` 唤醒。`Ok` 才弹 `toast_keyed("mic-selected", Success, label)`；`Err` 写 `logger.error` 并 `messages.error("麦克风已切换，但写入 config.toml 失败：…")`（或等价可见错误提示），不再未写先报成功。
5. **脱敏 `Debug`**：`AiConfig` 手写 `Debug`（`api_key` 非空打印 `"***REDACTED***"`、空打印 `""`），`SettingsDraft` 手写 `Debug`（`api_key_edit` 非空打印 `"<redacted>"`、空打印 `""`），均不改动 `Clone`/`PartialEq` 等其他派生或字段结构。

## Alternatives considered

- **把 `save_and_test_ai_config` 写文件也挪到 `spawn_blocking` 异步执行、事件回来再刷新界面** — 最强论据是彻底消除 UI 线程任何磁盘调用；但本地几 KB TOML 原子 rename 毫秒级完成，不属于 AGENTS.md 禁止的重 IO，且既有测试 `v2_settings_and_export.rs` 在 `save_and_test_ai_config(false)` 后同步 `state.drain_events()` 立即断言 `config.toml` 已含新值与 `warmup_asr_available()` 为 true——异步落盘会直接破坏这一已落地同步契约。并发安全由共享锁 + 原子替换保障，与调用线程无关；网络连接测试维持异步不阻塞 UI。
- **把 env key 留在 `api_key_edit` 输入框里显示、只靠保存时判断「未修改就不写」** — 最强论据是用户能看到完整 key 方便复制查看；但明文 env 密钥留在 `TextEdit` 字符串与草稿结构里既增加意外落盘（如未来新增全量 `save_to_file` 调用或序列化调试）也增加界面明文暴露面。清空草稿改由 placeholder 明示「由环境变量提供（保存不会写入文件）」配合既有 `环境变量覆盖` 徽章信息同样明确且更干净。
- **直接改 `save_to_file` 去掉 whisper 参数写入或改其签名** — 最强论据是函数语义更简单、少两个布尔参数；但 `ai_v2_tests.rs` 明确断言 `save_to_file` 会写入 `whisper_cpp_bin`，且设置页本来就有手填本地 whisper 路径输入框需要合法保存。保留 `save_to_file` 兼容并新增带显式 `write_*` 开关的 `save_ai_settings_to_file` 最稳、不破坏既有契约。
- **引入 `fs2` 锁文件或额外跨进程文件锁依赖做多实例互斥** — 最强论据是同时开两个 App 实例也不会丢失读改写；但本应用默认单实例桌面使用（进程内 3 线程并发写已覆盖真实风险），额外 crate/文件锁句柄生命周期增加复杂度；而原子 rename 已保证跨进程读者永远读不到半截文件。若未来支持多开实例共享同一 `config.toml`，可基于 Rust 标准库已稳定的 `std::fs::File::lock()`（sidecar `.config.lock`）扩展锁粒度，无需引入第三方 crate。

## Consequences

- **收益**：三路并发写配置（以及后续复用的考试词书范围 `[study.exam_wordbook_scope]` 写入，见 [考试词书双范围切换与扩展例句同句审核中文译文回填](../feature/2026-12-30-exam-wordbook-scope-and-gloss-translations.md)）不再互相覆盖或读到半截文件抹掉无关节（如 API Key 被切麦克风或切词书范围写掉）；原文件 TOML 损坏时任何保存路径都拒绝覆盖并如实报错（保护用户数据不被默认空表清空）；Unix 配置文件创建与每次替换都是 `0600`，陈旧含明文 key 的 `.config-prev-*.toml` 会在首次写入时（超过 24h）清理；env 明文 key 不再因改个模型设置就落盘进 `config.toml` 或进入 Debug 文本；后台新装 ASR 路径不被设置页陈旧草稿回滚；麦克风配置写盘失败不再假报成功，用户能看到真实错误提示。
- **代价与已知上限**：进程内配置写入共享一把全局 Mutex 串行化（单次本地小 TOML 写毫秒级，无实质排队）；Windows 上在极端文件系统不支持覆盖 rename 时仍有一小段走「旧→唯一 `.prev` → 新」的两次 rename（失败自动恢复旧文件），正常 Windows 支持覆盖语义的快速路径/首次失败才回退；锁是**进程级**而非跨进程文件锁，若用户同时运行两个指向同一 `--user-dir` 的 App 实例并发改配置，原子替换仍保证不撕裂文件但跨实例「读改写」理论上仍是后写者合并其闭包变更（同一实例内所有写方 100% 无丢失；跨进程多键合并丢失上限见重访信号）。`api_key` 参数为 `true/false` 两个布尔开关参数（配合调用处变量命名可读，未再建配置 builder 结构体）。**重访信号**：当需要支持多实例同时写同一配置目录时，在 `update_config_toml` 内对同目录 sidecar `.config.lock` 增加标准库 `File::lock()` 跨进程锁；当设置页字段继续增多出现复杂组合编辑草稿时，把 `write_api_key`/`write_whisper_paths` 两个布尔收敛为 `AiSettingsSaveOptions` 结构体（选项字段枚举）以避免调用点布尔含义不明。
