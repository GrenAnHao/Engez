# AGENTS.md

## 架构与硬约束

- **5 crate 工作区边界**：`english-core` 与 `english-storage` 禁止依赖 `rune` 或 `antd-rune`，保持纯逻辑与独立单测；`english-audio` 强制 `#![forbid(unsafe_code)]`，避免引入 C 绑定依赖。
- **UI 线程非阻塞**：`english-app` 视图渲染与交互回调禁止同步执行 SQLite、磁盘重 IO 或 DSP 计算；一律通过 `tokio::task::spawn_blocking` 或异步任务执行，经 `AppEvent` 回传后刷新界面。
- **本地目录与凭据分离**：个人学习数据（`<user_dir>/user-data.db`、`audio/`、`backups/`）、可清理缓存（`cache/tts/`）、静态可重建资产（`assets/dict/`、`assets/phonetics/audio/`）与本地凭据（`config.toml`）严格分离；API Key 与机器绝对路径不入库、不入备份、不入仓。

## 重要改动必须留笔记（Agent Notes 契约）

- **规范源**：`.agents/skills/write-notes-like-deepseek/SKILL.md`
- **目录结构**：`.agents/notes/{proposed,implemented,rejected,archived}/{feature,bug-fix,simplification,architecture,process,testing}/yyyy-mm-dd-topic.md`（按需建目录，禁止创建 `INDEX.md`）。
- **与 `openspec/` 的分工**：`openspec/changes/` 记录产品需求、行为规格与任务清单；`.agents/notes/` 是代码库现行决策法律，只记录「为什么这样选、真实权衡并放弃了什么、已知代价上限与重访信号」。
- **判定红线**：命中**行为、架构、跨文件契约、流程与工具链、测试策略、落盘/网络/配置格式**的改动必须写或同步笔记；纯排版、样式微调、无歧义重命名、常规 CRUD 或不改行为的补丁严禁立 Note。
- **维护纪律**：
  1. 动手前先用 `rg --hidden --glob '!.agents/notes/archived/**' "<关键词>" .agents/notes/` 检索历史决策；仓库内查得到的事实不要抛给用户。
  2. 优先原地同步已有笔记事实（路径、类名、默认值）；严禁把 `## Decision` 改写为反面（决定翻转必须新开笔记并互链）。
  3. 写新笔记当场审计同主题活跃笔记（无关 / 部分重叠互链 / 完全吸收删或归档 / 过时提案 reject 或删）；`implemented/` 一律用现在时，随代码同批落盘。
  4. `## Alternatives considered` 只写实际权衡过的对手方案，先写最强理由再否定；`## Consequences` 同时写收益、代价上限与重访信号。

## 提交前校验

- Rust 工作区：`cargo test --workspace`
- Agent Notes 三线门禁（CI 由 `.github/workflows/verify-notes.yml` 自动执行；Node 24+ 亦可用 `node` 直接运行）：

```sh
npx --yes tsx .agents/skills/write-notes-like-deepseek/scripts/verify-agent-note-tree.ts
npx --yes tsx .agents/skills/write-notes-like-deepseek/scripts/verify-agent-note-format.ts
npx --yes tsx .agents/skills/write-notes-like-deepseek/scripts/verify-archived-agent-notes.ts
```
