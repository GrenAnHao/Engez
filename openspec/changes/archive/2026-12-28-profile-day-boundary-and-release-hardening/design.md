## Context

`english-core` 已提供纯函数统计/热力图/每日目标/回炉跃迁，`english-storage` 负责 `learner_profile` 15 列持久化与 schema v5，`english-app` 用 `HybridAudioPlayer`（内含一个共享 `AudioController` 与一个系统 `TtsEngine`）承担文件音频与 TTS 播放。`DayBoundary` 设计为纯值对象（`tz_offset_secs: i32`, `rollover_hour: u32` 夹取到 `0..=23`），所有时间→日期换算用固定偏移算术（不调用 `Local`），便于在测试中精确断言任意时区（含半时区如 UTC+5:30 与负时区如 UTC-5）。

## Goals / Non-Goals

**Goals:**
- 一次 schema v6 迁移同时引入 `desired_retention`、`day_rollover_hour`、`listening_material_rate` 三列，减少迁移次数与备份文件数量。
- 所有面向用户的“今日/本周/连续天数/热力图/每日目标/错题跨日连对/今日计划起点”统一使用同一个 `AppState::current_day_boundary()`（本机 `Local::now()` 偏移 + 画像 `day_rollover_hour`），杜绝统计口径互相漂移。
- TTS 语速与材料语速拥有独立字段、独立 setter 与独立 UI 控件；每次播放前显式将所用播放器（`hybrid.audio_mut()` 或 `hybrid.tts_mut()`）速率设为对应语速，消除共享 `audio` 播放器播放缓存 TTS 后的残留速率。

**Non-Goals:**
- 不修改 FSRS 模型参数训练，不改 20 张表结构（只给 `learner_profile` 加 3 列）。
- 不引入全局日志框架替换 panic/std 输出；日志只覆盖启动、错误事件、备份、ECDICT、TTS 回退与 panic 钩子，不做逐帧埋点。
- CI 中的 `cargo audit` 使用官方预编译 action（`rustsec/audit-check@v2`），不在本地额外源码编译安装整个 `cargo-audit` 工具链；Windows 专属 clippy 路径通过保持极简 winresource 调用并在 Windows CI 上全量检查来覆盖。

## Decisions

- **D1：`DayBoundary::date_from_ms` 公式**：`shifted_secs = ts_secs + tz_offset_secs - rollover_hour*3600`，取该 UTC 秒数对应的 `NaiveDate`；`day_start_ms(date) = utc_ms(date at rollover_hour) - tz_offset_secs*1000`。验证：UTC+8、rollover=4 时，学习日 `D` 起点为 UTC `D-1 20:00`（北京 `D 04:00`），北京 `03:59` 映射为 `D-1`，`04:00` 起映射为 `D`；当 `rollover=0` 且 `offset=0` 时严格退化为原 UTC 日界（既有单测零破坏）。
- **D2：核心新增 `_with_boundary` / `_with_date` 纯函数重载，旧签名委托 `DayBoundary::UTC`**：`compute_study_stats_with_boundary`、`compute_activity_heatmap_with_boundary`、`compute_daily_goal_progress_with_boundary`、`compute_shadowing_summary_with_boundary`、`compute_mistake_insights_with_boundary`、`apply_remediation_transition_with_date`（以及 `Storage::record_mistake_remediation_with_boundary`）。App 在 spawn 前计算一次 Copy `DayBoundary` 捕获进闭包，内存预览与后台落库用同一 `boundary`，跨午夜答题预览与落库结果一致。
- **D3：语速写入路径分离**：`set_tts_rate`（设置页滑块）只改 `profile.tts_rate` 与 `hybrid.tts_mut().set_rate(...)`（朗读时 `speak_english_opt` 同时把 `audio` 播放器设为 `tts_rate` 供 OpenAI 缓存 MP3 使用，`speak_local_now` 只设 `tts_mut`）；`set_listening_material_rate`（各听力页滑块）只改 `listening_material_rate` 与 `hybrid.audio_mut().set_rate(...)`，滑块 `on_change_complete` 持久化 `listening_material_rate`；所有材料片段播放前显式 `audio.set_rate(listening_material_rate)`。CEFR 阶段切换同时设置两个阶段默认语速（TTS 与材料初始推荐一致但之后独立可调）。
- **D4：日志器零依赖、自包含、无 fsync**：`crates/app/src/logging.rs` 用 `Arc<Mutex<LoggerState>>` + 已打开的 `std::fs::File` `write_all`（写 OS 页缓存，不做 `sync_all`），超阈值时依次滚动 `.2→.3`、`.1→.2`、active→`.1`；脱敏在格式化后统一执行。`AppState` 持有 `pub logger: AppLogger`（初始化失败自动构造 `file: None` 的 no-op logger）。
- **D5：Release 版本来源单一**：CI 解析 `refs/tags/vX.Y.Z` 后把 workspace 根 `Cargo.toml` 的 `version` 字段改为标签版本（仅在工作区临时生效，不回写仓库提交），使所有 crate、`env!("CARGO_PKG_VERSION")`、日志版本号与安装包元数据完全一致；`build.rs` 将 `X.Y.Z.0` 编码为 `MAJOR << 48 | MINOR << 32 | PATCH << 16` 传给 `set_version_info(FILEVERSION / PRODUCTVERSION)` 并用 `set` 写可读版本串。手动 `workflow_dispatch` 不强制 tag 格式，沿用 `Cargo.toml` 版本（追加 `.0` 作 build 号）。

## Risks / Trade-offs

- 夏令时地区在切换周历史事件的偏移用当前 `Local` 偏移近似（`Asia/Shanghai` 等无夏令时地区完全精确）→ 作为已知边界写入笔记，若用户反馈跨夏令时午夜归属误差可改为逐时间戳 `Local.from_local_datetime` 计算偏移。
- 本地全量 `cargo clippy --workspace --all-targets -- -D warnings` 在 Linux 校验非 Windows 分支，Windows 专属分支在 `windows-latest` CI job 中同样以 `-D warnings` 校验。
- `openspec/specs/` 中 MODIFIED 替换的需求若改了场景标题会被 CLI 拒绝 → 所有场景重命名均通过 `REMOVED` 旧需求 + 新标题 `ADDED`（完整保留非过时场景行为）或保留原场景标题完成，归档前用 `openspec validate --strict` 把关。
