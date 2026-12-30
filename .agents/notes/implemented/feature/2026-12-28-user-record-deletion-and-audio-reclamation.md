# Agent Note: 用户记录删除闭环与严格白名单个人音频回收

Status: implemented

## Problem

存储层早已实现 `delete_material`、`delete_item`、`delete_shadowing_attempt`（`crates/storage/src/`），但 `english-app` 没有任何调用点：用户在界面里无法删除误导入的材料、建错的词句或误录的跟读历史；单张复习卡片也没有删除方法（`Storage` 无 `delete_card`）。同时每次口语录音/跟读都会在 `user/audio/` 新增一个永久 `<uuid>.wav`（44.1 kHz 下几十秒就近 1 MB），设置页只能清理 TTS 缓存，个人录音目录只增不减。

如果简单地在删数据库记录后直接 `remove_file(audio_path)` 会造成三类严重误删：用户导入时被记录的外部原始音频不在本应用目录内会被删掉；`ListeningCardFront` 把 `audio_path` 存在 `cards.front` JSON 文本里（无外键），删除材料时其他听力复习卡可能仍在引用同一音频文件；跟读 `ref_audio_path` 常指向参考原声或 TTS 缓存 MP3，删跟读记录绝不能连带删掉参考音。

## Decision

1. **补齐存储删除与引用查询接口**：`Storage`（`crates/storage/src/lib.rs`）新增：
   - `delete_card(id)`：删除单张 `cards` 行，`reviews` 通过既有 `ON DELETE CASCADE` 一并清除；不存在返回 `StorageError::NotFound`。
   - 删除前候选音频路径查询（纯读，必须在删除执行前取）：`audio_candidates_for_material(id)`（仅取 `materials.audio_path`，因为删除材料不会删除词条与卡片）、`audio_candidates_for_item(id)`（包含会被级联删除的 `speaking_sessions.audio_path` 与该词条所有 `cards.front` 中解析出的 `ListeningCardFront.audio_path`，去重）、`audio_candidates_for_card(id)`（单卡 `front` 内 `audio_path`）、`user_audio_candidate_for_shadowing_attempt(id)`（**只返回 `user_audio_path`，绝不返回 `ref_audio_path`**）。
   - `is_audio_path_referenced(path)`：空字符串恒返回 `true`（防空路径误判）；同时以原输入与存储相对串双形式检查 `materials.audio_path`、`speaking_sessions.audio_path`、`shadowing_attempts.user_audio_path`、`dialogue_turns.audio_path` 精确相等（这 4 个列自 `MIGRATION_SQL_SECONDARY_INDEXES` 起均有非唯一 B-tree 索引走 `SEARCH`，见 [Schema v6 与二级索引契约](../architecture/2026-12-28-local-day-boundary-rate-split-and-profile-v6.md)；但每次删除仍对每个候选各调一次该函数，按候选循环调用次数未减少），以及 `cards WHERE instr(front, ?1) > 0 OR instr(front, ?2) > 0` 字面子串包含（不用 `LIKE` 避免 `%`/`_` 通配符问题，仍是全表扫）。候选查询返回解析后的当前 `user_dir` 绝对路径。自备份与路径安全批次起，`<user_dir>/audio` 内音频在 SQLite 中存为 `"audio/..."` 相对路径、公开查询读出时解析为本机绝对路径（详见 [个人音频相对路径落库与可回滚的安全备份合并协议](../../implemented/architecture/2026-12-28-portable-audio-paths-and-safe-backup-restore.md)），本笔记的删除与回收逻辑不受影响；通过可选外部音频副本开关从 ZIP `external_audio/` 恢复的文件同样落盘为 `<user_dir>/audio/<36位UUID>.<安全扩展名>` 受管文件且仅映射上述 5 个引用检查列（排除 `ref_audio_path`），因此删除共享记录与最后一条引用时自动满足同一引用计数与白名单回收契约。
2. **数据库锁内只做 SQL 与引用判定，释放锁后再做文件回收**：`AppState::request_delete_material` / `request_delete_vocab_item` / `request_delete_card` / `request_delete_shadowing_attempt`（集中在 `crates/app/src/state_deletion.rs`）全部通过 `self.runtime.spawn` + `tokio::task::spawn_blocking` 执行 `run_delete`：
   - 在持有 `storage.lock()` 的同一作用域内：先查候选路径 → 执行删除（`NotFound` 幂等忽略，其余错误立即返回 `Err` 终止，不写文件）→ 对每个候选调用 `is_audio_path_referenced` 过滤出无引用候选列表 → 离开作用域释放 `Storage` 锁。
   - 释放锁后才对候选做文件存在性检查与白名单判定 `reclaimable_owned_audio_path`，命中才 `std::fs::remove_file`；文件不存在不计入跳过数，文件被占用删除失败或不在白名单计入 `kept_files`（不让单个文件占用失败把已提交的数据库删除标成全盘失败）。
3. **`reclaimable_owned_audio_path` 文件白名单（不可放宽的不变量）**：只有同时满足以下全部条件的路径才允许删除：
   - `symlink_metadata` 存在、是普通文件且**不是符号链接**（禁止通过符号链接删除目录外目标）；
   - `canonicalize()` 后的父目录严格等于 `paths.audio_dir` canonical 目录本身（直接子文件，拒绝子目录嵌套与 `..` 穿越；符号链接已在前一步排除）；
   - 文件 stem 字符串长度恰为 36 且 `Uuid::parse_str` 成功（本应用生成的复制音频与录音统一命名为 `<uuid>.<ext>`；用户自己拷进目录的人工命名文件不自动回收）。
   - 永不删除 `cache/tts` 中的文件（不在 `user/audio` 白名单内）、永不删除外部原始音频、永不删除仍被其他行或 `cards.front` 引用的共享文件。开始删除前若播放器可能正打开待删音频（删除当前听力材料或跟读录音），先调用 `hybrid.stop_all()` 释放文件句柄，避免 Windows `ERROR_SHARING_VIOLATION`。
4. **异步事件回传、内存剪枝与 UI 二次确认**：
   - 每次发起删除前 `pending_deletions` 计数 `+1`；后台结束后发送 `AppEvent::UserRecordsDeleted(DeletionSummary)` 或 `AppEvent::UserRecordDeleteFailed { scope, message, retryable }`，两者都将计数 `-1`（saturating）。失败时写入 `last_error` 并 `messages.error("删除失败：...")`（toast 可重试信息，不清空现有内存数据）。
   - `apply_user_records_deleted` 同步从 `self.materials`、`segments_by_material`、`listening_segments`、`items`、`card_counts_by_item`、`cards`、`review_queue`、`shadowing_attempts`、`shadowing.recent_attempts` 剔除已删项，清理 `active_material_id`（回退到下一个文本材料）、`listening_material_id`（切到下一个可用音频材料并调用 `select_listening_material`，或清空片段状态）、`selected_vocab_item_id`、`speaking_selected_item_id`；若 `current_review` 是被删卡则推进到 `review_queue.first()`（刷新热身卡面并复位答案显示）或置 `None`；最后调用 `self.refresh_all()` 与数据库完整快照对齐，toast 汇总删除与文件回收/保留数量。
   - UI 统一使用非受控 `antd_rune::feedback::Popconfirm::uncontrolled`（`ok_danger(true)`、`ok_text("删除")`、`cancel_text("取消")`、`disabled(s.pending_deletions > 0)`）包裹按钮，无需为每个条目维护 open 布尔状态：
     - 阅读材料选择栏（`views/reader.rs` `reader-delete-material-btn-{id}`）与听力材料选择栏（`views/listening.rs` `listening-delete-material-btn-{id}`）的「删除材料」；
     - 词句详情卡（`views/right_panel.rs`）右上角「删除词条」（说明级联删除 N 张卡片）与右列下方该词条卡片列表的逐张「删除」（只删卡片不删词条）；
     - 「跟读与语调」最近跟读记录（`views/phonetics.rs` 前 5 条）每行「删除」按钮。
     - 删除确认文案明确区分语义：删材料级联字幕但保留已收藏词句与卡片（来源 `SET NULL`，遵循 v1 `workspace-and-storage` 外键契约）；删词条才级联删卡片与复习记录；删单卡只删卡片与复习记录、保留词条。

## 与既有决策的关系

- 遵循 [桌面异步录音 Starting 状态误判修复与物理麦克风切换](../../implemented/bug-fix/2026-12-26-async-recorder-starting-state.md) 的个人音频目录与机器配置分离边界：被回收的文件仅限 `<user_dir>/audio/` 内由本应用生成的 UUID 命名文件，绝不触碰 `<data_dir>/cache/tts/` 或外部原始路径。
- 遵循 [全局快速查词抽屉、12 周热力图与桌面体验精修](../../implemented/feature/2026-12-26-quick-dictionary-heatmap-and-polish.md) 的 UI 非阻塞约束：所有 SQL 删除、候选查询、引用检查与文件删除都在 `spawn_blocking` 内执行，通过 `AppEvent` 回传刷新 UI。

## Alternatives considered

- **只删数据库、完全不做文件回收，或删除前统一把文件移到回收站目录** — 前者最强论据是零误删风险、实现最简；代价是 UUID 录音永久泄漏、用户仍要去文件系统手动清理（原状正是问题来源）。后者（quarantine 隔离区保留 N 天再清）能支持误删后悔药，但要新增隔离区容量管理、过期清理任务与恢复映射表，超出本批止损范围。当前用「UUID 白名单 + 五表引用复查」换取零误删外部文件且实现自洽，隔离区作为重访信号留档。
- **删数据库后直接用数据库备份里的路径无条件 `remove_file`** — 最强论据是逻辑直白、无残留孤儿文件；但会删掉目录外用户原始 MP3，并删掉其他听力卡或材料共享引用的音频。因此必须同时过「白名单目录与文件名」和「全表引用计数」两道闸。
- **删除完成后只依赖 `refresh_all()` 重读整库快照，不在本地立即剪枝内存数组** — 最强论据是少写一份列表同步逻辑、永远以 DB 为准；但在快照返回前（几十至几百毫秒）已删词条/卡片仍显示在界面上且可点击，`current_review` 还可能指向已级联删除的卡导致评分报错。本地同步剪枝保证零延迟一致，`refresh_all()` 再兜底校准聚合统计与计划，两者互补。

## Consequences

- **收益**：补齐材料、词句、单张卡片、跟读记录的删除闭环；个人录音目录能被安全瘦身；DB 与文件删除非阻塞且可感知错误；用户原始音频、共享音频、参考音频与 TTS 缓存零误删；被删除卡即时移出复习队列且选中态不会悬空。
- **代价与已知上限**：非 UUID 命名或位于子目录/外部路径的文件永远不会被自动删除（用户手工拷入的文件保留不动，安全优先于磁盘洁癖）；Windows 上若第三方播放器仍占用某个已删材料音频，`remove_file` 失败只计入 `kept_files` 并在提示中说明保留（数据库记录已删，残留小文件需后续清理；本应用自身播放器在删除材料/跟读前已改为 `stop_and_unload_all()` 显式释句柄，且未入库个人录音已补齐源头回收与启动延迟 24 小时后台孤儿清扫，详见 [个人录音防孤儿回收、后台延迟清扫与 TTS 缓存原子写/去重/自愈](../bug-fix/2026-12-29-orphan-recording-reclamation-and-tts-cache-resilience.md)）；`instr(cards.front, ?1)` 是全表扫描，删除时每个候选做一次线性扫描——个人库数千张卡下为毫秒级。**重访信号**：当用户希望在设置页提供「立即手动扫描清理无引用录音」按钮、或卡片规模突破十万导致批量删除引用检查变慢（届时再考虑建立规范化 `audio_assets` 表引用计数），以及用户要求删除撤销功能时引入 `backups/trash` 隔离区。

## Verification

- `cargo test -p english-storage --test storage_v5_tts_and_deletion`：`delete_card_cascades_reviews_and_audio_reference_checks_cover_all_tables` 验证 `delete_card` 级联删 `reviews` 且保留 `items`、重复删返回 `NotFound`；`is_audio_path_referenced` 覆盖 4 张表字段与 `cards.front` JSON 内嵌引用、空路径恒真、`shadowing ref_audio_path` 不计入引用；词条删除后 `speaking_sessions` 级联消失使无其他引用的 `session_audio` 变为未引用，而仍被材料引用的 `shared_audio` 保持引用状态；`user_audio_candidate_for_shadowing_attempt` 只返回个人录音路径。
- `cargo test -p english-app state_deletion`：单元测试 `reclaim_whitelist_accepts_only_direct_uuid_files_inside_audio_dir` 验证目录内 UUID 文件通过，非 UUID 文件名、`audio_dir` 外文件、子目录嵌套文件、不存在文件、指向外部的符号链接均被拒绝。
- `cargo test -p english-app --test v6_tts_and_deletion`：覆盖非阻塞删除导入材料（`items` 保留 `SET NULL`、UUID 复制音频回收、外部原文件与非 UUID 文件保留、被另一张 `listening` 卡 `cards.front` 引用的音频保留）、删除词条级联卡片与复习记录并清理当前复习队列与选中态、单独删卡保留词条、删除跟读记录删除未引用个人录音而保留参考音频文件、跨进程/用户外部目录文件删除失败或非白名单不影响 DB 删除结果、无头深浅色渲染所有新按钮无重复 key 无 panic。
