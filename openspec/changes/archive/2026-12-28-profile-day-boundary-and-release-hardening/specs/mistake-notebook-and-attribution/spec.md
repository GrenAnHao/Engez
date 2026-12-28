# Delta Spec: mistake-notebook-and-attribution

## REMOVED Requirements

### Requirement: Weekly top-5 mistake insights and multi-dimensional filtering
- **Reason**: 固定 7 个 UTC 日窗口与用户本地学习日不一致；由支持本地时区偏移与切日小时的滚动 7 学习日洞察条款取代（保留筛选与加权场景）。
- **Migration**: `compute_mistake_insights_with_boundary` 接受显式 `DayBoundary`，App 视图传入 `current_day_boundary()`；原函数保留 UTC 默认行为。

### Requirement: Offline format-rotating remediation and cross-day 3-streak mastery
- **Reason**: 固定 UTC 日历日导致跨午夜练习被错误归入不同天；由基于本地学习日键的同名跨日 3 次掌握条款取代（保留全部非时区场景行为）。
- **Migration**: `apply_remediation_transition_with_date` 与 `Storage::record_mistake_remediation_with_boundary` 接受日界；内存预览与落库统一使用 App 当前 `DayBoundary`。

## ADDED Requirements

### Requirement: Rolling 7-local-study-day insights and multidimensional mistake filtering
系统 SHALL 基于本机当前日界 `DayBoundary`（本地时区偏移 + 画像 `day_rollover_hour`）计算滚动近 7 个本地学习日的错题洞察，按 `occurrence_count` 加权排出前 5 个错误标签；并支持按来源、错误标签、搜索文本与解决状态筛选错题本，筛选只影响展示不修改底层记录。

#### Scenario: Weekly insights rank recurring tags by occurrence count
- **WHEN** 学习者的未解决与近期错题带有多种 `error_tag`，部分落在近 7 个本地学习日窗口内、部分落在窗口起点更早之前
- **THEN** 错题本最多展示 5 个按窗口内加权出现次数降序排列的高频标签，窗口外的旧错题不计入该滚动 7 日排名

#### Scenario: Filtering narrows displayed mistakes without mutating records
- **WHEN** 学习者按特定来源、错误标签、搜索关键词或已解决状态切换筛选条件
- **THEN** 列表仅显示符合条件的错题记录，而所有底层错题统计与记录保持不变

### Requirement: Offline format-rotating remediation and cross-day 3-streak mastery on local study days
系统 SHALL 提供完全离线的错题回炉队列，轮换练习形式以避免连续重复同一 `last_drill_kind`，支持手动标已解决并将发音类错题链接到最小对立对训练。连对判定基于由 `DayBoundary` 计算的本地学习日键（`YYYY-MM-DD`）：在同一本地学习日内多次答对只累计一次连对，在 **3 个不同的本地学习日**答对后自动置 `resolved = true`；答错则连对归零并保持未解决。

#### Scenario: Format rotation avoids repeating the previous drill format
- **WHEN** 学习者对一条上次练习形式 `last_drill_kind` 为选择题的错题启动离线回炉
- **THEN** 回炉引擎选择另一种支持的形式（如拼写或听写），全程无需 AI API Key

#### Scenario: Passing on three distinct local study days resolves the mistake automatically
- **WHEN** 学习者在 3 个不同的本地学习日（按画像切日小时与本机时区计算）分别答对同一道错题的回炉题
- **THEN** `correct_streak` 达到 `3` 且系统自动设置 `resolved = true`

#### Scenario: Multiple passes on the same local study day do not double-count the daily streak
- **WHEN** 学习者在同一个本地学习日内（包括跨越午夜零点但早于凌晨切日时间的两次作答）两次答对同一道错题
- **THEN** 第二次答对只更新 `last_drill_kind` 与 `updated_at` 时间戳，`correct_streak` 不超过当天第一次答对后的计数

#### Scenario: Failing remediation resets the streak
- **WHEN** 学习者在 `correct_streak > 0` 的错题上答错回炉题
- **THEN** `correct_streak` 重置为 `0`，记录本次失败练习形式并令 `resolved = false`

#### Scenario: Pronunciation mistake opens targeted minimal-pair drill
- **WHEN** 学习者点击一条带 `phoneme_pair_key` 的 `pronunciation` 错题的练习入口
- **THEN** 应用跳转到预配置好该音素对的最小对立对音标训练界面
