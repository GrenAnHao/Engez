# Proposal

## Why

公开问题反馈 [GrenAnHao/Engez#2](https://github.com/GrenAnHao/Engez/issues/2) 涉及个人听力材料跨机迁移的完整性：当前「导出完整 ZIP」只打包 `<user_dir>/audio/` 下的受管音频，`backup.json` 又把不在该目录下的外部原始音频引用剥离为 `None`/`""`（见 `Backup export strips machine absolute paths and non-portable references` 契约）。用户导入的外部音频若仍留在原目录（未复制进 `user/audio/`），跨机恢复备份后材料文字/字幕和卡片虽在，原声音频却丢失，只能手动拷文件或退回 TTS 朗读。

## What Changes

- 在「成长与设置 → 本地数据分离与备份恢复」卡片新增开关「包含引用的外部音频副本」，**默认关闭**（每次启动应用均为关闭的会话内状态，不写入 `config.toml`、SQLite 或备份）。默认关闭时导出的 ZIP 内文件布局（仅 `backup.json` + 扁平 `audio/<filename>`）与 `backup.json` 字段集合、行内引用和旧版 **100% 一致**，新旧版本双向无缝导入导出。
- 开启开关导出 ZIP 时，只读收集数据库个人音频引用列（材料音频、口语会话音频、对话轮次音频、跟读个人录音、听力卡 `front` 中的 `audio_path`）指向但不在 `<user_dir>/audio` 直接目录下的外部普通文件，复制进 ZIP 的扁平受管子命名空间 `external_audio/<4位稳定序号>-<安全扁平ASCII名>`：绝不移动/修改/删除原文件、不跟随源符号链接或特殊文件；同名或同 basename 文件因序号前缀绝不互相覆盖；非 UTF-8 或含 `..`/反斜杠/盘符等奇怪字符的文件名清洗为安全单段 ASCII 名；同一源文件被多条记录引用时只打包一份并在清单中绑定多个目标引用。外部副本的单文件字节预算、独立总字节预算、条目数量上限独立设置，并计入既有总音频字节限额；导出侧超预算/不可读/非普通文件跳过打包并在导出结果中报告跳过数量（行内仍按 `None`/`""` 净化），写入条目核对复制字节与声明一致。
- `backup.json` 内新增可选顶层对照清单字段（实测 `DatabaseExport` 无 `deny_unknown_fields`，故旧版 serde 反序列化会忽略该未知字段）：采用 `#[serde(default, skip_serializing_if = "Option::is_none")]`，**默认关闭或无外部文件打包时不输出该键**，开启且确有打包外部文件时写入版本化清单（`version = 1` + `entry` 条目名 → `{ field, id }` 引用列表）。清单与行内字段中均**绝不写入外部机器绝对路径**（行内非便携引用仍净化为 `None`/`""`），`schema_version` 保持 `SCHEMA_VERSION = 6` 不变，不加新表新列。
- 新版导入器白名单在 `backup.json` 与扁平 `audio/<filename>` 之外额外放行合规 `external_audio/<单段扁平安全文件名>` 普通文件条目（继续使用 `zip 9` 的 `by_index`/`enclosed_name` 一致校验，仍拒绝子目录/嵌套目录条目、反斜杠、`..`、绝对路径、盘符 `:`、非 UTF-8 名、符号链接与重名），并校验 `external_audio/` 数量上限、单文件与独立总字节预算、总计入总音频预算、清单版本与双向一致性（清单声明的每个 `entry` 在 ZIP 中恰好存在、ZIP 中每个 `external_audio/` 条目均被清单声明、`refs` 非空且目标记录存在于 `backup.json` 对应数组、同一 `(field, id)` 不重复映射）；任何一项不符均在 `.pre-import.bak` 生成与磁盘/数据库写入**之前**拒绝。
- 恢复落盘与事务内路径映射：静态审查与清单一致性通过后照旧先 `VACUUM INTO` 生成 `<db>.pre-import.bak` 快照；外部副本流式写入 `<user_dir>/audio/.import-<uuid>.tmp` 并边写边算 SHA-256、核对声明字节，落盘为 `<user_dir>/audio/<由内容哈希派生的36位UUID>.<安全扩展名>`（符合既有 `reclaimable_owned_audio_path` 的「`audio/` 直接子文件 + 非符号链接普通文件 + 36 位 UUID stem」回收白名单；目标已存在且大小一致则复用不覆盖，目标已存在但大小不一致或生成随机回退名时绝不覆盖任何现有文件），再单事务执行行合并并把清单指定的记录字段映射为 `audio/<落盘文件名>` 相对引用（复用既有 `merge_audio_path` 与时间戳防旧备份回滚守卫，不改未列入清单的本地已有行，也不改其它行未映射的外部路径引用）。因个人音频映射列与 `is_audio_path_referenced` 检查的 5 处引用完全重合，日后删除材料/卡片时引用计数与文件回收规则自动一致。
- 跨版本恢复行为明确写入契约：默认关闭时旧版与新版双向兼容；开启外部副本打包后，新版导入完整恢复外部音频与引用映射，旧版导入器因白名单只接受 `backup.json` 和 `audio/<filename>` 会在静态审查阶段以「非预期的文件条目」拒绝 `external_audio/...`（发生在 `.pre-import.bak` 与任何数据库/磁盘写入之前，不半恢复、不改库），UI 在开关旁提前告知这一兼容边界；若单独把该 ZIP 的 `backup.json` 当 JSON 导入旧版，旧版会忽略未知清单字段并按既有剥离语义导入文本记录。
- 纯逻辑与 ZIP/SQLite 读写全部在 `english-storage` 完成并经 `spawn_blocking` 调用，UI 导出/恢复保持非阻塞 loading 与结果详情提示。发音声学模型（GOP/wav2vec2）属报告 5a 独立评估，不纳入本变更。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `sqlite-v4-migration-and-storage`: 扩展完整 ZIP 备份的允许条目白名单、预算限制与安全恢复契约以支持可选 `external_audio/<filename>` 子命名空间、事务内外部音频映射及向后兼容；扩展备份导出净化契约明确开启外部副本打包时清单与 `backup.json` 仍零机器绝对路径泄漏；新增外部音频打包复制、落盘回收一致性、事务映射与跨版本兼容的行为要求。
- `v2-desktop-ux-and-navigation`: 扩展「设置备份中心提供 JSON 与完整 ZIP 备份及统一恢复」契约，在「本地数据分离与备份恢复」卡片增加默认关闭的外部音频副本开关、跨版本兼容说明和非阻塞导出结果反馈。

## Impact

- `crates/storage`：`crates/storage/src/lib.rs` 的 `DatabaseExport` 新增 `#[serde(default, skip_serializing_if = "Option::is_none")]` 可选字段 `external_audio`（同步 `lib.rs:927` `export_all` 与 `lib.rs:990` `export_user_data` 两处无 `..` 的结构体字面量设为 `None`）并导出清单相关类型；`crates/storage/src/backup.rs` 定义 `ExternalAudioManifest`/`ExternalAudioBundleEntry`/`ExternalAudioRef`/`ExternalAudioRefField`（5 个字段变体，不含 `ref_audio_path`），扩展 `ZipBackupLimits`（新增 `max_external_audio_files = 512`、`max_single_external_audio_bytes = 4 GiB`、`max_total_external_audio_bytes = 20 GiB`，总音频仍受 `max_total_audio_bytes = 50 GiB` 约束）、`ZipExportReport` 与 `ZipImportReport` 的外部音频计数字段，新增带开关参数与可注入 `ZipBackupLimits` 的 ZIP 导出方法（原 `export_user_data_zip` 保持默认关闭签名不变），在 `import_backup_zip_with_limits` 接入 `external_audio/` 白名单/预算/清单一致性审查、`<uuid>.<ext>` 安全落盘和 `export_for_tx` 预映射后调用既有 `import_rows_in_tx`；`SCHEMA_VERSION` 保持 `6` 不变，`english-storage` 不依赖 `rune`/`antd-rune`。
- `crates/app`：`crates/app/src/state.rs` 新增会话内布尔 `include_external_audio_in_zip`（默认 `false`）并在 `ZipBackupExported` / `ZipBackupImported` 匹配分支展示外部音频新增/跳过/打包统计；`crates/app/src/events.rs` 给这两个事件变体补充外部音频计数字段（同步 `ecdict_manager.rs` 两处发送点，已核实无其它构造点）；`crates/app/src/ecdict_manager.rs` 的 `export_user_data_zip_to_path` 把点击时的开关值传入后台 `spawn_blocking` ZIP 导出；`crates/app/src/views/growth_settings.rs` 在 `set-export-card` 增加 `Switch`（`key="set-export-include-external-audio"`）与兼容/安全说明文案。
- 测试与文档：`crates/storage/tests/storage_backup_safety.rs`（及新增测试文件）、`crates/app/tests/v7_data_safety_backup.rs`、`crates/app/tests/v6_tts_and_deletion.rs` 增补往返、防覆盖、防穿越/炸弹/坏清单、时间戳协同、回收一致性与 UI 渲染测试；实施阶段原地同步 `.agents/notes/implemented/architecture/2026-12-28-portable-audio-paths-and-safe-backup-restore.md` 等受影响笔记事实并通过三个笔记校验脚本，运行 `cargo test --workspace` 与 `openspec validate --strict`。不修改 GOP/wav2vec2 声学模型相关代码或依赖。
