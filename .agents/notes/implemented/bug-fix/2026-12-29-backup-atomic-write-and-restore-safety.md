# Agent Note: 备份原子替换、JSON 流式与导入上限、恢复二次确认与错误作用域拆分

Status: implemented

## Problem

优化报告第二批 BUG-6 在数据安全加固之后剩余的几处边界洞：

1. **备份提交「先删旧再 rename」与非原子覆盖旧备份**：
   - 个人 JSON 导出（`ecdict_manager.rs`）与全库 JSON 导出（`state.rs` `export_all_data_to_path`）先在内存生成整份 pretty `String` 后直接 `std::fs::write(&out_path, json)`：覆盖同名旧备份时若中途崩溃/磁盘满/权限错，旧备份已被截断、新备份残缺，两份同失；同时序列化大 String 与写盘都放在持 `storage.lock()` 或紧邻路径下。
   - ZIP 导出（`backup.rs` `export_user_data_zip`）与 `.pre-import.bak` 预导入快照（`create_pre_import_backup`）虽然写了同目录临时文件，但提交时写的是 `if target.exists() { std::fs::remove_file(&target)?; } std::fs::rename(&tmp, &target)?;`，且 rename 前只 `flush` 没有 `sync_all`：在 Unix 上 rename 本来就能原子覆盖无需先删；在 Windows 上若目标被杀软/同步盘短暂占用，删旧文件成功但 rename 失败，错误分支再把新临时文件删掉——**旧备份与新备份一起丢失**，连唯一的 `.pre-import.bak` 回滚点也没了。
2. **JSON 导入无大小上限、恢复无确认可并发覆盖回滚快照**：
   - JSON 导入 `std::fs::read_to_string` 无 `metadata`/限流检查，超大文件直接读满内存再解析（对比 ZIP 内 `backup.json` 已有 `ZipBackupLimits.max_json_bytes`）。
   - 设置页恢复 `FilePicker` 选完文件立即合并导入，没有说明「按时间戳合并、不覆盖本机较新记录」的二次确认（对比删除词条已有 `Popconfirm`）；导入中按钮/选择器未统一禁用，`import_status` Loading 重入也没有方法级守卫。连续两次导入时 `create_pre_import_backup` 每次覆盖同一个固定路径 `.pre-import.bak`，后一次会把回滚快照覆盖成「第一次已导入完成后的数据库状态」，唯一回滚点失效。
3. **导出反馈与 `ErrorScope` 串台**：
   - `growth_settings.rs` 的 `export_feedback` 只渲染 `AsyncStatus::Ready`，其余全 `_ => None`：JSON 导出按钮 `set-export-btn` 未按 `is_loading()` 禁用，导出失败没有任何持久 Alert（只弹一闪而过的 toast）。
   - `ErrorScope` 混用靠猜：`ErrorScope::Settings` 在 `AppEvent::Error` 分支里靠 `if self.import_status.is_loading()` 猜是导入还是设置测试错误——AI 连接测试失败若恰好撞上后台正在导入，会被写到 `import_status` 显示成「恢复失败：AI 连接错误」；JSON/ZIP 导出失败发 `ErrorScope::Stats` 把错误写到 `export_status`，`resolve_mistake` 失败也错发 `ErrorScope::Stats` 导致导出状态被改成 Error 并在成长页弹出「导出失败」横幅。

## Decision

1. **统一 `english_storage::atomic_replace_file(tmp: &Path, target: &Path) -> Result<()>`**（定义在 `crates/storage/src/lib.rs` 并从根导出，`#![forbid(unsafe_code)]`）：
   - 入口先验证 `tmp.is_file()`（临时文件不存在直接返回 `NotFound` 错误，绝不碰 `target`），然后以**可写句柄**（`OpenOptions::new().write(true).open(tmp)`，`create(false)` 仍要求已存在）打开 `tmp` 调 `sync_all()` 确保数据落盘后才开始替换——Windows 的 `FlushFileBuffers` 要求写权限，只读句柄上 `sync_all()` 会返回 `ERROR_ACCESS_DENIED`（os error 5），这正是 PR #10 首轮 Windows CI 13 个测试目标失败的根因（Unix 只读 fsync 正常）。
   - **Unix**：单次 `std::fs::rename(tmp, target)` 原子覆盖（绝不预先 `remove_file(target)`），随后 best-effort 打开父目录 `sync_all()`。
   - **Windows**：先试直接 `rename(tmp, target)`（成功即返回）；若失败且 `target` 不存在则直接返回原错误（不创建也不清理无关文件）；若 `target` 存在（例如被短暂占用），把旧 `target` `rename` 到同目录唯一隐藏 `.{fname}.prev-<uuid>.tmp` 副本后重试 `rename(tmp, target)`：重试成功才删除移开的旧副本并返回 `Ok(())`；重试失败立即把旧副本 `rename` 回 `target` 回滚恢复再返回 `Err`；若极端情况下回滚也失败，错误信息明确给出旧副本保留路径并**保留 `tmp` 与旧副本文件不删**，绝不清掉任何一份有效副本。
   - 失败收尾时**仅当 `target.is_file()` 成立（原文件仍在或已回滚完整）才清理 `tmp`**；Windows 上还验证过：直接 `rename` 覆盖已存在目标在 GitHub Windows runner 上本身可用，真正的失败来自只读句柄 `sync_all()`，修正为写句柄后 Windows CI 全绿（`backup_atomic_and_limits`、`storage_backup_safety`、`storage_v2_integration` 等 13 个目标恢复通过）。；上层 `create_pre_import_backup`、`export_user_data_zip` 的 RAII `tmp_guard`/`if res.is_err() && target.is_file()` 也遵守同一条件，绝不删唯一有效文件。`create_pre_import_backup` 与 `export_user_data_zip` 的「先删后 rename」两段代码已全部替换为调用 `atomic_replace_file`。
2. **JSON 流式写盘（`BufWriter` + `serde_json::to_writer_pretty`）与导入大小上限**：
   - 新增 `pub fn write_database_export_json_to_path(export: &DatabaseExport, out_path: &Path) -> Result<u64>` 自由函数（以及方法便捷包装 `Storage::write_user_data_json_to_path`/`write_all_json_to_path`）：在 `out_path` 同目录以 `create_new(true)` 创建唯一 `.json-backup-<uuid>.tmp`，经 `BufWriter` 调 `serde_json::to_writer_pretty` 流式写出并 `flush`，再调 `atomic_replace_file` 替换目标并返回最终文件字节数；成功不留临时文件。原 `export_user_data_json`/`export_all_json -> Result<String>` 保留不动供既有调用方/测试使用。
   - App 的 `export_user_data_to_path` 与 `state.rs` `export_all_data_to_path` 在 `spawn_blocking` 中先在 `{ ... }` 块内短暂持 `storage` 锁调用 `st.export_user_data(now)` / `st.export_all(now)` 得到 `DatabaseExport`，**出块释放 DB 锁之后**再调 `english_storage::write_database_export_json_to_path(&export, &out_path)` 做序列化与写盘（不把文件 IO 放进 storage 锁里）。
   - 新增 `pub const DEFAULT_JSON_IMPORT_MAX_BYTES: u64 = 512 * 1024 * 1024;`（512 MiB）与 `Storage::import_backup_json_from_reader<R: Read>(reader, max_bytes)`：用 `reader.take(max_bytes.saturating_add(1))` 限流读入 `Vec`，若读到的字节数 `> max_bytes` 立即返回 `StorageError::InvalidBackup`（错误文案含「超过大小上限」与字节上限），再做 `std::str::from_utf8` 校验，最后委托既有 `import_backup_json(raw)` 走相同的版本校验、`create_pre_import_backup` 和单事务合并。App `import_backup_from_path` 先查 `metadata.len() > limit` 提前拒绝，再打开文件调 `import_backup_json_from_reader` 防读取期间文件继续增长绕过预检。
3. **恢复二次确认、Loading 防并发与方法内重入守卫**：
   - `BackupDomainState`（挂载为 `AppState.backup`）持有 `pub pending_restore_path: Option<PathBuf>`、`pub import_status` 与 `pub export_status`（默认初始 `None`/`Idle`）。
   - 新增 `request_backup_restore(&mut self, path: PathBuf)`（现位于 `crates/app/src/backup/mod.rs`）：若 `backup.is_transfer_busy()`（`import_status` 或 `export_status` 正在 Loading）则弹 warning 拒绝；若 `!path.is_file()` 则弹 warning 提示选择无效；否则只把路径写入 `self.backup.pending_restore_path = Some(path)` **而不发起导入**。
   - 新增 `confirm_pending_backup_restore(&mut self)`：取出（先 clone）待确认路径，若当前 `backup.is_transfer_busy()` 则保留 pending 并弹 warning 拒绝；否则清 `backup.pending_restore_path = None` 并按扩展名 `.zip`（大小写不敏感）分发到 `import_backup_zip_from_path` 或 `import_backup_from_path`。`cancel_pending_backup_restore` 清空 pending。
   - 底层 `import_backup_from_path`、`import_backup_zip_from_path`、`export_user_data_to_path`、`export_user_data_zip_to_path` 与 `export_all_data_to_path` 方法入口全部加同类型 Loading 重入守卫（`backup.import_status.is_loading()` 拒绝重复导入，`backup.export_status.is_loading()` 拒绝重复导出）——即使绕过 UI 按钮禁用直接调用方法也不会并发覆盖 `.pre-import.bak`。
   - `growth_settings.rs` 备份卡片：`set-export-btn` 增 `.disabled(backup_busy)`（`backup_busy = s.backup.is_transfer_busy()`）且与 `set-export-zip-btn` 均通过异步 `host.request_save_file(...)` 打开原生保存对话框（避免同步 `host.save_file` 在 `RuneNativeHost` 上返回 `None` 导致无响应），`set-export-zip-btn` 的 `.disabled` 从只看 export Loading 改为 `backup_busy`，`FilePicker("set-import-backup-picker")` 增 `.disabled(backup_busy)` 且 `on_change` 改调 `st.request_backup_restore(first.clone())`（选择器 key 不变，`v7` 存在性断言保持通过）。当 `backup.pending_restore_path` 为 `Some` 时在选择器下方渲染黄色 `AlertType::Warning` 横幅（key `"set-restore-confirm-banner"`），文案明确写出「按时间戳保留本机较新记录、旧数据不被回滚；写库前自动生成 .pre-import.bak 快照（导入/导出进行中已禁止并发覆盖快照）」并附两个按钮 `确认合并恢复`（key `"set-restore-confirm-btn"`，`backup_busy` 时禁用，`on_press` 调 `confirm_pending_backup_restore`）与 `取消`（key `"set-restore-cancel-btn"`，调 `cancel_pending_backup_restore`）。
4. **拆分 `ErrorScope::{Export, Import, AiTest}`，消除 `is_loading()` 猜测与错误串台**：
   - `ErrorScope` 枚举新增 `Export`、`Import`、`AiTest` 三个变体（保留 `Settings` 与 `Stats` 变体不删，因为 `v9` 测试与既有外部/统计代码仍可能引用 `Settings`/`Stats` 变体）。
   - `AppEvent::Error` 分支新增明确路由：`ErrorScope::Export` 只设 `self.backup.export_status = Error`；`ErrorScope::Import` 只设 `self.backup.import_status = Error`；`ErrorScope::AiTest` 只设 `self.settings.draft.test_status = Error`。三者统一继续写日志、`last_error` 与 `messages.error`。
   - `ErrorScope::Settings` 分支改为兜底（**不再读 `backup.import_status.is_loading()`**）：只在 `settings.draft.test_status.is_loading()` 时才把 `test_status` 置为 Error，避免旧 Settings 事件猜错目标；`ErrorScope::Stats` 原分支保留兼容。
   - 生产代码重定向：`export_user_data_to_path`、`export_user_data_zip_to_path`、`state.rs` `export_all_data_to_path` 的失败由 `Stats` 改为 **`ErrorScope::Export`**；`import_backup_from_path`、`import_backup_zip_from_path` 的失败由 `Settings` 改为 **`ErrorScope::Import`**（保持 `retryable: false`）；AI 连接测试失败（`ecdict_manager.rs` `save_and_test_ai_config` 触发测试的 `Err(err)`）由 `Settings` 改为 **`ErrorScope::AiTest`**。至此生产代码中 `ErrorScope::Settings` 已不再由备份或连接测试发送，AI 连接测试失败绝不会误写进正在 Loading 的 `import_status`。
   - `resolve_mistake` 失败由 `ErrorScope::Stats` 改为 **`ErrorScope::Global`**（只写 `last_error`/日志/toast，绝不再把 `export_status` 改成 Error 并在成长页弹「导出失败」横幅；相关 `MistakesRefreshed`/`ErrorScope::Stats` 统计专用逻辑保持不动）。
   - `growth_settings.rs` `export_feedback` 从只匹配 `Ready` 扩为完整四态：`Idle` -> `None`；`Loading` -> `AlertType::Info`（key `"set-export-loading"`）；`Ready` -> 原成功 Alert（key `"set-export-success"` 文案不变）；`Error` -> `AlertType::Error`（key `"set-export-error"`，文案 `"导出失败：{message}"`），与上方完整的 `import_feedback`（`set-import-loading`/`set-import-success`/`set-import-error`）对称。`export_feedback` 完整状态与 `ErrorScope::Export` 精确路由配合后，备份导出失败只在备份卡片显示持久错误 Alert，不会在成长页 `stats` 横幅里串台。

## Alternatives considered

- **Windows 上使用 `remove_file(target)` 后 `rename`（沿用原实现）或依赖 `MoveFileExW` 裸 FFI** — 最强理由：代码最少或名义上直接替换。—— **被否**：先删后 rename 在 Windows 拒绝覆盖时直接丢旧备份（BUG-6 报告的核心数据丢失路径），而 `english-storage`/`english-app` 均 `#![forbid(unsafe_code)]` 不允许自写 `MoveFileExW` FFI。采用纯安全 `std::fs::rename`「先试直接覆盖 -> 失败时旧文件改名移开 `.prev-<uuid>.tmp` -> 重试失败立即回滚移回」回滚链，不引 unsafe 也不丢旧文件。
- **为 `.pre-import.bak` 每次生成带时间戳的新文件名（保留多份历史快照）** — 最强理由：即使真发生并发两次导入也有多个回滚点可选，永远不丢旧快照。—— **被否**：改变既有单文件 `.pre-import.bak` 命名与回滚约定会膨胀用户磁盘占用并需要额外清理策略，而且既有笔记明确约定「`.pre-import.bak` 只保留最近一次导入前状态」；本批选择保持固定文件名但通过「Loading 期间 UI 禁用 + 方法级 Loading 重入拒绝 + 原子替换不删旧文件」从根上消除并发覆盖窗口。若未来确需多次手动回滚点再单独立项带命名管理的快照历史。
- **恢复确认用模态 `Modal` 或原生对话框弹窗阻塞选择流程** — 最强理由：系统模态弹窗强迫用户立即二选一。—— **被否**：原生系统对话框在 `host` 不可控、无头测试与 `--snap` 脚本难以断言，且取消后回调复杂；页内持久 `AlertType::Warning` 横幅 + 明确「确认合并恢复/取消」按钮既清楚展示合并语义，又能被无头测试按 key 精确点击和 `--snap` 渲染截图验证（本批用 `--snap` 脚本向选择器 `drop_files` 演示拖拽文件后 Before 立即导入 vs After 显示确认横幅的真实差异）。
- **独立 JSON 导入上限直接复用 `ZipBackupLimits.max_json_bytes`（256 MiB）** — 最强理由：少一个常量，JSON 与 ZIP 内清单上限完全一致。—— **被否**：纯 JSON 个人备份不含压缩，跨多年学习记录的 JSON 体积比压缩在 ZIP 内的 `backup.json` 更容易接近上限；拍板独立常量 `DEFAULT_JSON_IMPORT_MAX_BYTES = 512 MiB`（约为 ZIP JSON 默认上限 2 倍，仍为纯文本文件提供明确内存边界）并在方法签名 `import_backup_json_from_reader` 中允许调用方显式传 `max_bytes`（测试可传小阈值精确测拒绝路径而无需生成 512 MB 文件）。

## Consequences

- **收益**：JSON（个人与全库）和 ZIP 导出覆盖旧备份、`.pre-import.bak` 覆盖更新都经过 `sync_all` + 原子替换提交，绝不在 rename 前删除旧文件——写入中途崩溃、磁盘满或 Windows 文件被占用失败时旧备份/旧回滚快照依然完整可用；JSON 写盘改用 `BufWriter` 流式且 DB 锁在导出结构后提前释放；JSON 导入有 512 MiB 双保险（`metadata` + `take`）大小与 UTF-8 保护，超大文件在创建快照和写库前即被拒绝；恢复备份必须先经用户点「确认合并恢复」（明确告知按时间戳合并不回滚较新记录），且在导入/导出 Loading 期间选择器与按钮禁用、方法层也拒绝重入，唯一 `.pre-import.bak` 不再被并发第二次导入覆盖失效；导出失败在备份卡片显示持久 `set-export-error` Alert，AI 连接测试失败归 `ErrorScope::AiTest` 不再因撞上导入 Loading 变成「恢复失败」，恢复失败归 `Import` 不再污染 `export_status`，`resolve_mistake` 失败归 `Global` 不再在成长页弹假「导出失败」横幅。
- **代价与已知上限**：
  - **Windows 回滚保护的极端情况**：若把旧 `target` 移开成 `.prev-<uuid>.tmp` 后 `tmp` 写入 `target` 也失败、且紧接着回滚 `rename` 也被外部杀毒/索引软件持续锁定而失败（极罕见双重占用），旧文件以隐藏临时名保留在原目录且错误信息给出精确路径，`tmp` 也不删，恢复只需把 `.prev-*.tmp` 改名回原文件名——任何分支都不主动删除唯一有效副本。Windows 分支只在 Windows CI 实机跑（跨平台 `#[cfg(windows)]` 编译与测试由 Windows CI 门禁保证）。
  - **ZIP 导入孤儿音频与两阶段无锁 staging 已于第三批落地**：当时留给第三批的「ZIP 两阶段无锁 staging（进度、取消、已压缩音频 `Stored`、失败回滚新晋升音频）」与锁外流式无缓冲 JSON 解析现已实现，详见 [ZIP 备份两阶段无锁 Staging、进度/取消、孤儿音频回滚与流式 JSON 解析](2026-12-29-two-phase-lock-free-zip-backup-and-streaming-json.md)。
  - `ErrorScope::Stats` 与 `ErrorScope::Settings` 枚举变体保留向后兼容，但生产备份与连接测试不再发送它们；`Settings` 分支只做 `test_status` Loading 兜底不再碰 `import_status`。
  - 测试中使用 `f.set_len(limit + 1)` 创建稀疏大文件验证 app 层超大 JSON 拒绝路径：Linux ext4/overlayfs 与 Windows NTFS 均秒级创建稀疏文件，实际 `read_to_end` 在 `take(max_bytes+1)` 下最多读 512 MiB 零字节（默认常量下测试耗时约 0.2–1 秒且内容非 UTF-8 JSON 但先命中大小超限分支）——若跨平台稀疏回读慢，重访信号是把测试改为向 `import_backup_json_from_reader` 直接传小 `max_bytes`（存储层测试已用小阈值验证）而 app 层只 `metadata` 预检注入。实测若全工作区测试耗时增加明显可调整该测试只用小阈值。
- **重访信号**：当需要保留多次历史回滚点（带时间戳的快照目录）或跨设备增量备份时扩展快照命名管理；当用户明确要求「镜像式覆盖恢复」（清空目标多余记录）时在现有二次确认框架上增加模式选项与独立不可覆盖快照。
