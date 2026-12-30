# Agent Note: 启动初始化失败全屏保护页、高版本库拒降级与异步恢复（BUG-7）

Status: implemented

## Problem

此前 `AppState::build`（`crates/app/src/state.rs`）对 `Storage::open_with_user_dir`、`storage.migrate()`、`AiClient::from_config` 与 `tokio::runtime::Builder::new_multi_thread` 全部直接调用 `.expect(...)`，并静默忽略 `paths.migrate_legacy_layout_if_needed()` 的 IO 错误。当用户通过 `--user-dir` / `ENGLISH_STUDIO_USER_DIR` 指向只读目录、普通文件阻塞路径、磁盘满、`user-data.db` 文件损坏、数据库被设为只读，或旧版程序误打开更高 `PRAGMA user_version` 的数据库时，进程在窗口渲染前直接 panic 闪退（用户仅看到“点了图标没反应”），且旧 `Storage::migrate()` 遇到高于 `SCHEMA_VERSION` 的库甚至会尝试往下写 `PRAGMA user_version = SCHEMA_VERSION` 造成版本静默降级。

## Decision

1. **启动初始化全链路错误捕获，绝不用半迁移或占位状态继续运行**：
   - `AppState::build` 改为先打开容错滚动日志器 `AppLogger::open_default`（不可写时自动退化为空操作），再统一调用 `initialize_startup_resources(&paths, &ai_config, true)` 按序执行 `migrate_legacy_layout_if_needed` → `Storage::open_with_user_dir` → `storage.migrate()` → `AiClient::from_config` → 多线程 Tokio 运行时创建。任一步失败立即显式 `drop(storage)`，把可读中文诊断写入 `fatal_startup_error: Option<String>` 并落盘脱敏日志。
   - 失败分支构造完全隔离的惰性占位对象以保持既有公开字段类型兼容且零磁盘触碰：`Storage::open_in_memory_placeholder`（独立内存库、`db_path: None`、不跑迁移）、`AiClient::disabled`（`http: None` / `whisper_http: None`，调用时稳定返回 `AiError::Network`）与零线程 `Builder::new_current_thread().build()`（`runtime_ready = false`）。
   - `fatal_startup_error.is_some()` 时：`on_setup`、`refresh_all`、`refresh_audio_input_devices`、`cleanup_stale_temp_files_in_background`、`schedule_orphan_recording_sweep_in_background` 全部早退；`handle_global_key` 拦截全部全局快捷键（含 `Ctrl+K` 快查）；`poll` 仅消费 `event_rx` 与消息通知计时而不驱动音频/录音/防抖；`build_shell_with_width` 直接进入全屏保护页 `views/startup_error.rs`，不挂载侧边栏、业务路由与快查抽屉。
2. **存储层高版本防降级与只读数据库快检**：
   - `Storage::migrate()` 读取 `PRAGMA user_version` 后若发现 `current_ver > SCHEMA_VERSION`，立即返回 `StorageError::InvalidDatabase` 并中止迁移，确保未来版本（如 v7+）数据库不会被旧版应用静默改写或降级版本号。
   - `Storage::open_with_user_dir()` 在打开连接后检查 `conn.is_readonly(rusqlite::MAIN_DB)`，拒绝 SQLite 对只读文件静默回退只读连接而把错误拖延到运行中写入才爆发的问题。
3. **非阻塞全屏恢复页与会话内目录切换**：
   - `crates/app/src/views/startup_error.rs` 在原生 `WindowFrame` + `TitleBar` 内居中展示错误详情、`user_dir` / `user-data.db` / `logs/` 三条真实路径与操作按钮：「重试启动」「选择其他数据目录」「打开日志目录」。
   - 「重试启动」与「选择其他数据目录」（经 `on_press_tx` + `DesktopHost::request_folder` 异步调用原生目录选择器后）统一走 `retry_startup_with_user_dir`，在独立短生命周期 OS 线程（`startup-recovery`）执行初始化并经 `AppEvent::StartupRecoveryFinished`（带单调 `startup_init_seq` 守卫）与 `waker()` 回传 UI 线程——既严格遵守 UI 线程非阻塞约束，又在初次 Tokio 运行时失败时依然可恢复。恢复成功后替换 `paths`/`storage`/`ai`/`runtime`、清空 `fatal_startup_error` 并启动常规后台刷新与清扫任务；切换目录明确提示仅对本次会话生效，不擅自篡改系统环境变量或 `config.toml`。
   - 「打开日志目录」在独立后台线程（`open-log-dir`）先检查 `create_dir_all(&log_dir)` 结果，目录不可创建时直接回报 `ok: false` 与手动路径，确认目录就绪后再调用平台文件管理器命令（Windows `explorer`、macOS `open`、其他 Unix `xdg-open`），成败通过 `AppEvent::StartupActionNotice` 反馈，绝不阻塞 UI 线程。

## Alternatives considered

- **把 `AppState.storage` / `ai` / `runtime` 改为 `Option<...>`** — 最强理由：在类型系统层面把“未初始化状态”编码进每个字段。—— **被否**：`AppState` 的 `storage` 与 `ai` 为公开字段，被全仓 `app/src` 与 20 套集成测试近 300 处直接访问；改为 `Option` 会在本就计划按领域拆分的 `AppState`（见第四批 `unify-recall-session-and-domain-state`）上制造大面积机械改动且与后续架构重构冲突。采用“惰性内存占位 + `fatal_startup_error` 入口全拦截 + 全屏保护页短接渲染”可实现同等安全隔离并保持零接口破坏。
- **在初始化失败时直接清空或重命名损坏的 `user-data.db` 自动重建** — 最强理由：用户无需手动干预就能立即进入空界面。—— **被否**：自动挪走或覆盖损坏数据库极易在临时权限/杀软占用或高版本误开场景下掩盖问题甚至误伤用户个人学习资产；停在保护页保留原文件并把排查与切目录选择权交给用户更安全。
- **把「选择其他数据目录」的结果持久化写回 `config.toml`** — 最强理由：下次启动自动沿用新目录。—— **被否**：违反“机器绝对路径不隐式改变启动约定、尊重 `--user-dir` / `ENGLISH_STUDIO_USER_DIR` 显式覆盖”原则，且在 `data_dir` 本身不可写时也无法落盘；明确告知“本次会话生效”更诚实可控。

## Consequences

- **收益**：数据库损坏、权限不足、磁盘满、只读数据库、路径被普通文件挡住或误开高版本库时，应用不再静默闪退，而是展示清晰中文原因、路径、日志入口与一键重试/换目录恢复能力；零半迁移状态泄漏，且恢复后无需重启进程即可直接进入正常学习流程。
- **代价与已知上限**：在保护页选择其他数据目录仅对当前会话生效，用户若希望永久迁移仍需调整 `--user-dir` / `ENGLISH_STUDIO_USER_DIR` 或修复原目录；若进程连内存占位（OOM）都无法分配则仍只能交由系统崩溃处理；桌面文件管理器打开日志目录依赖宿主系统存在 `explorer`/`open`/`xdg-open`（无桌面环境时降级展示可手动复制的路径提示）。**重访信号**：当应用支持在设置页正式管理多数据档案或持久化自定义工作空间路径时，再评估是否把恢复页目录切换升级为持久化配置；当 `AppState` 领域拆分完成时，可评估把正常业务态与启动保护态合并为顶层状态枚举。

## Verification

- `cargo test -p english-storage --lib`：验证高版本 schema 拒迁不降级（`v999` 保持 `999`）、内存占位零磁盘触碰、Unix 只读 `0o444` 数据库打开快速报错。
- `cargo test -p english-ai --lib`：验证 `AiClient::disabled` 构造不 panic 且发起请求返回 `AiError::Network`。
- `cargo test -p english-app --test suite_core_flows`：端到端覆盖损坏数据库进入保护页 + 落盘日志 + 阻止正常刷新 + 失败重试提示 + 修复后重试恢复、高版本 `v999` 库保护 + 通过 `HeadlessHost::push_folder` 切换数据目录恢复、普通文件阻塞 `user_dir` 不 panic 与日志目录命令生成。
- 真实窗口离屏渲染核验（`capture_ui.sh`，`1360x860` 浅色主题）：对比基线 `3569581` 对损坏数据库直接 panic（exit code 101，无窗口输出）与本改动正常渲染全屏启动保护页，以及正常启动无回归对照。

## Related notes

- 与 [本地有界滚动诊断日志、密钥脱敏与崩溃钩子协议](../feature/2026-12-28-local-rolling-diagnostic-logs-and-panic-hook.md) 协同：启动失败先落盘滚动日志并直接提供“打开日志目录”入口，普通数据库/迁移故障不再退化到只有 `panic-*.log`。
- 与 [SQL 复习聚合、零克隆放锁刷新与 migrate 只读快路径及备份保留](2026-12-29-sql-review-aggregates-lock-free-refresh-and-migration-hardening.md) 协同：在 `Storage::migrate()` 入口补充 `current_ver > SCHEMA_VERSION` 高版本拒降级守卫，防止旧版二进制破坏未来 schema 版本库。
