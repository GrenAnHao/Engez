## 1. 实现与验证

- [x] 1.1 `quiz_gloss_zh`、`primary_pos_label`、`pos_family` 纯函数与 UTF-8 安全前缀剥离；词书/热身统一接入清洗与长度/词性分桶干扰项选择
- [x] 1.2 词书 CEFR/词性高对比胶囊、修正主词性展示与防溢选项布局
- [x] 1.3 新增 `quiz_gloss_and_pos`、`v15_wordbook_quiz_antigaming` 测试；全工作区 `cargo test --workspace --locked`（240 passed / 0 failed / 0 warnings）、clippy `-D warnings`、fmt、边界脚本通过；同步 Agent Notes 并归档本变更
