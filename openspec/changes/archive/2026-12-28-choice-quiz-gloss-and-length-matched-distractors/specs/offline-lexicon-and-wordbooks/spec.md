# Delta Spec: offline-lexicon-and-wordbooks

## ADDED Requirements

### Requirement: Normalized quiz glosses and length/POS-matched distractors in choice drills
词书选义与热身单词选义 SHALL 通过统一的词典释义清洗函数生成选项文本（只取第一词性分组、剥离词性前缀与学科括号注记、去重后取最多 2 个义项，总长不超过 10 字且绝不带 `...`/`…` 截断省略号）。干扰项 SHALL 优先从与目标词主词性族一致且释义长度与正确项长度接近（优先长度差 ≤1 字、再 ≤2 字及长度带内）的候选中选取，并保留语义重叠去重与确定性洗牌。词条展示的主词性标签 SHALL 优先采用释义开头的真实词性（如释义以 `n.` 开头则显示 `n.`，不被 ECDICT `pos` 列的次要词性覆盖），选项与标签在常规卡片宽度内不得横向溢出。

#### Scenario: Way with long multi-sense gloss cannot be guessed as the longest option
- **WHEN** 目标词 `way` 的词典 `zh_meaning` 是带 `n.` 前缀并含多词性多义项的长串，而候选池包含 `去`、`小的` 等极短词与长度相近的其他名词
- **THEN** 正确选项被清洗为无 `n.` 前缀、无省略号的短中文释义（如 `路、方法`），干扰项也来自长度相近的中文释义且与正确项语义不重叠，正确项不再显著长于其他选项，词条词性标签显示为 `n.`
