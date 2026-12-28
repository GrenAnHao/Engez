# offline-asr-bundle-distribution Specification

## Purpose

定义离线 `whisper.cpp` 命令行二进制包与 `ggml` 语音模型的一键下载、官方版本与 SHA-256 钉死校验、进度与取消、隔离暂存与整目录原子交换回滚、GGML 魔数验证、写入 `config.toml` 即时生效及机器路径与数据库/备份严格隔离的系统行为契约。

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
官方 `ggml-base.en.bin` 模型 URL MUST 钉死在 HuggingFace `ggerganov/whisper.cpp` 的不可变 commit `5359861c739e955e79d9a303bcbc70fb988958b1`，精确字节数为 `147,964,211`，SHA-256 为 `a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002`（与官方 HF LFS `oid` 一致）。安装前 MUST 校验精确字节数、SHA-256 与文件头 4 字节 GGML 魔数 `b"lmgg"`，全部通过后才以同目录临时文件 `rename` 原子替换 `<data_dir>/assets/asr/models/ggml-base.en.bin`。

#### Scenario: Model integrity and magic verified before atomic rename into assets/asr/models
- **WHEN** 模型下载完成且实际字节数、SHA-256 与头部 `b"lmgg"` 魔数均匹配预期（或测试注入匹配的预期哈希与字节数）
- **THEN** `<data_dir>/assets/asr/models/ggml-base.en.bin` 原子替换为新模型且内容字节与下载模型一致，不残留临时模型文件

#### Scenario: Wrong model size, hash or non-ggml magic leaves old model bytes intact
- **WHEN** 下载得到的模型文件字节数与预期不符、SHA-256 不符或首 4 字节不是 `b"lmgg"`（例如返回的是 HTML 错误页）
- **THEN** 模型安装返回错误，已有旧模型文件逐字节保持原样且候选临时文件被删除

### Requirement: Offline ASR cancellation and config-only machine path isolation
下载或安装过程中用户 MUST 能点击「取消离线转写下载」立即中断后续下载/安装（通过原子取消标志），取消或失败后移除部分下载临时文件与未提交 staging，保持 `asr_installing = false`。安装后的机器绝对路径（`whisper_cpp_bin`、`whisper_cpp_model`）MUST 只写入本地 `<data_dir>/config.toml` 的 `[ai]` 表（保留已有 `api_key`、`base_url`、其他配置项与 `[audio]` 节）和内存配置状态，MUST NOT 写入 SQLite 任何表，也 MUST NOT 出现在导出的用户 JSON 备份或完整 ZIP 备份的 `backup.json` 中。在 Unix 系统执行本地 whisper 子进程时 SHALL 自动把二进制所在目录加入子进程 `LD_LIBRARY_PATH` 以加载同级共享库（不修改父进程全局环境）。

#### Scenario: Cancelling mid-download cleans partial artifacts and resets state
- **WHEN** 在慢速大模型下载进行中途触发取消方法
- **THEN** 后台任务在数秒内停止并复位 `asr_installing = false`，界面显示已取消且原词典/配置路径不受影响，安装临时目录中无残留 `.tmp`/`.download` 部分文件

#### Scenario: Installed ASR paths appear in config.toml but never in database or exported backups
- **WHEN** 成功安装离线 ASR 组件后导出用户 JSON 备份与完整 ZIP 备份（读取 zip 内 `backup.json` 文本），并检查 `config.toml` 与 SQLite 各表
- **THEN** `config.toml` 的 `[ai]` 段含有正确的 `whisper_cpp_bin` 和 `whisper_cpp_model` 且原 `api_key` 与其他节完整保留
- **AND** JSON 备份字符串与 ZIP 内 `backup.json` 均不含这些机器绝对路径字符串、不含 `whisper_cpp_bin` 或 `whisper_cpp_model` 键名，SQLite 表中也不存这些路径
