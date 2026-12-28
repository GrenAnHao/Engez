# Spec Delta

## ADDED Requirements

### Requirement: Hash-pinned, pre-validated, atomic ECDICT download and install
完整 ECDICT 下载 MUST 由 `english-ai` 流式下载到临时文件（支持取消、进度与字节上限，失败清理临时文件），官方与内置镜像地址 MUST 通过钉死 SHA-256 与大小校验。ZIP 解压与 `stardict` schema/词条数预校验 MUST 在独立候选文件上、不持 `Storage` 锁且不 detach/覆盖旧词典的前提下完成。全部校验通过后才在短暂持锁内执行带 `.prev` 备份回滚的原子替换，失败恢复旧文件与旧挂载且界面状态与真实挂载一致。`english-app` 运行期 MUST NOT 直接依赖 `reqwest` 或 `zip`。

#### Scenario: Official download verified by pinned SHA-256 succeeds and replaces old file
- **WHEN** 用户点击下载内置官方或默认镜像 ECDICT（或测试向本地 mock HTTP 服务请求且提供匹配的 `expected_sha256` 与大小预算）
- **THEN** 流式下载完成且 SHA-256 校验通过，候选 SQLite 先经只读校验满足最低词条数后再替换挂载；成功后目标 `ecdict.sqlite` 为新文件、旧 `.prev` 备份已清理、状态报告新词条数

#### Scenario: Hash mismatch or corrupted/invalid SQLite candidate never removes existing working ECDICT
- **WHEN** 本机已挂载一个含特定词条的可用旧 `ecdict.sqlite` 时，发生 SHA-256 不匹配、ZIP 损坏、缺少 `.sqlite`/`.db` 条目、候选非 SQLite/schema 错误、或词条数低于下限
- **THEN** 安装返回清晰错误，原有旧 `ecdict.sqlite` 文件字节保持不变，原挂载连接仍然可用（查询旧词条仍命中），无残留候选临时文件，界面回传的 `attached/path/entry_count` 与真实旧挂载一致

#### Scenario: Cancel or byte-cap abort during download or extraction leaves partial files cleaned
- **WHEN** 下载流中用户取消（取消标志置位）或下载字节数超过 `max_bytes`，或解压阶段取消标志置位/超过 `max_uncompressed_bytes`
- **THEN** 操作迅速以取消或限额错误终止，部分下载临时文件与候选临时文件被删除，原挂载词典与文件完好，UI 下载中状态复位

#### Scenario: App crate no longer directly depends on reqwest or zip in normal dependencies
- **WHEN** 审查 `crates/app/Cargo.toml` 与执行 `cargo tree -p english-app --edges normal`
- **THEN** `english-app` 普通依赖中不包含 `reqwest`、`zip` 或 `rusqlite`，`crates/app/src/` 中无 `reqwest` 或 `zip::` 直接调用；下载网络请求由 `english-ai` 完成、解压与 SQLite 安装由 `english-storage` 完成
