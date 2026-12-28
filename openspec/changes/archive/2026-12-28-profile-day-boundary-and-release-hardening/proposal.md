## Why

主规格中有若干 v1/v2 早期条款已落后于实现或彼此冲突（`workspace-and-storage` 写死 7 表与 `english-studio.db`、把 `mistakes.source` 写死为 3 种；`desktop-ui-workflows` 写 6 个一级导航且导入导出写死 7 表全量；`srs-core-and-daily-plan` 写死 UTC 切日与固定 `desired_retention=0.90`；`mistake-notebook` 写死 7 个 UTC 日与 UTC 跨天连对；`sqlite-v4` 旧导出条款写死 `schema_version=4`；TTS 主规格存在 >500 字警告）。同时产品层面有四个长期体验缺口：期望记忆保持率不可调；跨午夜学习被 UTC 0 点（北京时间早 8 点）切断（应默认本地时区凌晨 4 点切日且可配）；TTS 语速与听力音频语速共用一个滑块互相干扰；缺乏本地滚动诊断日志，且 CI 无 fmt/clippy/依赖边界/audit 门禁、Windows exe 未写入 `FileVersion`/`ProductVersion`。

## What Changes

1. **主规格校准**：消除上述 7 处过时/冲突主规格描述与 >500 字警告；明确区分用户备份 `UserData` 与内部 `export_all`、4 个一级导航、20 表 schema、当前 7 种错题来源、滚动 7 个本地学习日洞察与本地学习日跨天连对；校准 `openspec/specs/` 的 Purpose 摘要使全文一致。
2. **`desired_retention` 可配置**：`LearnerProfile.desired_retention`（默认 `0.90`），设置页滑块（`75%–95%`，步长 `1%`）持久化到 SQLite，所有 `schedule(...)` 评分调用使用画像中的当前值（校验有限且位于 `(0.5, 0.99)` 安全区间）。
3. **本地时区可配置切日 `day_rollover_hour`**：默认 `4`（凌晨 4 点切日，熬夜学到凌晨 4 点前仍计入前一天），可配置 `0..=23`；新增纯函数 `DayBoundary { tz_offset_secs, rollover_hour }`，App 以本机当前 UTC 偏移与画像切日小时驱动今日复习/口语统计、连续天数、12 周热力图、每日目标进度、近 7 日错题洞察、错题 3 天跨日连对以及今日计划起点；纯核心默认 UTC 包装函数保留以兼容既有纯算法单测。
4. **语速拆分**：`LearnerProfile.listening_material_rate`（默认 `1.0`，材料/音频片段语速，App 字段 `listening_material_rate` 持久化）与 `LearnerProfile.tts_rate`（语音朗读语速，设置页 `set-tts-rate` 控制 TTS，不再触碰材料语速）完全解耦；跟读参考朗读不再临时篡改全局语速。
5. **Schema v6 统一落地三列**：`desired_retention REAL NOT NULL DEFAULT 0.90`、`day_rollover_hour INTEGER NOT NULL DEFAULT 4`、`listening_material_rate REAL NOT NULL DEFAULT 1.0`（一次 `v5→v6` 迁移、`.v5.bak` 备份、幂等列检测；仍为 20 张业务表），向后兼容 v1–v5 JSON 备份导入。
6. **本地滚动诊断日志与崩溃记录**：`<data_dir>/logs/english-studio.log` 滚动落盘（单文件默认 5 MiB 上限、最多保留 3 个滚动备份共 ≤20 MiB，写入前脱敏 `sk-...` 与 `Bearer` 令牌，写入失败静默降级不影响启动/UI，相同消息 2 秒内去重）；二进制 `main.rs` 安装 panic hook 写 `logs/panic-<时间戳>.log` 并调用原 panic hook。
7. **CI 与 Release 工程化**：CI 新增 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（先清理现有全部 clippy 警告并核查 4 处 `await_holding_lock`）、直接依赖边界校验（`cargo metadata`/`cargo tree --depth 1`）、`rustsec/audit-check@v2` 以及非 UI 三 crate 在 Linux/macOS 上的跨平台测试；Release 校验 `vMAJOR.MINOR.PATCH` 标签格式并将标签版本同步进 workspace `Cargo.toml` 再构建，Windows exe 通过 `winresource` 嵌入真实 `FileVersion`/`ProductVersion`（含 `MAJOR.MINOR.PATCH.0` 数值版本与可读字符串版本）。

## Capabilities

### New Capabilities

- `local-diagnostics-and-log-retention`: 本地滚动诊断日志路径、大小/文件数上限、密钥脱敏、限频与失败降级，以及 Windows/Linux 共用的二进制启动 panic 崩溃日志钩子行为。

### Modified Capabilities

- `srs-core-and-daily-plan`: 允许 `desired_retention` 作为持久化设置覆盖默认 0.90；统计/连续天数改由可配置本地切日界计算（替换旧 UTC 连续天数条款）。
- `learner-profile-and-placement`: 增加画像中期望保持率、切日小时与材料语速三字段的持久化与备份往返契约。
- `sqlite-v4-migration-and-storage`: 增加 v5→v6 无损迁移与 `.v5.bak` 要求；校准备份导出 schema 版本说明与本地学习日回炉说明。
- `mistake-notebook-and-attribution`: 用本地学习日（可配切日小时 + 本地时区偏移）替换 7 个 UTC 日洞察与 UTC 跨天连对条款。
- `tts-and-hybrid-audio-engine`: 缩短超长在线 TTS 需求正文以消除规格警告；新增 TTS 语速与听力材料语速相互独立要求。
- `desktop-ui-workflows`: 校准外壳为四一级导航 + 上下文中栏/右栏、`HybridAudioPlayer` 音频状态与非全表 7 表的导出说明。
