## 1. 主规格校准（归档时应用 delta，再清理 Purpose 与残余警告）

- [x] 1.1 在 delta specs 中完成 7 个既有 capability 的 MODIFIED/REMOVED+ADDED/ADDED 校准，覆盖 7 表/6 导航/UTC/`schema_version=4`/`AudioController` 等过时表述与 TTS >500 字警告；`openspec validate` 本 change `--strict` 通过
- [x] 1.2 代码与测试实现后归档本 change，并同步清理 `openspec/specs/` 中相关 Purpose 文本（如 `7 表`、`6 个导航入口`、`audio/tts_cache/` 等过时描述），确认 `openspec validate --specs --strict --no-interactive` 0 失败 0 警告

## 2. Schema v6 三列与 `desired_retention` 设置

- [x] 2.1 `SCHEMA_VERSION` 升至 `6`（20 张业务表不变），`migrate()` 对 v5→v6 在 checkpoint 后创建 `.v5.bak` 并幂等 `ALTER TABLE learner_profile` 添加 `desired_retention REAL NOT NULL DEFAULT 0.90`、`day_rollover_hour INTEGER NOT NULL DEFAULT 4`、`listening_material_rate REAL NOT NULL DEFAULT 1.0`；更新全部 4 处 `learner_profile` SQL 与 `LearnerProfileRaw` 元组、`SCHEMA_VERSION` 断言测试
- [x] 2.2 `LearnerProfile` 增加 `desired_retention`（默认 `0.90`）、`day_rollover_hour`（默认 `4`）、`listening_material_rate`（默认 `1.0`）字段与 `#[serde(default = ...)]`；v1–v5 JSON 导入自动取默认值；设置页新增期望记忆保持率滑块（`0.75–0.95` 步长 `0.01`，on_change_complete 持久化并提示）与 setter，所有 `schedule(...)` 评分改为使用校验后的 `profile.desired_retention`
- [x] 2.3 新增 storage v6 迁移与画像三列持久化测试（含 `.v5.bak` `user_version=5`、v5 幂等重跑、旧 JSON 默认回填）以及 App 层 `desired_retention` 滑块设置后评分结果与 `fsrs` 对应保持率一致的集成测试

## 3. 本地时区可配置切日 `day_rollover_hour`

- [x] 3.1 在 `english-core` 新增纯函数 `DayBoundary { tz_offset_secs, rollover_hour }`（`date_from_ms`、`day_start_ms`、`day_start_ms_for_ts`、`date_key_from_ms`）与单元测试（UTC+8 默认凌晨 4 点、凌晨 0 点午夜、负时区/半时区、非整数秒毫秒边界），导出 `DayBoundary` 与 `_with_boundary`/`_with_date` 纯函数重载（`compute_study_stats`、`compute_activity_heatmap`、`compute_daily_goal_progress`、`compute_shadowing_summary`、`compute_mistake_insights`、`apply_remediation_transition`），旧签名保持 `DayBoundary::UTC` 兼容既有单测
- [x] 3.2 `Storage` 新增 `record_mistake_remediation_with_boundary`（传入 `DayBoundary`），`AppState::current_day_boundary()` 返回 `DayBoundary::new(chrono::Local::now().offset().local_minus_utc(), profile.day_rollover_hour.clamp(0, 23) as u32)`；接入 `state.rs` 与 `refresh.rs` 的 `today_start`/`compute_study_stats`/`study_start_ms_for_ts`、`state_mistakes.rs` 的预览与落库双路径、视图 `compute_activity_heatmap`/`compute_daily_goal_progress`/`compute_shadowing_summary`/`compute_mistake_insights`
- [x] 3.3 设置页每日目标区新增切日小时选择器（`0..=23`，默认 `04:00`，文案提示“熬夜学习在切点前计入前一天”）与 setter（持久化并刷新计划/统计/错题数据）；新增 App 集成测试验证默认凌晨 4 点前学习计入昨天、切点后计入今天、调整切日小时立即改变连续天数与跨日连对归属

## 4. 拆分 `tts_rate` 与 `listening_material_rate`

- [x] 4.1 App 状态字段 `listening_rate` 重命名为 `listening_material_rate`（读取 `profile.listening_material_rate` 初始化，setter `set_listening_material_rate` 只设 `hybrid.audio_mut().set_rate` 且 `commit_listening_material_rate_preference` 持久化），材料语速滑块接 `on_change_complete`；所有材料片段播放前显式 `audio.set_rate(listening_material_rate)`
- [x] 4.2 `set_tts_rate` 只改 `profile.tts_rate` 与 `hybrid.tts_mut().set_rate`（设置页 `set-tts-rate` 改绑 TTS setter 与预览按钮）；`speak_english_opt`/`speak_local_now`/`TtsAudioCached` 使用 `profile.tts_rate`（OpenAI 缓存播放同时设置 `audio` 速率，本地 TTS 只设置 `tts` 速率）；`state_shadowing.rs` 删除临时改 `listening_rate` 的 hack 改为显式 `speak_english_at_rate`；移除 `rate_current_card` 等剩余 `DEFAULT_DESIRED_RETENTION` 导入
- [x] 4.3 新增 App 语速解耦与持久化测试（分别调两个滑块互不影响、重开 `AppState` 后独立恢复、播放缓存 TTS 后播放材料片段前会重设材料语速、跟读参考语速不影响全局语速），更新既有依赖 `listening_rate`/`set_listening_rate` 的测试与新列默认值夹具

## 5. 本地滚动日志与 panic 崩溃记录

- [x] 5.1 新增 `crates/app/src/logging.rs` 零依赖 `AppLogger`（`AppLoggerOptions` 可注入 `max_file_bytes`/`max_rotated_files`/`dedup_window_ms`）：时间戳+级别单行输出、超阈值滚动至 `.1..=.max_rotated_files`、删除超限最旧文件、`sk-...` 与 `Bearer ...` 脱敏、相同连续消息窗口内去重、打开/写入失败静默降级；写入纯单元测试覆盖滚动上限、脱敏、去重与坏目录降级
- [x] 5.2 `AppState` 增加 `pub logger` 字段并在启动记录版本/启动行，在 `AppEvent::Error`、TTS 回退、JSON/ZIP 导出导入完成或失败、ECDICT 状态变化（含失败/取消）、用户记录删除失败时写对应级别日志；设置页展示日志目录路径与可复制路径提示
- [x] 5.3 二进制 `main.rs` 在 `main` 最早处安装 panic hook（写 `<data_dir>/logs/panic-<时间戳>-<纳秒>.log` 后调用原 hook，失败不影响原 hook），抽取纯函数 `run_panic_hook_to` 供测试验证生成 panic 文件且内容包含 panic 消息；补充 App 事件写日志集成测试

## 6. clippy 清零、CI 与 Release 工程化

- [x] 6.1 核查 clippy 报告的 4 处 `await_holding_lock` 并消除真实跨 await 持锁，清理或合理修复其余全部 clippy 警告（优先类型别名/结构修复而非盲目 allow；确属设计取舍的外部签名加带理由的 `#[allow]`），跑通 `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check`（执行 `cargo fmt --all` 后复测）
- [x] 6.2 `.github/workflows/ci.yml` 新增 `fmt`（`cargo fmt --all -- --check`）、`clippy`（Windows `cargo clippy --workspace --all-targets -- -D warnings`）、`boundaries`（脚本用 `cargo metadata`/`cargo tree --edges normal --depth 1` 严格断言 `english-core`/`english-storage` 无 `rune`/`antd-rune`、`english-app` 直接普通依赖无 `rusqlite`/`reqwest`/`zip`，`english-app/src` 无 `reqwest`/`rusqlite`/`zip::`）、`audit`（`rustsec/audit-check@v2`）以及 Linux+macOS 非 UI 三 crate 矩阵测试，保留既有 Windows 全量测试与依赖缓存
- [x] 6.3 `crates/app/build.rs` 在 Windows 分支从 `CARGO_PKG_VERSION` 解析数值版本并以 `winresource::VersionInfo::{FILEVERSION,PRODUCTVERSION}` 与 `.set("FileVersion"/"ProductVersion", ...)` 嵌入版本（`cargo:rerun-if-env-changed=CARGO_PKG_VERSION`），在 release workflow 增加标签 `^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$` 校验与将根 `Cargo.toml` `version` 替换为标签版本步骤（手动触发保留 Cargo.toml 版本）及构建后 exe 存在与 zip 非空检查；静态核对 PowerShell 正则与 `winresource` API 签名一致
- [x] 6.4 本地运行 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、边界断言脚本与全量 `cargo test --workspace` 验证 CI 脚本中的检查逻辑在本地全部通过

## 7. 文档、Agent Notes 与 OpenSpec 收尾

- [x] 7.1 写 Batch 3 相关 Agent Notes（本地学习日切日与语速解耦架构笔记、日志/Release 版本与 CI 边界门禁流程笔记，或按主题合并为 2 篇高浓度笔记），原地同步受影响旧笔记事实（如涉及 UTC/语速/7 表/固定保持率），跑通三线笔记门禁
- [x] 7.2 全面校准 README（SQLite v6 与 `.v5.bak`、可配置 `desired_retention`、默认凌晨 4 点本地切日、TTS/材料语速解耦、本地滚动日志与崩溃日志位置、CI/Release 门禁说明、测试数量）
- [x] 7.3 勾选本 tasks.md 全部任务，运行 `openspec validate profile-day-boundary-and-release-hardening --type change --strict --no-interactive`、`openspec archive profile-day-boundary-and-release-hardening --yes`，清理主规格 Purpose 后确认 `openspec validate --specs --strict --no-interactive` 通过，并复跑全量测试、笔记门禁与工作区干净检查
