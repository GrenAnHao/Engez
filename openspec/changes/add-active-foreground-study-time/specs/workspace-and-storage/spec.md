# Spec Delta

## MODIFIED Requirements

### Requirement: Full-database JSON export
存储层 SHALL 提供开发/内部用全表导出能力，导出结果包含原始 7 张 v1 表（`materials`、`segments`、`items`、`cards`、`reviews`、`mistakes`、`speaking_sessions`）以及后续版本新增的其余 14 张表的当前记录（共 21 张业务表，含日活跃表 `study_active_days`），不得遗漏表或字段；日活跃行按本地学习日升序导出。面向用户的备份导出采用个人数据范围（剥离内置静态表与机器路径，但保留 `study_active_days` 个人活跃时长数组），具体契约见 `sqlite-v4-migration-and-storage` 与相关备份规格。

#### Scenario: Export round-trips all seven tables
- **WHEN** 数据库中 7 张表均至少包含一条记录并触发导出
- **THEN** 生成的 JSON 合法且包含全部 7 个 v1 表数组（以及后续版本的其余表数组），各 v1 记录字段与数据库值一致
- **AND** 导出文件不含 API key 或外部服务凭据

#### Scenario: Full export includes all 21 business tables and study active day rows
- **WHEN** 数据库已完成到当前版本的迁移并写入至少一行日活跃记录（含学习日字符串、活跃毫秒与更新时间戳），调用方执行内部全表导出
- **THEN** 导出结果的 `schema_version` 为当前数据库结构版本（7），包含 `study_active_days` 数组且完整带出该日活跃记录，其余 20 张既有业务表数组均不遗漏，导出内容不含 API Key
