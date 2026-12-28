## Why

真实桌面使用暴露三类非纯样式行为缺陷：① 词书/查词加词链路中个别单词卡的 `back` 混入英英释义、`item.note` 混入音标 `/els/` 或中文教学备注，热身选义直接把英文释义当 `meaning_zh`，却配中文干扰项，还出现「例句填空：/els/」；② 在线 TTS 遇到纯对话接口不支持 `/audio/speech`（404）时把完整原始 JSON（含 request_id）展示为常驻告警，且每次点击都重新发请求刷错误；③ 精读/课程点词弹窗只显示英文例句且不显示中文翻译，例句里的词也不能点击查义（只支持整句复制），同时弹窗内标签行与「朗读」按钮存在横向溢出与浅黄低对比文字。

## What Changes

- 热身 `extract_warmup_card_meta` 优先取含中文的释义候选、拒绝音标或中文备注充当 `example_en`，`cloze_example` 必须含真实挖空 `____`；`build_choice_data` 保证正确项与所有干扰项语言类别一致（全中文或全英文，绝不混排）。
- 在线 TTS 回退原因经 `friendly_tts_fallback_reason` 转成不带原始 JSON 的中文指引；404/鉴权失败进入 10 分钟冷却（429/超时/一般错误 60 秒），冷却内缓存未命中直接播本地语音不再发失败请求，改模式/保存 AI 配置清除冷却。
- 查词弹窗例句展示真实中文翻译（词典 `example_zh` → 课程行译文 → 段落译文，绝不编造），例句内单词可点击并在当前弹窗锚点原地切换为该词查词结果、提供「返回原词」；标签改用高对比 `subtle_tag_pill`/`subtle_state_pill` 并自动换行。
- 同步紧凑错题明细展示（短词条单行 36px、中文标签、高对比胶囊），配套 Rune 文本自身 `w_full`/`shrink` 折行与 flex 行 `flex_basis(0)` 不溢出几何验证。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `offline-lexicon-and-wordbooks`: 查词弹窗例句双语展示、例句内点词原地查义与返回、标签可读性。
- `tts-and-hybrid-audio-engine`: 在线 TTS 失败回退原因去 JSON 化与冷却重试抑制。
- `desktop-ui-workflows`: 热身选义选项语言一致性与异常元数据防御、错题明细中文标签。
