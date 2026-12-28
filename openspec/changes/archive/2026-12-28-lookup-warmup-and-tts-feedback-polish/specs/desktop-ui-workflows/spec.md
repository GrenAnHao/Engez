# Delta Spec: desktop-ui-workflows

## ADDED Requirements

### Requirement: Warmup choice language consistency and resilient metadata extraction
热身/主动回忆复习在选择题模式下 MUST 保证正确选项与所有干扰选项属于同一语言类别：中文释义题不得混入英英释义或音标串，英文释义回退题也不得混入中文释义，且题干指令与实际选项语言一致。构造热身卡片元数据时 SHALL 优先选取中文释义作为 `meaning_zh`（即使 `card.back` 误存英文释义），拒绝把音标串（如 `/els/`）或中文教学备注（如 `部门前用介词 in`）当作英文例句展示或挖空；`cloze_example` 只在确实含目标挖空标记 `____` 时渲染。

#### Scenario: Legacy word card with English back and phonetic note renders clean Chinese choice
- **WHEN** 复习队列中一张单词卡 `front` 为 `else`、`back` 误存为长英文释义，`item.note` 存为 `/els/`，但词库有其中文释义
- **THEN** 热身选义题题干提示选择中文释义，正确项与全部干扰项均为中文释义（不出现 1 个英文长释义混 3 个中文词），且不渲染「例句填空：/els/」
