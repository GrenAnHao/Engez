# Delta Spec: offline-lexicon-and-wordbooks

## ADDED Requirements

### Requirement: Lookup example translation, in-place example token drill-down, and readable tag pills
查词弹窗在展示英文例句时 SHALL 同时展示可获得的对应中文翻译（取自 `entry.example_zh`、相同文本的内置课程行译文或材料段落译文，不编造机器翻译），并把例句拆分为可点击单词词元；点击例句中的单词 SHALL 在当前弹窗锚点原地显示该词查词结果并提供返回原词入口，不得触发嵌套浮层错位或丢失原弹窗位置。弹窗内词性、CEFR、考试标签与学习状态标签 MUST 使用高对比色并自动换行，不得与「朗读」按钮重叠或超出弹窗内容宽度。

#### Scenario: Word example displays Chinese translation and supports clicking a word inside it
- **WHEN** 用户点击正文中某个词（如 `work`）打开查词弹窗，且词条带有英文例句与中文例句译文
- **THEN** 弹窗显示该英文例句及其下方中文翻译，例句中每个单词都是可点击词元，用户点击其中另一单词（如 `sales`）时弹窗不移动锚点而是切换显示该单词的词义并出现「返回原词」按钮，点击返回后恢复原词结果

#### Scenario: Word with many exam tags wraps tag pills inside narrow popover width
- **WHEN** 用户查一个词形标签很多的词（如 `awake` 带多个四六级/考研标签），弹窗可用宽度约 320–356px
- **THEN** 标签胶囊自动换行为多行、使用高对比配色，全部位于弹窗右边界以内且不压到「朗读」按钮或其他正文文字
