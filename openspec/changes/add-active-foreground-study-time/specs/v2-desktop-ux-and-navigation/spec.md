# Spec Delta

## ADDED Requirements

### Requirement: Home daily goal card shows real foreground active minutes without blocking UI
「学习」首页的「今日学习目标」卡片 SHALL 在「今日学习时长」项展示当前本地学习日的前台活跃分钟数（含尚未落库但在内存中已累计的活跃增量）与画像每日目标分钟数，进度条使用同一分钟完成比例；卡片同时展示与数值同一本地学习日口径的「今日复习 X 次 · 开口/跟读 Y 次」辅助信息，并提供明确的口径说明文字，告知用户按窗口前台活跃计时、切后台或超过 3 分钟无输入/点击不计时。时长读取与视图渲染 MUST NOT 在 UI 线程或渲染闭包内执行 SQLite 查询或写入，时长持久化 SHALL 在后台非阻塞执行，失败时不得弹阻断学习的错误横幅且不得把已展示的当日活跃数值回滚为旧值。

#### Scenario: Home card shows live foreground active time with explicit basis caption and matching auxiliary counts
- **WHEN** 当前本地学习日已持久化活跃 120000 毫秒且内存中另有未落库的 60000 毫秒前台活跃增量，当日有 3 次复习与 2 次开口/跟读记录，画像每日分钟目标为 20，用户查看「学习」首页（浅色或深色主题）
- **THEN** 「今日学习时长」显示为 3.0 分钟 / 20 分钟（3 分钟进度），并显示「今日复习 3 次 · 开口/跟读 2 次」以及说明前台活跃与 3 分钟空闲规则的口径文字
- **AND** 渲染过程不访问数据库连接锁，页面宽度内文本正常折行不溢出卡片边界

#### Scenario: Cross-study-day rollover and persistence refresh do not regress displayed duration
- **WHEN** 学习者在接近切日点的时段持续前台学习，跨过画像切日小时（如本地凌晨 4 点）后继续学习，期间后台节流落库与全量快照刷新先后异步完成
- **THEN** 首页今日学习时长在跨过切日点后切换为新学习日的活跃累计值，旧学习日的活跃时长已计入对应历史日期；落库成功或旧快照晚到都不会让当前学习日已展示的活跃分钟数倒退
