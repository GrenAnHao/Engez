# tts-and-hybrid-audio-engine Specification

## Purpose
Powers zero-configuration English pronunciation and lesson audio via local OS speech synthesis, optionally upgrades to locally cached neural TTS when online and configured, and preserves file-based playback and WAV recording for self-imported media and speaking practice.

## Requirements

### Requirement: Zero-config offline speech synthesis
The system SHALL provide a local text-to-speech engine that discovers available system English voices, auto-selects an English voice, supports playback rates from `0.5×` to `1.5×`, queues multi-line lessons, and emits word or sentence boundary updates for active highlighting.

#### Scenario: Playing bundled lesson audio with zero external files
- **WHEN** a learner clicks Play on a bundled lesson line or word without network access or imported MP3 files
- **THEN** the system synthesizes and speaks the English text locally at the configured playback rate and updates the active word/line highlight as playback progresses

#### Scenario: Graceful notice when no English system voice exists
- **WHEN** the host OS reports no available English speech synthesis voice
- **THEN** the system surfaces a clear, non-fatal notice explaining how to install an English voice pack or enable online neural TTS in Settings without crashing

### Requirement: Optional neural TTS with local cache and fallback
系统 SHALL 提供在线神经 TTS（OpenAI 兼容接口）作为可选增强并在不可用时自动回退本地 SAPI，绝不用离线合成冒充神经模型。语速独立于听力材料语速：本地 SAPI 与 OpenAI 合成都使用画像 `tts_rate`（合成固定 `speed=1.0`，本地播放倍速在播放器上施加一次，OpenAI 缓存音频播放时在 `audio` 播放器上设置 `tts_rate`）。合成缓存键包含 `openai:<model>`、音色、`1.0` 基准速、文本与请求哈希，存于 `<cache_dir>/tts/`；非阻塞读取、限时后台合成与写入。

#### Scenario: Repeated playback hits local cache offline
- **WHEN** a learner plays a sentence that was previously synthesized via online neural TTS and later disconnects from the network
- **THEN** the system plays the locally cached audio file immediately at the learner's current playback rate without making another network request

#### Scenario:  Online TTS failure falls back seamlessly to local voice
- **WHEN** online neural TTS fails due to timeout, missing API key, or network error
- **THEN** the system surfaces a non-blocking fallback hint and automatically plays the utterance using local offline speech synthesis at the configured rate

### Requirement: Existing file playback and WAV recording compatibility
The system SHALL preserve imported audio/SRT segment playback (`[start_ms, end_ms]` auto-pause and single-line loop), `0.5×–1.5×` playback speed, WAV recording for speaking practice, and strict user-triggered playback with no automatic autoplay on page entry.

#### Scenario: No unexpected audio autoplay on navigation
- **WHEN** a learner opens the home screen, a curriculum unit, a reading passage, or a wordbook card
- **THEN** no audio plays until the learner explicitly activates a play control

### Requirement: Online TTS playback rate and voice isolation
The system SHALL keep local OS TTS voice selection, online TTS voice selection, and online TTS model selection independent, SHALL apply playback speed exactly once per utterance (whether on cache miss playback or cache hit playback), and SHALL reuse a single neutral-speed cached audio file when the learner changes playback rate.

#### Scenario: Non-default playback rate is applied once rather than squared
- **WHEN** online TTS mode is active and the learner sets playback rate to `1.5×` (or `0.75×`) and plays an uncached sentence for the first time and replays it from cache
- **THEN** the synthesis request is issued at neutral `speed = 1.0` and the cached MP3 is played back by the local player at `1.5×` (or `0.75×`), not `2.25×` (or `0.5625×`), on both first play and cache-hit replay

#### Scenario: Changing playback rate reuses existing cached synthesis
- **WHEN** a sentence has been synthesized and cached at neutral speed and the learner subsequently changes the playback rate and plays it again
- **THEN** the system hits the same cached file without issuing a new `/audio/speech` HTTP request

#### Scenario: Local voice choice never leaks into online synthesis
- **WHEN** the learner selects a local OS voice (such as a `Microsoft ...` voice ID) in local mode, then switches to OpenAI online TTS mode without picking an online voice
- **THEN** online synthesis sends a valid online voice identifier (default `alloy` or the saved online voice) rather than the local SAPI voice ID, and local playback continues using the saved local OS voice

#### Scenario: Switching TTS modes preserves each engine's selection
- **WHEN** the learner configures online voice `nova` and model `tts-1-hd` in OpenAI mode, switches to local mode and selects a local voice, then switches back to OpenAI mode
- **THEN** OpenAI mode restores `nova` and `tts-1-hd` while local mode retains the chosen local voice

### Requirement: Only supported TTS modes are offered and legacy Edge mode normalizes to local
The system SHALL only offer `local` (local system voice) and `openai` (OpenAI-compatible neural voice) TTS modes in Settings, and MUST normalize any legacy persisted or imported `edge` TTS mode to `local` on deserialization or database read without surfacing an unsupported-feature error.

#### Scenario: Legacy persisted edge mode degrades cleanly to local
- **WHEN** a database or legacy JSON backup contains `tts_mode` equal to `"edge"`
- **THEN** loading or importing it yields `local` TTS mode, playback immediately uses local system TTS without attempting an Edge network request, and Settings highlights the local voice option

#### Scenario: Settings TTS switcher shows exactly two supported modes
- **WHEN** the learner opens `成长与设置 → 有声与 TTS 语音引擎`
- **THEN** the engine switcher presents only `本地系统语音（离线）` and `在线神经语音（/audio/speech）`, and shows voice/model controls matching the selected engine

### Requirement: TTS cache maintenance is non-blocking
Clearing the TTS cache SHALL execute on a background blocking task rather than on the UI thread, prevent concurrent duplicate clears while one is in flight, and report completion or failure via the application's asynchronous event channel with a user-visible summary.

#### Scenario: Clearing TTS cache leaves UI responsive and reports reclaimed space
- **WHEN** the learner clicks `清理 TTS 缓存` while many cached MP3 files exist
- **THEN** the UI thread does not synchronously delete files, the button enters a loading/disabled state until the background task finishes, and a completion notice reports the number of removed files and reclaimed bytes without affecting personal data

### Requirement: Independent TTS speech rate and listening material playback rate
`LearnerProfile.tts_rate`（TTS 语音朗读语速）与 `LearnerProfile.listening_material_rate`（听力材料/音频片段语速）SHALL 完全独立：设置页的 TTS 语速滑块只修改 `tts_rate` 与 TTS 引擎参数，不改变听力材料语速；听力页、分级听力页与引导课的材料语速滑块只修改 `listening_material_rate` 与音频播放器参数，不改变 TTS 语速。每次播放前 MUST 在对应播放器上显式设置当前语速，防止共享 `audio` 播放器在播放过缓存 TTS 后残留错误的语速。两者均持久化到画像并在重启后独立恢复。

#### Scenario: Adjusting TTS rate leaves listening material rate unchanged
- **WHEN** 用户将听力材料语速设为 `1.20×`，随后在「设置」把 TTS 语速滑块调到 `0.80×`
- **THEN** `profile.tts_rate` 变为 `0.80`，而材料语速 `listening_material_rate` 仍为 `1.20` 且下一次播放听力片段仍以 `1.20×` 播放

#### Scenario: Adjusting listening material rate leaves TTS rate unchanged
- **WHEN** 用户把 TTS 语速设为 `0.90×`，随后在听力页把材料语速滑块调到 `1.30×`
- **THEN** 下一次听力片段播放速率为 `1.30×`，而随后 `speak_english` 本地 TTS 与 OpenAI 缓存 TTS 播放仍使用 `0.90×` 语速

#### Scenario: Both rates survive reload independently and shadowing reference uses its own rate
- **WHEN** 用户设置 `tts_rate = 0.85` 与 `listening_material_rate = 1.10` 后重新启动应用，并进入跟读模块以跟读自带的 `0.75×` 倍速播放参考示范
- **THEN** 重新加载后 `profile.tts_rate` 为 `0.85`、`listening_material_rate` 为 `1.10`
- **AND** 跟读参考示范按其自身 `shadowing.rate`（如 `0.75×`）播放且不篡改全局 TTS 或材料语速

### Requirement: Actionable TTS fallback notices and failure cooldown
当在线 OpenAI 兼容 TTS 合成失败回退本地语音时，系统 SHALL 将底层错误转换为不包含原始 JSON 或 request_id 的中文原因说明，并给出下一步设置指引。对 HTTP 404（接口不支持 `/audio/speech`）或鉴权失败 SHALL 进入 10 分钟内存冷却期，对限流/超时/其他暂时性错误进入 60 秒冷却期；冷却期内未命中本地缓存的朗读请求 SHALL 直接播放本地语音而不重复发起在线 HTTP 请求。已有缓存 MP3 播放 MUST 不受冷却影响；用户切换语音模式或保存 AI 配置时 MUST 清除冷却与旧错误提示。

#### Scenario: 404 unsupported speech endpoint shows clean guidance and suppresses request storm
- **WHEN** 用户配置的是不支持 `/audio/speech` 的对话接口（返回 404 JSON 错误体），在学习或热身中连续点击多句朗读
- **THEN** 首次回退提示为简洁中文原因与设置建议且不出现 `{` 或 `request_id`，随后 10 分钟冷却期内的朗读直接走本地语音不再发送失败的在线请求，也不反复弹新错误横幅

#### Scenario: Saving AI config or switching TTS mode clears cooldown immediately
- **WHEN** 系统处于 TTS 失败冷却期且用户修改并保存 AI 接口配置或手动切换语音模式
- **THEN** 冷却标记与旧回退提示被清除，下一次朗读立即允许重新尝试在线语音合成

### Requirement: Non-blocking local TTS dispatch and background voice catalog caching
本地系统语音服务的可用性探测、音色目录查询与刷新、合成发声与多行队列投递、音色/语速参数下发 SHALL 在非 UI 线程执行或经非阻塞消息投递完成，由后台独占持有本地语音引擎；UI 视图渲染、音色下拉展示、语速滑块拖动与点击朗读 MUST 立即返回，绝不因系统语音服务连接或握手超时而同步等待，也不在渲染时同步查询系统音色列表；音色列表未加载完成时界面 SHALL 展示检测中占位而不是误报无英文语音包，后台探测完成后自动刷新可选音色与可用性状态。

#### Scenario: Settings voice section never probes speech service on the render thread
- **WHEN** 系统语音服务尚未运行或握手缓慢时，用户反复进入并渲染「成长与设置 → 有声与 TTS 语音引擎」、切换音色下拉或拖动 TTS 语速滑块
- **THEN** 每次渲染与交互回调都立即返回且不触发同步语音服务连接/握手
- **AND** 初次探测未完成前界面显示音色检测中占位而非无英文语音包警告，探测完成后自动显示缓存的英文音色下拉选项或真实的无音色提示

#### Scenario: Rapid play and preview clicks during slow speech service startup do not freeze UI or recorder control
- **WHEN** 系统语音服务启动卡住处于秒级连接等待期间，学习者在课文、单词卡或设置页连续点击多句朗读与「试听当前音色」，随后停止录音或播放本地音频文件
- **THEN** 所有 UI 点击与停止/播放控制立即响应不阻塞在语音引擎锁上
- **AND** 后台连接恢复或超时后按最新有效朗读意图处理，不遗留卡死的界面加载态

### Requirement: Monotonic sequencing, coalescing, and stop precedence for local speech
本地朗读、多行入队、音色/语速设置与停止指令 MUST 携带单调递增序号并在后台按序号裁决：序号不大于已消费最大序号的过期命令 SHALL 直接丢弃；多次尚未开始发声的替换式朗读请求或新多行批次在后台排队时 SHALL 合并为序号最大（最新）的朗读意图，跳过中间已被取代的句子；停止指令或序号更大的新朗读意图先于旧朗读发声执行时，旧朗读 MUST NOT 再发声，且在语音服务阻塞探测返回后、真正调用引擎发声前 MUST 再次检查是否已有更新的停止或新朗读指令；本地发声启动前 MUST 暂停文件音频播放，启动文件/录音回放前 MUST 停止本地发声，二者不得叠播。

#### Scenario: Rapid consecutive speak requests collapse to the latest pending utterance
- **WHEN** 后台仍忙于初始化或尚未开始执行时，学习者快速连续触发句子 A、句子 B、句子 C 的本地朗读
- **THEN** 尚未开始发声的 A 和 B 被作为过期请求丢弃，不向系统语音引擎提交发声
- **AND** 最终只听到最新有效的句子 C 正常发声

#### Scenario: Stop command cancels active and queued local speech and late stale state never reopens it
- **WHEN** 本地多行朗读正在发声或排队，用户点击停止、退出引导课程、离开正在播放的阅读/听力页面或触发停止全部音频
- **THEN** 当前本地发声立即停止、剩余本地队列清空、界面行高亮立即清除
- **AND** 序号早于该次停止的排队指令或迟到状态回调都不能让本地语音再次开口或恢复旧高亮

#### Scenario: Local TTS and file or cached MP3 playback never overlap
- **WHEN** 本地语音正在发声时播放缓存在线 MP3、听力片段、音素音频文件或回放个人录音，反之在文件播放中触发本地 TTS
- **THEN** 启动新一方前先停止或暂停另一方，不出现本地合成语音与文件声音同时播放

### Requirement: Local voice and rate snapshot isolation across local TTS callers
每次本地朗读 MUST 以该次请求携带的音色与语速快照原子生效：音色只取自本地系统音色偏好（未显式指定时自动选择可用英文音色），语速默认取画像 TTS 语速偏好并限制在 `0.5×`–`1.5×`；音素练习、跟读参考回退等带自身语速的场景 SHALL 显式传入各自语速而绝不改写画像 TTS 语速偏好、听力材料语速或引擎全局默认速率供后续其他场景误继承；本地音色选择 MUST 仅作用于本地引擎，在线神经语音合成仍只使用在线音色与中性 `1.0` 合成语速、本地缓存 MP3 只在本地播放器施加一次当前 TTS 语速。

#### Scenario: Phonetics drill rate and default TTS rate never bleed into each other
- **WHEN** 用户画像 TTS 语速偏好为 `1.2×`、听力材料语速为 `1.0×`，先触发音素最小对立词按 `0.75×` 练习语速朗读，随后朗读一句普通课文句子
- **THEN** 最小对立词按 `0.75×` 本地发声，随后的普通课文句子按 `1.2×` 发声
- **AND** 画像 TTS 语速偏好仍为 `1.2×`、听力材料语速仍为 `1.0×`，下一次听力片段播放语速也不变

#### Scenario: Local voice change applies only locally and slider preview rate affects next utterance immediately
- **WHEN** 用户先在本地模式选择某本地系统音色，再切换到在线神经语音模式用非默认语速播放一句未缓存文本，随后切回本地模式并在设置页把语速滑块拖到 `0.8×` 立即点试听
- **THEN** 在线合成的请求音色为在线音色而非本地系统音色 ID，缓存 MP3 仍按单次语速播放且合成固定 `1.0` 中性速度
- **AND** 切回本地后仍使用原选本地音色，试听句立即按 `0.8×` 发声而不需要重启或等待写库完成

### Requirement: Local speech availability backoff cache, graceful notices, and clean shutdown
系统 SHALL 缓存本地语音可用性与音色目录：可用结果持续复用直到显式刷新、音色变更事件或发声异常失效；不可用负向结果默认缓存 `30` 秒冷却，冷却内的隐式朗读或界面刷新 MUST 直接按缓存不可用状态给出非致命中文指引而不重复发起新的系统语音连接或拉起进程，显式刷新或主动切回本地模式 SHALL 绕过负缓存立即重探；无英文音色或语音不可用提示文案 MUST 保持可操作的安装语音包/切换在线语音指引，提示与高亮只被当前最新有效朗读序号的事件更新，迟到的旧失败不得覆盖新成功状态；释放应用状态或退出程序时 MUST 停止发声并让后台工作线程在线程内完成引擎释放与底层语音连接回收，不在 UI 线程长时间等待线程关闭，不使用不安全代码块或跨线程裸指针强转。

#### Scenario: Negative availability cache prevents reconnect storm and explicit refresh bypasses it
- **WHEN** 系统语音服务不可用导致首次探测失败后，在 `30` 秒内连续触发 `15` 次本地朗读与多次设置页渲染，随后用户主动切换到本地模式或触发刷新音色
- **THEN** 冷却期内的 `15` 次朗读不再反复发起新的超时连接或重复拉起语音守护进程，界面给出稳定非致命不可用提示且不反复堆叠新横幅/toast
- **AND** 显式刷新或主动切回本地模式立即在后台重新探测，若服务已恢复则更新音色列表并允许正常发声

#### Scenario: Online fallback also failing locally reports combined notice without losing online cooldown
- **WHEN** 在线神经语音因网络失败回退本地，本机同时也无可用本地语音或缺少英文音色包
- **THEN** 界面立即给出不含原始接口错误 JSON 的在线回退原因提示，并在确认本地也不可用后补充说明本地语音同样不可用，全程不崩溃且只保留同一条更新后的提示/toast
- **AND** 在线回退冷却规则与既有本地缓存命中优先规则不受影响，后续冷却期内的朗读仍直接尝试本地语音

#### Scenario: Dropping app state while speaking or probing leaves no stuck thread or zombie playback
- **WHEN** 本地 TTS 正在发声或后台正在执行系统语音探测时释放/关闭应用状态实例
- **THEN** 应用释放过程立即返回而不无限期阻塞等待语音服务响应，后台工作线程在收到关闭信号或命令通道断开后退出循环、停止发声并在工作线程内释放本地语音引擎
- **AND** 后续即便底层探测返回也不再有该实例的朗读在扬声器发声
