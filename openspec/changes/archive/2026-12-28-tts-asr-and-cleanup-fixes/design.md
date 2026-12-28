# Design

## Context

- 当前 `Cargo.toml` 为 v4（20 表），`learner_profile` 表只有 `tts_voice`（同时被本地 SAPI `TtsEngine::set_voice` 和 OpenAI `/audio/speech` 的 `voice` 使用）和 `tts_mode`（CHECK 含 `'edge'`）。`learner_profile` 的 SELECT/UPSERT 分散在 `v2.rs` 的 `get_learner_profile`、`query_learner_profile`、`upsert_learner_profile`、`upsert_v2_backup_rows` 四处，且使用手工索引元组 `LearnerProfileRaw`，新增列必须同步全部读写点与列顺序。
- `synthesize_speech_openai(text, voice, model, speed)` 支持传 `speed`，`tts_cache_key(mode, voice, rate, text)` 把 rate 格式化进哈希。跟读 `resolve_effective_ref_audio_path` 也独立按 `(openai, voice, shadowing.rate, text)` 拼键查找参考音缓存。
- `rune::Player` 在 `AudioController::load_audio` 时自动继承 `self.rate`；因此本地播放器天然支持对已缓存 MP3 变速，合成端固定 `speed = 1.0` 后无需重复合成不同倍速版本。
- `Storage::delete_material` 依赖外键级联（`segments` `ON DELETE CASCADE`、`items.source_material_id` `ON DELETE SET NULL`；`items → cards → reviews` 级联，`speaking_sessions.item_id` 亦级联），但 `cards.front`（`ListeningCardFront` JSON）里的 `audio_path` 字符串没有外键约束。`delete_material`、`delete_item`、`delete_shadowing_attempt` 当前均无 UI 调用点。
- `english-audio` 的 `clear_tts_cache` 实质在 `AppPaths`（`english-app`）中同步遍历 `remove_file`。

## Goals / Non-Goals

**Goals:**
- 任何播放路径下，在线神经语音的实际播放倍速严格等于用户设置的倍速一次，不发生 `rate²`。
- 本地音色、在线音色、在线模型互不串扰；老库/老备份升级不报错、不丢已选本地音色。
- 本地 `whisper.cpp` 永不无限挂起：超时或取消后进程被操作系统回收，后台线程可及时退出。
- 所有删除与清缓存操作不在 UI 线程做磁盘/SQLite 重 IO；文件删除严格遵守“目录白名单 + 无其他引用”双重边界。
- `english-core`/`english-storage` 不依赖 `rune`/`antd-rune`，`english-audio` 保持 `#![forbid(unsafe_code)]`。

**Non-Goals:**
- 不实现真正的 Edge-TTS WebSocket 协议（继续走本地系统 TTS 或 OpenAI 兼容神经语音）。
- 不在本批引入 SQLite 外键约束到 `cards.front` JSON（跨机器相对路径迁移在第二批统一处理）。
- 不做音频文件引用计数数据库表（20 张表保持不变）。

## Decisions

1. **在线 TTS 中性语速合成 + 本地单次变速**
   - `speak_english_opt` 的 OpenAi 分支调用 `synthesize_speech_openai(..., 1.0)`，缓存键传 `1.0`；`TtsAudioCached` 回传后播放前执行 `hybrid.set_rate(current_rate)`（`load_audio` 自动应用该 rate）。
   - `synthesize_speech_openai` 方法本身保留 `speed` 参数以维持 `english-ai` 通用库 API 与既有 mock 测试兼容；产品层（`english-app`）契约固定传 `1.0`。
   - `resolve_effective_ref_audio_path` 同步用 `1.0` 拼键查找缓存；跟读参考音播放原本就对文件 `audio.set_rate(self.shadowing.rate)`，与新缓存天然匹配。
   - 备选：合成端传 `rate`、播放端 `set_rate(1.0)` —— 被否：改一次倍速就要重新请求在线接口生成新 MP3（费钱、费流量、首次延迟高），且跟读缓存键要同时绑定语速。采用中性语速缓存后，历史非 `1.00` 键生成的旧缓存文件不再被命中，但保留在 `cache/tts` 中由“清理 TTS 缓存”统一回收（代价上限为历史缓存目录大小，无正确性风险；键为 `rate=1.0` 的旧缓存文件本身就是 `speed=1.0` 合成的，可直接复用）。

2. **`TtsMode` 移除 `Edge` 与字段命名**
   - `TtsMode` 仅保留 `Local` / `OpenAi`；`FromStr` 把 `"edge"` 映射为 `Ok(Self::Local)`（兼容旧库字符串与设置页解析），serde `Deserialize` 通过 `#[serde(other)]` 标注在 `Local` 上兜底任何未知字符串为 `Local`（保证旧备份 JSON 导入不失败）。
   - `LearnerProfile` 把 `tts_voice` 改名为 `local_tts_voice` 并加 `#[serde(default, alias = "tts_voice")]`，新增 `openai_tts_voice: String`（`default_openai_tts_voice` = `"alloy"`）与 `openai_tts_model: String`（`default_openai_tts_model` = `"tts-1"`，允许用户填 `tts-1-hd` 等）。`local_tts_voice` 是显式命名，防止后人再把同一个字段传给 OpenAI API。
   - SQLite `learner_profile` 中 `tts_voice` 列名保持不变，但只存 `local_tts_voice`；v5 迁移用 `PRAGMA table_info` 检测后 `ALTER TABLE ADD COLUMN openai_tts_voice TEXT NOT NULL DEFAULT 'alloy'`、`openai_tts_model TEXT NOT NULL DEFAULT 'tts-1'`，并执行 `UPDATE learner_profile SET tts_mode = 'local' WHERE tts_mode = 'edge'`。
   - `tts_mode` 列的 `CHECK(tts_mode IN ('local','openai','edge'))` 旧约束保留不重建表（它是超集，不阻碍写入 `local`/`openai`；避免在 `learner_profile` 上重建表引发子表外键风险）。这与 v4 `mistakes` 不同——`mistakes` 当时必须放宽写值域，而这里只需收紧应用层值域。
   - 迁移备份：在 `migrate()` 中新增 `current_ver == 4` 分支，先生成 `<db>.v4.bak`（若不存在，先 `wal_checkpoint(PASSIVE)` 再 `std::fs::copy`），再在同一事务内加列与归一化。注意 `if current_ver < 2` 等老分支仍按原逻辑触发各自的 `.v1.bak` 等首次升级备份，保持既有测试不变。

3. **本地 `whisper.cpp` 子进程超时与取消**
   - 在 `AiConfig` 增加 `whisper_timeout_secs: u64`（默认 `180`，支持 `config.toml` `[ai].whisper_timeout_secs` 与环境变量 `ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS`，`save_to_file` 写入该键且保留 `[audio]` 等其它节），`AiConfigSources` 同步增加来源追踪；UI 设置页在本地 whisper.cpp 路径旁提供可选超时秒数输入（或高级项），`AiClient` 新增 getter 并在 `from_config` 保存。
   - 新增 `AiError::Cancelled`（中文可读 Display，`is_retryable() == false`）。
   - 新增 `AiClient::transcribe_with_cancel(&self, audio_path: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<String>`；原 `transcribe(audio_path)` 委托 `transcribe_with_cancel(audio_path, None)`。
   - 本地分支使用 `tokio::process::Command::new(bin)` + `.kill_on_drop(true)` + `.stdout(Stdio::piped())` + `.stderr(Stdio::piped())`（并 `.stdin(Stdio::null())` 防止等待标准输入）。在 `async` 上下文中直接 `select!`：
     - `result = child.wait_with_output()`（或带超时的包装）：`wait_with_output` 消费 `Child`，外层套 `tokio::time::timeout(effective_timeout, ...)`，超时或取消分支 drop future 时 `kill_on_drop(true)` 确保子进程被 kill；为了让超时分支在返回前确认子进程已退出（避免测试立刻检查文件锁/进程仍存在），实现为持有 `Child` 句柄的循环：`select!` 轮询 `child.try_wait()` / `child.wait()` 配合 100ms interval tick 与 `tokio::time::sleep(remaining)`。若超时或取消触发，显式 `let _ = child.kill().await; let _ = child.wait().await;`（或 `start_kill` + `wait`）收割子进程，再返回 `Timeout` 或 `Cancelled`。stdout/stderr 读取用 `take` 管道句柄先 `read_to_string` 放入后台 task 或 `wait_with_output` 配合 `child` 所有权拆分——更简单可靠的做法：spawn `child`，用 `tokio::io::AsyncReadExt::read_to_end` 分别并发读 stdout/stderr（避免管道缓冲区满导致子进程阻塞！whisper.cpp stderr 输出很多，不并发排空 stderr 会因 64KB 管道写满死锁），主循环 `select!` 监听 `child.wait()`、100ms cancel tick、deadline sleep；正常退出后再 await 两个输出读取任务拼接结果。超时/取消时先 `child.kill().await` 再 `child.wait().await`，并中止读取任务。这样彻底避免 stderr 管道撑满死锁，同时保证进程被收割。
   - 远端 Whisper HTTP 分支：用 `tokio::select!` 监听请求 future 与取消 tick（每 100ms 检查一次 `cancel` 标志），取消时 drop 请求 future（reqwest 自动断开连接）并返回 `Cancelled`。
   - `AppState` 层：为跟读、口语练习、复习语音卡分别记录当前转写的 `Arc<AtomicBool>` 取消标志；发起转写前取消上一笔未完成的转写（按 seq 忽略过期回传）；跟读 UI 在 `ShadowingAsrStatus::Transcribing`（以实际状态枚举为准）展示「取消转写」按钮。跟读收到 `Cancelled` 或 `Timeout` 时回到 `OfflineSelfCheck` 并给出温和提示（不弹 error alert），口语/复习页显示可重试错误与取消提示。
   - 备选：继续用 `spawn_blocking` 包 `std::process::Command::output()` 外层套 `timeout` —— 被否：超时后 blocking 线程与孤儿子进程仍在跑，无法真正终止进程；`tokio::process` + `kill_on_drop` + 显式 `kill` 才能闭环。

4. **TTS 缓存清理异步化**
   - `AppState` 新增 `tts_cache_clearing: bool` 字段；`clear_tts_cache` 在已在清理时直接忽略重复点击，否则置 `true` 并在 `self.runtime.spawn` 内 `spawn_blocking` 调用 `paths.clear_tts_cache()`（纯逻辑返回 `(removed, bytes)`，测试可直接测 `AppPaths` 结果与事件状态流转），经 `AppEvent::TtsCacheCleared(Result<(usize, u64), String>)` 回传后复位标志并 toast。按钮在清理期间 `disabled`。

5. **安全删除与音频文件回收**
   - `Storage` 新增 `delete_card(&self, id: Uuid) -> Result<()>`（`reviews` 已 `ON DELETE CASCADE` 引用 `cards`），并在删除材料/条目/卡片/跟读前提供查询被删记录涉及的个人音频候选路径（`materials.audio_path`、`speaking_sessions.audio_path`（注意删 item 会级联删 speaking_sessions，需先查出这些路径！）、`shadowing_attempts.user_audio_path`、以及被删卡 `front` 中的 `ListeningCardFront.audio_path`）。
   - 为避免漏删因 `item` 级联删除的 `speaking_sessions.audio_path` 与 `cards.front` 内嵌音频路径，新增统一的存储方法（或各删除方法返回 `Vec<String>` 受影响路径列表，或先查询候选再执行删除并交由 App 层判定）：
     - 设计为 `Storage` 提供纯查询方法 `audio_paths_for_material(id)`、`audio_paths_for_item(id)`、`audio_paths_for_card(id)`、`user_audio_for_shadowing_attempt(id)` 返回候选路径列表；App 在 `spawn_blocking` 内：先查候选列表 → 执行删除（同一锁内）→ 对每个候选路径检查 `is_audio_path_referenced(path)`（检查 `materials.audio_path`、`speaking_sessions.audio_path`、`shadowing_attempts.user_audio_path`、`dialogue_turns.audio_path` 精确匹配，以及 `cards.front` 使用 `instr(front, ?1) > 0` 字面包含）→ 若未引用且路径安全则删除磁盘文件。
   - **文件安全白名单判定（关键不变量）**：App 层只有在以下条件全部满足时才 `std::fs::remove_file`：
     1. 文件 canonicalize 成功且是文件（不存在/软链接越界直接跳过）；
     2. 文件的 canonical 父目录等于 `paths.audio_dir` canonical 路径的直接子目录或本身（即 canonical 路径位于 canonical `paths.audio_dir` 内，拒绝路径穿越与指向目录外的符号链接；为防误删用户放进该目录的手工命名文件，进一步限定文件名形如 UUID 或主文件名 stem 是合法 UUID，因为我们自己生成的录音和导入复制文件命名均为 `<uuid>.<ext>`）；
     3. `storage.is_audio_path_referenced(...)` 为 `false`（且对已删除记录的兄弟记录检查完成，避免引用未释放）。
     - 对于历史遗留的非 UUID 命名复制文件：不自动删文件（只删数据库记录并在结果里提示已删 N 个、跳过 M 个外部/共享文件），宁可留孤儿小文件绝不误删用户文件；提供后续手动清理。TTS 缓存目录 `cache/tts` 永远不在 `user/audio` 白名单内，绝不被删除。
     - 特别地，`shadowing_attempts.ref_audio_path` 永不作为删除候选（它可能是导入材料原声或 TTS 缓存）；只有 `user_audio_path`（本人跟读录音）才是候选。
   - 后台执行完成后发 `AppEvent`（如 `RecordsDeleted { scope, message, deleted_files }`），触发对应数据 `refresh` 局部/全量刷新内存列表（材料列表、items/cards、`review_queue` 清理已删卡、`shadowing.recent_attempts`），清理当前选中 ID（若被删则置 `None` 并关闭对应编辑抽屉/右栏编辑态），并 toast 显示删除数量与文件回收情况。
   - UI 入口：
     - 材料列表（听力「我的素材」与阅读/材料列表中展示 `s.materials` 的位置）行尾/选中项操作区提供「删除材料」按钮，使用 `Popconfirm`（若 `antd-rune` 提供；先核对 `antd-rune` 是否有 `Popconfirm`/`Modal` 确认组件，若无则用页面内联二次确认状态 `confirm_delete_target: Option<DeleteTarget>` 渲染确认条，避免引入未知 API）二次确认。
     - 词句库选中条目编辑区提供「删除该词条（含 N 张卡片）」按钮与确认；在右栏卡片列表或词条详情中提供单卡删除（以现有卡片列表 UI 位置为准，若单卡列表未在 UI 暴露，则在词条编辑面板列出该词条卡片并提供逐张删除）。
     - 跟读「最近跟读记录」卡片每条记录右侧提供删除小按钮，删除后立即从列表消失（后台落库完成后刷新确认）。

## Risks / Trade-offs

- [旧缓存文件不再命中导致短暂磁盘占用] → 保留「清理 TTS 缓存」按钮，并在说明中提示切换语速不再重复生成缓存文件；单文本只占一份 MP3，长期反而省磁盘。
- [`tts_voice` Rust 字段改名为 `local_tts_voice` 造成外部调用点编译错误] → 全仓 `rg 'tts_voice'` 同步替换所有 Rust 构造/读写点与测试；JSON serde 用 `alias = "tts_voice"` 保持磁盘格式向后兼容；SQLite 列名不变。
- [老库 `tts_mode = 'edge'` 在迁移前被读取] → 所有读取都走 `Storage` 查询 `parse_learner_profile` / `FromStr`，已做 `"edge" => Ok(TtsMode::Local)` 映射，迁移前后都安全。
- [删除材料后关联词条的 `source_material_id` 被 `SET NULL` 保留在词句库] → 这是 v1 既有规格（`workspace-and-storage` 明确规定 `SET NULL`），保持不变并在删除确认文案中写清「材料及其字幕片段将被删除，已收藏的词句和卡片会保留（来源变为空）」；删除词条时才级联删其卡片。把这一差异写进 UI 确认文案，避免用户误解。
- [批量删除测试并行访问共享取消标志] → 每个测试用独立 `TempDir` 与独立 `AppState`，取消标志按请求实例创建新 `Arc<AtomicBool>`。
