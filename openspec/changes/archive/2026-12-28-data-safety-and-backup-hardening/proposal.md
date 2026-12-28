# Proposal

## Why

审查发现现有数据持久化与备份/词典下载链路存在会直接伤害用户数据或违背硬约束的缺陷：

1. 音频路径以机器绝对路径存入 SQLite 与 `cards.front` JSON，JSON 备份只清了 `external_ecdict_path`，没有清 `materials.audio_path`、`source_uri`、口语录音路径、跟读录音与参考缓存路径——跨机器恢复或把 `--user-dir` 放同步盘跨设备同步时全部音频失效，且违反 AGENTS.md「机器绝对路径不入库、不入备份」约束。仅存的 JSON 备份不含音频文件本身。
2. 备份恢复使用无条件 `ON CONFLICT DO UPDATE`：拿旧备份导入会把较新的 SRS 复习进度（`cards` 的 `due/stability/last_review` 等）、LingQ 词态 `state`、单元进度、错题进度和学习画像回退到旧快照，并把本机可用的 `audio_path` 覆盖成备份里的失效绝对路径；导入前也不创建任何回滚备份，合并出错无法撤销。
3. 完整 ECDICT 下载在替换前不验哈希，解压后直接删除现有可用 `ecdict.sqlite` 再尝试挂载——若新包损坏/schema 错误/磁盘满，旧词典已永久丢失，而界面状态却回传「仍挂载旧路径」。下载器与 ZIP 解压放在 `english-app`，并让 `app` 直接依赖了 `reqwest` 和 `zip`，违反 `workspace-and-storage` 中「`crates/app` 不直接依赖 `rusqlite` 或 `reqwest`」的既有规格要求。

## What Changes

- **相对路径落库、读取解析回本机绝对路径**：`Storage` 记录绑定 `user_dir`（默认 `db_path.parent()`，App 经 `open_with_user_dir` 显式传入 `paths.user_dir`）。位于 `<user_dir>/audio/` 内的音频路径（含 `materials.audio_path`、`speaking_sessions.audio_path`、`shadowing_attempts.user_audio_path/ref_audio_path`、`dialogue_turns.audio_path` 与 `cards.front` JSON 内的 `audio_path`）写入 SQLite 时存为规范正斜杠相对路径 `"audio/..."`，`Storage` 公开查询方法读出时解析为当前机器 `<user_dir>/audio/...` 绝对路径返回（对上层播放器/UI 完全透明，`abs → rel → abs` 严格还原）。`migrate()` 在同一事务内幂等把存量 `user_dir/audio` 绝对路径规范化为相对路径（外部目录路径不在本机重写）。
- **备份导出零机器绝对路径**：`export_user_data`（JSON 与 ZIP 内 `backup.json` 共用）只输出相对 `"audio/..."` 音频引用；外部原始路径、TTS 缓存路径等不可移植的绝对 `audio_path`/`ref_audio_path` 导出时置 `None`（非空字符串列置 `""` 哨兵并在导入时视为未提供音频），`source_uri` 为绝对文件系统路径时置 `None`（`http(s)://` 等非路径 URI 保留），`external_ecdict_path` 恒置 `None`，AI 凭据照旧绝不导出。
- **导入前自动快照与版本/时间戳冲突保护**：`import_backup_json` 与新增 `import_backup_zip` 在写入数据库前先用 `VACUUM INTO` 生成临时一致性快照并无损替换 `<db>.pre-import.bak`（快照失败则中止导入，不碰现有数据）。合并冲突裁决在同一事务内执行：仅当备份时间戳不旧于本机时才更新对应字段（`cards` 比较 `COALESCE(last_review, created_at)`，`unit_progress`/`mistakes`/`learner_profile`/`materials` 比较 `updated_at`）；`user_word_states` 的 `state` 仅在 `excluded.updated_at >= local` 时更新而 `seen_count`/`lookup_count` 仍取 `MAX` 合并；目标机 `external_ecdict_path` 继续保留本机值。所有表的音频路径合并遵循「若本机当前指向的文件存在、而备份指向的文件在本机不存在，则保留本机有效音频路径」规则。
- **完整 ZIP 备份（含个人音频）与统一恢复**：新增流式 `export_user_data_zip`（临时 zip 完整写完后再原子替换目标 zip，包内 `backup.json` + 扁平 `audio/<filename>`，收录 `<user_dir>/audio/` 下所有普通非符号链接文件）与 `import_backup_zip`（先验证包内仅有 `backup.json` 与合法的 `audio/<name>` 路径，拒绝任何 zip-slip/绝对路径/嵌套路径条目并校验解压字节上限；提取音频时若目标文件已存在则绝不覆盖，只通过同目录临时文件 + `rename` 添加新文件；随后单事务合并数据库）。设置页新增「导出完整 ZIP（含音频）」按钮，恢复选择器同时接受 `.json` 与 `.zip` 并按扩展名分流，均走 `spawn_blocking` + 加载/结果状态。
- **ECDICT 下载与安装安全闭环（修复 `app` 越界依赖）**：
  - HTTP 流式下载下沉到 `english-ai`（新 `download` 模块：`.chunk()` 边下边算 SHA-256 边写临时文件、字节上限熔断、取消 `AtomicBool` 检查、进度回调；失败或取消时清理不完整临时文件）。
  - ZIP 解压、哈希/大小复核、SQLite 只读预校验、原子替换与回滚下沉到 `english-storage`（新 `ecdict` 模块）。官方 GitHub 地址与默认 `gh-proxy.com` 镜像地址使用钉死的 SHA-256 `ea01f76a3b3351021ce47077e89234465cc9441c8793054495320d06c0c3f3f6` 与字节数 `216,765,132`（已对两个来源实下载实测一致），自定义 URL 不强制官方哈希但仍受大小上限与结构/词条数校验约束。
  - 先解压候选 SQLite 到同目录唯一临时文件并用只读连接校验 `stardict` schema 与最低词条数（官方完整版下限 `1,000,000`，实测官方为 `3,402,564`；解压大小上限 `1.5 GB`，下载上限 `512 MB`），全程**不 detach、不删除现有可用词典**。只有候选完全通过后才短暂持有 `Storage` 锁执行 swap：detach 当前句柄 → 将旧 `ecdict.sqlite` `rename` 为 `.prev` → 将候选 `rename` 为 `ecdict.sqlite` → 正常 `attach`；任一步失败立即用 `.prev` 回滚并重新挂载旧文件，旧句柄/旧文件不丢。解压阶段不占用 `Storage` 锁，避免长 IO 卡住其他数据库操作。
  - 从 `crates/app/Cargo.toml` 移除 `reqwest` 依赖并把 `zip` 移到 `[dev-dependencies]`（仅测试夹具使用），`crates/app/src/` 不再出现 `reqwest` 或 `zip` 直接引用，恢复 `workspace-and-storage` 既有场景契约。

## Capabilities

### New Capabilities

无。

### Modified Capabilities

- `sqlite-v4-migration-and-storage`: 新增用户音频相对路径存储与读取解析、导出剥离机器绝对路径、导入前 `.pre-import.bak` 快照与按时间戳/本地有效文件保护的冲突合并、含音频的 ZIP 完整备份与安全恢复要求。
- `offline-lexicon-and-wordbooks`: 新增下载版 ECDICT 的哈希钉死、大小上限、先校验后原子替换与失败回滚要求（手动本地挂载既有行为不变）。
- `v2-desktop-ux-and-navigation`: 设置页备份恢复区支持 JSON 与含音频 ZIP 两种导出及统一格式分流恢复，全程非阻塞并展示真实状态。

## Impact

- `crates/storage`：依赖新增 `zip`（workspace）、`sha2`（workspace）；`Storage` 新增 `user_dir` 字段与 `open_with_user_dir`，公开音频字段读写点做 `to_stored`/`to_display` 转换，`migrate()` 增加幂等相对路径规范化；新增 `backup.rs`（路径纯函数、导出净化、导入合并冲突规则、预导入 `VACUUM INTO` 快照、ZIP 流式备份/恢复）与 `ecdict.rs`（候选校验、解压大小预算、原子 swap 与 `.prev` 回滚）；`v2.rs` 与 `mistakes_v4.rs` 的备份 upsert 函数增加冲突守卫（保持 `pub(crate)`，仅内部调用）。`SCHEMA_VERSION` 保持 `5`、表数保持 `20` 张（本批不改变表结构，只做数据规范化与更安全的读写/导入逻辑）。
- `crates/ai`：新增 `download` 模块（流式下载 + SHA-256 + 进度 + 取消 + 字节上限 + 临时文件自清理），`lib.rs` 导出。
- `crates/app`：`Cargo.toml` 移除 `reqwest`、把 `zip` 移入 dev-dependencies；`state.rs` 用 `open_with_user_dir` 打开存储；`ecdict_manager.rs` 改为编排 `english-ai` 下载与 `english-storage` 校验/安装，以及新增 ZIP 导出/恢复入口（保持原有 JSON 导出/恢复方法不变并自动获得预导入快照与冲突保护）；`growth_settings.rs` 设置卡片新增 ZIP 导出按钮并扩展恢复 `allowed_extensions` 与分流。
- 文档与规格：README 数据安全与 ECDICT 下载章节同步，新增/同步 Agent Notes，归档本 OpenSpec 变更并同步主规格。
