# Agent Note: 个人音频相对路径落库与可回滚的安全备份合并协议

Status: implemented

## Problem

旧版 SQLite 与备份在路径和数据合并上有四重数据风险：

1. 个人音频路径以机器绝对路径入库并写进 `cards.front` JSON（`ListeningCardFront.audio_path`），而 JSON 备份只剥离了 `learner_profile.external_ecdict_path`，`materials.audio_path`、`materials.source_uri`（存的是文件选择器原始绝对路径）、口语会话录音路径、跟读录音与参考缓存路径全部原样导出——既违反 AGENTS.md「机器绝对路径不入库、不入备份」，又在跨机恢复或把 `--user-dir` 放同步盘跨设备同步时让录音与听力卡失效。且 JSON 备份根本不含音频文件二进制本身。
2. `import_backup_json` 对所有冲突行无条件 `ON CONFLICT DO UPDATE`：把一周前的备份恢复到一直在用的库会回滚 `cards` 的 FSRS 字段（`due`/`stability`/`last_review`/`reps`）、LingQ `state`、单元进度、错题计数与画像设置，同时把本机原本存在的音频文件引用覆盖成旧机器上的失效路径。
3. 导入前没有任何数据库回滚快照，一旦合并结果不符合预期无法撤销。
4. 跨库 ZIP 恢复若直接解包会遭遇 zip-slip、符号链接覆盖或覆盖本机同名文件的风险。

## Decision

1. **库存相对路径 `"audio/..."`，公开方法读出解析为当前 `user_dir` 绝对路径的双射边界**（纯函数集中在 `crates/storage/src/backup.rs`）：
   - 规范相对键定义为 `audio/<filename>`（正斜杠、`filename` 非空且不含 `/`、`\`、非 `.`/`..`、不以 `.import-` 开头）。`to_stored_user_audio_path(user_dir, raw)` 只对严格位于词法规范化后 `<user_dir>/audio` 直接子文件的绝对路径（或已是规范相对键）转为 `"audio/<filename>"`；其他路径原样保留不改动。
   - `Storage` 绑定 `user_dir: PathBuf`（`open_with_user_dir(path, user_dir)` 显式指定；`open(path)` 默认取 `path.parent()`；App 启动 `state.rs` 用 `Storage::open_with_user_dir(&paths.db_path, &paths.user_dir)`）。所有涉及音频列的公开写入（`insert_material`、`insert_card` 的 `front` JSON、`insert_speaking_session`、`insert_shadowing_attempt` 的 `user_audio_path/ref_audio_path`、`insert_dialogue_turn`）先转存储相对串；所有对应公开查询（`get/list_materials`、`due/new/list/list_by_item_cards`、`list_speaking_sessions*`、`list_*_shadowing_attempts`、`dialogue_turns`）返回前把相对键解析为当前 `user_dir` 绝对路径（`cards.front` JSON 内部 `audio_path` 同步重写）。对非相对值原样返回，因此路径在本应用目录内满足 `abs → rel → abs` 严格恒等，上层播放器与 UI 代码零改动。
   - 删除候选与引用查询（`audio_candidates_*`、`user_audio_candidate_for_shadowing_attempt`）返回解析后的本机绝对路径；`is_audio_path_referenced` 同时用原输入与 `to_stored_audio` 相对串双参数匹配各列及 `instr(front, ...)`，保证混合格式期间文件回收判定不错误。
   - `migrate()` 事务内调用 `normalize_paths_in_tx`：对 5 张表音频列与 `cards.front`（先 `instr` 粗筛）把绝对 `user_dir/audio` 值原地改写为相对值，已相对或外部路径计算结果与旧值相同不执行 UPDATE（幂等，重复运行零额外写入）。本次路径规范化本身不增删表、当时 `SCHEMA_VERSION` 保持 `5`（随后第三批因画像新增三偏好列升至现行 `6`，20 张表始终不变，见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../../implemented/architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)）。
2. **备份导出净化只挂在 `export_user_data` 出口**（`sanitize_user_export`，供 JSON 导出与 ZIP 内 `backup.json` 共用；`export_all` 仅供开发/测试保留原语义）：
   - 音频引用只保留相对 `"audio/..."`（`export_audio_opt` 仅接受转换后的合法相对键），外部绝对路径或 `cache/tts` 缓存绝对路径一律变为 `None`（非空 String 列用 `""` 哨兵，`cards.front` 内非便携引用变为 `""`）。
   - `materials.source_uri` 若为本机文件系统绝对路径（`is_filesystem_absolute_path`：排除 `http://`/`https://` 后判断 `/`、`\\`、UNC 或盘符 `X:`）置 `None`，URL 形式来源保留；`learner_profile.external_ecdict_path` 恒置 `None`；AI 凭据从不进入导出。
3. **预导入快照 + 时间戳版本裁决 + 本机有效音频保护的单事务合并**：
   - `Storage::create_pre_import_backup` 在开启写事务之前执行：`VACUUM INTO` 到同目录全新 UUID 临时文件（优先绑定参数 `?1`，不支持时回退单引号转义字面量），校验非空后调用统一的 `english_storage::atomic_replace_file` 原子替换 `<db>.pre-import.bak`（不再先 `remove_file` 删旧：先 `sync_all` 临时文件，Unix 直接 `rename` 原子覆盖并 best-effort `sync_all` 父目录，Windows 先试直接 `rename`、被拒时把旧文件改名到唯一 `.prev-<uuid>.tmp` 后重试并在失败时立即回滚，只有替换成功才删旧副本）。`VACUUM INTO` 产出自包含完整数据库（不依赖 `-wal` 文件），能包含尚未 checkpoint 的已提交数据。若快照任一步失败则中止整个导入并清理临时文件，绝不无快照冒险合并。
   - `import_backup_json` 与 `import_backup_zip` 共用同一内部函数 `import_rows_in_tx(tx, user_dir, export, report)`（在单个 `unchecked_transaction` 内执行、禁用 `INSERT OR REPLACE`、继续沿用既有存在性/外键前置检查）。冲突规则：
     - `cards`：`ON CONFLICT` 追加 `WHERE COALESCE(cards.last_review, cards.created_at) <= COALESCE(excluded.last_review, excluded.created_at)`（卡片无 `updated_at` 列，用最后复习时间/创建时间代理版本）。
     - `learner_profile`（`upsert_v2_backup_rows`）、`unit_progress`、`mistakes`、`materials`：`ON CONFLICT` 追加 `WHERE <table>.updated_at <= excluded.updated_at`（较新或相等更新，严格更旧拒绝覆盖）。`profile` 的 `external_ecdict_path` 继续 `COALESCE(excluded..., local...)` 保留本机挂载路径，`report.profile_restored` 按实际 `changed > 0` 设置。
     - `user_word_states`：`state` 用 `CASE WHEN excluded.updated_at >= local.updated_at` 取值，`seen_count`/`lookup_count` 保持 `MAX` 合并。
     - 音频路径逐行合并：候选先经 `normalize_incoming_opt`（规范相对 `audio/...` 保留；位于当前 `user_dir/audio` 的绝对路径转相对；其他绝对路径仅当 `Path::new(raw).is_file()` 在本机存在时保留原串，否则判为 `None`），再经 `merge_audio_path` 判定：若本机现有引用指向的文件存在、而候选解析后的文件在本机不存在则保留本机原值；若本机不存在或候选也存在则用候选（候选为相对 `audio/...` 时即使文件暂未落盘也保留该相对引用，支持“先恢复 JSON、后补拷音频文件”）。`speaking_sessions` 在导入时保留 `items` 存在性前置检查（孤儿会话跳过避免外键回滚整事务）。
4. **含个人音频的 ZIP 备份与安全恢复（扁平固定布局 + 可选外部音频副本 + 绝不覆盖本机文件）**：
   - `export_user_data_zip(zip_out, exported_at_ms)`（默认关闭外部副本，委托 `export_user_data_zip_with_options(..., include_external_audio = false, &ZipBackupLimits::default())`；App 侧两阶段无锁导出通过 `Storage::collect_raw_external_audio_refs` + `write_user_data_zip_from_export_with_options` 在释放 `storage` 锁后完成磁盘复制）在同目录写临时 `.tmp-<uuid>` zip：默认关闭时仅写 `backup.json`（`DatabaseExport.external_audio` 为 `None` 且 `skip_serializing_if` 省略该键）与扁平 `audio/<filename>` 普通文件，布局与旧版 100% 一致；开启「包含引用的外部音频副本」会话开关（默认关闭、不落盘）且存在合规外部普通文件时，只读收集与 `is_audio_path_referenced` 完全重合的 5 处个人音频列（`materials.audio_path`、`speaking_sessions.audio_path`、`dialogue_turns.audio_path`、`shadowing_attempts.user_audio_path`、`cards.front` 内 `audio_path`，显式排除 `ref_audio_path` 与符号链接），按 canonical 路径去重并在预算内写入扁平 `external_audio/<4位序号>-<安全ASCII名>` 与版本化 `external_audio` 清单（`version = 1`，仅存 ZIP 条目名与 `(field, id)` 引用，零机器绝对路径泄漏，超预算/不可读项跳过并报告数量）。独立 JSON 备份（个人与全库）同样先短锁导出 `DatabaseExport`、无锁流式写临时文件再 `atomic_replace_file` 替换，且 `sanitize_user_export` 始终置 `external_audio = None`；独立 JSON 导入默认限 `DEFAULT_JSON_IMPORT_MAX_BYTES = 512 MiB`（`import_backup_json` / `import_backup_export` 忽略任何 `external_audio` 清单字段，避免无音频文件时产生幽灵路径）。
   - `import_backup_zip` / `prepare_backup_zip_import` + `commit_prepared_zip_import`（`ZipBackupLimits` 默认 `256 MiB` JSON、`4 GiB` 单音频、`50 GiB` 总音频，外部副本独立预算 `512` 条目 / `4 GiB` 单文件 / `20 GiB` 外部总量且并入 `50 GiB` 总音频预算）分两阶段：
     - **落盘前全量静态审查**：`by_index(i)`（`zip 9` 在返回条目前已拒绝中央目录重名并校验本地头与中央目录头一致，见 [CI 门禁笔记](../../implemented/process/2026-12-28-ci-quality-boundary-audit-gates-and-release-version-stamping.md)）与 `entry.name()` 的错误均经 `zip_to_storage_err` 归为 `InvalidBackup`；随后 `entry.is_symlink()` 为真、或 `enclosed_name()` 为空、或名称含 `\`、`:`、NUL、以 `/` 开头、`external_audio/` 下出现目录条目、或文件不属于精确 `backup.json` / 单段 `audio/<filename>` / 单段安全 `external_audio/<filename>`（拒绝子目录与点开头临时名）均拒绝；并在建 `.pre-import.bak` 快照与落盘前校验 `external_audio` 清单双向一致性（`version == 1`、清单条目集合与 ZIP `external_audio/` 集合严格相等、`refs` 非空、全清单 `(field, id)` 唯一且均指向 `backup.json` 有效记录）。
     - **非覆盖落盘与事务内映射**：外部副本在无锁暂存阶段边流式复制边计算 SHA-256，派生标准 36 位连字符 UUID 目标名 `<uuid>.<安全扩展名>`；提交阶段先建 `.pre-import.bak`，若目标已存在且为同大小普通文件则复用计入跳过，若大小不符或为符号链接则分配新随机 UUID 绝不覆盖；随后仅按清单 `(field, id)` 预映射内存副本 `export_for_tx` 为 `"audio/<落盘文件名>"` 再调用原 `import_rows_in_tx`（自动协同时间戳防旧回滚与未映射本地行保护），失败时由 `PromotedFilesRollbackGuard` 回滚本次新建文件。旧版 ZIP 导入器因白名单仅接受 `backup.json` 与 `audio/` 会在快照前干净拒绝含 `external_audio/` 的包；默认关闭则双向兼容。嵌套与 `.import-` 前缀）、重复/缺失 `backup.json`、大小超限——任一条命中立即 `InvalidBackup` 返回，此时未创建任何文件、未动数据库。读 `backup.json` 时同样按 `max_json_bytes + 1` 限流读取并复核字节数，解析并校验 `schema_version` 在 `1..=SCHEMA_VERSION`。
     - 静态审查与 JSON 校验通过后调用一次 `create_pre_import_backup()`，随后逐个解压音频：目标路径已存在（用 `symlink_metadata` 判断，覆盖普通文件与符号链接）则跳过计入 `skipped_existing_audio_files` 绝不覆盖；新文件写到 `.import-<uuid>.tmp`（`.take(size+1)` 限流且核对 `copied == declared_size`）后 `rename` 落盘。所有音频就绪后再开启一个数据库事务调用 `import_rows_in_tx` 合并。即使落盘内容被伪造声称是符号链接，写入流程也只写普通文件字节，绝不会在磁盘上创建符号链接或跟随目录外链接。

## 不变量与回滚操作约定

- `<user_dir>/audio` 下音频在 SQLite 中 MUST 为 `"audio/..."` 相对串；`export_user_data*`（JSON 与 ZIP 内 JSON）MUST NOT 包含 `user_dir`、`data_dir`、外部原文件或 `external_ecdict_path` 的机器绝对路径，也绝不包含 API Key。
- 任何备份导入 MUST 先成功生成 `<db>.pre-import.bak` 再写库；回滚方式：关闭应用后用 `<db>.pre-import.bak` 替换 `user-data.db`（该快照是独立完整 SQLite 文件，无需配套 `-wal`）。`.pre-import.bak` 只保留最近一次导入前的状态（每次导入原子覆盖更新），不是历史版本库。为防止并发恢复覆盖唯一回滚快照或把第一次已导入状态写成快照，App 侧 `import_status` 为 `Loading` 时所有导入/导出方法入口与按钮/文件选择器一律拒绝或禁用（二次确认横幅见 [备份原子替换与恢复确认安全加固笔记](../../implemented/bug-fix/2026-12-29-backup-atomic-write-and-restore-safety.md)）。
- 旧备份恢复仍允许 `items` 不存在时跳过 `segments`/`cards`/`speaking_sessions` 等孤儿子行（保持外键不报错）；`materials` 与 `items` 自身冲突按上述时间戳守卫合并。相关删除侧引用检查规则见 [用户记录删除闭环与严格白名单个人音频回收](../../implemented/feature/2026-12-28-user-record-deletion-and-audio-reclamation.md)（该笔记已同步双形式引用匹配与显示绝对候选路径事实）。

## Alternatives considered

- **冲突时一律本地优先（`INSERT OR IGNORE` 跳过所有已存在 ID）** — 最强论据是最彻底杜绝“旧备份回滚新数据”且 SQL 极简；但当用户是想把**另一台设备上更新的备份**恢复到本机（本地 ID 已存在但版本较旧）时，`INSERT OR IGNORE` 同样会把新数据全部跳过，失去恢复意义。采用按记录时间戳比较的双向 last-write-wins（谁新谁生效）同时支持“防旧回滚”与“用新备份前滚”两种真实场景。
- **存库绝对路径、只在导出 JSON 时临时转相对路径** — 最强论据是完全不用改各 `insert`/`select` 方法和 `migrate()` 规范化；但 AGENTS.md 要求机器绝对路径不入库本身，且把 `--user-dir` 目录整体放 OneDrive/同步盘跨机同步时同步的就是数据库文件本身，库内绝对路径依然会指向 A 机器路径失效。因此必须库内也存相对路径并在 Storage 边界透明解析。
- **在播放器/UI 的每个 `audio_path` 使用处临时拼接 `user_dir` 解析** — 最强论据是 Storage 层纯搬运字符串无需理解路径语义；但路径散在 5 张表列与 `cards.front` JSON 字符串内部，全应用二十余处播放、存在性检查、时长探测、跟读参考路径与删除回收点容易漏改一处导致行为不一致。集中在 `Storage` 公开读写边界转换让所有现有调用方自动正确。
- **ZIP 导入覆盖同名音频文件以保证和备份严格一致** — 最强论据是恢复结果与源机器文件逐字节一致；但在同一台机器把旧备份合并回正在使用的库时，同名 UUID 录音若已被本地重新生成/补全就会被旧版本覆盖丢失。选择“已存在即跳过并报告数量”，兼顾跨机全新恢复与原地合并安全。

## Consequences

- **收益**：数据库与所有导出备份中不再出现用户目录内音频的绝对路径，整体移动 `--user-dir` 或跨机恢复 ZIP 后音频引用自动指向新根目录且真实可播；外部文件路径与 TTS 缓存路径零泄漏；导入自带可回滚快照，且旧备份绝不回滚新 SRS/词态/进度/错题/画像，也不覆盖本机现存有效音频；ZIP 抗 zip-slip、符号链接、zip bomb 且绝不覆盖本机同名音频。
- **代价与已知上限**：默认关闭外部音频副本开关时，位于 `<user_dir>/audio` 之外的用户外部原始音频不会被复制进备份（尊重原目录文件所有权与旧版双向兼容），跨机恢复这类材料需用户手动拷贝或在导出时显式开启「包含引用的外部音频副本」开关（开启后打包进 `external_audio/` 并在恢复时落盘为 `audio/<UUID>.<ext>`，单包受 `512` 条目 / `4 GiB` 单文件 / `20 GiB` 外部总量 / `50 GiB` 总音频预算约束，且旧版导入器会拒绝含 `external_audio/` 的 ZIP）；`cards` 无独立 `updated_at`，冲突代理 `COALESCE(last_review, created_at)` 在“本地只改了卡片文本但复习时间不变且时间戳相等”的边缘情况下仍可能接受同时间戳导入（`<=` 允许相等幂等覆盖）；`unit_progress` 按 `updated_at` 更新行时 `best_score` 也随整行更新（非永远取最大值）；直接对未 checkpoint 的 WAL 数据库做裸文件复制会漏 WAL 页（迁移备份走 `wal_checkpoint`，预导入快照走 `VACUUM INTO` 避免此坑，外部用户手动拷库也应注意）。**重访信号**：当用户反馈卡片文本编辑合并冲突或需要卡片内容独立版本号时，在后续 schema 版本给 `cards` 增 `updated_at` 列；当个人 `audio/` 或外部音频超过 `ZipBackupLimits`（如 20 GB 外部 / 50 GB 总音频）时需支持分卷或流式重打包；当用户要求“恢复备份后完全清空多余本地数据”（镜像式恢复而非合并）时新增显式的“覆盖式恢复”模式并强制二次确认与快照。

## Verification

- `cargo test -p english-storage`：`crates/storage/tests/storage_backup_safety.rs`（6 个测试）覆盖：`relative_user_audio_paths_bijection_legacy_normalize_and_rebind`（公开/原始 SQL 双形式验证、迁移幂等、`wal_checkpoint` 后迁移到新 `user_dir` 重绑定且文件可定位）、`export_user_data_strips_all_machine_paths_and_secrets`（外部/缓存/词典路径、`source_uri` 绝对路径、`external_ecdict_path` 全剥离且 URL 保留）、`older_backup_never_rolls_back_newer_records_and_keeps_local_valid_audio`（旧备份不回滚卡片/SRS/词态/进度/画像、保留本机 `external_ecdict_path`、`.pre-import.bak` 含导入前状态、更新备份中失效音频不覆盖本机有效音频）、`pre_import_snapshot_failure_aborts_import_without_db_changes`（只读目录导致 `VACUUM INTO` 失败时导入中止且库不变）、`full_zip_round_trip_never_overwrites_local_and_rejects_zipslip`（跨目录 ZIP 含音频往返、二次导入不覆盖本地修改音频、`../`、绝对路径、盘符、嵌套、额外文件、二进制构造真实 S_IFLNK 中央目录条目及大小预算全部拒绝且零副作用）。
- 既有 `storage_integration`、`storage_v2_integration`、`storage_v3/v4/v5` 全绿（仅把 5 处假 `"audio/..."` 相对字符串夹具改成非路径标记串 `"fixtures/..."` 以保持原有结构体恒等断言）。
- **Windows 文件句柄与路径断言纪律（经 `windows-latest` CI 真实踩坑验证）**：① 测试里为校验 `.pre-import.bak` 内容而 `Storage::open(&bak_path)` 打开的 `bak_storage` 必须在下一次调用 `import_backup_json`/`import_backup_zip` 之前 `drop`——`Storage::open` 以 WAL 模式打开 `.bak`，下一次导入的 `create_pre_import_backup` 会 `remove_file` 替换旧 `.bak`，Windows 对仍被本进程占用的文件拒绝删除并报 `Os { code: 32 }`（`ERROR_SHARING_VIOLATION`），而 Linux/macOS 允许删除已打开文件因此本地无法暴露。② 断言从 DB 读回的重绑定绝对路径时用 `PathBuf::from(...)` 与 `user_dir.join(...)` 做组件比较，不用 `to_string_lossy()` 字符串相等——夹具 `join("audio/x.wav")` 的内嵌 `/` 在 Windows 字符串里保留为 `/`，而存储重绑定输出原生 `\`（单段文件名 `join` 则无此差异）。③ 构造符号链接测试夹具必须显式 `.system(zip::System::Unix).unix_permissions(...)`（或写中央目录时同时把 `version_made_by` 高字节写成 Unix）：`ZipWriter` 在 Windows 默认 `system = System::Dos`，而 `zip` 的 `entry.is_symlink()` 只在 `system == System::Unix` 时读取 `external_attributes` 高 16 位的 Unix mode，仅改 `external_attributes` 在 Windows 上不会判为符号链接（导入器本身也只写普通文件、从不创建链接）。
