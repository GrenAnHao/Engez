## Context

三个问题都发生在 UI 单线程渲染前/渲染中的展示适配层，后端存储 schema 不变（仍为 v6，20 表），SQLite 读写与 HTTP 仍全部在非阻塞任务中完成。Rune 布局引擎 `flex-shrink` 默认为 `0`、`flex-basis` 默认为 `auto`，文本 `.wrap()` 按文本元素自身宽度折行；把长文本放进 `el().grow(1.0).min_w(0.0)` 而不设 `shrink` 或不给 `text` 自身 `w_full` 都会导致按内容整行宽度排版后溢出。

## Decisions

- **热身元数据与选项语言不变量**：`has_cjk` 优先挑选中文释义；`note` 仅当非音标样式、不含 CJK 且 ≥2 个空格分隔词时才作为英文例句候选；选义池在源头用 `has_cjk(t) == word_answer_is_zh` 过滤（Pass 1 语义去重与 Pass 2 精确去重共用同一过滤池），`correct_value` 无中文时指令自动改为「英文释义」并从英文池选干扰项。
- **TTS 冷却与通知优先级**：冷却状态仅存内存 `openai_tts_cooldown_until_ms`（不持久化、不入备份），`TtsFallbackLocal` 先调用 `speak_local_now` 再写回含在线失败原因的 `notice`（若本地语音引擎也失败，附加一句提示而不覆盖主原因）。
- **弹窗原地查词而非嵌套 Popover**：例句点词复用异步 `lookup_word_token_keep_return`，沿用当前弹窗的 `line_idx`/`tok_idx` 锚点，使弹窗停在原位只替换内容；`AppState.lookup_return_to: Option<(String, String)>` 记住第一层原词以便一键返回，直接点正文单词或关闭弹窗清空该历史。

## Risks / Trade-offs

- 英文-only 回退词条不再混入中文干扰项，而是按英文释义出题（更诚实自洽）；冷却期间偶发网络抖动最长 60 秒走本地语音（改模式或保存配置立即解除），避免持续骚扰和无效请求。
