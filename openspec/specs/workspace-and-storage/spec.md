# workspace-and-storage Specification

## Purpose
定义 `english-studio` 的五 crate Cargo workspace 边界、应用数据目录约定、以 v1 核心表为基础演进至 21 表的 SQLite v7 持久化模型、同步存储接口、外键级联行为及内部全表/用户数据导出契约，确保领域逻辑与存储层可脱离 UI 独立构建和测试。

## Requirements

### Requirement: Five-crate workspace with strict dependency isolation
系统 SHALL 使用根目录 Cargo workspace 组织为 `english-core`（`crates/core`）、`english-storage`（`crates/storage`）、`english-ai`（`crates/ai`）、`english-audio`（`crates/audio`）与 `english-app`（`crates/app`）五个 crate，并在 `assets/seed/` 存放示例资源（`assets/ecdict.sqlite` 可作为预留占位）。`english-core` 与 `english-storage` MUST NOT 依赖 `rune` 或 `antd-rune`；`english-app` MUST 仅通过其他四个 crate 的公开 API 访问数据、AI 与音频能力，不得直接编写 SQL 或发起 HTTP 请求。

#### Scenario: Core and storage tests run without UI crates
- **WHEN** 开发者在无图形窗口环境下执行 `cargo test -p english-core -p english-storage`
- **THEN** 两个 crate 编译并独立运行所有测试且全部通过
- **AND** `cargo tree -p english-core -p english-storage` 的依赖图中不包含 `rune` 或 `antd-rune`

#### Scenario: App crate delegates SQL and HTTP to library crates
- **WHEN** 审查 `crates/app` 的依赖与源码
- **THEN** `crates/app` 不直接依赖 `rusqlite` 或 `reqwest`
- **AND** 所有持久化操作经由 `english-storage`，所有 AI/ASR 网络请求经由 `english-ai`

### Requirement: Application data directory layout and auto-initialization
系统 SHALL 将运行时数据库文件保存为应用数据目录下的 `english-studio.db`，并将导入或录制的音频文件保存于应用数据目录下的 `audio/` 子目录，不得散落在当前工作目录。首次启动时，系统 SHALL 自动创建缺失目录、数据库文件并执行表结构迁移。

#### Scenario: First launch creates database and audio directory
- **WHEN** 应用在尚无数据的全新应用数据目录中首次启动
- **THEN** 系统自动创建 `<app_data_dir>/english-studio.db` 与 `<app_data_dir>/audio/`
- **AND** 数据库迁移完成后 7 张业务表和索引均已存在

#### Scenario: Repeated launch preserves existing data idempotently
- **WHEN** 应用在已初始化的应用数据目录中再次启动并执行迁移
- **THEN** 迁移操作成功且不丢失或覆盖已有记录

### Requirement: Exact seven-table SQLite schema with UUID v4 keys and UTC millisecond timestamps
存储层 SHALL 仅创建规格定义的 7 张表：`materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`，以及索引 `idx_cards_due ON cards(due)`。所有表 MUST 使用 UUID v4 文本作为 `id TEXT PRIMARY KEY`，所有时间戳 MUST 使用 UTC Unix 毫秒整数 `i64`。连接打开时 MUST 启用 `PRAGMA foreign_keys = ON`。

#### Scenario: Schema matches exact table set and constraints
- **WHEN** 在空 SQLite 文件上执行迁移并查询 `sqlite_master`
- **THEN** 业务表集合恰好为 `materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`
- **AND** 存在 `idx_cards_due` 索引
- **AND** `materials.source_type` 仅允许 `'article'|'audio'|'video'|'topic'`，`items.kind` 仅允许 `'word'|'sentence'|'listening_clip'|'speaking_prompt'`，`cards.card_type` 仅允许 `'word'|'sentence'|'listening'|'speaking'`，`reviews.rating` 仅允许 `1..=4`，`mistakes.source` 仅允许 `'speaking'|'writing'|'listening'`（或 NULL），`segments` 对 `(material_id, idx)` 强制唯一

#### Scenario: Reject invalid enum values and out-of-range ratings
- **WHEN** 尝试向 `materials`、`items`、`cards`、`reviews` 或 `mistakes` 写入违反 `CHECK` 约束的值
- **THEN** SQLite 拒绝写入并返回约束错误

### Requirement: Synchronous Storage repository API and cascade integrity
`english-storage` SHALL 暴露同步 `Storage` 接口（覆盖 `open`、`migrate`、材料的增删查、片段的替换与按材料查询、词句条目的新增/按文本查找/列表与编辑、卡片的新增/到期查询/新卡查询/调度更新/按条目查询、复习记录新增与区间查询、错误记录新增/未解决查询/解决标记、口语会话新增与查询）。调度更新 MUST 持久化 `due`、`stability`、`difficulty`、`reps` 以及复学所需的 `lapses` 与 `last_review`。`Storage` 的每个公开方法 MUST 至少有 1 个基于临时文件 SQLite 的集成测试。

#### Scenario: Cascade delete removes dependent segments, cards, reviews, and speaking sessions
- **WHEN** 删除一条有关联 `segments` 和 `items` 的 `material`，以及删除一条有关联 `cards`、`reviews` 和 `speaking_sessions` 的 `item`
- **THEN** 删除 `material` 时其下 `segments` 被级联删除，关联 `items.source_material_id` 与 `source_segment_id` 被置为 `NULL`
- **AND** 删除 `item` 时其下 `cards`、`reviews` 与 `speaking_sessions` 均被级联删除

#### Scenario: Card query ordering and limits
- **WHEN** 向 `cards` 插入多张到期卡与新卡后调用 `due_cards(now_ms, 50)` 与 `new_cards(20)`
- **THEN** `due_cards` 仅返回 `due <= now_ms` 的卡片并按 `due ASC` 排序，数量不超过上限
- **AND** `new_cards` 仅返回 `reps = 0` 的卡片并按 `created_at ASC` 排序，数量不超过上限

#### Scenario: Replace segments atomically per material
- **WHEN** 对已有片段的 `material_id` 调用 `replace_segments`
- **THEN** 原有旧片段被替换为新片段列表，且按 `idx ASC` 可查询到完整新集合
- **AND** 若新片段违反 `UNIQUE(material_id, idx)` 约束，事务回滚并保留旧片段

### Requirement: Full-database JSON export
存储层 SHALL 提供开发/内部用全表导出能力，导出结果包含原始 7 张 v1 表（`materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`）以及后续版本新增的其余 14 张表的当前记录（共 21 张业务表，含日活跃表 `study_active_days`），不得遗漏表或字段；日活跃行按本地学习日升序导出。面向用户的备份导出采用个人数据范围（剥离内置静态表与机器路径，但保留 `study_active_days` 个人活跃时长数组），具体契约见 `sqlite-v4-migration-and-storage` 与相关备份规格。

#### Scenario: Export round-trips all seven tables
- **WHEN** 数据库中 7 张表均至少包含一条记录并触发导出
- **THEN** 生成的 JSON 合法且包含全部 7 个 v1 表数组（以及后续版本的其余表数组），各 v1 记录字段与数据库值一致
- **AND** 导出文件不含 API key 或外部服务凭据

#### Scenario: Full export includes all 21 business tables and study active day rows
- **WHEN** 数据库已完成到当前版本的迁移并写入至少一行日活跃记录（含学习日字符串、活跃毫秒与更新时间戳），调用方执行内部全表导出
- **THEN** 导出结果的 `schema_version` 为当前数据库结构版本（7），包含 `study_active_days` 数组且完整带出该日活跃记录，其余 20 张既有业务表数组均不遗漏，导出内容不含 API Key
