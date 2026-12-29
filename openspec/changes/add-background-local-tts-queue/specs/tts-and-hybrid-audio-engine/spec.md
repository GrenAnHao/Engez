# Spec Delta

## ADDED Requirements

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
