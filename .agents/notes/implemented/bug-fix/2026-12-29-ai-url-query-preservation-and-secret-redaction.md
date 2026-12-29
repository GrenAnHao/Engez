# Agent Note: AI 接口 URL 保 query 拼接与网络错误/响应体密钥脱敏契约

Status: implemented

## Problem

优化报告 BUG-5 指出 AI 网络层两处相互放大的安全与正确性缺陷：

1. `resolve_chat_url`（`crates/ai/src/config.rs`）用字符串 `format!("{base}/{rel}")` 拼接：当用户填 Azure 常见 base `https://xxx.openai.azure.com/openai/deployments/ds?api-version=2024-06-01`（未以 `/chat/completions` 结尾）时，会拼出 `.../ds?api-version=2024-06-01/chat/completions`——路径被拼到 query 后面，请求直接发错地址。原 `starts_with_http` 还写 `s[..7]`/`s[..8]` 字节切片，用户若在路径框输入中文等非 ASCII 开头文本且第 7/8 字节落在多字节字符内部会直接 panic。
2. `AiClient::map_reqwest_error` 非超时分支直接 `AiError::Network(err.to_string())`：reqwest 0.12 `Error` Display 带 `for url (...)` 完整 URL，自定义代理或 Azure URL query 里的 `?api-key=...`/`token=...` 会随错误串弹 UI toast（`state.rs` `messages.error`）。同时 `HttpStatus` 的 `body`（TTS、远端转写、chat_json 三处）与 `JsonParse.raw` 经 `truncate_body` 截断 512 字但未脱敏，网关回显鉴权参数或错误对象带 key 时直接泄漏。而 `english-app` 日志脱敏器 `redact_secrets`（`logging.rs`）只遮 `sk-` 和 `Bearer `，不遮 query 参数或 Google `AIza...` key。

## Decision

1. **`resolve_chat_url` 用 `reqwest::Url` 改 path 段保留 query，纯安全字节比较判前缀**：
   - `chat_path` 以大小写不敏感 `http://`/`https://` 开头（用 `s.as_bytes().get(..7)` / `.get(..8)` 判前缀，绝不按字节索引切 `&str`）直接返回原串。
   - `base_url` trim 后为空用 `DEFAULT_BASE_URL`；`reqwest::Url::parse(base)` 成功且 scheme 为 `http`/`https`、含 host 时：用私有 `resolve_chat_path(url.path(), rel_part)` 计算新路径并 `url.set_path(...)`，base 自带 query（如 `?api-version=...`、`?api-key=...`）默认原样保留；若 `chat_path` 自身带 `?query`（`split_once('?')`），则以 `chat_path` 的 query 为准覆盖（空 query 清空 query）——避免代理/endpoint 已指定参数时把两套冲突 query 混在一起。
   - `resolve_chat_path` 规则：默认路径（空或 `/` 或大小写不敏感 `chat/completions`）时，若 base path trim 尾 `/` 已以 `/chat/completions` 结尾则保持 base path 原样，否则追加 `/chat/completions`；自定义 `rel` 时避免重复拼接已存在的 `/{rel}` 后缀（保留尾部 `/` 差异）。解析失败（非合法 URL、`localhost:11434/v1` 这类无 scheme 串等）走纯字符串 `split_once('?')` + `resolve_chat_path` 回退拼接，全程不 panic 不截坏 UTF-8。既有 `ai_v2_tests.rs` 6 条 URL 断言逐字通过，新增 Azure 无 `/chat/completions` 后缀带 `api-version`/`api-key` 测试锁定正确拼接。`resolve_api_root` 行为保持不变。
2. **网络传输错误去 URL、响应体先脱敏再截断**：
   - `map_reqwest_error`：`is_timeout()` 分支仍返回 `AiError::Timeout { timeout_secs: self.timeout_secs }` 不变；非超时分支改为 `AiError::Network(redact_sensitive_text(&err.without_url().to_string()))`——`err.without_url()` 彻底去掉 reqwest Display 里的 `for url (...)`（连 path/query/host 一并去掉），再经 `redact_sensitive_text` 二次兜底确保串中无任何残留密钥或参数值。
   - `truncate_body`（`crates/ai/src/client.rs`）改为**先 `redact_sensitive_text(s)` 脱敏、再按 `chars` 截断到 512 字加 `...`**：顺序不可颠倒（先截断可能把长 token 切半露出前 512 字）。client 内全部 3 处 `HttpStatus` 构造（TTS `:258`、远端 ASR、chat_json）以及 `JsonParse.raw` 均走 `truncate_body`，一次收敛全覆盖。
   - `client.rs` 的 `redact_sensitive_text`（`pub(crate)`）与 `app/src/logging.rs` 的 `redact_secrets` 采用同一组纯 `Vec<char>` 规则：独立 token（`sk-`+≥8 token 字符 → `sk-***REDACTED***`；`Bearer ` 后非空 token → `Bearer ***REDACTED***`；`AIza`+≥35 token 字符 → `AIza***REDACTED***`）+ 敏感参数值（`access_token`/`api-key`/`api_key`/`apikey`/`token`/`key`，严格边界防 `task-key`/`monkey` 误伤，支持 `=` 与带引号 JSON 键 `:`，值长 ≥8 字符替换为 `***REDACTED***`），两遍顺序为先 token 后参数并把 `*` 列为值分隔符以保持 `sk-***REDACTED***` 文案不被二次吞掉。`logging.rs` 侧同步事实见 [本地滚动日志脱敏笔记](../feature/2026-12-28-local-rolling-diagnostic-logs-and-panic-hook.md)。
3. **测试覆盖真实 HTTP 与真实 socket 失败路径**：新建 `crates/ai/tests/url_and_error_redaction_tests.rs` 用 `127.0.0.1:0` TCP mock 返回 401/500 回显密钥的 body，断言 `explain_word`（以及 TTS、远端 transcribe 非 2xx 和畸形 JSON）的 `HttpStatus.body` / `JsonParse.raw` 不含原密钥且含 `***REDACTED***`；并请求 `http://127.0.0.1:9/v1?api-key=supersecret123456&token=...` 真实触发连接失败，断言 `AiError::Network` 文案不含密钥、`api-key`、`token` 或 `for url`。不依赖外部公网。

## Alternatives considered

- **`map_reqwest_error` 保留 URL 只手动抹掉 `url.query()`（用 `err.url_mut().set_query(None)`）** — 最强论据是网络错误文案里还能看到目标 host 方便用户判断是哪家服务连不上；但 reqwest 0.12 的 `Error` 公开 API 只提供只读 `url()` 与消费式 `without_url(self)`，不提供 `url_mut()`（未公开可变字段），想保留 host 只能解析 `err.url()` 字符串重建 `scheme://host` 再手工拼进错误消息，实现更绕且稍不注意就会把原始串拼回去。直接 `err.without_url()` 一行彻底根除 URL query 泄露，代价是网络错误提示不再显示 host/path（取舍与改进方向见 Consequences）。
- **只遮 `?api-key=` 不遮响应 body 里的裸 `sk-`/`Bearer`/`AIza` 与普通 `token=`** — 最强论据是正则越少误伤率越低；但网关 401/422 错误页常把请求头 `Authorization: Bearer sk-...` 或表单参数原样回显在 HTML/JSON body 里，只遮 query 键名挡不住这种回显。结合 token 特征与参数边界后实测 `task-list`、`monkey=`、短值等不误伤，收益明显大于漏遮风险。
- **把脱敏函数放进 `english-core` 或新共享 crate 供 `ai` 与 `app` 共用** — 最强论据是消除两份规则实现避免漂移；但 `english-core` 是纯学习领域核心库，塞网络鉴权字符串脱敏工具会稀释领域职责（且 `app` 侧日志器刻意零额外耦合自包含），新建 crate 又要动 workspace 成员与 `Cargo.lock`（与正在并行合并的依赖 PR 冲突面大）。两份共约百行纯 `Vec<char>` 函数各自内聚、互链笔记标注规则一致，是可接受的小重复；若未来出现第三个消费 crate 再抽公共模块。
- **在 `english-ai` 的 `download.rs` 与所有非 `truncate_body` 字段（`ProcessFailed.stderr`、`JsonParse.message`）本次一并全量脱敏** — 报告 BUG-5 明确点名的泄漏面是 `Network` URL、URL 拼接与 `HttpStatus.body`（加顺带覆盖的 `JsonParse.raw`）；`download.rs` 下载 URL 来自固定 ECDICT/ASR 官方包或用户手填直链，`ProcessFailed.stderr` 来自本地子进程 stderr。本次先收敛 `client.rs` 主链路并把边界如实写入 Consequences，避免为长尾路径继续扩大 diff 与测试耦合。

## Consequences

- **收益**：Azure/带参代理 base URL 不再把路径拼到 query 后面导致请求必坏；`chat_path`/`base_url` 非 ASCII 文本不再触发字节切片 panic；reqwest 网络错误不再把 URL query 中的 `api-key`/`token` 弹到 UI toast；所有经 `AiClient` 的 HTTP 非 2xx `HttpStatus.body` 与 JSON 解析失败的 `JsonParse.raw` 都会先遮常见密钥/参数再截断；应用滚动日志与 panic 日志的 `redact_secrets` 同步具备 `AIza` 与敏感参数键值脱敏能力。
- **代价与已知上限**：
  - `AiError::Network` 非超时文案变为不含 URL 的 reqwest 基础错误文本（如 `"error sending request"`），排障时不如带 host 直观。**若未来需要 host 辅助排障，只允许显式拼接 `url.scheme()` + `url.host_str()`（绝不含 path/query/port 以外的 userinfo），切勿恢复原始 `err.url()` Display。**
  - 无引号参数值若紧跟未空格分隔的中文标点（如 `key=abcdef123456，中文` 中全角逗号不在分隔符表内）会把后续非分隔符字符一并遮蔽——方向是「宁可多遮邻近字也绝不漏密钥」，已在测试中固定。Bearer 沿用吞到空白符的原行为。`AIza` 匹配要求 ≥35 个 token 字符，过短的伪串不遮。
  - 两份脱敏实现（`client.rs` 与 `logging.rs`）靠笔记契约保持规则同步；`download.rs` 的 HTTP 错误体、`ProcessFailed.stderr` 及少数非 `truncate_body` 的 `JsonParse.raw` 业务字段不在本次自动脱敏覆盖内。
- **重访信号**：当用户反馈网络报错看不出连的是哪个端点，或为配置代理需要诊断时，增加安全的 `scheme://host` 摘要附带；当网关错误格式出现新的密钥回显形态时同步扩展两侧脱敏模式并补负例测试防误伤普通中文/英文句子。
