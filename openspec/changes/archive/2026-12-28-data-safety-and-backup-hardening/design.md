# Design

## Context

- `AppPaths` 中 `db_path = user_dir.join("user-data.db")`、`audio_dir = user_dir.join("audio")`，因此 `db_path.parent()` 通常就是 `user_dir`；但若用户自定义布局或通过旧目录迁移，`db_path.parent()` 与 `AppPaths.user_dir` 可能不一致，因此 App 显式调用 `Storage::open_with_user_dir(&paths.db_path, &paths.user_dir)`，测试直接 `Storage::open(&tmp.join("user-data.db"))` 时默认取 `db_path.parent()` 恰好等于测试的 `user_dir`。
- `Storage` 的公开查询方法返回 `Material`/`Card`/`SpeakingSession`/`ShadowingAttempt`/`DialogueTurn` 领域结构体；共享的自由查询函数 `query_materials`/`query_all_cards` 等只被 `export_all` 与 `export_user_data` 使用。把「读出时转绝对路径」包在各公开查询方法的 `.map` 结果之后、自由查询函数保持原始 DB 字符串，就能让 `export_user_data` 直接处理原始存储值而不被二次绝对化污染。
- `Storage` 方法返回给 `AppState` 的 `Card.front` 若含相对 `audio_path`，播放器 `play_review_listening_card` 用 `Path::new(&slice.audio_path).is_file()` 判断——读出时把 `Card.front` 内 `audio_path` 从相对 `audio/...` 重写为当前 `<user_dir>/audio/...` 绝对路径即可让全部现有 UI/播放代码零改动继续工作。
- 现有测试夹具里仅 5 处手写 `"audio/..."` 形式伪路径（`storage_integration.rs`、`storage_v2_integration.rs`、`storage_v4_mistakes_shadowing.rs`），更新为 `TempDir` 内真实绝对路径即可保持 `insert(abs) == read()` 严格恒等。
- ECDICT 官方 `1.0.28` `ecdict-sqlite-28.zip`：精确字节 `216,765,132`，SHA-256 `ea01f76a3b3351021ce47077e89234465cc9441c8793054495320d06c0c3f3f6`（GitHub 源与 `gh-proxy.com` 镜像实下载哈希一致），包内唯一文件 `stardict.db`（解压后 `851,288,064` 字节），`stardict` 表 3,402,564 行，`PRAGMA quick_check(1)` 为 `ok`。
- `rusqlite` bundled SQLite 版本支持 `VACUUM INTO ?1`（SQLite ≥3.27 语法允许参数化文件名；若测试发现 `VACUUM INTO` 不支持绑定参数则使用安全转义后拼接单引号字面量——实现时先验证参数化）。`VACUUM` 不能运行在事务内部，所以预导入快照必须在 `unchecked_transaction()` 开启前执行。
- `zip = "2.6.1"` 提供 `ZipWriter::start_file`、`SimpleFileOptions`、`ZipFile::enclosed_name()` 与 `ZipFile::size()`；`ZipWriter` 实现 `std::io::Write` 可直接用 `serde_json::to_writer(&mut zw, &export)` 流式写 `backup.json`。

## Goals / Non-Goals

**Goals:**
- 数据库文件、`cards.front` JSON 与所有导出备份中，凡是 `<user_dir>/audio/` 下的个人音频引用一律为相对路径 `"audio/..."`；导出备份里绝不出现任何机器绝对路径（包括 `source_uri`、`cache/tts`、`assets/dict` 或外部原始文件绝对路径）与 AI Key。
- 旧备份导入绝不回滚本机较新的复习/进度/画像/错题时间戳数据；绝不把本机现存有效音频覆盖成失效路径；导入前必有 `<db>.pre-import.bak` 可人工回滚。
- ECDICT 下载失败、哈希不符、解压超限、schema 错误、磁盘写入失败时，原有 `ecdict.sqlite` 文件与已挂载连接 100% 可用且界面状态如实。
- `english-app` 恢复正常依赖树不含 `reqwest`/`rusqlite`；`english-core`/`english-storage` 不含 `rune`/`antd-rune`；`english-storage` 保持 `#![forbid(unsafe_code)]`。

**Non-Goals:**
- 不引入新的备份加密或云同步协议；不把外部用户原始音频（在 `user_dir/audio` 之外）自动拷贝入库或打包进备份（ZIP 备份只打包 `<user_dir>/audio/` 内的个人文件，外部原始路径在导出时剥离）。
- 不修改 `SCHEMA_VERSION`（保持 v5 / 20 表）或重建 `learner_profile` 等表。
- 不为 OS 磁盘剩余空间调用 FFI（Rust `std` 无安全 API、不额外引 `fs2` 新依赖；用严格下载/解压字节上限 + 临时文件原子替换保证磁盘写满时也只失败临时文件、不损旧文件）。

## Decisions

1. **路径编码纯函数与双射转换规则（`crates/storage/src/backup.rs`）**
   - `pub fn to_stored_user_audio_path(user_dir: &Path, raw: &str) -> String`：
     - 若 `raw` 已是合法安全相对键（`audio/` 前缀，去掉 `audio/` 后余下为非空单段文件名且无 `/`、`\`、`..`）→ 原样返回（分隔符统一 `/`）。
     - 否则把 `raw` 按 `Path` 组件做**词法规范化**（折叠 `.`，解析 `..`，不做 IO 以支持尚未落盘的录音路径）得到 `norm`；若 `norm` 严格位于 `normalize_lexical(user_dir).join("audio")` 之下（取其相对子路径且非空）→ 返回 `"audio/" + 子路径组件以 '/' 连接`；否则原样返回 `raw`（外部路径在本地库兼容保留）。
   - `pub fn resolve_user_audio_path(user_dir: &Path, raw: &str) -> PathBuf`：若 `raw` 是合法安全相对键（`audio/<name>` 或 `audio/sub` 但本应用只用单段，安全校验拒绝任何 `..` 与 `\\`）→ 返回 `user_dir.join(raw_with_native_seps)`；否则原样 `PathBuf::from(raw)`。
   - `Storage` 私有转换包装：`stored_opt(&self, Option<&str>)`、`display_opt`、`stored_front`、`display_front`、`display_card`（把 `Card.front` 内 `ListeningCardFront.audio_path` 用上述两函数互转后 `to_json()` 序列化；若 `to_json` 失败回退原字符串，不 panic）。`to_stored`/`to_display` 只处理非空字符串。
   - 公开读写包装范围：`insert_material`、`get_material`、`list_materials`、`insert_card`、`due_cards`、`new_cards`、`list_cards`、`list_cards_by_item`、`insert_speaking_session`、`list_speaking_sessions_since`、`list_speaking_sessions`、`insert_shadowing_attempt`、`list_recent_shadowing_attempts`、`list_all_shadowing_attempts`、`insert_dialogue_turn`、`dialogue_turns`。插入 `materials` 时同时检查 `cards` 之外的 `source_uri` 不动；删除与候选函数（`audio_candidates_*`、`user_audio_candidate_for_shadowing_attempt`）直接读取原始 DB 值后统一经 `self.display_audio(...)` 返回本机绝对路径给 App 文件回收逻辑使用；`is_audio_path_referenced` 同时用输入原串与 `to_stored` 相对串两个参数做 SQL 等值/ `instr(front, ...)` 匹配（兼容库内绝对与相对混合期）。
   - `migrate()` 在提交前调用 `backup::normalize_paths_in_tx(&tx, &user_dir)`：对 5 张表的音频列 SELECT 非空 `(id, value)`，计算 `to_stored_user_audio_path` 与旧值不同则 UPDATE；`cards.front` 同理（先 `instr(front, '"audio_path"') > 0` 粗筛再解析判断）。已规范为 `audio/...` 的行计算结果等于原值不再 UPDATE，天然幂等。
2. **导出净化（`export_user_data` 专用，不改 `export_all` 的测试语义）**
   - 在 `export_user_data` 组装 `DatabaseExport` 前对每条记录执行纯函数净化（`backup.rs`）：
     - `to_export_audio_opt(user_dir, raw_opt)`：空/空白 → `None`；若经 `to_stored` 后为合法相对 `"audio/..."` → `Some(rel)`；其余（不可移植的外部绝对路径或缓存路径）→ `None`。
     - 非空 String 列（`speaking_sessions.audio_path`、`shadowing_attempts.user_audio_path`）用 `unwrap_or_default()` 得到 `""` 表示导出侧无便携音频引用；导入侧把 `""` 当作「备份未携带该路径」处理，绝不覆盖本机现有值。
     - `cards.front`：若能解析为 `ListeningCardFront`，把内部 `audio_path` 经 `to_export_audio_opt` 得到 `Some(rel)` 或 `""`（空串占位，避免外部绝对路径入 JSON）后重新序列化。
     - `materials.source_uri`：若是本机绝对文件路径（`is_filesystem_absolute_path`：Unix `/` 开头、Windows 盘符 `X:` 或 UNC `\\` 开头，且不以 `http://`/`https://` 开头）→ `None`，否则保留。
     - `learner_profile.external_ecdict_path` 恒 `None`（保持现有行为）。
3. **导入快照、冲突裁决与单事务合并**
   - `write_pre_import_snapshot(conn: &Connection, db_path: &Path) -> Result<PathBuf>`（`backup.rs`）：
     - 若 `db_path` 不存在或不是文件 → 跳过（返回 Ok 空）。
     - 目标 `<file_name>.pre-import.bak`，临时文件 `<file_name>.pre-import-<uuid>.tmp`（同一父目录）。`conn.execute("VACUUM INTO ?1", params![tmp_str])`（先验证 rusqlite 支持绑定参数，不支持则对路径单引号 `''` 转义后拼接字面量——`VACUUM INTO` 不接受 `params` 时改后者）；完成后校验临时文件存在且非空，删除旧 `.pre-import.bak`（若存在），`rename(tmp, target)`。任一步失败清理临时文件并返回 `Err` 中止导入（绝不在快照失败时继续合并写入）。
   - 公开 `import_backup_json(raw_json)`：解析 `DatabaseExport` → 校验 `1 <= schema_version <= SCHEMA_VERSION` → 调 `write_pre_import_snapshot` → 在 `self.conn.unchecked_transaction()` 内调用 `backup::import_rows_in_tx(&tx, &self.user_dir, &export, &mut report)` → `tx.commit()`。
   - 冲突合并规则（`import_rows_in_tx`）：
     - **路径输入规范化**：把 `export` 中各 `audio_path` 先映射为「候选存储值 `Option<String>`」：非空安全相对 `audio/...` 直接保留为相对存储串；旧备份的绝对路径若位于当前 `user_dir/audio` 则转相对存储串；若为本机仍存在的其他绝对文件路径则保留原串（同机旧备份恢复）；若是其他机器上的失效绝对路径（`!Path::new(raw).is_file()`）→ `None`（视为备份未提供有效音频文件）。
     - **本机有效路径保护**：对冲突行先查本机现有 DB `audio_path` 值，用 `resolve_user_audio_path(user_dir, local)` 判断本机指向文件是否存在（`local_file_ok`）、用同一解析器判断候选存储值指向文件是否存在（`inc_file_ok`）。若 `local_file_ok && !inc_file_ok` → 保留本机现有 DB 原值；否则若候选非 `None` → 用候选；候选为 `None` → 回退本机原值。对 `speaking_sessions`/`shadowing.user_audio_path`（`NOT NULL` String）同样用此函数保证返回非空（本地与候选都空时返回 `""`）。
     - **`cards`**：`ON CONFLICT(id) DO UPDATE ... WHERE COALESCE(cards.last_review, cards.created_at) <= COALESCE(excluded.last_review, excluded.created_at)`（`front` 也先转存储相对串再传入；较旧备份卡状态不覆盖较新本机复习状态）。`reviews` 保持既有 `ON CONFLICT` 幂等行为。
     - **`materials`**：`ON CONFLICT` 加 `WHERE materials.updated_at <= excluded.updated_at`，`audio_path` 用上面的合并后值作为 `?` 参数。
     - **`mistakes`**：`ON CONFLICT` 加 `WHERE mistakes.updated_at <= excluded.updated_at`。
     - **`user_word_states`**（在 `v2.rs`）：`state = CASE WHEN excluded.updated_at >= user_word_states.updated_at THEN excluded.state ELSE user_word_states.state END`，`seen_count`/`lookup_count` 仍 `MAX` 合并。
     - **`unit_progress`**（`v2.rs`）：加 `WHERE unit_progress.updated_at <= excluded.updated_at`。
     - **`learner_profile`**（`v2.rs` `upsert_v2_backup_rows`）：加 `WHERE learner_profile.updated_at <= excluded.updated_at`；`external_ecdict_path` 保持 `COALESCE(excluded.external_ecdict_path, learner_profile.external_ecdict_path)`（导出恒为 None → 保留目标机已挂载词典路径）；`report.profile_restored` 仅在该次 `execute` 影响行数 `> 0` 时置 `true`（全新导入必为 `true`，与现有断言兼容）。
     - **`dialogue_turns` 与 `shadowing_attempts`**：私有 helper 增加 `user_dir: &Path` 形参（仅 `backup.rs` 单处调用），`audio_path`/`user_audio_path` 用上述合并逻辑与本地现存值合并（`ref_audio_path` 冲突更新用 `COALESCE(excluded.ref_audio_path, shadowing_attempts.ref_audio_path)` 以便导出剥离了缓存路径时不抹掉本机参考路径）。
     - `report.* += 1` 处理计数保持原语义（统计备份中被处理的对应类型条目数），避免改变既有测试对报告计数的预期。
4. **含音频 ZIP 完整备份与恢复**
   - `ZipLimits { max_json_bytes: u64, max_single_audio_bytes: u64, max_total_audio_bytes: u64 }`：`Default` 为 `256 MiB / 4 GiB / 50 GiB`（测试可注入更小值验证限额）。
   - 导出 `Storage::export_user_data_zip(&self, audio_dir: &Path, zip_out: &Path, exported_at_ms: i64) -> Result<ZipExportReport { pub json_bytes: u64, pub audio_files: usize, pub audio_bytes: u64 }>`：
     - 目标临时文件 `zip_out` 同目录 `<name>.tmp-<uuid>`。创建 `ZipWriter::new(File::create(tmp))`：`start_file("backup.json", SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))` 后 `serde_json::to_writer` 写净化后的 `export_user_data`（紧凑 JSON 即可减小体积）。
     - 遍历 `std::fs::read_dir(audio_dir)`：只处理 `entry.file_type()?.is_file()`（不跟随符号链接），文件名转为纯文件名（无分隔符）作为 `audio/<file_name>` `start_file`，用 `io::copy` 流式写入 zip，统计文件数与字节数。
     - `zw.finish()?` 后确保 tmp 完整非空；若 `zip_out` 已存在先删除旧 zip 再 `rename(tmp, zip_out)`（只有新 zip 完整落盘后才删旧目标，失败只留 tmp 并由 guard 清理）。返回统计。
   - 导入 `Storage::import_backup_zip(&self, zip_path: &Path, audio_dir: &Path) -> Result<(ImportBackupReport, ZipImportAudioReport { pub extracted_new: usize, pub skipped_existing: usize })>`：
     - 第一遍只读 ZIP 目录（不落地任何文件）：必须存在 `enclosed_name() == Some(PathBuf::from("backup.json"))` 的非目录条目；对其余每个非目录条目要求 `enclosed_name()` 为 `Some(p)`、`p.parent() == Some(Path::new("audio"))` 且文件名是非空普通文件名、不以 `.import-` 开头（拒绝一切 `..`、盘符、绝对路径、反斜杠混淆、嵌套目录与符号链接 unix mode 条目——`entry.unix_mode()` 若带 S_IFLNK 位（`0o170000`）则拒绝符号链接条目！）。同时按 `entry.size()` 校验每条与累计字节上限。读取 `backup.json` 文本并解析 `DatabaseExport`、校验版本 `1..=SCHEMA_VERSION`。
     - 调 `write_pre_import_snapshot`（DB 写入前一次快照）。
     - 创建 `audio_dir`；逐个处理 `audio/<name>` 条目：若 `audio_dir.join(name)` 已存在（含符号链接，`symlink_metadata().is_ok()`）→ 跳过并计入 `skipped_existing`（绝不覆盖本机已有音频文件）；否则解压到 `audio_dir/.import-<uuid>.tmp`（用 `.take(entry.size() + 1)` 包裹 reader 边写边限字节并核对实际复制字节数等于声明 `size()`），`rename` 为正式文件名。若中途出错，已通过 DB 导入前的顺序保证**数据库尚未改动**，而落盘的只是新增文件或临时残留（tmp 由 guard 清理），不会破坏任何本机已有数据。
     - 全部音频提取完成后执行一次 `self.conn.unchecked_transaction()` + `import_rows_in_tx` + `commit()`。即使 DB 事务因约束异常回滚，也只有新增的无害音频文件存在，DB 零损坏、本机原文件零覆盖。
5. **ECDICT 流式下载（`english-ai/src/download.rs`）与原子安装（`english-storage/src/ecdict.rs`）**
   - `english-ai` `download`：
     - `DownloadRequest { url, dest_path, max_bytes, timeout_secs, cancel_flag }`、`DownloadOutcome { bytes_written, sha256_hex }`。
     - 新建 `reqwest::Client::builder().timeout(Duration::from_secs(timeout_secs.max(1))).build()`；GET 请求带 `User-Agent: Engez/english-studio`；非 2xx → `AiError::HttpStatus`；`content_length()` 若大于 `max_bytes` → `AiError::InvalidInput("下载内容超过大小上限")`（提前拒绝，不落盘）。
     - 流式 `.chunk().await`：每轮循环先检查 `cancel_flag` → 若置位删除部分临时文件并返回 `AiError::Cancelled`；`written += chunk.len()`，超过 `max_bytes` → 删除部分文件并返回 `InvalidInput` 超限错误；同时用 `Sha256` `update(chunk)` 累积哈希并 `file.write_all` 写入；每 ≥512 KiB 或最后一次调用 `on_progress(written, total)`。完成后 `flush`，清理并返回 hex 哈希（用 hex crate？不引 hex crate，手写 `write!("{b:02x}")` 与现有 `tts_cache_key` 一致）。任何 `Err` 分支统一在返回前 `let _ = tokio::fs::remove_file(&dest_path).await`（用内部 `async fn inner` 包结果后外层 match 清理——干净彻底）。
   - `english-storage` `ecdict`：
     - 常量：`ECDICT_OFFICIAL_ZIP_SHA256`（上述实测值）、`ECDICT_OFFICIAL_ZIP_BYTES = 216_765_132`、`ECDICT_DEFAULT_MAX_ZIP_BYTES = 512 MiB`、`ECDICT_DEFAULT_MAX_UNCOMPRESSED_BYTES = 1_500_000_000`、`ECDICT_DEFAULT_MIN_ENTRIES = 1_000_000`。
     - `EcdictInstallOptions { expected_sha256: Option<String>, expected_zip_bytes: Option<u64>, max_zip_bytes: u64, max_uncompressed_bytes: u64, min_entries: usize, cancel_flag: Option<Arc<AtomicBool>> }`；`EcdictInstallOptions::official()` 填官方钉死哈希与大小，`Default` 为 `expected_*: None`（自定义 URL 用）+ 同样的大小/词条下限上限保护（`min_entries` 默认仍 `1_000_000` 用于生产完整词典；测试构造 Options 时注入 `min_entries: 2`）。
     - 第一步（不持 `Storage` 锁）：`pub fn prepare_ecdict_candidate_from_zip(zip_path: &Path, dest_sqlite: &Path, opts: &EcdictInstallOptions) -> Result<EcdictCandidate>`：
       - 检查取消标志；读 `zip_path` 元数据 `len()`：> `max_zip_bytes` 报错；若 `expected_zip_bytes` 为 `Some` 且不等报错。若 `expected_sha256` 为 `Some`：流式读 zip 文件算 SHA-256（64 KB 缓冲）与期望值（小写比较）不符则报错（绝不进入替换）。
       - 打开 `ZipArchive`，选第一个非目录、跳过 `__MACOSX/`、后缀 `.db` 或 `.sqlite` 的条目（找不到报 `InvalidExternalDict`）；`entry.size()` 为 0 或 > `max_uncompressed_bytes` 直接报错。用 `.take(max_uncompressed_bytes + 1)` 流式复制到 `dest_sqlite` 同目录下唯一候选临时文件 `ecdict.candidate-<uuid>.sqlite.tmp`（同文件系统保证后续 `rename` 原子）。复制字节数与 `entry.size()` 不符或超上限 → 删临时文件报错。再检查一次取消标志。
       - 用只读 `Connection`（`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`）校验候选 `stardict`（`SELECT word, phonetic, translation FROM stardict LIMIT 1` 探针 + `SELECT COUNT(*) FROM stardict`），`count < min_entries` 报错。关闭校验连接（不持有候选文件句柄，Windows 可 rename）。
       - 返回 `EcdictCandidate` RAII 结构体（持有 `temp_path: PathBuf`、`pub entry_count: usize`、`consumed: bool`；`Drop` 在 `!consumed` 时 `remove_file` 清理临时文件——所有 `?` 提前返回自动清理，绝无垃圾残留）。
     - 第二步（调用方短暂持 `storage.lock()` 调用）：`pub fn install_validated_ecdict_candidate(&mut self, cand: &mut EcdictCandidate, dest_sqlite: &Path) -> Result<usize>`：
       - `self.detach_external_ecdict()`（释放当前外部词典文件句柄，旧文件仍在磁盘）。
       - 计算 `prev_path` = `<dest 文件名>.prev`：若旧 `prev_path` 存在先删除；若 `dest_sqlite.exists()` 则 `rename(dest_sqlite, &prev_path)`——若 `rename` 失败，重新 `let _ = self.attach_external_ecdict(dest_sqlite)` 恢复挂载旧文件并返回 Err（旧文件未动）。
       - `std::fs::rename(&cand.temp_path, dest_sqlite)`：若失败 → 回滚 `let _ = std::fs::rename(&prev_path, dest_sqlite)`（把旧文件改名回去）→ `let _ = self.attach_external_ecdict(dest_sqlite)` → 返回 Err。
       - 调用 `self.attach_external_ecdict(dest_sqlite)` 挂载新库：若成功 → `cand.consumed = true; let _ = std::fs::remove_file(&prev_path);` 返回 `entry_count`。
       - 若 `attach_external_ecdict` 仍失败（理论兜底）：删除坏的 `dest_sqlite`，`rename(&prev_path, dest_sqlite)` 恢复旧文件并 `let _ = self.attach_external_ecdict(dest_sqlite)` 重新挂载旧库，返回原错误。`Drop` 因 `cand.consumed == false` 顺带清理临时路径。
     - `Storage::validate_external_ecdict_count(&self) -> Option<usize>` 已有 `external_ecdict_count()` 直接可读。
   - App `ecdict_manager.rs` 编排：
     - `download_and_attach_ecdict_from_url`：判断 `trimmed` 是否等于 `DEFAULT_ECDICT_DOWNLOAD_URL` 或 `MIRROR_ECDICT_DOWNLOAD_URL` → `official()` options，否则 `Default`（生产 `min_entries` 100 万）。`zip_tmp = dict_dir.join(format!("ecdict-{}.download.tmp", Uuid::new_v4()))`（唯一名）。
     - 在 `self.runtime.spawn` 中先异步 `english_ai::download_to_file_with_progress`（进度回调闭包内 `tx.send(AppEvent::EcdictDownloadProgress {...})` + `waker()`）；下载出错（含取消）直接跳过后续，发送 `EcdictStatusChanged { attached: prev_attached, path: prev_path, entry_count: prev_count, message }`（此时旧库从未被 detach 或改动，状态完全真实）。
     - 下载成功后先 `tokio::task::spawn_blocking(move || prepare_ecdict_candidate_from_zip(&zip_tmp, &dest, &opts))`（**不碰 `storage.lock()`**！解压阶段进度事件 stage 改为「正在解压并预校验词典...」）；prepare 失败 → 删 `zip_tmp`，发失败 `EcdictStatusChanged`（同样保留真实旧挂载状态）。
     - prepare 成功后进入短暂 `spawn_blocking`：锁 `storage`，执行 `install_validated_ecdict_candidate`，成功后更新 `profile.external_ecdict_path = Some(dest_str)`、`profile.updated_at = now_utc_ms()`（注意要同时推进 `profile_updated_seq_ms`？直接 `st.upsert_learner_profile` 的 SQL 有 `WHERE updated_at <=` 守卫——把 `profile.updated_at` 取 `now_utc_ms().max(current_db_profile.updated_at + 1)` 保证不被守卫拒绝——实现时先读 `st.get_learner_profile()?.map(|p| p.updated_at)` 再 `max(now, old+1)`）并发送 `EcdictStatusChanged`（附 `entry_count` 来自挂载结果）。最后删除 `zip_tmp`。
   - 从 `crates/app/Cargo.toml` `[dependencies]` 删除 `reqwest.workspace = true`；把 `zip.workspace = true` 从 `[dependencies]` 移到 `[dev-dependencies]`（`v6_tts_and_deletion.rs` 与 `v2_settings_and_export.rs` 测试夹具使用 `zip`）。`rusqlite` 保持仅在 `[dev-dependencies]`（测试 SQL 断言用）。`rg 'reqwest|zip::' crates/app/src` 必须为 0 匹配。
6. **设置页备份恢复 UI 与非阻塞事件**
   - `ecdict_manager.rs` 新增 `export_user_data_zip_to_path(&mut self, out_path: PathBuf)` 与 `import_backup_zip_from_path(&mut self, path: PathBuf)`（与既有 JSON 方法同风格，`self.runtime.spawn` + `spawn_blocking`，分别设置 `export_status` / `import_status` 的 Loading，成功发 `AppEvent::DataExported(path)`（或新事件携带文件数摘要——复用 `DataExported(PathBuf)` 并附带 toast 信息或新增 `ZipDataExported { path, audio_files }`？复用 `DataExported(PathBuf)` 保持最小改动，并在 `ecdict_manager` 无法预写报告细节——加新事件 `AppEvent::ZipBackupExported { path: PathBuf, audio_files: usize }` 与 `AppEvent::ZipBackupImported { report: ImportBackupReport, extracted_audio: usize, skipped_audio: usize }` 或在 `ImportBackupReport` 之外 toast 详细信息：简单用新变体 `AppEvent::ZipBackupExported(PathBuf, usize)` 和 `AppEvent::ZipBackupImported(ImportBackupReport, usize, usize)`，`state.rs` 处理更新 `export_status`/`import_status`、toast 详细数量并 `refresh_all()`（ZIP 恢复引入了新音频文件与合并数据，走完整快照刷新）。失败发 `AppEvent::Error`（`ErrorScope::Stats` 对应导出、同时 `import_status` 需置 Error：参考现有 `AppEvent::Error` 对 `ErrorScope::Settings` 处理 `import_status.is_loading()` 分支——导出用 `ErrorScope::Stats` 既有分支会设 `export_status = Error`，导入用 `ErrorScope::Settings` 走 `import_status.is_loading()` 分支设 `import_status = Error` —— 完全复用现有 `Error` 路由，零新错误事件）。核对现有 `ErrorScope::Stats` 在 `state.rs:1628` 是设 `export_status`——读一下确认。
   - 设置页 `growth_settings.rs`「本地数据分离与备份恢复」卡片：把操作区排成两行 `row` 避免超宽：
     - 行 1：`导出 JSON 备份`（已有按钮）、`导出完整 ZIP（含录音）`（`request_save_file` 对话框，`file_name("english-studio-full-backup.zip")`，`FileFilter::new("ZIP", ["zip"])`，回调调 `export_user_data_zip_to_path`）。
     - 行 2：把原「清理 TTS 缓存」和恢复 `FilePicker` 排布保持整齐：恢复 `FilePicker` 改 `.allowed_extensions(["json", "zip"])`、label「从 JSON / ZIP 备份恢复」，在 `on_change` 中按 `path.extension().eq_ignore_ascii_case("zip")` 调 `import_backup_zip_from_path` 或原 `import_backup_from_path`。
     - 卡片说明文字更新为同时描述 JSON（轻量记录）与 ZIP（含 `user/audio/` 录音文件，自动跳过已存在同名音频）两种模式与导入前自动 `.pre-import.bak` 快照保护。

## Risks / Trade-offs

- [读取返回绝对路径但写入存储相对路径，直接 SQL 查询测试与 `Storage` 方法混用时的字符串形式差异] → 所有测试改走 `Storage` 公开方法或用真实绝对路径断言；直接开 `rusqlite::Connection` 读原始字符串的测试明确断言库里存的是 `"audio/..."`（作为验证点保留）。`is_audio_path_referenced` 同时匹配两种形式保证删除回收不错判。
- [备份导入 `WHERE updated_at` 守卫使既有测试中“用固定较小时间戳覆盖已有行”的预期改变] → 实现后先跑全量 `storage` 测试；逐条检查失败项是合理的新语义（测试需用递增时间戳表达新修改）还是逻辑疏漏。绝不放宽“旧备份不得回滚新数据”的产品不变量。
- [ZIP 恢复跳过已存在同名文件，但导入 DB 的 `audio_path` 指向同一文件名] → 同名文件在本地保留而 DB 引用同一相对路径，两者一致（指向本地那份音频），不会指向不存在文件。
- [外部原始路径（`user_dir` 外）在 JSON/ZIP 导出中被剥离，另一台机器恢复后对应材料无本地音频] → 这是「机器绝对路径不入备份」与「不打包用户目录外文件」的明确取舍：外部文件的所有权属于用户原目录，不应被静默复制进备份或写入他机无效路径；界面与 Note 中明示外部文件需用户自行拷贝或重新导入。
