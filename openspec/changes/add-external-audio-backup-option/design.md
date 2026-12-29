# Design

## Context

- 动机见 `proposal.md`（Why）。以下均为亲自阅读当前源码核实的事实：
- `DatabaseExport`（`crates/storage/src/lib.rs:52-91`）派生 `Serialize, Deserialize`，**没有 `#[serde(deny_unknown_fields)]`**；后加字段（如 `learner_profile`、`shadowing_attempts` 等）均带 `#[serde(default)]`。无 `..` 的结构体字面量构造点只有 `lib.rs:927`（`export_all`）和 `lib.rs:990`（`export_user_data`）两处，`crates/storage/tests/` 与 `crates/app/` 不直接构造 `DatabaseExport` 字面量。`SCHEMA_VERSION` 当前为 `6`（`validate_export_version` 允许导入 `1..=SCHEMA_VERSION`）。
- 导出净化与 ZIP 导出（`crates/storage/src/backup.rs`）：
  - `Storage::export_user_data`（`lib.rs:961-1016`）在事务里查出原始行后立即调用 `sanitize_user_export`（`backup.rs:186-212`）返回净化后的 `DatabaseExport`。`sanitize_user_export` 对 `materials.audio_path`、`speaking_sessions.audio_path`、`dialogue_turns.audio_path`、`shadowing_attempts.user_audio_path` 与 `cards.front` 内 `audio_path` 统一调 `export_audio_opt`：只有安全相对键 `audio/<filename>` 被保留，外部绝对路径一律变 `None`（非空 String 列用 `""` 哨兵，`cards.front` 内为 `""`）；`materials.source_uri` 为本机绝对路径时置 `None`（URL 保留）；`external_ecdict_path` 置 `None`。**因此从 `export_user_data` 的返回值里已经拿不到外部原始路径，打包外部文件必须另行从 SQLite 读取未净化的原始音频列。**
  - `export_user_data_zip(zip_out, exported_at_ms)`（`backup.rs:381-451`）：写同目录 `.<file_name>.tmp-<uuid>` 临时 zip（RAII `TempFileGuard`），先 `start_file("backup.json")` 流式写净化 `export_user_data`，再把 `<user_dir>/audio/` 下按文件名排序、`DirEntry::file_type().is_file()`（不跟随符号链接）的普通文件以扁平 `audio/<filename>` 写入，`finish()` 且非空后删旧目标 zip 并 `rename` 落盘。当前导出侧不检查 `ZipBackupLimits`。
- ZIP 导入与安全合并：
  - `ZipBackupLimits`（`backup.rs:651-665`）默认 `max_json_bytes = 256 MiB`、`max_single_audio_bytes = 4 GiB`、`max_total_audio_bytes = 50 GiB`；`storage_backup_safety.rs:680,688` 以 `..ZipBackupLimits::default()` 构造小阈值，新增字段带默认值不会破坏该字面量编译。`ZipExportReport` 与 `ZipImportReport` 的结构体字面量只在 `backup.rs` 内部构造。
  - `import_backup_zip_with_limits`（`backup.rs:457-602`）静态审查阶段（第 556 行 `create_pre_import_backup()` 之前）逐条 `by_index(i)`（`zip 9` 在返回条目前已拒绝中央目录重名并校验本地头/中央头一致，`zip_to_storage_err` 把非 IO `ZipError` 归为 `InvalidBackup`），拒绝 `is_symlink()`、`enclosed_name().is_none()`、含 `\`/`:`、以 `/` 开头；`entry.name()` 在 `zip 9` 返回 `ZipResult<Cow<str>>`，非 UTF-8 条目名经 `map_err(zip_to_storage_err)?` 直接报错。当前 `if entry.is_dir() { continue; }` 跳过目录条目；文件白名单只接受精确 `backup.json` 和单段 `audio/<filename>`（非空、不含 `/`、非 `.`/`..`、不以 `.import-` 开头），其余一律 `InvalidBackup("ZIP 包含非预期的文件条目：...")`。随后读 `backup.json`（限流 `max_json_bytes + 1`）并反序列化 `DatabaseExport`、校验版本，通过后才 `VACUUM INTO` 生成 `.pre-import.bak`。
  - 音频落盘：对 `audio/` 条目用 `symlink_metadata` 判断目标已存在（含符号链接）则跳过并计 `skipped_existing`，新文件写 `.import-<uuid>.tmp`（`.take(size+1)` 限流并核对 `copied == declared_size`）后 `rename`；**全部音频落盘后才开启一个 `unchecked_transaction()` 调 `import_rows_in_tx` 并 commit**。
  - `import_rows_in_tx`（`backup.rs:681` 起）与各子模块行合并现状：
    - `materials`：`normalize_incoming_opt`（相对 `audio/...` 保留；本机 `user/audio` 绝对路径转相对；其它绝对路径仅当 `Path::new(raw).is_file()` 本机存在才保留，否则 `None`）→ `merge_audio_path`（本机文件存在而候选解析文件不存在时保留本机；候选非 `None` 时优先候选）→ 绑定进 `ON CONFLICT(id) DO UPDATE ... WHERE materials.updated_at <= excluded.updated_at`。
    - `cards`：直接 `to_stored_front(user_dir, &c.front)`，带 `WHERE COALESCE(cards.last_review, cards.created_at) <= COALESCE(excluded.last_review, excluded.created_at)` 时间戳守卫。
    - `speaking_sessions`：`normalize_incoming_opt` + `merge_audio_path`（无 `updated_at` 列，`ON CONFLICT` 无时间戳 `WHERE`，但有 `item` 存在性前置检查）。
    - `dialogue_turns`（`v2.rs:1670-1725`）：`normalize_incoming_opt` + `merge_audio_path`，另有 `session_id` 存在性与 `(session_id, turn_idx)` 占用检查。
    - `shadowing_attempts`（`mistakes_v4.rs:322-377`）：`user_audio_path` 走 `normalize_incoming_opt` + `merge_audio_path`；`ref_audio_path` 只走 `normalize_incoming_opt` 且 `COALESCE(excluded.ref_audio_path, local)`。
- 删除回收白名单与引用检查：
  - `reclaimable_owned_audio_path`（`crates/app/src/state_deletion.rs:20-39`）要求：路径存在、`symlink_metadata` 为非符号链接普通文件、`canonicalize` 后父目录严格等于 canonical `audio_dir`、文件名 stem 为 `str` 且 `len() == 36` 且 `Uuid::parse_str(stem)` 成功（即 `<36位连字符UUID>.<ext>`）。
  - `Storage::is_audio_path_referenced`（`lib.rs:581-603`）精确检查 5 处：`materials.audio_path`、`speaking_sessions.audio_path`、`shadowing_attempts.user_audio_path`、`dialogue_turns.audio_path`、`cards.front` 的 `instr` 字面包含（原串与 `to_stored_audio` 相对串双参数匹配）。**它刻意不检查 `shadowing_attempts.ref_audio_path`**，且删除回收候选也从不包含 `ref_audio_path`（`state_deletion.rs:344-349`）。
  - `import_backup_zip` 在 DB 事务失败时当前不会回收已落盘的新 `audio/` 文件（既有行为）；本设计只对本次新建的外部副本文件做失败清理，不改变旧 `audio/` 路径行为。

## Goals / Non-Goals

**Goals:**
- 提供默认关闭的「包含引用的外部音频副本」选项；关闭时导出的 ZIP 条目集合与 `backup.json` 序列化结果与现有版本完全一致，新旧版双向无缝导入导出。
- 开启时把 DB 个人音频引用指向的外部普通音频**只读**复制进 ZIP 的 `external_audio/<安全扁平名>` 命名空间，同名/奇怪字符/非 UTF-8 原名互不覆盖、不泄露外部绝对路径，预算与 ZIP 白名单严格受控。
- 恢复时外部副本写入 `<user_dir>/audio/` 下符合 `reclaimable_owned_audio_path` 规则的 UUID 文件名普通文件，并在同一 SQLite 事务内只把清单绑定的记录字段映射到新相对引用，与 `.pre-import.bak` 快照、时间戳防旧回滚、本机有效音频保护规则协同。
- 明确旧版/新版兼容边界：默认关闭双向兼容；开启时新版完整恢复，旧版在写盘/写库前干净拒绝 ZIP 中的 `external_audio/` 条目。
- 保持 5 crate 边界：`english-storage` 纯逻辑零 UI 依赖且不依赖 `reqwest`/`rune`，`english-app` `src` 不直接调用 `zip` 或 SQL，所有导出/导入在 `spawn_blocking` 执行。

**Non-Goals:**
- 发音声学模型（GOP / wav2vec2）属报告 5a 独立评估，不纳入本变更（不引入相关模型权重、依赖或备份打包逻辑）。
- 不提升 `SCHEMA_VERSION`（保持 `6`）、不新增 SQLite 表或列，不改变 `export_user_data_json` / `export_user_data` 的 JSON 字段值净化规则（独立 JSON 备份不携带音频二进制，仍剥离外部绝对路径）。
- 不打包 `shadowing_attempts.ref_audio_path` 参考音或 `cache/tts` 缓存引用（原因见决策 3：与 `is_audio_path_referenced` 回收引用集严格对齐，且缓存/参考音可再生成）。
- 不跟随源文件符号链接或复制目录、命名管道等特殊文件；不实现「镜像覆盖式恢复」或删除目标机上备份里不存在的本地行/文件。
- 不把开关状态持久化到 `config.toml`、SQLite 或备份文件（每次启动默认关闭，防止用户在跨机/分享备份时误带外部文件）。

## Decisions

### 1. 核心方案权衡：落受管 `audio/` 并事务内映射 vs 保持外部原始路径只存清单

**拍板采用方案 A：外部副本随包恢复进 `<user_dir>/audio/<UUID>.<ext>` 受管新文件，并在导入同一事务内把清单绑定记录的音频引用映射为相对 `audio/<filename>`。**

- **对手方案 B（最强理由先写）：保持外部原始路径不变、ZIP 或清单只存「原绝对路径 → 音频副本/目标位置」对照清单，恢复时仍写回原外部路径（或把原外部绝对路径直接存进数据库）** —— 最强理由：
  1. 用户在原机器原地恢复或跨机目录结构完全一致时，文件回到熟悉的原目录，用户在 Finder/资源管理器里还能在原位置找到它；
  2. 清单天然就是「路径字符串 → 文件」的一一映射，不需要按记录 ID/字段逐行改写 `materials`、`cards.front` 等多处字段；
  3. 若把原绝对路径写进数据库（外部绝对路径在 `to_stored_user_audio_path` 中原样保留），现有播放代码无需改动。
- **否定方案 B 的具体理由（为何选 A）**：
  1. **直接撞硬安全红线与主规格**：AGENTS.md 与 `sqlite-v4-migration-and-storage` 主规格（`Backup export strips machine absolute paths and non-portable references`）强制要求备份（含 `backup.json`）绝不包含机器绝对路径；把原外部路径写进清单就等于把本机目录结构写进 `backup.json`，且把清单给任何人或放同步盘即泄露隐私。
  2. **跨机恢复根本不可靠**：另一台机器用户名/盘符不同（Windows `D:\English\...` vs macOS `/Users/alice/...`），原路径通常不存在；若强行写到原绝对路径需要越权创建目录或写系统盘根目录，破坏「只在 `<user_dir>` 内写文件、绝不越界」的安全边界。
  3. **冲突与所有权混乱**：写回原路径可能覆盖用户后来放进该目录的同名新文件（违背绝不覆盖原则），或绕过 `user/audio` 受管目录导致未来清理/迁移 `--user-dir` 时再次失联。
- 方案 A 的收益：恢复后所有映射引用都是相对 `audio/<UUID>.<ext>`，存 SQLite 也是相对串，公开查询自动解析为新机器 `user_dir` 绝对路径；路径集中在 `<user_dir>/audio/` 内受管，跨机、移动 `--user-dir` 都可用，且删除回收规则现成适用。

### 2. `backup.json` 可选清单字段、serde 实测结论与默认关闭零差异保证

- 实测结论：`DatabaseExport` **无 `deny_unknown_fields`**。serde 默认行为会忽略结构体未声明的未知字段，因此旧版本反序列化含新清单键的 `backup.json` 时不会报「未知字段」错误；但 `schema_version` 若被改大，旧版 `validate_export_version`（`schema_version > SCHEMA_VERSION` 拒绝）会直接把整包拒掉。因此：
  - **`SCHEMA_VERSION` 保持 `6` 不动**，`DatabaseExport.schema_version` 照旧写当前 `6`。
  - 在 `DatabaseExport` 新增：
    `#[serde(default, skip_serializing_if = "Option::is_none")] pub external_audio: Option<ExternalAudioManifest>`。
  - 同步给 `lib.rs:927` 与 `lib.rs:990` 两个字面量加 `external_audio: None`（同时 `sanitize_user_export` 不动该字段，保证独立 JSON 导出恒为 `None` 不输出键）。
- **默认关闭 100% 一致**：开关关闭时 `export.external_audio` 恒为 `None`，`skip_serializing_if` 让 `serde_json::to_writer` 完全不输出 `"external_audio"` 键；ZIP 写入循环完全不写 `external_audio/` 条目，条目顺序仍为 `backup.json` 在前、随后按文件名排序的 `audio/<filename>`，因此相同 `exported_at_ms` 与相同文件内容下输出 ZIP 与旧版结构逐字节等价（压缩流元数据一致时字节也一致，至少条目名序列、压缩方式与 `backup.json` 字节 100% 一致）。
- **开启但无外部文件可打包时同样保持干净**：若用户打开了开关但 DB 没有任何符合条件的外部音频引用，把 `export.external_audio` 设为 `None`（不输出空 `files: []` 的清单），避免制造无意义的额外字段。
- **清单结构（零机器路径、零原文件名必需）**（定义在 `crates/storage/src/backup.rs`，经 `lib.rs` `pub use` 导出）：
  - `ExternalAudioManifest { pub version: u32, pub files: Vec<ExternalAudioBundleEntry> }`（`version` 恒为 `1`）。
  - `ExternalAudioBundleEntry { pub entry: String, pub refs: Vec<ExternalAudioRef> }`，`entry` 为 ZIP 内完整条目名（如 `"external_audio/0001-lecture.mp3"`）。
  - `ExternalAudioRef { pub field: ExternalAudioRefField, pub id: String }`（`id` 为对应行 `Uuid` 的标准字符串 `id.to_string()`），`ExternalAudioRefField` 带 `#[serde(rename_all = "snake_case")]`：`material_audio` / `speaking_session_audio` / `dialogue_turn_audio` / `shadowing_user_audio` / `card_front_audio`。
  - 同一外部文件被多条记录/字段引用时合并到一个 `ExternalAudioBundleEntry` 的 `refs` 列表中（去重排序），恢复时该文件只落盘一次、多行共享同一 `"audio/<UUID>.<ext>"` 相对路径。
- **对手方案（最强理由优先）**：
  - *不加 `skip_serializing_if`，关闭时也写 `"external_audio": null`* —— 最强理由：序列化逻辑最简单，不用条件跳过。—— **被否**：关闭时 JSON 字节与字段集合会与旧版不同（虽然旧版能忽略，但违背「默认关闭时 ZIP 内文件布局与旧版 100% 一致、`backup.json` 字段集合完全一致」的最强兼容性承诺，也会使严格 schema 校验的外部工具多出键）。
  - *另建独立 `manifest.json` 放进 ZIP 而不动 `DatabaseExport`* —— 最强理由：完全不改 `DatabaseExport` 结构体与那两处字面量构造点。—— **被否**：旧版导入器连 `backup.json` 和 `audio/` 以外的任何文件名都拒绝（`InvalidBackup`），独立 `manifest.json` 与 `external_audio/` 一样触发旧版拒绝，却要多维护一套 JSON 读写、字节预算和一致性命名校验；放进 `backup.json` 可选字段可复用已有 JSON 字节预算与单次解析，且默认关闭时零痕迹。
  - *把外部副本引用直接写成 `external_audio/<name>` 放进 `materials.audio_path` 等行字段* —— 最强理由：行记录自带路径不用清单反查。—— **被否**：`is_safe_relative_audio_key` 只认 `audio/` 前缀，`normalize_incoming_opt` 会把 `external_audio/...` 当非本机路径判为 `None`（或更糟地尝试 `Path::new("external_audio/...")` 本机相对文件存在性），要改 5 处行合并 normalize/merge 语义，侵入面与出错面大得多。保持行内净化 `None`/`""` + 清单显式 `(field, id)` 绑定最干净。

### 3. 外部候选收集范围、只读复制、扁平命名与预算

- **收集的 5 个个人音频引用源（与 `is_audio_path_referenced` 检查的列 100% 重合）**：`materials.audio_path`、`speaking_sessions.audio_path`、`dialogue_turns.audio_path`、`shadowing_attempts.user_audio_path`、`cards.front`（解析为 `ListeningCardFront` 后的 `audio_path`）。显式排除 `shadowing_attempts.ref_audio_path` 与 `materials.source_uri`。
- **为何排除 `ref_audio_path`（回收一致性关键）**：假设允许打包并恢复 `ref_audio_path` 指向的外部文件到 `<user_dir>/audio/<UUID>.<ext>`，而同一文件只被某条跟读记录的 `ref_audio_path`（或与一条材料共享）引用——`reclaimable_owned_audio_path` 认为它是可回收的 UUID 受管文件，但 `is_audio_path_referenced` 不查 `ref_audio_path`：若它与材料共享，删材料时引用检查返回 `false` 就会把 `ref_audio_path` 仍在引用的文件删掉；若它只被 `ref_audio_path` 引用，又会产生删不掉也查不到的孤儿文件。限定在这 5 个同源列后，**落盘位置（`audio/<UUID>.<ext>`）与引用检查集合（5 列）严格闭合**，删除任意材料/卡片/口语会话/跟读个人录音时既有 `unreferenced_candidates` + `reclaimable_owned_audio_path` 无需任何修改即完全正确。
- **候选筛选与去重（导出前预扫描，全部在 `spawn_blocking` 内执行）**：
  - 在 `backup.rs` 新增 `collect_external_audio_candidates(user_dir, conn) -> Vec<RawExternalCandidate>`，直接从 `self.conn` 查询上述 5 处原始字符串（不走已净化的 `export_user_data` 返回值；`cards.front` 用 `ListeningCardFront::from_json` 解析，解析失败或 `audio_path` 空白跳过）。可在导出开始时与 `export_user_data` 各自在短读事务/同一 `&Connection` 上读取，导出全程不修改 DB。
  - 过滤规则：trim 后非空；不是安全相对键 `is_safe_relative_audio_key`（已是 `audio/...` 的由 `audio/` 正常打包）；必须是 `is_filesystem_absolute_path(raw)` 且 `Path::new(raw).is_absolute()`；词法 `normalize_lexical` 后其父目录不等于 `normalize_lexical(user_dir).join("audio")`（避免与已打包的 `audio/<filename>` 重复打包）。
  - 文件系统核实：`std::fs::symlink_metadata(&path)` 必须成功且 `file_type().is_file()` **且非符号链接**（`ft.is_file()` 对 `symlink_metadata` 已为 false；明确同时检查 `!ft.is_symlink()`），`std::fs::metadata(&path)` 的 `len()` 记录声明大小；拒绝目录/FIFO/设备等非普通文件。再做一次 `canonicalize` 防御校验：若 canonical 路径是 `<user_dir>/audio` canonical 的直接子文件也跳过（防用链接目录形式绕过）。读取失败的跳过并计入 `skipped_external_audio_files`（导出报告中只给数量，不把错误路径写进备份）。
  - **按 canonical 路径去重 + 稳定排序**：把多个记录/字段指向同一源文件（含硬链接/同一 canonical 文件）的引用合并到一组 `(canonical_path, size, refs: Vec<ExternalAudioRef>)`，`refs` 内 `(field, id)` 去重并按 `(field, id)` 排序；组之间按 `canonical_path` 字典序排序，使序号分配稳定可复现。
- **ZIP 条目命名 `external_audio/<4位序号>-<安全扁平名>`**：
  - 序号取 `0001` 起的 4 位十进制（因数量上限默认 512，测试注入小上限时序号仍 `%04` 宽度或超 9999 不截断），保证 `external_audio/` 内文件名唯一、排序确定，不同源文件即使 basename 完全相同（如两个目录下都有 `lesson.mp3`）也分别得到 `0001-lesson.mp3`、`0002-lesson.mp3`，绝不互相覆盖。
  - `<安全扁平名>` 构造：取原 `file_stem` 经 `to_string_lossy()` 后只保留 ASCII `[A-Za-z0-9_-]`（其余 Unicode、空格、引号、控制字符等一律替换为 `_`，去掉前导 `.`，连续 `_` 折叠可选，截断到最多 40 字节），空则回退 `"audio"`；扩展名取原扩展名 `to_string_lossy().to_ascii_lowercase()`，仅当长度 `1..=8` 且全 ASCII 字母数字时保留，否则用 `"audio"`。最终形如 `external_audio/0007-my_lesson.mp3`——纯 ASCII、无 `/`、`\`、`:`、空格或 `..`，原始非 UTF-8 文件名经 lossy 后非 ASCII 字符全部变 `_`，绝不产生非 UTF-8 或路径分隔符。
- **预算（导出与导入双侧一致强制）**：`ZipBackupLimits` 新增三个字段（默认值）：
  - `max_external_audio_files: usize = 512`（`external_audio/` 文件条目数量上限）；
  - `max_single_external_audio_bytes: u64 = 4 GiB`（外部副本单文件独立字节上限，导入侧同时与 `max_single_audio_bytes` 取小执行，确保旧单文件上限同样有效）；
  - `max_total_external_audio_bytes: u64 = 20 GiB`（外部副本独立总解压字节上限）；
  - 同时外部副本字节并入总音频预算：`audio/` 声明字节总和 + `external_audio/` 声明字节总和 `<= limits.max_total_audio_bytes`（默认 50 GiB）。
  - 导出侧预扫描逐组判定（在 `zw.start_file` 之前决定接受或跳过，绝不写半个超限条目）：凡超出上述任一上限的候选**跳过打包**（不中断整个 ZIP 导出，因为这些是可选外部文件），其引用行字段仍由 `sanitize_user_export` 写成 `None`/`""` 且不写入 `manifest.refs`（若该组所有 `refs` 因跳过为空则不生成对应 `files` 项），累计进 `ZipExportReport.skipped_external_audio_files`。对已接受的文件，`io::copy` 时用 `.take(size + 1)` 包装源文件读取器并断言实际复制字节 `== size`；若源文件在导出过程中被改动导致大小变化或读取 IO 错误，返回错误并由 `TempFileGuard` 删除临时 zip（不替换旧 `zip_out`）。
  - `ZipExportReport` 保留原字段 `zip_bytes`、`audio_files`、`audio_bytes`（仍仅统计 `<user_dir>/audio` 管理的 `audio/` 文件，保证既有调用方语义不变），新增 `external_audio_files: usize`、`external_audio_bytes: u64`、`skipped_external_audio_files: usize`。
- **对手方案（最强理由优先）**：
  - *导出时遇到任何一个超限外部文件就报错中止整个 ZIP 导出* —— 最强理由：语义简单直接，用户明确知道「开了开关就全部打包或一个都不给」。—— **被否**：外部原始音频是用户机器上不可控的文件（可能混入一个 10 GB 录像或已移动盘符失效的旧文件），因一个文件不可打包就剥夺用户备份全部个人数据库记录与 `user/audio` 录音的能力代价过高；跳过可选超限项并在结果 toast/详情报告「跳过 N 个外部音频（超预算/不可读）」既安全又不阻塞主备份。导入侧不同：导入侧若超预算说明 ZIP 不满足安全预算契约，**必须整包拒绝**（在任何落盘前 `InvalidBackup`），两者语义不矛盾（导出保护备份可用性，导入保护本机安全）。
  - *用内容哈希前缀 `<sha256前12位>-<安全名>` 替代序号* —— 最强理由：跨多次导出同一文件得到完全相同的 ZIP 条目名，甚至跨不同文件路径但内容相同也能天然合并。—— **被否**：要在 `start_file` 前知道内容哈希就必须先把所有外部候选文件完整预读一遍算 SHA-256（用户外部音频可能有数 GB，导出变成双倍磁盘读取且预扫描内存里还得存哈希表）；序号方案按 canonical 路径去重已经能把同一源文件的多个引用合并成一份，且单遍流式复制即可打包。恢复侧落盘文件名仍用流式写入 `.tmp` 时顺带算出的 SHA-256 派生 UUID（零额外读盘），兼顾了落盘幂等性。

### 4. 新版导入白名单、清单一致性校验与 `external_audio/` 预算顺序

- 在 `import_backup_zip_with_limits` 的静态审查循环中扩展白名单（新版导入器**始终**额外放行合规 `external_audio/<单段扁平安全文件名>` 普通文件条目——导入行为只取决于 ZIP 自身是否合规，不需要导入方也开某个开关）：
  - 保留最前面的 `by_index` → `is_symlink()` → 路径基础检查（`enclosed_name()` 非空、不含 `\`、不含 `:`、不以 `/` 开头）。
  - 在现有 `if entry.is_dir() { continue; }` **之前**插入：若 `raw_name == "external_audio"` 或 `raw_name.starts_with("external_audio/")` 且条目为目录，返回 `InvalidBackup`（拒绝 `external_audio/` 下的目录条目与子目录结构）；普通文件若 `raw_name.strip_prefix("external_audio/")` 命中：要求 `file_part` 非空、不含 `/`、不等于 `.` 或 `..`、不以 `.` 开头、不以 `.import-` 开头（也不含 NUL；反斜杠/冒号已被前置检查拒绝），并执行上述 4 项预算累计（外部单文件 `min(max_single_external_audio_bytes, max_single_audio_bytes)`、外部总字节 `max_total_external_audio_bytes`、外部条目数 `max_external_audio_files`、把外部字节计入 `total_audio_bytes` 后仍须 `<= max_total_audio_bytes`）。收集 `external_indices: Vec<(usize, String, u64)>`。
  - `audio/` 分支与 `backup.json` 分支、其它一切条目 `InvalidBackup` 的逻辑保持原样（`by_index` 对中央目录重名已在 zip 9 层抛错并转为 `InvalidBackup`）。
- 读取并解析 `backup.json`、通过 `validate_export_version` 后，**在 `self.create_pre_import_backup()?`（第 556 行）之前**做清单一致性校验 `validate_external_manifest(&export, &external_indices)?`：
  - `external_indices` 为空：若 `export.external_audio` 为 `None` 正常；若为 `Some(m)` 且 `m.files` 非空 → 拒绝（清单声明了 ZIP 里不存在的条目）；若 `m.files` 为空 → 拒绝为畸形清单（导出器只在非空时输出 `Some`），避免无意义歧义。
  - `external_indices` 非空：`export.external_audio` 必须为 `Some(m)` 且 `m.version == 1`，`m.files.len() == external_indices.len()`；`m.files` 中所有 `entry` 字符串集合必须与 ZIP 实际 `external_audio/<file_part>` 集合完全相等（每个 `entry` 在清单中恰好出现一次、无未声明的 ZIP 外部条目、无缺失条目）。
  - 每个 `bundle.refs` 非空；全清单范围内 `(field, id)` 组合唯一（同一 `(field, id)` 即使在同一 `entry` 重复列出也判为畸形，或先去重后要求唯一——拍板严格拒绝重复 `(field, id)` 让非法输入立即暴露）。
  - 校验每个 `ref.id` 在 `export` 对应数组中确实存在：`material_audio` → `export.materials` 的 `m.id.to_string()`；`speaking_session_audio` → `export.speaking_sessions`；`dialogue_turn_audio` → `export.dialogue_turns`；`shadowing_user_audio` → `export.shadowing_attempts`；`card_front_audio` → `export.cards` 的 `id` 且该卡 `ListeningCardFront::from_json(&c.front)` 能成功解析（否则该卡根本没有可映射的 `audio_path` 字段，判为畸形）。用预构建的 `HashSet<(ExternalAudioRefField, String)>` 一次 O(N) 完成校验。
  - 以上任一失败返回 `StorageError::InvalidBackup`：此时 `.pre-import.bak` 未生成/未替换、`<user_dir>/audio` 未创建或修改任何文件、数据库零写入。测试专门断言「坏清单/孤儿 `external_audio`/预算超限时不存在新生成的 `.pre-import.bak` 且原 `.pre-import.bak`（若预先放置）不被覆盖」。
- **对手方案**：
  - *允许 ZIP 里存在清单没引用的孤儿 `external_audio/` 文件，照样解压到 `user/audio/` 但不在 DB 引用* —— 最强理由：实现少写一个集合相等校验，用户手动往 ZIP 塞音频也能落地到 `audio/`。—— **被否**：这会变成把任意攻击者提供字节写进用户个人目录的通道（虽然限在 `audio/` 内且 UUID 名，但没有清单绑定的孤儿文件只会制造磁盘垃圾和混淆），严格「ZIP 外部条目集合 == 清单条目集合」一行集合比较即可杜绝，安全边界更清晰。

### 5. 外部副本落盘 `<UUID>.<ext>`、失败清理与事务内 `export_for_tx` 预映射

- 静态审查与清单校验全部通过后：
  1. 照旧调用一次 `self.create_pre_import_backup()?`（`VACUUM INTO` → `.pre-import.bak`；快照失败直接中止，什么都不写）。
  2. 照旧执行原有 `audio/` 条目解压循环（代码与计数完全不动）。
  3. 执行 `external_audio/` 条目解压循环（同样在 `<user_dir>/audio/` 目录内）：
     - 把 `archive.by_index(idx)` 经 `.take(declared_size + 1)` 限流读入新临时文件 `<audio_dir>/.import-<随机uuid>.tmp`（`TempFileGuard` 托管），边复制边用 `Sha256` 更新哈希（`sha2` 已是 `english-storage` 依赖），`flush` 并关闭文件后核对 `copied == declared_size` 且 `copied <= limits.max_single_external_audio_bytes.min(limits.max_single_audio_bytes)`，不符则返回 `InvalidBackup`（守卫自动删 `.tmp`）。
     - 由内容 SHA-256 派生确定性 36 位连字符 UUID：取摘要前 16 字节放入 `[u8; 16]`，设置标准 variant/version 位（`b[6] = (b[6] & 0x0f) | 0x40`，`b[8] = (b[8] & 0x3f) | 0x80`），`Uuid::from_bytes(b).to_string()`（保证 `Uuid::parse_str` 成功且长度恰好 36）。
     - 安全扩展名 `ext` 取 ZIP 内 `file_part` 的扩展名（小写后 1–8 位 ASCII 字母数字，否则 `"audio"`），目标文件名 `final_name = format!("{uuid}.{ext}")`，目标绝对路径 `target = audio_dir.join(&final_name)`。
     - **绝不覆盖判定**：若 `std::fs::symlink_metadata(&target).is_ok()`（含普通文件或符号链接已存在）：若其为非符号链接普通文件且 `len() == declared_size` 则视为同内容已落盘 → 删除 `.tmp`（`guard.active = false` 前先 `remove_file(&tmp)` 或让 guard drop 清理）并复用该 `final_name`，计入 `skipped_existing_external_audio_files`；否则（大小不符的极端冲突，或存在同名符号链接）→ **绝不覆盖也绝不指向可疑文件**，改用新的随机 `Uuid::new_v4()` 生成候选名循环直到 `symlink_metadata` 不存在，再把 `.tmp` `rename` 到该新目标，并计入 `extracted_external_audio_files`。
     - 若目标原本不存在：`std::fs::rename(&tmp, &target)`，`guard.active = false`（避免守卫误删已 rename 文件），把 `target` 记入 `created_external_paths: Vec<PathBuf>`，计入 `extracted_external_audio_files`。
     - 记录映射 `stored_map.insert(entry_full_name, format!("audio/{final_used_name}"))`（`final_used_name` 为实际落盘或复用的文件名）。
  4. 构建用于事务合并的内存副本 `let mut export_for_tx = export.clone();`：对 `manifest.files` 的每个 `bundle` 与每个 `r` in `bundle.refs`，从 `stored_map` 取 `bundle.entry` 对应的 `Some(rel_key)`（必有值），只改写 `export_for_tx` 中 `id.to_string() == r.id` 的那一条记录的对应字段：
     - `MaterialAudio` → `m.audio_path = Some(rel_key.clone())`
     - `SpeakingSessionAudio` → `s.audio_path = rel_key.clone()`
     - `DialogueTurnAudio` → `t.audio_path = Some(rel_key.clone())`
     - `ShadowingUserAudio` → `a.user_audio_path = rel_key.clone()`
     - `CardFrontAudio` → 解析 `c.front` 为 `ListeningCardFront`，令 `slice.audio_path = rel_key.clone()`，用 `slice.to_json()` 写回 `c.front`（解析/to_json 失败返回 `InvalidBackup`）。
     **不在清单中的行和字段一个字节都不改**（它们的行字段本就是净化后的 `None`/`""` 或原有相对 `audio/...`）。
  5. 开启一个 `unchecked_transaction()`，调用**原封不动的** `import_rows_in_tx(&tx, &self.user_dir, &export_for_tx, &mut report)` 并 `tx.commit()`。若开启事务、`import_rows_in_tx` 或 `commit` 任一步失败：对 `created_external_paths` 中本次新建的文件逐个 `let _ = std::fs::remove_file(p)` 做最佳努力清理（只删本次调用创建且因失败未入库的路径，绝不删复用的已存在文件）后返回错误。
- **为什么预映射 `export_for_tx` 就能自动协同时间戳防旧回滚与本机有效音频保护**（无需改 `import_rows_in_tx` / `v2.rs` / `mistakes_v4.rs` 任何 SQL）：
  - 对 `materials`：预映射后的候选是相对串 `"audio/<final>.<ext>"`，`normalize_incoming_opt` 原样保留；落盘文件真实存在使 `merge_audio_path` 的 `inc_file_ok == true`，故返回该候选作为 `excluded.audio_path`；随后 SQL 的 `WHERE materials.updated_at <= excluded.updated_at` 依然生效——若本机该 ID 行更新更晚，UPDATE 被 `WHERE` 拒绝，`stmt.execute` 改动 0 行，**本机原音频路径原样保留**。新插入行则直接获得正确的相对路径。
  - 对 `cards.front`：`to_stored_front` 看到合法相对 `audio/...` 不改写，SQL 的 `COALESCE(last_review, created_at)` 时间戳守卫照旧决定该卡是否更新。
  - 对未列入清单的本地已有行：`export_for_tx` 中它们保持净化后的 `None`/`""`，`merge_audio_path` 在 `inc_clean` 为 `None` 时返回 `local_clean`（本机路径原样保留），新插入无外部音频的行则与旧版恢复结果一致。
  - 对 `speaking_sessions` / `dialogue_turns` / `shadowing_attempts`（表内无 `updated_at`，既有合并规则是冲突按行合并 + `merge_audio_path`）：只有清单明确把某行 ID 的某字段绑定到该外部音频副本时才把该候选传入 `merge_audio_path`；其它记录的行 ID 不会出现在清单映射中，因此不会被指向别人的音频文件。
  - `ZipImportReport` 保留原字段 `records`、`extracted_audio_files`、`skipped_existing_audio_files`（仍为 `audio/` 统计），新增 `extracted_external_audio_files`、`skipped_existing_external_audio_files`。
- **JSON 导入不触发外部文件映射**：`import_backup_json` 与 `import_backup_export` 继续传原 `export` 给 `import_rows_in_tx`（清单字段即便存在也被忽略，不执行 `export_for_tx` 映射），因为脱离 ZIP 就没有 `external_audio/` 二进制字节，绝不能映射到不存在的 `audio/<UUID>.<ext>`。这是保证 `merge_audio_path`/`cards.front` 不指向幽灵文件的关键约束。

### 6. 跨版本兼容行为矩阵（写进 spec 的可观察契约）

- **开关关闭（默认）导出 → 旧版导入**：ZIP 条目仅 `backup.json` 与 `audio/<filename>`，`backup.json` 无 `external_audio` 键、`schema_version = 6` → 旧版白名单、JSON 反序列化、`validate_export_version` 全部通过，行为与今天完全一致。
- **开关关闭（默认）导出 → 新版导入**：新版同样走原路径，100% 兼容。
- **旧版导出 → 新版导入**：旧版 ZIP 无 `external_audio` 条目、`DatabaseExport.external_audio` 缺省（`#[serde(default)]` 得 `None`）→ 新版走原路径。
- **开关开启且确有外部副本的 ZIP → 新版导入**：完整恢复 `audio/` 与 `external_audio/` 并事务内映射引用。
- **开关开启且确有外部副本的 ZIP → 旧版 ZIP 导入器**：旧版在 `import_backup_zip` 第一遍静态审查循环中遇到 `external_audio/...` 命中 `else` 分支 `InvalidBackup("ZIP 包含非预期的文件条目：external_audio/...")`（源码 `backup.rs:527-530`）。该错误发生在旧版 `create_pre_import_backup()` 与任何音频解压/数据库事务之前——因此旧版表现为「提示备份包含非预期/不支持条目而导入失败」，**不会半恢复、不会改库、不会覆盖本机音频、不生成 `.pre-import.bak`**。UI 开关说明明确写出这一点。
- **开启导出的 `backup.json` 被单独抽出 → 旧版 JSON 导入器**：旧版 `DatabaseExport` 无 `deny_unknown_fields` 且 `schema_version = 6`，serde 忽略 `"external_audio"` 未知字段，行内外部引用已是 `None`/`""` → 文本/字幕/卡片等个人记录按既有 JSON 合并语义正常导入，只是外部音频引用按既有规则为 `None`/`""`（不报错）。这点同时用测试夹具验证。
- **对手方案**：
  - *把 `schema_version` 升到 7 来标识「含外部音频」* —— 最强理由：一眼区分格式代数，旧版会因版本号过大直接给出「备份版本过新」的统一报错。—— **被否**：这会同时杀死「默认关闭」的向后兼容——即便用户没开开关、ZIP 布局完全没变，`schema_version = 7 > 6` 也会让旧版拒绝所有新版导出。而保持 `schema_version = 6` 后，默认关闭双向无缝、开启时旧版精确拒绝 `external_audio/` 条目，两全其美。

### 7. 非阻塞 UI 开关与结果反馈

- `AppState` 新增 `pub include_external_audio_in_zip: bool`，在 `AppState::build` 初始化为 `false`（不读 `config.toml`、不读 DB、不写盘）。
- `growth_settings.rs` 的 `export_card`（`.key("set-export-card")`）在导出按钮上方新增一行：`Text::new("包含引用的外部音频副本").secondary()` + `Switch::new("set-export-include-external-audio", s.include_external_audio_in_zip).on_change(|st: &mut AppState| { st.include_external_audio_in_zip = !st.include_external_audio_in_zip; })`（与 `listening.rs` 既有 `Switch` 用法一致）。
- 卡片说明段落更新为：说明默认 ZIP 仅打包 `user/audio/` 与 JSON 剥离路径；开关默认关闭，开启后仅**只读复制**引用的外部普通音频到 `external_audio/`（不移动/修改原文件、单文件与总量有预算、超预算或不可读文件跳过并提示），恢复时写入本机 `user/audio/` 下新的 UUID 文件并自动关联记录、不覆盖已有文件；开启含外部副本的 ZIP **旧版本会因含 `external_audio/` 条目而拒绝导入**，默认关闭则与旧版完全兼容；保留 `.pre-import.bak` 说明。
- `export_user_data_zip_to_path(&mut self, out_path: PathBuf)`（`ecdict_manager.rs:175`）在 UI 线程仅读取布尔值 `let include_external = self.include_external_audio_in_zip;`（无 IO），随后在 `spawn_blocking` 内调用 `st.export_user_data_zip_with_options(&out_for_worker, now_utc_ms(), include_external, &ZipBackupLimits::default())`（测试用小预算可调 `import_backup_zip_with_limits` 与导出的 limits 变体）。保留 `export_user_data_zip(zip_out, exported_at_ms)` 默认关闭包装供既有调用方和测试不变。
- `AppEvent::ZipBackupExported` 增加 `external_audio_files: usize`、`skipped_external_audio_files: usize`，`AppEvent::ZipBackupImported` 增加 `extracted_external_audio_files: usize`、`skipped_existing_external_audio_files: usize`（已 grep 确认构造点仅在 `ecdict_manager.rs:192`、`:232`，匹配点仅在 `state.rs:1379`、`:1390`）。`state.rs` 在 `export_status`/`import_status` 维持原类型的同时，toast 文案展示外部音频打包数/跳过数（导入时展示外部恢复新增/复用跳过数）以及「若开启外部打包仅新版支持完整恢复」提示（开启导出成功时），保持 `refresh_all()` 与 loading 状态复位逻辑不变。

## Risks / Trade-offs

- [开启开关后外部音频很多/很大导致 ZIP 体积明显增大、导出耗时变长] → 默认关闭且开关说明提示体积影响；设独立预算（默认单文件 ≤4 GiB、外部合计 ≤20 GiB、数量 ≤512、计入总音频 ≤50 GiB）与单遍流式 Deflated 压缩（音频本身压缩率低但内存占用恒定），后台 `spawn_blocking` 执行 + loading 提示。
- [用户在导出中途修改或删除某个外部源文件导致读取字节与 `metadata` 声明不符] → 导出复制用 `.take(size + 1)` 并核对 `copied == size`，不一致即报错中止本次导出并由 `TempFileGuard` 清理 `.tmp` zip、保留原有目标 zip 不动，绝不产出一个 `backup.json` 清单与条目字节不符的半成品备份。
- [同一内容外部音频在重复恢复时产生重复文件或旧机器路径残留] → 落盘文件名采用内容哈希派生 UUID（36 位标准连字符格式），重复恢复同一 ZIP 时命中同名同大小文件直接复用（`skipped_existing`）并在映射中指向同一相对 `audio/<name>`，数据库仍存相对路径，SQLite 不出现原机器路径；若目标同名但大小异常不一致则随机 UUID 回退另存，绝不覆盖现有文件。
- [某些老测试直接比对 `export_user_data_zip` 返回的 `ZipExportReport` 全字段或 `ZipBackupLimits` 结构相等] → 已核实 `ZipExportReport`/`ZipImportReport` 字面量只在 `backup.rs` 内部构造，外部只用字段访问；`ZipBackupLimits` 外部字面量均带 `..ZipBackupLimits::default()`；新增字段不会破坏编译，新增计数字段默认 0 时旧断言不受影响。
- [导入 ZIP 中 `external_audio/` 条目被伪造为符号链接或嵌套目录在 Windows 上测试夹具行为差异] → 沿用 Agent Note 已验证纪律：测试构造符号链接中央目录条目时显式 `.system(zip::System::Unix).unix_permissions(0o120777)`（或设置 `version_made_by` 高字节为 Unix）确保 Windows 上 `is_symlink()` 同样为真；导入器落盘一律写普通文件字节并只 `rename` 到已确认不存在（或按上述严格复用条件）的目标，从不创建符号链接。
- [Windows 下测试持有 `.pre-import.bak` 打开句柄导致下次导入替换 `.bak` 失败（`ERROR_SHARING_VIOLATION`）] → 在新增测试里严格遵循既有笔记纪律：任何为检查快照内容而 `Storage::open(&bak_path)` 得到的句柄在断言后立即 `drop`，再执行下一次导入；路径断言用 `PathBuf` 组件比较而非字符串斜杠相等。
- [DB 事务失败时已解压的旧 `audio/` 文件按既有逻辑留在磁盘上] → 这是既有契约未改的行为；本次仅对新建的外部副本文件（`created_external_paths`）在事务失败时清理，复用的已存在文件绝不删除；若用户重试导入，`audio/` 同名文件会按「已存在跳过」逻辑自然复用。

## Migration Plan

1. **部署顺序（无 SQLite 迁移）**：`SCHEMA_VERSION` 保持 `6`、20 张表不变，升级应用无需任何数据库迁移或检查点备份文件（正常导入备份时仍会按契约生成 `.pre-import.bak`）。先在 `english-storage` 落类型、默认值与导出/导入实现并跑存储层测试，再接 `english-app` 事件字段与开关 UI。
2. **升级与回滚**：
   - 老用户升级后首次打开备份卡片开关即关闭，首次导出即为纯旧布局 ZIP，可安全交给任何旧版本导入。
   - 若用户生成了含外部副本的 ZIP 后又需要回退到旧版本应用使用：用开关关闭重新导出一份标准 ZIP 给旧版导入；已用新版恢复到 `<user_dir>/audio/` 的外部副本是普通的 `<UUID>.<ext>` 受管文件、数据库里也是普通 `"audio/<UUID>.<ext>"` 相对引用，回滚旧版应用后这些文件与相对引用照常可读可播（旧版早已支持 `"audio/..."` 相对路径双射解析），无任何回滚障碍。
   - 误恢复后悔回滚方式沿用既有契约：关闭应用后用导入前自动生成的 `<db>.pre-import.bak` 替换 `user-data.db`（该快照为 `VACUUM INTO` 自包含完整 SQLite 文件）；本次恢复到 `user/audio` 的 `<UUID>.<ext>` 文件可随后由用户删除记录时的正常回收逻辑清理或手动保留，绝不会自动删外部原文件。
3. **验证门禁**：实施阶段按组跑 `english-storage`（`storage_backup_safety` 等）、`english-app`（`v7_data_safety_backup`、`v6_tts_and_deletion`）测试，随后 `cargo test --workspace`、依赖边界检查、三个 Agent Notes 验证脚本与 `openspec validate add-external-audio-backup-option --type change --strict --no-interactive` 全绿后再归档同步主规格。
