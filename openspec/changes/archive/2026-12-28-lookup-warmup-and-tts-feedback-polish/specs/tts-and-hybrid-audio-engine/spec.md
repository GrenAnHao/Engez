# Delta Spec: tts-and-hybrid-audio-engine

## ADDED Requirements

### Requirement: Actionable TTS fallback notices and failure cooldown
当在线 OpenAI 兼容 TTS 合成失败回退本地语音时，系统 SHALL 将底层错误转换为不包含原始 JSON 或 request_id 的中文原因说明，并给出下一步设置指引。对 HTTP 404（接口不支持 `/audio/speech`）或鉴权失败 SHALL 进入 10 分钟内存冷却期，对限流/超时/其他暂时性错误进入 60 秒冷却期；冷却期内未命中本地缓存的朗读请求 SHALL 直接播放本地语音而不重复发起在线 HTTP 请求。已有缓存 MP3 播放 MUST 不受冷却影响；用户切换语音模式或保存 AI 配置时 MUST 清除冷却与旧错误提示。

#### Scenario: 404 unsupported speech endpoint shows clean guidance and suppresses request storm
- **WHEN** 用户配置的是不支持 `/audio/speech` 的对话接口（返回 404 JSON 错误体），在学习或热身中连续点击多句朗读
- **THEN** 首次回退提示为简洁中文原因与设置建议且不出现 `{` 或 `request_id`，随后 10 分钟冷却期内的朗读直接走本地语音不再发送失败的在线请求，也不反复弹新错误横幅

#### Scenario: Saving AI config or switching TTS mode clears cooldown immediately
- **WHEN** 系统处于 TTS 失败冷却期且用户修改并保存 AI 接口配置或手动切换语音模式
- **THEN** 冷却标记与旧回退提示被清除，下一次朗读立即允许重新尝试在线语音合成
