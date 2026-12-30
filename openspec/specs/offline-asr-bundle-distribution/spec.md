# offline-asr-bundle-distribution Specification

## Purpose

定义离线 `whisper.cpp` 命令行二进制包与多档 `ggml` 语音模型（`tiny` / `base` / `small`）的一键下载、官方版本与 SHA-256 钉死校验、进度与取消、隔离暂存与整目录原子交换回滚、GGML 魔数验证、macOS Homebrew 有界自动探测、自定义路径与超时不静默改写保护、写入 `config.toml` 即时生效及机器路径与数据库/备份严格隔离的系统行为契约。

## Requirements

### Requirement: Verified offline whisper.cpp binary download and staged atomic bundle swap
应用 SHALL 在设置中提供「一键下载离线语音转写组件」入口，通过后台任务把官方正式版 `ggml-org/whisper.cpp` `v1.9.2` 二进制包下载并安装到 `<data_dir>/assets/asr/bin/`：Windows 使用 `whisper-bin-x64.zip`（`8,194,445` 字节），Linux x64 使用 `whisper-bin-ubuntu-x64.tar.gz`（`9,497,583` 字节）。下载 MUST 用 `english-ai` 流式下载器（进度、取消、字节上限、失败清临时文件），并核对钉死的 SHA-256 与精确字节数。解压与安全安装 MUST 在 `english-storage` 完成（`english-app` `src` 不得直接调用 `reqwest` 或 `zip`），拒绝路径穿越，只提取主程序与依赖库到独立 staging 目录。

#### Scenario: Binary archive verified by SHA and installed via staged atomic directory swap
- **WHEN** 后台下载完成且压缩包 SHA-256 与字节数匹配（或测试注入匹配的预期哈希），`english-storage` 在 staging 中提取主程序与库文件并完成提交
- **THEN** `<data_dir>/assets/asr/bin/` 下存在非空的 `whisper-cli.exe`（Windows）或 `whisper-cli`（Linux）及所需依赖库文件，staging 与 `.prev` 临时目录已清理；若 staging 准备或交换失败，原 `bin/` 目录完整保留

#### Scenario: Hash mismatch or archive without executable never replaces existing binary directory
- **WHEN** 二进制压缩包 SHA-256 不符、大小不符、含路径穿越条目或解压后缺少非空 `whisper-cli` 主程序
- **THEN** 安装返回明确错误，`<data_dir>/assets/asr/bin/` 下原有文件不被修改或删除，临时文件全部清理

### Requirement: Verified ggml model download and integrity-checked atomic replacement
系统 SHALL 支持 `tiny`、`base`（默认）、`small` 三档官方英文 `ggml` 模型，均钉死于 HuggingFace `ggerganov/whisper.cpp` 提交 `5359861c739e955e79d9a303bcbc70fb988958b1`（`ggml-tiny.en.bin` `77,704,715`B、`ggml-base.en.bin` `147,964,211`B、`ggml-small.en.bin` `487,614,201`B），每档 MUST 钉死官方实测 SHA-256。安装前 MUST 校验字节数、SHA-256 与首 4 字节 `b"lmgg"` 魔数，全通过后才原子替换 `<data_dir>/assets/asr/models/<文件名>`，不删其它档位模型。

#### Scenario: Model integrity and magic verified before atomic rename into assets/asr/models
- **WHEN** 默认 `base` 档模型下载完成且实际字节数、SHA-256 与头部 `b"lmgg"` 魔数均匹配预期（或测试注入匹配的预期哈希与字节数）
- **THEN** `<data_dir>/assets/asr/models/ggml-base.en.bin` 原子替换为新模型且内容字节与下载模型一致，不残留临时模型文件

#### Scenario: Wrong model size, hash or non-ggml magic leaves old model bytes intact
- **WHEN** 任一档位下载得到的模型文件字节数与预期不符、SHA-256 不符或首 4 字节不是 `b"lmgg"`（例如返回的是 HTML 错误页）
- **THEN** 模型安装返回错误，目标路径已有旧模型文件逐字节保持原样、配置文件中的既有模型路径不变，且候选临时文件被删除

#### Scenario: Selecting tiny or small installs its own pinned model without deleting base
- **WHEN** 用户显式选择 `tiny` 或 `small` 档位并触发下载应用，且对应官方模型（或测试注入包）的字节数、SHA-256 与 `b"lmgg"` 魔数全部匹配
- **THEN** 校验通过后 `<data_dir>/assets/asr/models/` 下出现对应档位文件名的完整模型（`ggml-tiny.en.bin` 或 `ggml-small.en.bin`），已有 `ggml-base.en.bin` 不被删除或改写，且配置中的模型路径指向新落盘模型

### Requirement: Offline ASR cancellation and config-only machine path isolation
任一档位模型下载安装（完整包或仅模型）、二进制下载与 Homebrew 检测过程中，用户 MUST 能点击「取消离线转写下载」通过原子取消标志立即中断，取消或失败后移除部分下载临时文件与未提交临时产物，安装中状态复位（`asr_installing = false`）。写入的 `whisper_cpp_bin`、`whisper_cpp_model` 机器绝对路径 MUST 仅通过加锁原子更新写入 `<data_dir>/config.toml` 的 `[ai]` 表（保留 `api_key`、`base_url`、自定义键与 `[audio]` 节）和内存配置，MUST NOT 写入 SQLite 或出现在导出的 JSON / ZIP 备份 `backup.json` 中。Unix 下运行本地 whisper 子进程时 SHALL 把其二进制目录加入子进程 `LD_LIBRARY_PATH`（不改父进程环境）。

#### Scenario: Cancelling mid-download cleans partial artifacts and resets state
- **WHEN** 在慢速大模型（如 `small` 档位）下载进行中途触发取消方法
- **THEN** 后台任务在数秒内停止并复位安装中状态（`asr_installing = false`），界面显示已取消且原词典/配置路径不受影响，安装临时目录中无残留 `.tmp`/`.download` 部分文件

#### Scenario: Installed ASR paths appear in config.toml but never in database or exported backups
- **WHEN** 通过任一档位安装或 Homebrew 自动检测成功配置离线 ASR 后，导出用户 JSON 备份与完整 ZIP 备份（读取 zip 内 `backup.json` 文本），并检查 `config.toml` 与 SQLite 各表
- **THEN** `config.toml` 的 `[ai]` 段含有正确的 `whisper_cpp_bin` 和/或 `whisper_cpp_model` 且原 `api_key` 与其他节完整保留
- **AND** JSON 备份字符串与 ZIP 内 `backup.json` 均不含这些机器绝对路径字符串、不含 `whisper_cpp_bin` 或 `whisper_cpp_model` 键名，SQLite 表中也不存这些路径

#### Scenario: Concurrent settings save and background path patch do not clobber unrelated keys
- **WHEN** 设置页保存 AI 配置与后台模型档位安装收尾/Homebrew 路径写入并发发生
- **THEN** 两次写入串行执行且都基于磁盘最新 `config.toml` 做字段级原子更新，最终文件中 `api_key`、`[audio]` 与自定义键均不丢失，也不因解析异常把原配置清空为默认值

### Requirement: Explicit model tier selection and custom model path protection
设置页 SHALL 提供本地离线识别模型档位选择（`tiny` / `base` / `small`，默认 `base`），与远端 API 的 Whisper 模型名输入框清晰区分。用户手动填写自定义模型路径并保存、或仅在下拉框中切换查看档位而未触发下载应用时，系统 MUST NOT 改写 `config.toml` 中已有的自定义 `whisper_cpp_model` 路径。只有用户显式触发「下载并应用所选档位」且安装与校验全部成功后，系统才将 `config.toml` 的 `whisper_cpp_model` 更新为该档位托管模型绝对路径；按钮旁 UI 文案 MUST 事先明确说明显式切档会改变托管模型路径。取消或失败时 MUST 保持原配置模型路径逐字不变。

#### Scenario: Browsing tiers or saving custom model path never overwrites custom path
- **WHEN** 用户在模型路径输入框填入自定义路径 `/custom/models/my-model.bin`（含保存配置）或在档位下拉中来回选择 `tiny`/`small` 而未点击下载应用
- **THEN** `config.toml` 中 `whisper_cpp_model` 保持为 `/custom/models/my-model.bin` 不被覆盖，界面说明提示当前存在自定义模型路径

#### Scenario: Explicit apply of selected tier updates managed model path only on success
- **WHEN** 用户当前模型路径为自定义路径，显式选择 `tiny` 档位并点击下载应用，后台校验通过并完成安装（另一次对照运行中用户中途取消）
- **THEN** 成功运行时 `config.toml` 的 `whisper_cpp_model` 更新为 `<data_dir>/assets/asr/models/ggml-tiny.en.bin` 绝对路径并立即用于后续本地转写、界面路径框同步刷新
- **AND** 取消运行时 `config.toml` 中的自定义模型路径逐字保持不变且无部分模型残留

### Requirement: Whisper transcription timeout is never silently modified by tier switching
切换或安装模型档位（包括 `small`）时，系统 MUST NOT 自动改写 `config.toml` 中已有的 `whisper_timeout_secs` 或把内存默认超时静默落盘。当选择/应用 `small` 档位且当前有效本地转写超时小于建议值 `300` 秒时，界面 SHALL 显示非阻塞建议提示：对已由用户自定义（配置文件显式设置或环境变量设置）的超时只给文字建议而绝不代为改写；仅对未自定义（使用默认值 180 秒）的情况提供「采用建议超时 300 秒」显式确认入口，用户点击后才把 `300` 写入 `config.toml` 并热生效。

#### Scenario: User-customized timeout in config file is preserved on small tier
- **WHEN** 用户在 `config.toml` 中显式配置了 `whisper_timeout_secs = 120` 后选择并应用 `small` 档位安装成功
- **THEN** `config.toml` 中 `whisper_timeout_secs` 仍为 `120` 不被修改，本地转写配置热重载后仍读取 `120`，界面展示建议调高至 ≥300 秒的文字提示

#### Scenario: Default timeout shows suggestion and only explicit confirmation writes 300
- **WHEN** 用户从未设置过 `whisper_timeout_secs`（有效值来自默认 `180`），选择 `small` 档位并安装成功，随后点击「采用建议超时 300 秒」按钮
- **THEN** 安装刚完成但尚未点击按钮时 `config.toml` 不含 `whisper_timeout_secs` 键且有效值仍为 `180`，同时界面显示建议提示与确认按钮
- **AND** 点击按钮后 `config.toml` 的 `[ai]` 段写入 `whisper_timeout_secs = 300`，界面超时输入框与有效转写配置同步更新为 `300` 且原 `api_key` 不变

#### Scenario: Environment-variable timeout override is never written to config file
- **WHEN** 环境变量 `ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS=150` 生效时用户选择 `small` 档位并应用
- **THEN** 界面提示环境变量正在覆盖超时并建议 ≥300 秒，安装流程与建议提示均不向 `config.toml` 写入 `whisper_timeout_secs` 键

### Requirement: macOS Homebrew whisper-cli bounded auto-detection
macOS 设置页 SHALL 提供「自动检测 Homebrew whisper-cli」按钮（非 macOS 不渲染）。点击后 MUST 在后台按序检测 `/opt/homebrew/bin/whisper-cli` 与 `/usr/local/bin/whisper-cli`，校验解析后为普通文件（允许指向 Cellar 的符号链接，但保留稳定候选路径）、有执行权限且在默认 3 秒有界超时内 `--help` 退出码为 0；超时或取消 MUST 强杀并回收子进程，全程非阻塞 UI 并防重入。命中后仅加锁原子更新 `config.toml` 的 `whisper_cpp_bin` 并热生效，保留原非空模型路径；模型路径为空且所选托管模型已安装时一并补上，未安装时不写不存在路径并提示下载模型。未命中时不改配置并给出 Homebrew 安装指引。

#### Scenario: Homebrew binary detected and written without clobbering existing model path
- **WHEN** 在 macOS 上 `/opt/homebrew/bin/whisper-cli` 为指向可执行文件的符号链接且 `--help` 在超时内退出码为 0，`config.toml` 已有非空模型路径与 `api_key`
- **THEN** 后台检测写入 `whisper_cpp_bin` 为该候选稳定路径，`config.toml` 中原模型路径与 `api_key` 保持不变，内存 `AiClient` 无需重启即切换到本地离线转写

#### Scenario: Missing or hanging candidates do not alter config or leak processes
- **WHEN** 第一个候选 `--help` 挂起超过探测超时、第二个候选不存在或退出码非 0，用户点击自动检测
- **THEN** 挂起子进程被终止并回收，检测结束后进行中状态复位，`config.toml` 与当前内存 `whisper_cpp_bin` 均保持原值不变，界面提示各候选失败原因与 `brew install whisper-cpp` 安装指引

#### Scenario: Detected binary fills missing model path from installed managed tier model
- **WHEN** 在 macOS 上检测命中 Homebrew 二进制，当前 `config.toml` 未设置 `whisper_cpp_model`，而所选档位对应的托管模型文件已在 `<data_dir>/assets/asr/models/` 中存在
- **THEN** 同一次原子配置更新同时写入 `whisper_cpp_bin` 与该已存在的托管模型 `whisper_cpp_model` 路径，两者均不出现在 SQLite 或备份 JSON 中
