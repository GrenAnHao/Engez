## 1. 实现与验证

- [x] 1.1 热身元数据清洗（中文优先、音标/中文备注不作例句、cloze 必含 `____`）与选义候选池同语言过滤
- [x] 1.2 TTS 回退去 JSON 中文原因与 10 分钟/60 秒冷却、成功或改配置解除冷却、notice 优先级修正
- [x] 1.3 查词弹窗高对比换行标签、例句中文译文与例句内点词原地查义/返回原词、精读图例与长文本 flex 折行溢出治理、错题明细紧凑化与中文标签
- [x] 1.4 全工作区 `cargo test --workspace --locked`（236 passed / 0 failed / 0 warnings）、clippy `-D warnings`、fmt、边界脚本通过；同步 Agent Notes 并归档本变更
