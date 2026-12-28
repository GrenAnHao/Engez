# Spec Delta

## ADDED Requirements

### Requirement: Settings backup hub offers JSON and full ZIP backups with unified restore
「成长与设置 → 本地数据分离与备份恢复」卡片 SHALL 同时提供「导出 JSON 备份」与「导出完整 ZIP（含个人音频）」两个导出入口（均通过保存文件对话框选择路径），并提供接受 `.json` 与 `.zip` 文件的统一恢复选择器（按文件扩展名分流到 JSON 恢复或 ZIP 恢复）。导出与恢复 MUST 在非阻塞后台任务中执行，期间展示可见加载状态；完成后展示结果详情（ZIP 恢复含新增与跳过音频文件数量）或可读错误提示，恢复成功后自动刷新全部学习快照，且备份文件不含 API Key、凭据或本机绝对路径。

#### Scenario: Settings renders both export modes and unified restore picker without blocking UI
- **WHEN** 学习者打开「成长与设置」的备份恢复卡片（浅色与深色主题）
- **THEN** 能看到 JSON 导出按钮、完整 ZIP（含音频）导出按钮与同时接受 JSON/ZIP 的恢复入口，卡片文字说明导入前自动创建 `.pre-import.bak` 快照；执行恢复时界面保持响应并显示加载提示
