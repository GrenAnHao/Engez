# Agent Note: 词形还原 UTF-8 切片边界防护与查词异步错误显式回传

Status: implemented

## Problem

优化报告（Issue #2 的 BUG-1）定位到 `crates/core/src/lexicon.rs` 的 `lemmatize_candidates` 存在可直达主线程的 UTF-8 字节切片 panic，以及后台查词失败被静默吞掉导致界面永久转圈或点击无反应：

1. `lemmatize_candidates` 在 `strip_suffix("ed")` 和 `strip_suffix("ing")` 分支里做辅音双写还原：`if bytes.len() >= 2 && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]` 时切片 `stem[..stem.len() - 1]`。`len()` 是字节数，而 `trim_matches` 只剥首尾非 ASCII 字母，内部非 ASCII 字符保留。当 `stem` 以某个末两字节相同的汉字结尾（如 `人` UTF-8 为 `[0xE4,0xBA,0xBA]`、`任` 为 `[0xE4,0xBB,0xBB]`）且前面有 ASCII 字母使首尾 trim 不剥它时（如 `"a人ed"`、`"a人ing"`、`"work任ing"`），`stem` 末两字节相等触发分支，`stem[..len-1]` 落在汉字 UTF-8 编码中间直接 panic。`english-core` 的 `dictation.rs` 分词用 Unicode `is_alphanumeric()`，中英文无空格相连会合成一个 token，导致阅读查词弹窗渲染（UI 主线程同步调 `lemmatize_candidates`）、非 Word 复习卡目标词刷新、快速查词后台任务三条路径均可触发。注：单独 `"人ed"`/`"人ing"` 因首字被 `trim_matches` 剥掉而变成 `"ed"`/`"ing"` 不 panic（测试已精确锁定其真实输出），写测试与笔记时以真实可 panic 输入为准。
2. 快速查词（`state_quick_dict.rs`）后台闭包用 `.ok().flatten()` 吞掉 `lookup_lexicon`/`get_word_state` 的 SQL 与锁错误（界面误显示「未收录」），且外层 `.await` 后写 `if let Ok(result) = res`：一旦闭包 panic 产生 `JoinError`，事件不发送，`quick_dict.loading` 永远停在 `true`。`close_quick_dict` 原实现也不复位 `loading` 也不作废在途 `request_seq`。
3. `state_v2.rs` 两处阅读/引导课点词查词（`lookup_word_token` 系列与 `lookup_word_token_keep_return`）同样写 `if let Ok(Ok(...)) = res`，SQL 错误或 `JoinError` 都静默丢弃，用户点词毫无反应。

## Decision

1. **辅音双写规则限定 ASCII 小写字母，用首末字节语义天然保证 UTF-8 边界**：
   - `lexicon.rs` 两处双写条件统一为 `bytes.len() >= 2 && bytes[bytes.len() - 1].is_ascii_lowercase() && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]`。最后一个字节是 ASCII 小写字母时，`stem.len() - 1` 必然是合法字符边界，因此 `stem[..stem.len() - 1]` 只删去一个单字节 ASCII 字母；同时非字母或汉字永远不会误触英语辅音双写。`ends_with_single_cvc` 原本已要求 `last.is_ascii_lowercase()`，无需改动；其余分支只用 `strip_suffix` 与 `format!` 不做字节切片。
   - 内联单测覆盖 `"a人ed"`、`"a人ing"`、`"work任ing"`、`"a任ed"`（真实 panic 输入）与 `"人任ing"`、`"人ed"`、`"人ing"`（验证 trim 后精确输出），并断言 `"running"`/`"stopped"`/`"swimming"`/`"happiest"` 正常还原行为不变。
2. **快速查词新增带 `request_seq` 的专用失败事件 `AppEvent::QuickDictFailed`**：
   - `run_quick_dict_lookup` 的 `spawn_blocking` 闭包改为返回 `Result<QuickDictResult, String>`：锁失败与 `lookup_lexicon`/`get_word_state` 错误均 `map_err(|e| e.to_string())?` 如实上报，正常未命中仍是 `Ok(None)`。外层完整 `match`：`Ok(Ok(result))` 发 `QuickDictReady { request_seq, result }`；`Ok(Err(message))` 发 `QuickDictFailed { request_seq, message }`；`Err(join_err)` 发 `QuickDictFailed { request_seq, message: format!("查词后台任务异常终止：{join_err}") }`。
   - `AppState::apply_quick_dict_failed(request_seq, message)` 先比对 `request_seq != self.quick_dict.request_seq` 则直接返回（过期请求失败绝不清新查询的 Loading、不弹过期错误提示），匹配时设 `self.quick_dict.loading = false`、调用 `self.logger.error(...)` 与 `self.messages.error(format!("快速查词失败：{message}"))`。
   - `close_quick_dict` 设 `loading = false` 并执行 `request_seq = request_seq.wrapping_add(1)`，关闭抽屉后使在途 `QuickDictReady`/`QuickDictFailed` 全部失效（与 `clear_quick_dict` 的 seq 作废语义一致）。该链路已同步进 [快速查词与桌面体验笔记](../feature/2026-12-26-quick-dictionary-heatmap-and-polish.md)。
3. **阅读/引导课查词失败映射到 `ErrorScope::Reader` 统一错误事件**：`crates/app/src/lexicon/mod.rs`（原 `state_v2.rs`）两处点词查词改为完整 `match res`：成功分支保持原有 `LexiconEvent::LexiconLookupReady` 载荷完全不变（含第一处原有 `line_idx: 0` 行为）；`Ok(Err(message))` 与 `Err(join_err)` 发送 `AppEvent::Error { scope: ErrorScope::Reader, message: "查词失败：…"/"查词任务异常终止：…", retryable: true }`。`AppEvent::Error` 对 `Reader` 作用域只写日志、更新 `last_error` 并弹 toast，不会误伤 `ai_status`/`import_status` 等其他状态机字段。

## Alternatives considered

- **只做 `stem.is_char_boundary(stem.len() - 1)` 判断而不加 `is_ascii_lowercase()`** — 最强论据是更通用的防切片 panic 写法、理论上允许非 ASCII 双字符边界处理；但多字节汉字在 `len-1` 处本就不是边界，加上该判断只是跳过而不 panic，同时辅音双写本来就只应针对 ASCII 字母（对非 ASCII 尾字节跳过语义完全等价），`is_ascii_lowercase()` 一行同时表达「只双写英语 ASCII 字母」与「保证字符边界」两个约束，简单且可静态理解。
- **在 `lemmatize_candidates` 入口强制剔除字符串内部所有非 ASCII 字符** — 最强论据是从源头保证 `clean` 纯 ASCII；但会改变 `"a人ed"` 之类混合 token 的输出候选语义，影响面扩大到 `phrases.rs`、`phonetics.rs` 等所有调用方，超出修复 panic 所需范围。入口保留现有 trim 语义、只在双写规则处收紧条件影响最小。
- **快速查词失败直接发送既有 `AppEvent::Error { scope: ErrorScope::Global, ... }` 而新增 `QuickDictFailed`** — 最强论据是复用现有错误日志、toast 与 Loading 复位逻辑、少一个事件变体；但 `AppEvent::Error` 处理器**无条件**清 `self.loading_hint = None` 与 `self.shadowing.analysis_loading = false` 且没有任何 `request_seq` 过滤——过期失败请求会弹误导性 toast 并清掉另一个正在进行的全局操作提示或跟读分析 Loading。新增带 `request_seq` 守卫的 `QuickDictFailed` 只触碰 `quick_dict` 自身状态与自身日志/toast，隔离干净。
- **仅把 `state_v2.rs` 两处 `if let Ok(Ok)` 改发 `QuickDictFailed`** — 否决：点词弹窗不走 `quick_dict` 状态，混用会错误清快查 Loading。用 `ErrorScope::Reader` 走通用错误展示且不影响其他 Loading 状态机，无需改 `AppEvent` 其它载荷结构。

## Consequences

- **收益**：中英混排含中文的 token 在查词弹窗渲染、复习卡刷新、CMUdict 查找与快速查词中不再因字节切片 panic 崩溃主进程；快速查词的 SQL 错误与后台任务 panic 都会关闭转圈并给出可见错误与落盘日志，关闭抽屉不再残留假 Loading，过期查询成败都不会干扰新查询；阅读/引导页查词数据库故障不再无声无反应。
- **代价与已知上限**：`AppEvent` 增加一个变体（约一个 `u64` + `String` 载荷）；失败路径依赖 toast 提示错误详情（长 SQLite 错误串会按现有消息组件换行展示，不落敏感凭据——日志侧还有 `redact_secrets` 兜底，见 [本地滚动日志脱敏笔记](../feature/2026-12-28-local-rolling-diagnostic-logs-and-panic-hook.md)）。**重访信号**：若未来同类点词/弹窗请求都普遍引入 `request_seq` 防乱序（如 RACE-3 的 `lookup_seq`），可把 `LexiconLookupReady`/`Reader` 错误也统一收敛到带请求 seq 的领域响应事件，替代复用全局 `AppEvent::Error`。
