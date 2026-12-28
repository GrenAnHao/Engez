# mistake-notebook-and-attribution Specification

## Purpose
Extends the mistake notebook to capture seven learning error sources with structured attribution, deduplicated occurrence tracking, listening cause tagging, weekly top-5 insights, and offline format-rotating cross-day remediation.

## Requirements

### Requirement: Expanded mistake sources, attribution metadata, and deduplicated capture
The system SHALL support seven mistake sources (`speaking`, `writing`, `listening`, `vocab`, `spelling`, `pronunciation`, and `grammar`) with structured attribution metadata (`error_tag`, optional canonical `phoneme_pair_key`, optional `detail_json`, `occurrence_count`, `correct_streak`, `last_practiced_day`, `last_drill_kind`, and `updated_at`), and SHALL deduplicate repeated unresolved mistakes sharing the same `(source, normalized corrected text, phoneme_pair_key)` key.

#### Scenario: Review Again and wordbook spelling errors auto-capture with pattern classification
- **WHEN** a learner rates a review card `Again`, chooses the wrong meaning in the wordbook, or submits a misspelled word such as `recieve` for `receive`
- **THEN** the system records a mistake with the appropriate source (`vocab` or `spelling`) and deterministic spelling pattern classification (`spelling_transposition` for `recieve` vs `receive`, as well as omission, extra letter, or substitution for other spelling errors)

#### Scenario: Minimal-pair miss links directly to the confused phoneme pair
- **WHEN** a learner answers incorrectly in a minimal-pair discrimination drill
- **THEN** the system records a `pronunciation` mistake tagged with the canonical phoneme pair key (such as `s|th`) so it can be filtered and linked back to the phonetics drill

#### Scenario: Repeated unresolved mistake increments occurrence count without duplicating rows
- **WHEN** an identical unresolved mistake with the same source, normalized corrected text, and phoneme pair key occurs again
- **THEN** the system increments `occurrence_count` on the existing unresolved record, resets `correct_streak` to `0`, updates timestamps and latest `original` text, and avoids inserting a duplicate unresolved row

### Requirement: Listening dictation error-cause tagging
The system SHALL automatically record failed listening dictation attempts as `listening` mistakes and SHALL provide one-click cause-tag chips (`listening_linking`, `listening_weak_form`, `listening_unknown_word`, and `listening_too_fast`) directly alongside the dictation feedback panel.

#### Scenario: Tagging a failed dictation updates the recorded mistake attribution
- **WHEN** a learner fails a dictation attempt in graded listening or imported audio listening and clicks a cause-tag chip such as `没听出连读`
- **THEN** the system updates that mistake's `error_tag` to `listening_linking` and reflects the selected cause immediately in both the listening panel and the mistake notebook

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
