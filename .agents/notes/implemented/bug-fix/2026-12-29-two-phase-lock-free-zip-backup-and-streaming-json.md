# Agent Note: ZIP 备份两阶段无锁 Staging、进度/取消、孤儿音频回滚与流式 JSON 解析

Status: implemented

## Problem

1. **ZIP 导出与恢复全程持有全局 `storage.lock()` 且无进度/取消**：`crates/app/src/ecdict_manager.rs` 的 `export_user_data_zip_to_path` 与 `import_backup_zip_from_path` 在 `spawn_blocking` 中持锁压缩/解压全部个人音频（`ZipBackupLimits` 允许单文件 4 GiB、总量 50 GiB），阻塞所有后台复习落库与快照刷新；导出对已压缩格式（`.mp3`/`.m4a`/`.opus` 等）也统一执行 `Deflated` 白耗 CPU；全程缺少进度反馈与取消通道。
2. **ZIP 恢复在数据库事务失败时残留孤儿音频**：`Storage::import_backup_zip_with_limits` 在开启 SQLite 合并事务前就已把解压出的新音频逐个 `rename` 进 `<user_dir>/audio/`；若随后 `import_rows_in_tx` 或 `tx.commit()` 失败，这些新落盘音频全部沦为孤儿留在用户目录。
3. **JSON 导入持锁读入整份 `Vec<u8>` 与个人导出多读内置课程**：`import_backup_from_path` 持 `storage.lock()` 调 `import_backup_json_from_reader`，后者先 `read_to_end` 将最大 512 MiB 文件整份读入 `Vec<u8>` 再 `serde_json::from_str`；ZIP 内 `backup.json` 同样先读满整份 `String`；`export_user_data` 先加载并反序列化全部 26 节内置课程（含完整 `payload_json`）再在 Rust 侧过滤保留 `AiGenerated`。

## Decision

1. **两阶段无锁 ZIP 导出（`crates/storage/src/backup.rs`、`crates/app/src/ecdict_manager.rs`）**：
   - 新增无锁自由函数 `write_user_data_zip_from_export(&export, user_dir, zip_out, cancel, on_progress)` 与进度结构体 `ZipTransferProgress`（`files_done`/`files_total`/`bytes_done`/`bytes_total`）。
   - App 侧 `export_user_data_zip_to_path` 阶段一在短锁内调用 `st.export_user_data(now)` 与 `st.user_dir()` 后立即释放 `storage.lock()`；阶段二无锁流式写同目录临时 ZIP，对已压缩扩展名（`mp3`/`m4a`/`aac`/`ogg`/`opus`/`flac`/`webm`/`mp4`）采用 `CompressionMethod::Stored` 避免无意义重压缩，对未压缩音频（如 `wav`）与 `backup.json` 保持 `Deflated`。
   - 以 64 KiB 分块拷贝检查 `AtomicBool` 取消标志并节流（每文件或 ≥100 ms）通过 `AppEvent::BackupTransferProgress` 更新 `export_status`；取消时返回 `StorageError::Cancelled`、删除未完成临时 ZIP 并保持已有目标文件原样；完成时沿用 `atomic_replace_file` 原子替换（若替换失败且目标已不可用则保留临时文件不删）。`Storage::export_user_data_zip` 保留作便捷封装委托至该函数。
2. **两阶段无锁 ZIP 恢复 Staging 与 DB 失败音频回滚（`crates/storage/src/backup.rs`、`crates/app/src/{ecdict_manager.rs,paths.rs,events.rs,state.rs}`）**：
   - 阶段一（完全无锁）`prepare_backup_zip_import(zip_path, user_dir, limits, cancel, on_progress) -> Result<PreparedZipImport>`：先全量静态审查条目（拒绝符号链接、ZipSlip、非法路径、`.import-`/`.zip-import-` 前缀、超限、重复/缺失 `backup.json`、非预期条目）并流式解析校验 `backup.json`，再把本机尚未存在（`symlink_metadata` 判定）的音频解压到独立隐藏暂存目录 `<user_dir>/audio/.zip-import-<uuid>/`。`PreparedZipImport` 的 `Drop` 自动 `remove_dir_all` 清理暂存目录，取消或任一步失败均零文件进入 `<user_dir>/audio/`。
   - 阶段二（短锁提交）`Storage::commit_prepared_zip_import(prepared)`：先通过 `create_pre_import_backup()` 生成 `.pre-import.bak`，再把暂存音频逐个 `rename` 晋升至 `<user_dir>/audio/`（晋升前再次复核 `symlink_metadata` 绝不覆盖并发产生或已有本地文件，使 `merge_audio_path` 的文件存在性判定可见新音频）并登记进 `PromotedFilesRollbackGuard`，随后在单事务内执行 `import_rows_in_tx` 并 `commit`。任一步失败触发 `PromotedFilesRollbackGuard::drop` **仅删除本次新晋升的音频文件**（不动任何既有本地文件）并由 `PreparedZipImport::drop` 清理暂存目录；提交成功后撤防并删除空暂存目录。
   - `AppState.backup`（`crates/app/src/backup/mod.rs` 的 `BackupDomainState`）持有 `export_status`/`import_status`/`cancel_flag` 与 `cancel_backup_transfer()`，后台发送 `AppEvent::Backup(BackupEvent::TransferProgress | TransferCancelled)`；`paths.rs` 的 `is_stale_staging_dir_name` 纳入 `.zip-import-` 前缀，进程异常强杀残留的暂存目录在启动 24 小时清理任务中自动回收。
3. **流式限额 UTF-8 JSON 解析与 SQL 过滤（`crates/storage/src/{backup.rs,lib.rs,v2.rs}`、`crates/app/src/ecdict_manager.rs`）**：
   - 新增无锁流式解析器 `parse_backup_json_from_reader<R: Read>(reader, max_bytes) -> Result<DatabaseExport>`：内部 `BoundedUtf8Reader` 仅用 4 字节栈缓冲跨块增量校验 UTF-8 并强制 `max_bytes` 上限，经 64 KiB `BufReader` 直接喂给 `serde_json::from_reader`，不再分配整文件 `Vec<u8>` 或 `String`；同时在锁外完成 `validate_export_version`。
   - `import_backup_from_path`（JSON 恢复）改为在锁外调用 `parse_backup_json_from_reader`，短锁内只跑 `st.import_backup_export(&export)`；ZIP 内 `backup.json` 与 `Storage::import_backup_json_from_reader` 统一复用该流式解析器。
   - `export_user_data` 改调 `v2::query_ai_generated_curriculum_units(&tx)`（`WHERE origin = 'ai_generated'`）在 SQL 层过滤，跳过内置课程大 JSON 的读取与反序列化。

## Alternatives considered

- **阶段二先提交 SQLite 事务、再把暂存音频 `rename` 进 `<user_dir>/audio/`** — 最强理由是 DB 失败完全不需要音频回滚逻辑；但 `import_rows_in_tx` 中的 `merge_audio_path` 会检查 `resolve_user_audio_path(user_dir, s).is_file()` 来决定候选音频是否可用——若音频尚未晋升到目标目录，合并时对本机已有不同音频的记录会误判候选音频缺失。先晋升并由 `PromotedFilesRollbackGuard` 精确追踪本次新建文件，既保持 `merge_audio_path` 语义完全一致，又保证 DB 失败时零孤儿音频。
- **把 ZIP 导入与导出写成持锁单函数、只把 `CompressionMethod` 改成 `Stored`** — 最强理由是改动面小；但几百 MB 到数 GB 个人音频打包/解压期间持续占用全局 `storage.lock()`，会直接冻结其他后台复习/刷新任务，且仍无取消通道与 DB 失败孤儿清理。沿用本仓库 ECDICT 安装已验证的两阶段「无锁准备 + 短锁提交」范式最稳妥。
- **直接让 `serde_json::from_reader(reader.take(max_bytes + 1))` 自己报 UTF-8 错，不写 `BoundedUtf8Reader`** — 最强理由是少约 90 行代码；但 `serde_json::from_reader` 遇非法字节（如 `[0xff, 0xfe, 0xfd]`）报的是 `StorageError::Json` 而非既有契约锁定的 `StorageError::InvalidBackup`，且到达 `take(max_bytes + 1)` 边界时可能先报语法截断错而非明确的「超过大小上限」。90 行零分配 `BoundedUtf8Reader` 完整保住两个 `InvalidBackup` 契约并彻底省掉大 `Vec<u8>`。

## Consequences

- **收益**：ZIP 备份导出/恢复与独立 JSON 导入的磁盘 IO、压缩/解压与 JSON 解析全部移出 `storage.lock()`，仅快照/提交阶段短暂持锁；已压缩音频（MP3/M4A/OPUS 等）导出零重压缩开销；支持 64 KiB 粒度的协作式取消与实时进度上报；ZIP 恢复任何阶段失败或取消均不留孤儿音频，也不覆盖已有本地文件；JSON 与 ZIP `backup.json` 导入消除整文件 `Vec<u8>`/`String` 峰值内存。
- **代价与已知上限**：暂存目录位于 `<user_dir>/audio/.zip-import-<uuid>/`（与最终目录同文件系统，确保 `rename` 为 O(1) 原子操作），但在导出/恢复进行中需与新音频等量的瞬时磁盘空间；若进程在 Phase 2 晋升一半音频与提交 DB 之间被内核 `SIGKILL` 强杀，重启后 `.zip-import-*` 会在 24 小时后由启动清扫回收，已晋升但未入库的个别文件由后续孤儿音频清扫（PERF-7）兜底；当前 `cancel_backup_transfer()` 已在状态层暴露并就绪，设置页暂未新增取消按钮（保持无 UI 布局变更，后续需要时直接绑定即可）。**重访信号**：当用户反馈超大音频 ZIP（数 GB）恢复需要界面上的显式取消按钮与磁盘可用空间预检提示时，在设置页绑定 `cancel_backup_transfer()` 并补充预检提示。

## Verification

- 本轮核对命令与结果（独立 `base: main` worktree）：
  - `cargo fmt --all -- --check`、`python3 scripts/verify-workspace-boundaries.py --self-test`、`python3 scripts/verify-workspace-boundaries.py`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 全部通过。
  - `crates/storage/tests/backup_atomic_and_limits.rs`（7 passed）：新增 `streaming_json_parser_handles_one_byte_utf8_chunks_and_rejects_truncated_utf8`（1 字节切片流式解析中文+emoji 与截断 UTF-8 拒绝）、`zip_export_uses_stored_for_mp3_deflated_for_wav_and_supports_cancel_and_progress`（校验 MP3=`Stored`/WAV=`Deflated`/JSON=`Deflated`、进度单调递增、中途取消无残留）、`two_phase_zip_import_stages_lock_free_cancels_cleanly_and_rolls_back_audio_on_db_failure`（校验 Phase 1 暂存隔离、中途取消清理、`Drop` 清理、SQLite 触发器模拟 Phase 2 失败时新晋升音频精确回滚而已有本地音频完好无损）。
  - `crates/app/tests/v23_stale_temp_cleanup_and_tts_cooldown.rs`：新增 `startup_cleanup_removes_stale_zip_import_staging_dir_and_app_zip_round_trip_works`（验证陈旧 `.zip-import-*` 启动清理与 App 两阶段 ZIP 导出/恢复闭环）。
  - 全工作区 `cargo test --workspace --locked --no-fail-fast` 与 Agent Notes 三线门禁全部通过。

## Related notes

- 与 [便携音频路径与安全备份恢复](../architecture/2026-12-28-portable-audio-paths-and-safe-backup-restore.md) 部分重叠（将其 ZIP 导出/恢复升级为两阶段无锁 staging、已压缩音频 `Stored` 归档与 DB 失败音频回滚）。
- 与 [备份原子替换、流式 JSON 限制、恢复二次确认与 ErrorScope 隔离](2026-12-29-backup-atomic-write-and-restore-safety.md) 部分重叠（落定该笔记代价上限与重访信号中预留的第三批 ZIP 两阶段无锁 staging 与孤儿音频补偿，并将独立 JSON 导入升级为流式无缓冲解析）。
