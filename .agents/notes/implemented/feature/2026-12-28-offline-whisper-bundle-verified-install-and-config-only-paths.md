# Agent Note: 一键托管离线 whisper.cpp 与 ggml 模型的版本钉死、原子安装与路径隔离

Status: implemented

## Problem

语音输入链路早已支持本地 `whisper.cpp`（调用外部二进制加参数 `-m <model> -f <wav> -nt`，并已在第一批完成 180 秒超时强杀、用户取消与跟读无感知回退），但用户必须自己去 GitHub 找发布包、下载 148 MB 的 ggml 模型、解压 DLL 并手动填写两个文件路径。普通学习者很难完成这套操作，导致「离线语音识别」在设置里形同虚设。要把它做成一键下载托管，必须解决以下工程与安全难题：

1. **上游发布版本形态混乱**：查询 GitHub API（`ggml-org/whisper.cpp`，原 `ggerganov` 组织已迁移）发现最新 `v1.9.6`/`v1.9.5` 语义标签下没有任何二进制资产，而 `b5907` 等滚动构建标签虽然带预编译包却标记 `prerelease: true`（未来随时可能替换或删除滚动构建）。钉死一个滚动 prerelease 标签风险高，必须挑一个带完整预编译包的非 prerelease 正式版本并做实测哈希验证。
2. **Windows 资源与原子替换细节**：官方 Windows 包内路径是 `Release/whisper-cli.exe` 加 14 个 `.dll` 和约 20 个无关的测试/bench 可执行文件；不能把测试程序一股脑铺到用户目录，也不能逐个覆盖已存在的 `bin/` 目录导致「新 exe 配旧 DLL」的不兼容混装（且 Windows 上 `std::fs::rename` 不能覆盖已存在的文件或非空目录）。Linux 官方包是 `.tar.gz` 含版本化共享库 `libggml.so.0.18.1` 等，子进程动态加载需要能找到同级 `.so`。
3. **模型安全与错误页**：从 HuggingFace 下模型若 URL 变动或代理拦截返回 HTML 错误页，只查「文件非空」会把 HTML 当成 ggml 模型写进配置，之后每次转写都启动失败。
4. **配置安全红线**：机器绝对路径只能写入本地 `config.toml`，绝不能进入 SQLite 数据库或备份（JSON/ZIP）；而且写配置时如果用内存里已解析的 `AiConfig` 整体调 `save_to_file`，若用户的 `api_key` 来自环境变量会被无意落盘写进 `config.toml`，或者覆盖掉文件里其他字段/节。

## Decision

1. **真实下载核验并钉死的官方资产常量（全部经真实下载、SHA-256 计算与官方 API 元数据交叉核对）**：
   - **二进制版本选非预发布正式 tag `v1.9.2`（`ggml-org/whisper.cpp`，`draft=false, prerelease=false`）**（在 GitHub 最近 100 个 Release 里筛选带 `whisper-bin-x64.zip` 且 `prerelease == false` 的版本，`v1.9.2` 是其中较新的干净语义标签，新于 `b4938` 之前的旧线且没有滚动 tag 的易变性）：
     - Windows x64 `whisper-bin-x64.zip`：URL `https://github.com/ggml-org/whisper.cpp/releases/download/v1.9.2/whisper-bin-x64.zip`，精确字节 **`8,194,445`**，SHA-256 **`49dcc16de826f20bd53d44f947a1ae49dfa81f86cad67a64d80820cb192d674a`**（与 GitHub API asset `digest` 完全一致，且下载后用 sha256 实算核对一致；包含 `Release/whisper-cli.exe` 与 14 个 `.dll`）。内含 CLI 可执行名 `whisper-cli.exe` 兼容我们 `-m/-f/-nt` 参数。
     - Linux x86_64 `whisper-bin-ubuntu-x64.tar.gz`：URL `https://github.com/ggml-org/whisper.cpp/releases/download/v1.9.2/whisper-bin-ubuntu-x64.tar.gz`，精确字节 **`9,497,583`**，SHA-256 **`46811a3ecf584307480a220b9ef5ff81b7b22dc41577cbc274ce3afc61f753b1`**（API `digest` 与实算一致；包含 `whisper-bin-ubuntu-x64/whisper-cli` 和 `lib*.so*` 共享库）。
     - 模型 `ggml-base.en.bin`（HuggingFace 仓库仍是 `ggerganov/whisper.cpp`，`ggml-org` 同名 HF 仓库返回 401）：URL 钉死**不可变 commit** `5359861c739e955e79d9a303bcbc70fb988958b1`（不钉可变的 `main` 分支）`https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin`，精确字节 **`147,964,211`**，SHA-256 **`a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002`**（同时与 HF API 返回的 `lfs.oid` 交叉核对完全一致）。实测文件头前 4 字节是 **`b"lmgg"`**（小端写入 `0x67676d6c` 的字节序 `6c 6d 67 67`，**不是**字符串字面量 `b"ggml"`！）——`GGML_FILE_MAGIC = b"lmgg"` 经真实模型验证。
   - 默认预算上限 `AsrBundleLimits`：压缩包 `128 MiB`、解压总文件 `512 MiB`、模型 `2 GiB`；平台构造器 `official_bin_bundle_for_current_platform()` 对 `cfg!(windows)` 返回 Windows zip、对 `cfg!(all(target_os = "linux", target_arch = "x86_64"))` 返回 Linux `tar.gz`，其他平台（如 macOS，上游 v1.9.2 只发 xcframework 不发命令行预编译包）返回 `None`。
2. **`english-storage` 负责解压、验证与原子安装（`crates/storage/src/asr_install.rs`，纯同步阻塞函数供 `spawn_blocking` 调用，不碰 HTTP 与 SQLite）**：
   - `AsrBundleFormat` 按 URL 后缀（剥掉 `?query`）判 `.tar.gz`/`.tgz` → `TarGz`，其余 → `Zip`。新增专用错误变体 `StorageError::InvalidAsrBundle(String)`（复用第一批的 `StorageError::Cancelled` 表示取消）。
   - **阶段一 `prepare_whisper_bundle_from_archive`（完全不碰现有 `bin/` 目录）**：检查取消标志 → 校验压缩包非空/字节上限/可选精确 `expected_bytes` → 分块流式计算文件 SHA-256 并比对可选 `expected_sha256`（大小写不敏感）→ 在 `asr_root` 下建私有 staging 目录 `.asr-staging-<uuid>`（内部用 `TempPathGuard` 保管并在返回前调用 `staging_guard.disarm()` 移交所有权给 `PreparedWhisperBundle`——**这里实现时踩过 `let _ = staging_guard;` 的 Rust 语法坑：`_` 通配模式会立即 drop 守卫把刚解压好的 staging 整个删掉，导致随后 `rename` 报 `ENOENT`！务必用命名变量或显式 `disarm()`**）。
     - `Zip` 格式（跨平台可用）：两遍扫描——第一遍拒绝 `entry.is_symlink()`、任何 `!safe_archive_name`（拒绝绝对路径开头 `/`、反斜杠 `\`、盘符冒号 `:`、空字符与 `..` 组件）和超过 `max_unpacked_bytes` 的声明大小；第二遍只提取**白名单文件名**（`whisper-cli` / `whisper-cli.exe`（大小写不敏感）、`*.dll`、`lib*.so*`）平铺写入 staging `bin/`，跳过 `bench.exe`/测试 exe/文档，拒绝同名扁平化冲突，并用 `.take(declared + 1)` 核对实际复制字节等于声明。因此即使调用方在 zip 里构造了嵌套子目录也会取 `file_name()` 落平到 `bin/`。
     - `TarGz` 格式（Linux 官方包）：先用系统 `tar -tzf` 列出全部成员（stdout 上限 16 MiB）逐行校验 `safe_archive_name`（任何含 `..` 或绝对路径的条目在解压前直接拒绝），再调用 `tar -xzf <archive> -C <staging/raw> --no-same-owner` 解到私有 `raw/` 目录；随后用 `symlink_metadata`（不跟随链接）遍历 `raw/`，**只复制普通非符号链接文件**中的 `whisper-cli` 与 `lib*.so*` 到平铺 `staging/bin/`，并在 Unix 下设置 `0o755` 权限，再用 `std::os::unix::fs::symlink` 为版本化 `lib<name>.so.X.Y` 补齐缺失的 `lib<name>.so` 与 `lib<name>.so.<X>` 本地 basename 符号链接（链接目标恒为已存在的同目录文件名，安全可控）。这样跳过 tar 里原生的测试可执行文件和不安全的原始权限，且只保留运行 CLI 需要的文件。
     - 两格式都要求 staging `bin/` 中存在非空的 `whisper-cli.exe` 或 `whisper-cli`，否则返回 `InvalidAsrBundle`（`PreparedWhisperBundle` 的 `Drop` 或 `TempPathGuard` 自动 `remove_dir_all` 清理整个 staging，绝不残留半截目录）。
   - **阶段二 `commit_prepared_whisper_bin`（毫秒级整目录交换 + 回滚）**：若 `asr_root/bin` 已存在先 `rename` 到唯一 `.bin.prev-<uuid>`（失败立即报错且不动 staging 中旧 `bin`），再把 staging `bin` `rename` 为 `asr_root/bin`（若此步失败把 `.prev` `rename` 回原位后返回 Err），检查新目录中 exe 非空可读（异常则删新目录并回滚 `.prev`），成功后清理 `.prev` 与外层 staging 空目录。由于同目录 `rename` 在 Windows/Unix 都是元数据原子操作，永远要么整套旧 exe+DLL 要么整套新 exe+DLL。
   - **模型安装 `install_verified_whisper_model`**：验证文件名安全单段、文件大小在 `[8, max_model_bytes]` 且匹配可选 `expected_bytes` → 读取首 4 字节必须等于 `GGML_FILE_MAGIC`（`b"lmgg"`，直接拦截 HTML 错误页！）→ 分块流式重算 SHA-256 比对 `expected_sha256` 并检查取消 → 通过后在 `asr_root/models/` 内先写 `.model-<uuid>.tmp`（核对复制字节）再按同样的 `.prev` 重命名交换法原子替换 `ggml-base.en.bin`（Windows 兼容，带临时文件 RAII 守卫与回滚）。**模型文件本身在全部验证通过前不会被删除或覆盖**。
3. **`english-ai` 的配置补丁与 Linux 动态库加载支持**：
   - 新增 `patch_whisper_paths_in_config(config_path, bin, model)`（从 `english-ai` 根导出）：只读并解析现有 `config.toml` 的 TOML 表，在 `ai` 子表中**只改写** `whisper_cpp_bin` 与 `whisper_cpp_model` 两个字符串键，原封不动保留已有的 `api_key`（不会把环境变量里的 key 抄进文件）、`base_url`、`model`、`custom_keep` 等任意字段与 `[audio]` 节！写入用同目录临时文件 + `.prev` 备份改名替换，Windows 下安全且失败不留无配置窗口。
   - `client.rs` 的 `run_local_whisper_bounded` 增加 `#[cfg(unix)]` 分支：启动子进程时把 `bin.parent()` 目录放在 `LD_LIBRARY_PATH` 最前面（保留已有值，用 `std::env::split_paths`/`join_paths` 处理路径分隔）通过 `cmd.env(...)` 传给子进程——只改子进程环境，不修改父进程全局环境（无 unsafe），让 Linux 平铺提取到 `assets/asr/bin/` 下的 `libggml*.so*` / `libwhisper.so*` 自动被动态加载器找到。Windows 加载器本身默认搜索 exe 所在目录的 DLL，天然支持平铺 zip 包。
4. **`english-app` 只做非阻塞编排与状态事件回传（`crates/app/src/asr_manager.rs`）**：
   - 公开 `OfflineAsrInstallOptions`（URL、`format`、可选 SHA/字节、`model_file_name`、`asr_root` 与 `limits` 全部可注入，方便本地 mock HTTP 测试用几 KB 的假包/小模型精确测试各分支）和 `OfflineAsrInstallOptions::official(asr_root)`。非内置平台（macOS）调用默认入口时直接给出清晰的 Homebrew 手动安装提示，绝不下载错误平台的包。
   - `AppState` 新增独立状态字段 `asr_installing`、`asr_install_pct`（0–100）、`asr_install_stage`、`asr_install_notice: Option<(bool, String)>`、`asr_cancel_flag`（带重入守卫 `if self.asr_installing { return; }`），与 ECDICT 下载互不干扰（两个下载各自有独立 cancel flag，可同时独立进行且都不持 `storage.lock()`）。
   - 后台任务顺序：`download_to_file_with_progress` 下载二进制包（进度映射 0–38%，回调里 `tx.send` + `waker` 唤醒 UI）→ `spawn_blocking` 无锁 `prepare`（39%）→ `spawn_blocking` `commit`（44%）→ 立即删除压缩包临时文件 → `download_to_file_with_progress` 下载模型（45–95%）→ `spawn_blocking` 安装模型（96%）→ `spawn_blocking` 调用 `patch_whisper_paths_in_config`（99%）。外层 `finally` 式收尾**无论成功失败都异步删除两个 `.bin-download-*.tmp` / `.model-download-*.tmp` 临时文件**后发送 `AsrInstallFinished { ok, cancelled, message, bin_path, model_path }`。
   - 模型阶段失败/取消发生在 `commit bin` 之后时：配置路径尚未写入，旧模型文件已在磁盘上被验证保护原样未动，因此 `config.toml` 里的既有路径仍指向完整可用文件（即便磁盘上 `assets/asr/bin` 已更新为新二进制也向后兼容同 ggml 模型）。
   - `state.rs` 的 `apply_event`：`AsrInstallProgress` 更新进度百分比与阶段文本；`AsrInstallFinished` 重置安装标志/清 cancel flag、写 `asr_install_notice`（弹对应成功/警告/错误消息并写本地日志），成功时用 `AiConfig::load_with_sources` 从刚写好的 `config.toml` 重新读取有效配置与来源、重建 `AiClient`（`self.ai = Arc::new(client)`）并同步 `self.settings_draft` 的两个 whisper 路径 `TextEdit`——安装完成后**无需重启应用**下一次口语/复习听写立即走本地离线 whisper（无需 API key）！
   - 设置页在 whisper 模型路径输入框下方新增：一键按钮 `key="set-download-offline-asr"`（未安装/已安装/下载中三种文案与禁用态）+ 取消按钮 `key="set-cancel-offline-asr"`、`Progress` 进度条、阶段文本、成功/失败 `Alert` 提示，以及说明文字（约 148 MB 模型、路径只入 `config.toml` 不入库不入备份、离线转写免 API Key）。磁盘实测官方 Linux 安装完成后 `bin/` 占 **17,166,588 字节（约 16.4 MiB）**、`models/` 占 **147,968,307 字节**（其中模型本身 147,964,211 字节 ≈ 141.1 MiB），总安装占用约 **157.5 MiB**（下载期两临时包同时在盘的瞬时峰值约 **315 MiB**，模型装完立即删临时包后只剩 157.5 MiB）。

## Alternatives considered

- **把 whisper 二进制和 ggml 模型直接打进应用安装包 / 随安装器内置** — 最强论据是安装后零下载立即可用；但单模型就 141 MiB，会让所有用户（包括用云端 Whisper API 或永远不开口练习的用户）的安装包从十几 MB 暴涨到近 200 MB，且升级模型还得重发整个安装包。按需一键下载到可重建的 `assets/asr/` 目录与 `cache` 分离（卸载重装个人数据不动），更轻且符合「静态可重建资产」分层。
- **用 Rust `tar` crate 替代系统 `tar` 命令解压 `.tar.gz`** — 最强论据是纯 Rust 不依赖外部可执行程序；但系统 `tar` 在所有 Linux 与 macOS 桌面发行版默认自带（零新增 crate 依赖与编译开销），并且我们已经先用 `tar -tzf` 列出全部条目做严格的路径白名单/防穿越检查、再解到隔离私有目录、最后用 `symlink_metadata` 只拷贝普通非链接白名单文件——即便 tar 里含符号链接条目也不会被复制进最终 `bin/`（最终 `bin` 里的 soname 链接由我们代码自己创建指向已知同目录文件名），已把系统 tar 的安全面收敛到可忽略。若未来要去掉外部进程依赖可改用纯 Rust `tar` crate（先在 CI 验证行为一致）。
- **写配置时直接调 `AiConfig::save_to_file` 把更新后的内存 `AiConfig` 全量写回** — 最强论据是函数现成、一行调用；但当 `api_key` 是通过环境变量提供时 `AiConfig.api_key` 持有明文密钥，`save_to_file` 会把它写进磁盘 `config.toml`（扩大密钥暴露面），同时还会重写 `base_url`/`timeout` 覆盖用户在设置框里尚未点保存的草稿状态。采用 `patch_whisper_paths_in_config` 只改 `[ai]` 里两个 whisper 路径键，其他字段逐字保留，安全性严格更高。
- **下载错误时提供付费/第三方未验证镜像兜底** — 最强论据是镜像下载速度可能更快；但 whisper 二进制是原生可执行程序，第三方镜像一旦篡改就是直接远程代码执行（RCE）风险。内置默认只走钉死 SHA-256 的 GitHub 官方 release 与 HF 官方固定 commit URL，不靠「能跑就行」跳过哈希。用户若网络访问 GitHub 受限可用本地手动下载后放入 `assets/asr` 或在上方填已有二进制/模型路径。

## Consequences

- **收益**：原本要手动折腾编译/下载/解压 DLL/配路径的离线语音识别变成一键点击后约 1–2 分钟自动完成（本地实测在本地高速传输下安装仅 1.1 秒、真实 JFK 推理转写仅 1.24 秒出全文），离线转写免 API Key、断网可用；所有下载包与模型经过官方钉死 SHA-256 + 精确字节 + GGML 魔数三重验证；二进制整目录交换、模型与配置 `.prev` 回滚保证了下载失败/取消/哈希错/坏魔数绝不破坏现有可用配置与模型；机器路径严格隔离在 `config.toml`，数据库和 JSON/ZIP 备份中零泄漏；Linux 同级 `.so` 自动加载无需手动设置环境变量。
- **代价与已知上限**：官方预编译包只自动支持 Windows x64 与 Linux x86_64（ARM64 Windows/Linux 与 macOS 需手动安装或通过测试/自定义 options 下载对应包，macOS 界面有明确引导说明）；用户首次点击需联网下载约 **157.5 MiB**（压缩包合计约 `8.19 + 9.50` 或 `147.96` MB，按平台约 **156.2 MiB（Windows zip+模型）** 或 **157.5 MiB（Linux tar+模型）**）且首次推理需要本机 CPU 推理时间（`ggml-base.en` 在普通笔记本 CPU 上实时或近实时）；下载安装期间临时下载峰值占用额外约 157 MiB 磁盘；若模型阶段在二进制 `commit` 成功后失败，磁盘上的托管 `bin` 已更新为新版而 `config.toml` 仍保留旧路径字符串——若旧路径恰好就是该托管 `bin/whisper-cli` 路径则下次使用的是「新二进制 + 未动的旧模型」（同属 whisper.cpp 官方 ggml 格式兼容），若用户在重试或手动点一次下载即可完成收尾。`AppLogger` 已在安装成功/失败/取消路径写日志，方便排障。**重访信号**：当 whisper.cpp 发布稳定的新 `v1.9.x` 正式版需要升级内置版本时，同步修改 `WHISPER_OFFICIAL_RELEASE`、Windows/Linux 两组 URL/字节/SHA-256 常量并重新实测 Windows zip 与 Linux tar 目录结构；当 Windows ARM64 用户反馈需求增长时在 `official_bin_bundle_for_current_platform()` 增加 `target_arch = "aarch64"` 分支与 `whisper-bin-win-cpu-arm64.zip` 实测常量；当用户反馈想选更小/更准的模型档位（如 `ggml-tiny.en` 75 MB 或 `ggml-small.en` 466 MB）时在 options 增加模型档位枚举并把各档位 SHA/字节一并钉死。

## Verification

- `cargo test -p english-ai`：`crates/ai/tests/asr_config_patch_tests.rs` 的 `patch_preserves_api_key_custom_keys_and_audio_section` 通过——预写含 `api_key = "sk-existing-secret-key-123456"`、`custom_keep = 42` 与 `[audio]` 节的 `config.toml`，补丁后原密钥/自定义键/`[audio]` 全部保留，`load_with_sources` 读出的两个 whisper 路径精确匹配，`AiClient::from_config` 后 `uses_local_whisper()` 为 `true`，目录中无隐藏临时 `.toml` 残留。
- `cargo test -p english-storage`：`crates/storage/tests/storage_asr_install.rs` 5 个测试 + `asr_install.rs` 内 2 个路径/格式单元测试全部通过（0 警告）：
  - `zip_bundle_whitelist_nested_prefix_and_atomic_second_install`：嵌套 `Release/` 提取 `whisper-cli.exe` 与 DLL，跳过 `bench.exe`/测试 exe/README；二次安装整目录替换旧 DLL、零 `.prev` 与零 staging 残留。
  - `bad_hash_size_zipslip_missing_exe_and_cancel_leave_old_bin_untouched`：哈希错、字节错、`../escape.dll` 路径穿越、缺主程序、预置取消共 5 类失败全部保留原 `bin` 文件字节不变、不写穿越文件、不留 staging。
  - `read_only_root_commit_failure_keeps_old_bin_directory_intact`：Unix 只读目录导致提交失败时旧 exe 与 DLL 原样保留，临时 staging 在守卫 Drop 后清理干净。
  - `model_magic_sha_size_and_atomic_rollback_preserve_old_model`：有效模型安装与二次原子替换成功；HTML 错误页魔数（即使给了匹配的 HTML SHA）、错误 SHA、错误字节数均拒绝且旧模型字节原样保留，`models/` 目录无任何 `.tmp` 或隐藏文件残留。
  - `real_tar_gz_bundle_extracts_cli_with_exec_permissions_and_shared_libs`（`#[cfg(unix)]`）：真实系统 `tar` 构造的嵌套 `tar.gz` 经 `TarGz` 分支解出 `whisper-cli`（带可执行位 `0o111 != 0`）与 `lib*.so*`，自动补齐 soname 符号链接 `libggml.so`，跳过 README，无 staging 残留；另有 `safe_archive_name_rejects_traversal_and_absolute_paths` 与 `format_detection_from_url_handles_query_strings` 单测。
- `cargo test -p english-app`：`crates/app/tests/v11_offline_asr_install.rs` 4 个测试通过：
  - `asr_install_success_writes_config_only_reloads_client_and_excludes_paths_from_backups`：mock HTTP 完整下载安装成功、磁盘文件与模型字节一致、重载的 `AiClient` `uses_local_whisper()` 为 true、`settings_draft` 文本框同步、预存的 `api_key` 与 `[audio]` 键保留、无隐藏临时残留；并实测导出的 JSON 备份与 ZIP 内 `backup.json` 均不含 ASR 目录绝对路径与 `whisper_cpp_bin`/`whisper_cpp_model` 键名。
  - `bad_model_magic_or_bad_bin_hash_never_clobbers_old_config_or_model`：坏魔数模型与二进制哈希错两种场景下 `config.toml` 里的旧路径逐字不变、旧模型文件字节不变。
  - `cancel_mid_model_download_cleans_partial_files_and_leaves_config_untouched`：4 MiB 慢流下载模型中途 `cancel_offline_asr_install()` 数秒内停止、显示「已取消」、复位标志且清 cancel flag，不写模型路径到 `config.toml`、无部分模型与临时文件残留。
  - `settings_offline_asr_buttons_render_in_light_and_dark_without_duplicate_keys`：浅/深色主题渲染两个按钮 key 存在且无重复 key。
- **真实上游官方文件端到端一次性冒烟验证（本地临时 example 实跑后已删除，不进仓库）**：
  - 用真实官方 `v1.9.2` Windows `whisper-bin-x64.zip` 走 `prepare_whisper_bundle_from_archive` + 钉死常量：通过 SHA/大小校验，staging `bin` 中恰好 **15 个文件**（`whisper-cli.exe` + 14 DLL），不含 `bench.exe`。
  - 用真实官方 Linux `whisper-bin-ubuntu-x64.tar.gz` 与真实 `ggml-base.en.bin`（148 MB）通过本地 HTTP 供 `AppState::download_and_install_offline_asr_with_options`（`OfflineAsrInstallOptions::official` 的原始钉死 SHA/字节）走完整下载/安装流程：**1.10 秒完成**，成功提示正确，`assets/asr/bin/whisper-cli` 与 `models/ggml-base.en.bin` 落盘；直接运行安装出的 `whisper-cli --help` 正常退出（证明共享库加载正常）。
  - 下载官方仓库 `samples/jfk.wav`（352,078 字节）并用安装后的 `app.ai.transcribe(...)`（内部走本地 `whisper-cli -m ... -f ... -nt` 与 `LD_LIBRARY_PATH`）离线转写：**1.24 秒返回**，逐字结果为 `"And so my fellow Americans, ask not what your country can do for you, ask what you can do for your country."`——完全离线、零 API Key 跑通真实语音识别。
