# Agent Note: 在线 TTS 语速单次生效、双引擎音色隔离与 SQLite v5 迁移

Status: implemented

## Problem

在线神经语音链路曾同时把 `rate` 传给 `/audio/speech` 的 `speed` 参数与本地播放器 `AudioController::set_rate`，导致首次合成后播放与缓存命中播放的实际倍速都变成 `rate²`（例如 `1.5×` 实际播放约 `2.25×`），且缓存键包含 `rate` 使不同语速重复请求合成。本地系统音色 ID（SAPI `Microsoft ...`）与在线 `voice` 参数共用 `LearnerProfile.tts_voice`：用户在本地模式选过音色后切到 OpenAI 模式，本地音色名被直接作为在线 `voice` 发送，触发 HTTP 400 后每次静默回退本地 TTS。

`TtsMode` 还保留从未实现过的 `Edge` 变体：UI 下拉只显示 `local`/`openai` 并把 `Edge` 映射成 `local` 高亮，而状态执行分支仍走 `synthesize_speech_edge` → 恒返回 `FeatureDisabled` → 每次回退本地语音并弹警告（`synthesize_edge_placeholder` 为纯桩代码，`edge-tts` Cargo feature 默认关闭）。此外 `learner_profile` 只有单个 `tts_voice` 列；`clear_tts_cache` 在 UI 线程同步遍历删除 MP3 文件，违背 AGENTS.md 的交互回调非阻塞约束。

## Decision

1. **中性语速合成 + 本地播放器单次变速 + 统一缓存解析入口**：`AppState::speak_english_opt`（`crates/app/src/settings/tts.rs`）的 `OpenAi` 分支固定调用 `synthesize_speech_openai(..., speed = 1.0)`，播放缓存或刚写完的缓存文件前由本地 `hybrid.set_rate(rate)` 一次性应用当前语速（`AudioController::load_audio` 自动继承该 rate；`rate` 现取画像 `tts_rate`，自第三批起已与听力材料语速 `listening_material_rate` 完全拆分，设置页 `set_tts_rate` 仅实时改内存预览、`commit_tts_rate_preference` 落库，后台常规 `SnapshotLoaded` 不再覆盖正在播放的播放器语速——详见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)）。`english-ai::synthesize_speech_openai` 保留 `speed` 形参以维持通用库 API；产品层固定传 `1.0`。
   - 缓存文件由 `AppState::openai_tts_cached_path(text)` 唯一解析：键为 `tts_cache_key(mode_tag = format!("openai:{model}"), voice = openai_tts_voice, rate = 1.0, text)`，目录为 `<data_dir>/cache/tts/`。模型名进入 `mode` 标签使切换 `tts-1`/`tts-1-hd` 不会误命中旧模型缓存；`rate` 固定 `1.0` 使任意播放语速共用一份 MP3。跟读参考音查找 `resolve_effective_ref_audio_path`（`state_shadowing.rs`）复用同一 `openai_tts_cached_path`，参考音文件播放只调用一次 `audio.set_rate(shadowing.rate)`。
2. **画像字段按引擎隔离**：`LearnerProfile`（`crates/core/src/profile.rs`）使用 `local_tts_voice: Option<String>`（serde `alias = "tts_voice"` 且 `default`）、`openai_tts_voice: String`（默认常量 `DEFAULT_OPENAI_TTS_VOICE = "alloy"`）、`openai_tts_model: String`（默认 `DEFAULT_OPENAI_TTS_MODEL = "tts-1"`）。SQLite 继续用 `tts_voice` 列存 `local_tts_voice`，v5 新增 `openai_tts_voice`、`openai_tts_model` 列（`NOT NULL DEFAULT`）。本地 SAPI/SSIP 播放与音色设置（`speak_local_now`、`speak_lines_queue`、`set_local_tts_voice_preference`）只读写 `local_tts_voice`，并经 `LocalTtsClient` 携带音色/语速快照非阻塞派发给后台本地 TTS 线程（详见 [本地系统 TTS 独占后台线程队列与异步音色缓存](../architecture/2026-12-30-background-local-tts-queue.md)）；在线音色/模型 setter（`set_openai_tts_voice_preference`、`set_openai_tts_model_preference`）只写在线字段。切换到 `Local` 时 `set_tts_mode_preference` 立即通过 `LocalTtsClient` 下发 `SetVoice(local_tts_voice)` 并以 `RefreshVoices { force: true }` 绕过负缓存重探可用性。
3. **只保留 `local` / `openai` 两种模式，历史 `"edge"` 归一为 `Local`**：`TtsMode` 删除 `Edge` 变体，serde `Deserialize` 在最后的 `Local` 变体上使用 `#[serde(other)]`（未知字符串兜底为 `Local`），`Serialize` 手写为 `as_str()`（serde 规定 `#[serde(other)]` 须在末位变体且与派生 `Serialize` 冲突）；`FromStr` 对 `"local" | "edge"` 返回 `Ok(Local)`，其余未知值报错。`english-ai` 删除 `edge-tts` feature、`synthesize_speech_edge` 与 `synthesize_edge_placeholder`。
   - **SQLite v5（`SCHEMA_VERSION = 5`，表数保持 20 张）**：`migrate()` 在 `current_ver == 4` 时先 `wal_checkpoint(PASSIVE)` 并复制生成一次 `<db>.v4.bak`（已存在则不覆盖），更早版本直接升级沿用各自 `.v2.bak`/`.v3.bak` 规则。事务内用 `PRAGMA table_info` 幂等 `ALTER TABLE` 添加两个在线 TTS 列并执行 `UPDATE learner_profile SET tts_mode = 'local' WHERE tts_mode = 'edge'`。`tts_mode` 的旧 `CHECK` 保持超集不重建表。当时 v5 迁移使 `learner_profile` 为 15 列；第三批扩展 Schema v6 时画像进一步增加 `desired_retention`、`day_rollover_hour`、`listening_material_rate` 三列（现行 `SCHEMA_VERSION = 6`、18 列、`learner_profile` 读写 18 列、表数仍 20 张，v5→v6 生成 `.v5.bak`），详见 [本地学习日切日、TTS/材料语速解耦、可调保持率与 Schema v6 契约](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)。
   - 设置页「有声与 TTS 语音引擎」（`views/growth_settings.rs`）只给 `local`/`openai` 两段切换：本地模式显示系统英文音色下拉（`set-local-tts-voice`），OpenAI 模式显示在线常用 voice 预设下拉（含当前自定义值兜底，`set-openai-tts-voice`）与模型预设下拉（`tts-1`、`tts-1-hd`、`gpt-4o-mini-tts` 及自定义值，`set-openai-tts-model`）。
4. **非阻塞 TTS 缓存清理**：`AppState::clear_tts_cache` 检查 `tts_cache_clearing` 防重入，并在派发前先卸载正在播放的缓存句柄；随后在 `tokio::spawn` 内 `spawn_blocking` 执行容错清理 `AppPaths::clear_tts_cache_tolerant()`（单文件占用跳过不中断），经 `SettingsEvent::TtsCacheCleared(Result<TtsCacheClearReport, String>)` 回传后复位标志并 toast（保留 `AppPaths::clear_tts_cache()` 兼容包装）。设置页按钮在 `tts_cache_clearing` 期间禁用并显示「正在清理缓存...」。在线 TTS 原子缓存写、并发去重、坏缓存自愈与 300 MiB 启动软上限见 [个人录音防孤儿回收、后台延迟清扫与 TTS 缓存原子写/去重/自愈](2026-12-29-orphan-recording-reclamation-and-tts-cache-resilience.md)。

5. **在线 TTS 失败原因去 JSON 化与冷却重试抑制**：用户把纯对话接口（如 DeepSeek 默认 chat 接口）配在线神经语音时会收到 HTTP 404 JSON 响应体，原实现把 `format!("在线神经语音不可用（{e}）...")` 整段原始 JSON（含 `request_id`）写入 `tts_state.notice` 常驻黄横幅，且每点一句都重发失败请求。现由 `settings/tts.rs`（`state_v2.rs` 保留重导出）的 `friendly_tts_fallback_reason(&e.to_string()) -> (String, i64)` 生成不含 `{` 的中文设置指引（404 → 提示接口不支持语音合成并指引配置 TTS 接口或切本地；401/403 提示鉴权；429 提示限流；超时/网络提示对应原因），并在 `AppState.settings.openai_tts_cooldown_until_ms` 维护内存冷却：404/鉴权冷却 10 分钟，429/超时/5xx/网络等瞬时错误冷却 0（已由 `AiClient` 自动重试吸收；缓存写入失败同样不冷却；见 [HTTP 超时错配修正、统一自动重试、下载 Range 续传与启动陈旧临时文件清扫](2026-12-29-http-timeouts-retries-download-resume-and-stale-temp-cleanup.md)）；`speak_english_opt` 在本地缓存未命中后才检查冷却，冷却内直接 `speak_local_now` 本地发声、不再发在线请求或重弹提示（已有缓存 MP3 永远直接播），`set_tts_mode_preference`（同时切 `Local` 时清旧 `notice`）与 `SettingsEvent::AiConfigSaved` 清除冷却。`TtsFallbackLocal` 处理器同步先展示在线回退原因（写 `tts_state.notice` 与 `toast_keyed("tts-fallback", ...)`）并携 `SpeakOrigin::OnlineFallback { online_reason }` 向后台本地 TTS 队列非阻塞派发回退朗读；若本地语音引擎同样不可用，后台按当前最新 `seq` 返回 `SpeakOutcome(Err(_))` 时原地将提示更新为「`<在线原因>（本地语音引擎当前也不可用）`」并复用同一 toast key（避免被旧请求覆盖，详见 [本地系统 TTS 独占后台线程队列与异步音色缓存](../architecture/2026-12-30-background-local-tts-queue.md)），且 `TtsAudioCached` 播放成功会清除旧 `notice`。关联的弹窗与查词展示打磨见 [扩展词典标签与词形笔记](../feature/2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md)。

## 关键不变量

- 任何在线 TTS 路径（缓存命中、首次合成回写播放、跟读参考音缓存命中）MUST 满足「合成 `speed = 1.0`、本地播放器 `set_rate` 恰好一次」。新增缓存查找方 MUST 复用 `openai_tts_cached_path`，不得自行拼键。
- `local_tts_voice` MUST NOT 作为 `/audio/speech` 的 `voice` 参数发送；`openai_tts_voice` MUST NOT 传给 `TtsEngine::set_voice`。
- 本决策延续 [多源错题自动归因、跨天回炉与离线影子跟读](../../implemented/feature/2026-12-26-mistake-attribution-and-shadowing.md) 中「本地 TTS 无 PCM 时用 CMUdict 重音/语调引导带，有真实缓存 MP3 时用真实 YIN 曲线」的边界（参见该笔记 Decision 4 已同步的中性缓存键说明），以及 [全局快速查词抽屉、12 周热力图与桌面体验精修](../../implemented/feature/2026-12-26-quick-dictionary-heatmap-and-polish.md) 的 20 表聚合与机器配置分离边界。

## Alternatives considered

- **合成端传 `speed = rate`、播放端 `set_rate(1.0)`** — 最强论据是服务端原生变速的韵律与重音自然度优于本地播放器拉伸，且实现只需删掉播放端 `set_rate`；但每改一次语速都要重新调用计费在线接口生成一份新缓存（首次延迟与费用随语速档位数成倍增加），跟读缓存键也必须继续绑定语速。因此选中性合成缓存 + 本地单次变速。
- **不改 schema，让单个 `tts_voice` 按当前 `tts_mode` 解释或切模式时清空** — 最强论据是避免升 `SCHEMA_VERSION` 和 `.v4.bak`；但切模式会丢失另一模式的音色选择，若不清空又会继续把 SAPI ID 泄漏给在线接口，治标不治本。新增两列增量迁移（20 表不变）成本极低且无损。
- **重建 `learner_profile` 表去掉 `CHECK` 中的 `'edge'`** — 最强论据是数据库层彻底拒绝 `'edge'` 字符串；但 `learner_profile` 无需放宽写值域（Rust 只写 `'local'`/`'openai'`），为收紧超集约束重建 20 表 schema 的用户画像主表风险大于收益。保留超集 `CHECK` + 迁移 `UPDATE` + `FromStr`/serde 双层兜底已保证读写安全。

## Consequences

补充代价（冷却策略）：冷却参数只存内存（不持久化、不进备份），因此重启应用会立即重试一次在线语音；这是刻意设计以便用户重启后立即看到新配置是否生效。

- **收益**：在线 TTS 在任意倍速下只变速一次；本地与在线音色/模型互不污染，切换引擎后各自记忆；消除 `"edge"` 幽灵失败回退循环与桩代码；缓存粒度与语速解耦后同一句任意变速零重复请求；TTS 缓存清理不再阻塞 UI；v1–v4 老库与 v1–v4 JSON 备份均可无损升级到现行 Schema（经 v5 一路升至现行 v6，TTS 列与 `tts_mode` 规则不变）。
- **代价与已知上限**：缓存键引入 `openai:<model>` 命名空间且旧非中性语速键废弃后，历史 `cache/tts` 里按旧键命名且非 `1.00` 语速合成的 MP3 不再被命中，升级后首次播放需重新合成一次（旧文件保留在缓存目录，由「清理 TTS 缓存」手动回收，磁盘代价上限为历史缓存目录体积）；本地播放器变速与云端原生语速在极端倍速下的韵律表现可能有细微差异；`learner_profile.tts_mode` 的 `CHECK` 仍字面上允许 `'edge'`（由迁移与应用层保证不写入）。**重访信号**：当用户反馈本地变速音质不如在线原生变速、需要支持更多在线 TTS 服务商特有音色参数，或真正决定实现 Edge-TTS 协议桥时重访（届时须以新提案实现真实协议并单独评估，不得恢复返回 `FeatureDisabled` 的假模式）。

相关画像并发保存的后续完成端守卫（第四批收尾）：`save_learner_profile_opts` 现在还会把带单调 `updated_at` 的最新派发画像同步镜像到内存，并在 `SnapshotLoaded` 增加画像时间戳围栏，避免并发旧 `ProfileSaved` 或旧快照把已更新的在线模型/音色在内存里回滚（详见互链笔记 [画像保存与后台列表快照的单调水位线防乱序回滚守卫](2026-12-28-profile-and-snapshot-async-ordering-guards.md)）。

## Verification

TTS 冷却与去 JSON 验证：`v14_ui_polish_and_example_lookup` 的 `tts_fallback_hides_raw_json_and_sets_cooldown_cleared_by_config_save`（断言原因不含 `{`/`request_id`、冷却置位、冷却内 `speak_english` 直走本地、`AiConfigSaved` 清零冷却并清 `notice`）。

- `cargo test -p english-core`：`profile::tests::legacy_edge_tts_mode_normalizes_to_local_in_serde_and_from_str`、`learner_profile_legacy_tts_voice_maps_to_local_voice_and_round_trips` 与 `enum_round_trips` 验证双变体、`#[serde(other)]` 末位规则、手写 `Serialize` 与 `"tts_voice"` alias 映射。
- `cargo test -p english-storage`：`crates/storage/tests/storage_v5_tts_and_deletion.rs` 覆盖升级到现行 schema（`SCHEMA_VERSION` 断言已随批次更新至 6，仍 20 表 + TTS 新列）、v4 起迁（`.v4.bak` 不覆盖、`"edge"` 行归一、`tts_voice` 保留）以及 v4 风格 JSON（`tts_mode: "edge"` + `tts_voice`）导入；`storage_v2_integration`、`storage_v3_phonetics`、`storage_v4_mistakes_shadowing` 全绿。
- `cargo test -p english-app`：`crates/app/tests/v6_tts_and_deletion.rs` 覆盖本地选 SAPI 音色→切 OpenAI 模式请求 `voice` 不含 SAPI 名与 `speed = 1.0`、用 `set_tts_rate` 改语速命中同一缓存路径不再发请求且不改 `listening_material_rate`、切回本地保留 SAPI 音色、历史 `"edge"` 迁移后正常本地播报与缓存清理防重入后台完成。
- `cargo test --workspace` 全量通过，`cargo tree -p english-core -p english-storage` 不含 `rune`/`antd-rune`。
