# Delta Spec: desktop-ui-workflows

## MODIFIED Requirements

### Requirement: Three-pane desktop shell layout
应用主窗口 SHALL 使用 `antd-rune` 的 `WindowFrame` 自绘标题栏（一套窗口控制按钮与 52px 品牌栏），桌面外壳为左侧固定 4 个一级导航项（`学习`、`专项练`、`资料与错题`、`成长与设置`，二级页面与路由映射详见 `v2-desktop-ux-and-navigation`）、中央路由工作区，以及随当前工作流展开或收起的上下文中栏/右侧详情面板（词句详情、AI 解释、纠错或复习辅助信息）。`GuidedSession` 引导课按专注契约隐藏侧栏与顶栏进入全屏 3 步或 6 步流程。

#### Scenario: Navigating switches center workspace and contextual right panel
- **WHEN** 用户依次点击左侧 `Menu` 的四个一级导航项（学习、专项练、资料与错题、成长与设置）
- **THEN** 中央内容区切换到对应一级工作区，选中子路由与视图高亮正确，切换路由时不保留过期的临时浮层
- **AND** 触发 AI 解释、选中词句详情或口语纠错结果时展示对应的上下文详情面板（右侧辅助面板或内联详情卡），并可手动关闭

### Requirement: Non-blocking UI with explicit loading and retryable error states
`english-app` SHALL 在 `AppState` 中持有 `Arc<Mutex<Storage>>`、`Arc<AiClient>`、`Arc<Mutex<HybridAudioPlayer>>`、`DailyPlan` 与当前复习队列状态。所有数据库操作与压缩包/磁盘重 IO MUST 通过 `tokio::task::spawn_blocking` 执行，AI/ASR/下载网络任务 MUST 通过 App 自有 tokio `runtime.spawn` 执行，音频播放状态通过后台轮询与 `AppEvent` 同步回 UI 线程。渲染闭包内 MUST NOT 直接调用 `storage.lock()`、发起网络请求或执行重磁盘 IO。所有异步操作期间 UI MUST 显示 loading 状态，失败时 MUST 展示含重试入口的错误提示。

#### Scenario: Slow AI call keeps UI responsive and supports retry
- **WHEN** 用户发起 AI 解释或 ASR 转写且请求耗时较长或最终失败
- **THEN** 界面立即可见 loading 指示且窗口仍可交互/切换视图
- **AND** 请求失败时展示可读错误信息和“重试”按钮，不静默清空既有内容

### Requirement: Statistics view and JSON export
统计/成长页 SHALL 使用 `Statistic` 与 `Progress` 及原生矢量热力图展示：今日/本周复习量、按 `card_type` 的复习分布、未解决 `mistakes` 按 `error_type` 的分布以及本地学习日连续学习天数（由 `reviews`、`mistakes`、`speaking_sessions` 按当前 `DayBoundary` 聚合，不新增表）。页面 SHALL 支持标记错误已解决，并提供导出按钮通过保存对话框导出个人数据备份 JSON（`UserData` 范围）。

#### Scenario: View mistake distribution and export full JSON backup
- **WHEN** 用户在口语流程写入错误记录后打开成长统计页，随后点击“导出数据”并选择目标路径
- **THEN** 统计页展示按 `error_type` 分组的未解决错误分布及今日/本周复习量与本地学习日连续学习天数
- **AND** 导出的 JSON 文件包含 `materials` 等个人数据数组且不含内置静态词典、机器绝对路径或 API Key，可被标准 JSON 解析器读取
