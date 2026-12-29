# Spec Delta

## MODIFIED Requirements

### Requirement: Settings backup hub offers JSON and full ZIP backups with unified restore
「成长与设置 → 本地数据分离与备份恢复」卡片 SHALL 同时提供「导出 JSON 备份」与「导出完整 ZIP（含个人音频）」两个导出入口（均通过保存文件对话框选择路径），并提供接受 `.json` 与 `.zip` 文件的统一恢复选择器（按文件扩展名分流到 JSON 恢复或 ZIP 恢复）。导出与恢复 MUST 在非阻塞后台任务中执行，期间展示可见加载状态；完成后展示结果详情（ZIP 恢复含新增与跳过音频文件数量）或可读错误提示，恢复成功后自动刷新全部学习快照，且备份文件不含 API Key、凭据或本机绝对路径。

卡片 SHALL 另提供「包含引用的外部音频副本」开关（默认关闭、每次启动重置为关闭，不写入配置或数据库）。开启时下一次 ZIP 导出只读打包引用的外部普通音频副本到 `external_audio/`，结果详情含外部音频打包/恢复新增与跳过统计；卡片文字 MUST 说明默认关闭与旧版双向兼容，开启且含外部副本的 ZIP 仅新版可完整恢复、旧版会因非预期条目拒绝导入，恢复写入本机 `audio/` 下新 UUID 文件且不移动原文件、不覆盖已有文件。

#### Scenario: Settings renders both export modes and unified restore picker without blocking UI
- **WHEN** 学习者打开「成长与设置」的备份恢复卡片（浅色与深色主题）
- **THEN** 能看到 JSON 导出按钮、完整 ZIP（含音频）导出按钮与同时接受 JSON/ZIP 的恢复入口，卡片文字说明导入前自动创建 `.pre-import.bak` 快照；执行恢复时界面保持响应并显示加载提示

#### Scenario: External audio switch defaults to off and resets per session without persistence
- **WHEN** 用户首次或重新启动应用打开「本地数据分离与备份恢复」卡片，切换「包含引用的外部音频副本」开关后再切回关闭，并检查 `config.toml` 与 SQLite 数据库
- **THEN** 初始状态开关为关闭且浅/深色主题下正常渲染无重复 key；开关切换只改变当前会话的导出选项，`config.toml` 与 SQLite 中均不出现该开关状态或外部音频路径配置项

#### Scenario: Enabling switch passes option to background ZIP export and reports counts
- **WHEN** 用户在备份卡片开启「包含引用的外部音频副本」开关后点击「导出完整 ZIP（含音频）」并在保存对话框选择路径
- **THEN** 后台任务按开启参数执行导出，期间界面保持可交互并显示导出加载状态，完成后提示导出路径、个人音频文件数以及外部音频副本打包/跳过数量（若未开启或无外部文件打包则外部副本计数为零），备份文件内不含 API Key 与本机绝对路径
