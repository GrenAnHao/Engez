# Agent Note: ECDICT 下载分层归位、官方哈希钉死与候选预校验原子回滚安装

Status: implemented

## Problem

旧的完整 ECDICT 一键下载在 `english-app` 的 `ecdict_manager.rs` 内直接使用 `reqwest` 与 `zip` 完成下载、解压与替换，违反了 `workspace-and-storage` 规格与 AGENTS.md 中「`english-app` 不直接依赖 `reqwest`/`rusqlite`、HTTP 与存储经库 crate」的契约。更严重的是安装顺序破坏性极强：下载结束后先 detach 当前词典、`remove_file(dest)` 删除旧 `ecdict.sqlite`、再 `rename` 临时文件、最后才 `attach_external_ecdict` 校验——只要下载包损坏、被截断、schema 错误或磁盘写满，用户原本能用的旧词典已被永久删除；而失败分支又向界面发送 `prev_attached`/`prev_path` 显示“仍挂载旧词典”，造成界面撒谎（实际连接已 detach、文件已删）。此外默认国内镜像走第三方 `gh-proxy.com` 代理，无任何哈希校验（供应链篡改风险），无 zip 炸弹大小上限，固定名临时文件易残留冲突，且解压 850 MB 大文件时持有 `storage.lock()` 阻塞其他数据库任务。

另一处隐性 schema 校验缺陷：`attach_external_ecdict` 与旧下载校验只用 `SELECT word, phonetic, translation FROM stardict LIMIT 1` 验证表存在，而真实 `lookup_lexicon` 查询列是 `word, phonetic, translation, definition, pos, frq`——一个缺 `definition`/`pos`/`frq` 列的残缺 SQLite 能“通过校验挂载成功”，之后每次查词都抛 SQL 错误。

## Decision

1. **下载网络层下沉 `english-ai`（`crates/ai/src/download.rs`）**：`download_to_file_with_progress(req: DownloadRequest, on_progress)` 用 `reqwest::Client`（默认 UA `Engez-English-Studio`，**不再设整包总超时**：每次尝试仅 15s 建连超时 + 停滞读超时（`stall_timeout_secs`，默认 30s，每次成功读到字节即重置），最多 3 次尝试、500ms→1.5s 抖动退避，重试间保留部分文件并用 `Range: bytes=<len>-` 续传（校验 `206 Content-Range`，服务器忽略 Range 或 416 时删除部分文件从 0 重来），续传前对已有前缀重算 SHA-256 保证最终哈希覆盖整包，详见 [HTTP 超时错配修正、统一自动重试、下载 Range 续传与启动陈旧临时文件清扫](../bug-fix/2026-12-29-http-timeouts-retries-download-resume-and-stale-temp-cleanup.md)）发起 GET 并 `.chunk()` 流式读取，`tokio::fs` 写唯一目标临时文件，同步用 `Sha256` 增量计算哈希；`DownloadRequest::timeout_secs` 已由 `stall_timeout_secs: Option<u64>` 取代。每轮循环先检查 `Arc<AtomicBool>` 取消标志（另在 chunk 到达后再查一次）；`content_length` 预检与循环内累计字节双重强制 `max_bytes` 上限（无 `Content-Length` 的 chunked 流超限同样拦截）。进度回调在首块、每 ≥512 KiB 及最后输出时触发，返回 `DownloadOutcome { bytes_written, sha256_hex }`。最终失败（重试耗尽）、取消或字节超限时删除不完整临时文件（HTTP 错误/网络错误/超时/取消都不留半截文件）；仅重试之间保留部分文件以便续传，崩溃/强杀残留由启动后台清扫兜底。
2. **官方与内置镜像统一钉死哈希与精确字节数（实测核验）**：
   - 官方 `1.0.28` `ecdict-sqlite-28.zip` 实测（已从 GitHub release 与 `gh-proxy.com` 镜像分别下载完整包验证，两源字节完全一致）：
     - SHA-256：`ea01f76a3b3351021ce47077e89234465cc9441c8793054495320d06c0c3f3f6`（`ECDICT_OFFICIAL_ZIP_SHA256`）
     - 压缩包字节数：`216,765,132`（`ECDICT_OFFICIAL_ZIP_BYTES`，与 GitHub API asset size 一致）
     - 包内唯一文件 `stardict.db`，解压后 `851,288,064` 字节，`stardict` 表 `3,402,564` 行，`PRAGMA quick_check(1)` 为 `ok`。
   - 默认预算上限：`max_zip_bytes` = `512 MiB`、`max_uncompressed_bytes` = `1_500_000_000`（约 1.4 GiB，留约 1.76 倍官方余量同时拦截 ZIP 炸弹）、`min_entries` = `1_000_000`（`EcdictInstallOptions::official()` 额外带官方 SHA-256 与精确 zip 字节数；`Default` 不钉哈希但仍带全部大小与词条下限上限）。`ecdict_options_for_url` 只对两个内置 URL（官方 GitHub 与默认 `gh-proxy` 镜像）选用 `official()`；自定义 URL 用 `Default`（仍受 `512 MB` 下载上限、`1.5 GB` 解压上限、`stardict` 完整 6 列 schema 与 100 万词条下限约束）。
3. **存储安装层两阶段拆分（`crates/storage/src/ecdict.rs`），解压不持锁、校验不碰旧词典**：
   - 阶段一 `prepare_ecdict_candidate_from_zip(zip_path, dest_sqlite, opts) -> Result<EcdictCandidate>`（自由函数，完全不接触 `Storage` 或当前挂载）：依次检查取消标志、`zip` 文件大小上限与可选精确字节数、流式 `BufReader` 计算文件 SHA-256 与可选期望哈希比对（不区分大小写）；定位首个非目录、非 `__MACOSX/`、后缀 `.db`/`.sqlite` 条目并检查声明 `size()` 在 `(0, max_uncompressed_bytes]`；用 `.take(max + 1)` 限流复制到 `dest_sqlite` **同目录**下的唯一临时文件 `ecdict.candidate-<uuid>.sqlite.tmp`（同文件系统确保后续 `rename` 原子），核对实际复制字节数等于声明大小，再查取消标志；最后用独立只读连接（`SQLITE_OPEN_READ_ONLY | NO_MUTEX`）校验 `stardict` 完整 6 列探针与 `COUNT(*) >= min_entries` 并关闭连接（释放 Windows 文件句柄）。返回 `EcdictCandidate` RAII 结构体，`Drop` 在未消费时自动删除临时文件——任何 `?` 提前返回、取消或 panic 展开都不留半截候选文件。
   - 阶段二 `Storage::install_validated_ecdict_candidate(&mut self, cand, dest_sqlite)`（调用方短暂持 `storage.lock()`）：先 `detach_external_ecdict()` 释放旧句柄；若旧 `dest` 存在则 `rename` 为 `<name>.prev`（不删除旧文件）；再把候选 `rename` 为 `dest`；最后调用标准 `attach_external_ecdict(dest)` 挂载。任一步失败的回滚路径：
     - 旧→`.prev` rename 失败：旧文件仍在原位，立即重新 `attach` 旧文件并返回 Err；
     - 候选→`dest` rename 失败：把 `.prev` `rename` 回 `dest`，重新 `attach` 旧文件，返回 Err；
     - 新文件挂载 `attach` 失败（兜底分支）：删除坏 `dest`、把 `.prev` `rename` 回 `dest` 并重新挂载旧文件，返回原错误。
     - 成功时 `cand.consumed = true` 并删除 `.prev`。因候选已在阶段一验证过同一文件，正常路径绝不会走到第 3 级回滚，但三层兜底保证任何意外都不丢旧词典。
4. **schema 探针与实际查询列对齐**：`v2.rs` `attach_external_ecdict` 与 `ecdict.rs` `validate_stardict_file` 的探针查询统一改为 `SELECT word, phonetic, translation, definition, pos, frq FROM stardict LIMIT 1`（与 `lookup_lexicon` 外部词典 SQL 实际列一致；SQLite 在 prepare 阶段即解析列名，空表同样能拦截缺列），错误文案保持兼容。手动本地挂载继续沿用「先开只读连接验证、通过后才替换 `self.external_ecdict`」的原子语义。
6. **外接 ECDICT 查词走列默认排序规则索引 + 显式大小写变体，外接查询故障不阻断内置词库**（`crates/storage/src/v2.rs`）：
   - 真实官方 `1.0.28` `stardict.db`（上文钉死的 zip 解压物，851,288,064 字节）实测 DDL 为 `"word" VARCHAR(64) COLLATE NOCASE NOT NULL UNIQUE`，索引含 `stardict_2`（列默认 NOCASE）与 `sd_1`（显式 `word collate nocase`），**并非 `TEXT PRIMARY KEY` BINARY**（部分审计/第三方再打包库才是 BINARY `TEXT PRIMARY KEY`）。在 BINARY 表上写 `WHERE word = ?1 COLLATE NOCASE` 会退化成 `SCAN stardict`（10 万行测试已用 `EXPLAIN QUERY PLAN` 证实旧 SQL 为 `SCAN`），而在官方 NOCASE 库上写显式 `COLLATE BINARY` 也会 `SCAN`。
   - 因此生产 SQL 常量 `STARDICT_LOOKUP_EXACT_SQL` 固定为**不带任何显式 `COLLATE`** 的 `SELECT word, phonetic, translation, definition, pos, frq FROM stardict WHERE word = ?1 LIMIT 1`：让 SQLite 采用列声明的默认排序规则去匹配现有索引，在官方 NOCASE 库（`stardict_2`）和 BINARY `TEXT PRIMARY KEY` 库上都走 `SEARCH` 索引查找，并统一经 `conn.prepare_cached(...)` 复用同一条缓存语句（`lookup_lexicon_exact` 也改用了 `prepare_cached`）。
   - `lookup_stardict_exact(conn, word)` 先用 `word` 精确查一次，未命中再按确定顺序探测去重的小写、首字母大写（`lower.get_mut(0..1)` UTF-8 边界安全大写首字节）、全大写变体，全部复用同一条 `=` SQL，**不用 `IN (...) LIMIT 1`**（后者多拼写同时命中时按索引顺序返回，优先级不确定）。外接精确传入 `word.trim()`（保留原始大小写），外接词形还原按 `lemmatize_candidates` 原顺序逐个候选调用，候选优先序不变。
   - `lookup_lexicon` 的两处外接查询均用 `if let Ok(Some(entry)) = lookup_stardict_exact(...)` 把外接 `Err`（可移动卷断开、表被删/schema 重编译失败、只读文件损坏等 SQL/IO 错误）降级为该层未命中，继续后续内置词形还原或后续外接候选；**内置 `self.conn` 的 `lookup_lexicon_exact` 错误仍用 `?` 正常传播，绝不吞内置库故障**。词典分层顺序保持上文既有契约（SQLite 核心精确 → 内置 29k 扩展精确 → 外接精确 → 词形还原同序，见 [扩展词典标签与词形笔记](2026-12-28-extended-lexicon-tags-exchange-exam-wordbooks.md)）。
5. **App 只做异步编排与状态回传，去掉越界依赖**：`AppState::download_and_attach_ecdict_from_url` 选择 options 后调公开方法 `download_and_attach_ecdict_with_options`（便于测试注入 `min_entries` 等预算而生产走默认阈值）。后台任务流程：`english_ai::download_to_file_with_progress` 下载到唯一 `ecdict-<uuid>.download.tmp`（进度回调内用 `std::sync::mpsc` `tx.send` + `waker` 发 `EcdictDownloadProgress`，复用原有 0–90% 进度换算）→ `spawn_blocking` 执行 `prepare_ecdict_candidate_from_zip`（**不锁 `storage`**）→ 短暂 `spawn_blocking` 锁 `storage` 执行 `install_validated_ecdict_candidate` 并在同一锁内基于刚读出的最新 DB profile 更新 `external_ecdict_path` 与单调 `updated_at`（`max(now_utc_ms(), old+1)` 以通过 v5 引入的画像单调守卫）。最后异步清理 `zip_tmp` 并发送 `EcdictStatusChanged`：成功报告新路径与真实词条数；取消显示取消提示；失败明确提示“原有词典未受影响”，且 `attached/path/entry_count` 填 `prev_*`——因为旧挂载确实从未被 detach（除非原子替换内部已开始且已自行回滚），状态与真实一致。`crates/app/Cargo.toml` 移除 `reqwest`，`zip` 移到 `[dev-dependencies]`（仅测试夹具构造 ZIP 用）；`crates/app/src/` 中 `reqwest` 与 `zip::` 匹配数为 0。

## 关键不变量

- `english-app` 普通依赖（`cargo tree -p english-app --edges normal`）MUST NOT 包含 `reqwest`、`rusqlite` 或 `zip`；下载 HTTP 必须经 `english-ai`，ZIP 解压与 SQLite 安装必须经 `english-storage`。
- 在候选文件通过哈希（若钉死）/大小/schema/词条数全部校验之前，MUST NOT `detach` 当前外部词典、MUST NOT 修改或删除 `dest` 文件，MUST NOT 持有 `Storage` 锁做解压 IO。
- 官方与内置镜像下载 MUST 钉死同一组官方 SHA-256 与字节数；升级 ECDICT 版本或更换内置镜像时必须同时更新版本 URL、字节数与 SHA-256 并重做实下载验证。
- 外接 `stardict` 查词 SQL MUST 不带显式 `COLLATE NOCASE` 或 `COLLATE BINARY`（任一写法都会在另一种真实列排序规则上令索引失效退化为全表/全索引 `SCAN`），MUST 使用 `prepare_cached` 的默认排序规则 `=` 查询并靠显式大小写变体覆盖 BINARY 库；改 SQL 后 MUST 用 `EXPLAIN QUERY PLAN` 在 NOCASE 与 BINARY 两种 schema 上同时验证 `SEARCH` 且无 `SCAN stardict`。
- 外接 ECDICT 查询的 SQL/IO `Err` MUST 被当作该层 miss 继续内置精确与词形还原，MUST NOT 用 `?` 让外接故障截断内置可命中的结果；内置 SQLite 层错误 MUST 照常传播。

## Alternatives considered

- **保留在 `app` 内下载解压，只删掉下载前的 `remove_file` 改成先验证再覆盖** — 最强论据是改动文件少、不搬模块；但解压后旧文件先改名/替换再挂载仍有失败窗口，且 `app` 仍直接依赖 `reqwest` 或 `zip` 继续违背 `workspace-and-storage` 既有规格场景。按 `ai` 管 HTTP 流、`storage` 管 ZIP/SQLite 格式与替换归位同时根治架构违约与数据风险。
- **为解压前增加 OS 剩余磁盘空间预检（引入 `fs2` 依赖）** — 最强论据是磁盘不足时能在下载前给出更友好的“请预留磁盘空间”提示（官方解压 851 MB、替换期新旧同时在盘峰值约 1.7–1.9 GB 含下载 zip）；但 Rust `std` 无安全剩余空间 API，引入额外 FFI 包装 crate 增加锁文件与维护面，而现有严格字节上限 + 同目录临时文件 + `.prev` 回滚已能保证 ENOSPC 时只损临时文件、旧词典与旧挂载完好。选择不加新依赖（峰值磁盘代价见 Consequences），若后续用户反馈 ENOSPC 报错不直观再把 `fs2` 作为纯提示性前置检查引入（不改变原子替换语义）。
- **解压时全程持有 `storage.lock()` 防止下载安装期间并发读写冲突** — 最强论据是锁逻辑简单、状态完全串行；但解压与哈希校验 850 MB 需要十几秒至几十秒，持锁期间复习、词态、进度落库等所有后台存储任务都会卡死在 Mutex 上（违背非阻塞体验精神）。拆成无锁 prepare + 毫秒级持锁 install 后存储并发不受大 IO 影响。

## Consequences

- **收益**：完整 ECDICT 下载在官方/镜像源具有密码学级内容一致性保证（SHA-256 + 精确字节双钉死）；坏包、哈希篡改、zip 炸弹、schema 残缺或词条不足的包无法触碰现有可用词典；安装任何阶段失败旧文件与旧挂载都存活且界面状态如实；解压不再长时间持有 DB 锁；修复了缺列词表“挂载成功但查词报错”的隐患；恢复了 `english-app` 对 `reqwest`/`zip` 的边界纯净度。
- **代价与已知上限**：原子回滚安全换来的磁盘峰值是下载 zip（约 207 MB）+ 新候选解压（约 851 MB）+ 旧词典（约 851 MB 到 `.prev` 重命名后）在极短 swap 窗口内共存，峰值约 `1.9 GB`（比旧版直接覆盖略高约一份词典体积，swap 完成 `.prev` 立即删除后回到约 `1.06 GB`）；自定义非内置 URL 不强制官方哈希（由用户自行对来源负责，仍受结构与条目预算约束）；`gh-proxy.com` 是第三方公益代理，未来若失效需用户切换自定义镜像 URL 或更新内置镜像常量（更换内置镜像不影响哈希钉死，只要内容字节一致即可通过同一哈希）。**重访信号**：当 ECDICT 发布新版本需要升级内置词典时更新 URL + `ECDICT_OFFICIAL_ZIP_SHA256` + `ECDICT_OFFICIAL_ZIP_BYTES` 三常量并实测；当用户要求自定义 URL 也支持自填 SHA-256 时在下载输入区增加可选哈希输入框并透传到 `EcdictInstallOptions.expected_sha256`；当代理服务更换频繁时考虑增加多个内置镜像候选自动测速切换（每个镜像仍验证同一官方 SHA-256）。

## Verification

- `cargo test -p english-ai`：新增 `crates/ai/tests/download_tests.rs`（4 个 tokio 测试）覆盖 3 MB 流式下载的 SHA-256 与文件字节精确一致及多次进度回调、进度回调中触发取消立即返回 `Cancelled` 并删除部分文件、超大 `Content-Length` 预检拒绝与 chunked 无长度流超限中断清理、HTTP 502 返回可重试错误且不产文件。
- `cargo test -p english-storage`：`crates/storage/tests/storage_ecdict_install.rs` 覆盖阶段一通过后旧挂载仍存活、阶段二原子替换成功并清理 `.prev` 与临时文件；哈希不符、字节数不符、非 SQLite 内容、缺 `.db/.sqlite` 条目、缺 `stardict` 表 schema、解压大小上限、词条下限、预置取消共 8 类失败全部保持旧文件字节不变与旧词条可查询且无候选临时残留；Unix 只读目录下替换失败回滚保持旧挂载与旧文件完整。既有 `external_ecdict_attachment_validation_fallback_and_detach` 等测试在收紧 6 列探针后全部继续通过。
- `cargo tree -p english-app --edges normal` 不含 `reqwest`/`rusqlite`/`zip`；`rg 'reqwest|zip::' crates/app/src` 零匹配。
