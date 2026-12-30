# Proposal

## Why

公开问题反馈 [GrenAnHao/Engez#2](https://github.com/GrenAnHao/Engez/issues/2) 反映了离线语音识别在易用性与平台适配上的缺口：当前设置页一键安装只钉死单一 `ggml-base.en.bin` 模型，低配 CPU 用户嫌慢、追求准确率的用户又无法选更大模型；`ggml-small` 档在本机 CPU 上推理更慢，默认 180 秒本地转写超时容易误伤，但静默改动用户超时配置又会破坏用户预期。同时 macOS 因上游 `v1.9.2` 不提供命令行预编译包而无法一键装二进制，通过 Homebrew 装好 `whisper-cpp` 后仍需手动查找并填写 `whisper-cli` 路径，且配置写入存在多入口并发覆盖风险。

## What Changes

- 设置页本地 `whisper.cpp` 区域新增「离线识别模型档位」选择（`tiny` / `base` / `small`，默认 `base`），全部钉死 HuggingFace `ggerganov/whisper.cpp` 不可变提交 `5359861c739e955e79d9a303bcbc70fb988958b1` 的官方英文模型（与现有 `WHISPER_MODEL_URL` 同域名、同仓库、同 commit，模型不在 GitHub release asset 中）：
  - `tiny`：`ggml-tiny.en.bin`，精确 `77,704,715` 字节（约 74.1 MiB / 77.7 MB），SHA-256 待实施时实测填入源码常量。
  - `base`（默认）：`ggml-base.en.bin`，精确 `147,964,211` 字节（约 141.1 MiB），SHA-256 沿用已实测的 `a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002`。
  - `small`：`ggml-small.en.bin`，精确 `487,614,201` 字节（约 465.0 MiB），SHA-256 待实施时实测填入源码常量。
- 切换档位安装复用现有一键安装的下载/SHA-256/精确字节数/GGML 魔数 `b"lmgg"`/staging 或同目录临时文件 `.prev` 原子替换/取消清理/config-only 写路径管线；支持在已具备本地二进制（含 macOS Homebrew）时仅下载安装所选档位模型，二进制包与模型常量来源不混用。旧档位已落盘的模型文件默认保留不自动删除。
- 明确自定义路径与显式切档边界：用户手填 `whisper_cpp_model` 并保存、或仅浏览档位下拉时绝不覆盖其路径；只有用户显式选择档位并点击下载/应用所选档位且安装成功后，才把本地配置模型路径改为对应托管模型绝对路径，UI 在按钮旁与完成提示中明确说明这一点；取消或失败保持原 `config.toml` 路径逐字不变。
- `whisper_timeout_secs` 防误伤但不静默篡改：任何切档/安装都绝不自动改写该值；当 `small` 档位下当前有效超时小于 300 秒时展示非阻塞建议提示（建议 ≥300 秒），提供「应用建议值 300 秒」按钮供用户显式确认后写入（环境变量覆盖时不写文件并说明环境变量优先）。
- macOS（`#[cfg(target_os = "macos")]`）设置页新增「自动检测 Homebrew whisper-cli」按钮：后台按序检测 `/opt/homebrew/bin/whisper-cli`、`/usr/local/bin/whisper-cli` 的普通文件/可执行权限与有界超时 `--help` 子进程探测，命中后仅加锁原子更新 `config.toml` 的 `whisper_cpp_bin`（保留已有非空模型路径、`api_key` 等其它键与 `[audio]` 节，模型路径为空且托管模型已安装时一并补上），立即重载内存配置与客户端；未命中不改配置并给出 `brew install whisper-cpp` 指引。
- 直接复用第二批 BUG-4（并行 [PR #4](https://github.com/GrenAnHao/Engez/pull/4)）在 `english-ai` 已落地的进程内加锁原子配置更新入口 `english_ai::update_config_toml`（进程级共享锁、根 table 闭包、`0o600` 临时文件原子替换、损坏 TOML 拒绝覆盖）与 `AiConfig::save_ai_settings_to_file` 字段所有权写入：本变更只在其之上新增 `patch_whisper_model_in_config` 单键便捷封装，不重复自建 `update_config_toml`（绝不另建第二把互斥锁），也不改动 PR #4 保留同步写 TOML 的 `save_and_test_ai_config` 落盘契约；前置要求 PR #4 先合入 `main`。
- 所有下载、SHA 校验、文件安装、子进程 `--help` 探测与配置落盘均在后台任务 / `spawn_blocking` 执行并经 `AppEvent` 回传，安装与检测全程显示进度/loading 且可防重入，UI 线程零阻塞；机器绝对路径仍只进 `config.toml`，绝不进 SQLite 或 JSON/ZIP 备份。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `offline-asr-bundle-distribution`: 扩展 `ggml` 模型下载校验与原子替换契约以支持钉死的 `tiny/base/small` 三档模型及显式切档语义；扩展取消与配置路径隔离契约以覆盖切档、加锁原子配置更新与 macOS Homebrew 二进制自动检测；新增档位选择不覆盖自定义路径、超时建议不静默篡改用户配置、macOS Homebrew 检测的行为要求。

## Impact

- `crates/storage`：`crates/storage/src/asr_install.rs` 新增模型档位枚举/目录表（各档 `model_file_name`、`model_url`、`model_sha256`、`model_bytes`；保留 `WHISPER_MODEL_URL`/`WHISPER_MODEL_FILENAME`/`WHISPER_MODEL_SHA256`/`WHISPER_MODEL_BYTES` 作为 `base` 默认常量以免破坏既有引用）及 Homebrew 候选 `whisper-cli` 纯阻塞探测辅助函数（普通文件/Unix 可执行位/有界 `--help` 超时强杀收割）；`crates/storage/src/lib.rs` 同步导出；`english-storage` 保持 `#![forbid(unsafe_code)]` 且不依赖 `rune`/`antd-rune`。
- `crates/ai`：复用 PR #4 已落地的 `update_config_toml` / `save_ai_settings_to_file` / 锁内 `patch_whisper_paths_in_config`（同一进程级共享锁），仅在 `crates/ai/src/config.rs` 与 `crates/ai/src/lib.rs` 新增并导出单键便捷封装 `patch_whisper_model_in_config`（内部委托 `update_config_toml`）；`whisper_timeout_secs` 默认值 180 秒与 `AiConfigSources` 来源追踪（`Env`/`File`/`Default`）语义不变。
- `crates/app`：`crates/app/src/asr_manager.rs` 增加档位化官方 options 构造与「仅模型档位」安装路径（复用 `download_to_file_with_progress` 与 `install_verified_whisper_model`、同一取消标志与临时文件清理），新增 Homebrew 后台检测与建议超时写入方法与对应 `AppEvent`；`crates/app/src/state.rs` 增加 `selected_whisper_model_tier`、Homebrew 检测 loading 状态与超时建议提示状态并在事件回传时同步 `settings_draft` 与重载 `AiClient`；`crates/app/src/ecdict_manager.rs` 的 `save_and_test_ai_config` 配置落盘沿用 PR #4 已加锁原子化的 `AiConfig::save_ai_settings_to_file`（保持本地 TOML 同步落盘契约，按 dirty/基线只写需要写的 `api_key` 与 whisper 路径草稿），安装收尾与建议超时后台写盘统一走 `update_config_toml`；`crates/app/src/views/growth_settings.rs` 增加档位 `Select`、应用切档说明、`small` 超时建议条（含应用按钮）与 macOS 专属 Homebrew 检测按钮。
- 测试与文档：`crates/storage/tests/storage_asr_install.rs`、`crates/ai/tests/asr_config_patch_tests.rs`、`crates/app/tests/v11_offline_asr_install.rs`、`crates/app/tests/v2_settings_and_export.rs` 增补测试；实施阶段原地同步既有离线 ASR Agent Note（含落实其「模型档位」重访信号）并跑三个笔记校验脚本、`openspec validate --strict` 与 `cargo test --workspace`。不修改 `SCHEMA_VERSION`、SQLite 表结构或备份格式，无新增第三方 crate 依赖。
