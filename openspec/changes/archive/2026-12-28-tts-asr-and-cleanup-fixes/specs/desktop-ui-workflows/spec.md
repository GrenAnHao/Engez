# Spec Delta

## ADDED Requirements

### Requirement: Safe user-initiated deletion of materials, vocabulary items, cards, and shadowing attempts
界面 SHALL 提供以下删除入口：导入/收藏材料、词句库条目（连同其卡片）或单张复习卡片、跟读历史记录。删除操作 MUST 先经用户二次确认，在 `spawn_blocking` 后台任务中执行数据库删除，删除过程中不阻塞 UI，完成后通过 `AppEvent` 刷新列表、清理选中态与复习队列并给出结果提示。删除词条或单卡时 SQLite 外键级联删除其下属复习记录；删除材料时按既有契约级联删除字幕片段并将关联词条的 `source_material_id` 置空（保留已收藏词句与卡片）。删除记录后，仅当某音频文件位于当前用户数据目录的 `audio/` 目录内、文件名为应用生成的 UUID 命名格式、且不再被数据库任何材料/口语会话/跟读/对话/卡片引用时，才删除该磁盘文件；绝不删除用户目录外的原始文件、其它记录仍引用的共享文件、跟读参考音频或 TTS 缓存文件。删除失败时 MUST 展示可重试的非阻塞错误提示。

#### Scenario: Deleting imported material removes segments and reclaims unreferenced copied audio
- **WHEN** 用户在材料列表确认删除一条已复制到 `<user_dir>/audio/<uuid>.mp3` 的导入音频材料（无其他记录引用该音频）
- **THEN** 数据库中该 `material` 与其 `segments` 被删除，关联 `items` 保留且 `source_material_id` 变为 `NULL`，磁盘上对应的 `<user_dir>/audio/<uuid>.mp3` 被删除，UI 列表与选中态同步刷新

#### Scenario: Original user file outside app audio directory is never deleted
- **WHEN** 用户删除一条 `audio_path` 指向 `user_dir/audio/` 之外的原始文件（或文件名不符合应用 UUID 命名规范）的材料记录
- **THEN** 数据库记录被删除，但磁盘上的原始外部文件保持完好

#### Scenario: Shared or card-referenced audio survives material deletion
- **WHEN** 被删材料复制的音频文件仍被另一张未删除的 `listening` 复习卡 `front` 或另一条材料引用
- **THEN** 材料记录被删除，但该磁盘音频文件不被删除

#### Scenario: Deleting vocabulary item and single card cascades dependents
- **WHEN** 用户分别确认删除一个关联 2 张卡片（共若干 `reviews`）的词句条目，以及确认单独删除另一张卡片
- **THEN** 删除条目时其 `items`、下属 `cards` 与相关 `reviews` 均被删除，其他条目与卡片不受影响；单独删除卡片时仅该 `cards` 行及其 `reviews` 被删除且对应 `items` 保留；若当前正在复习的队列包含被删卡片，该卡从当前复习队列中移除

#### Scenario: Deleting shadowing attempt removes only its unreferenced user recording
- **WHEN** 用户在「跟读与语调」最近跟读记录中删除一条带有 `<user_dir>/audio/<uuid>.wav` 个人录音的跟读记录
- **THEN** 该 `shadowing_attempts` 行与其个人录音文件被删除（前提是无其他记录引用该录音），而 `ref_audio_path` 指向的参考音频或 TTS 缓存保持完好，列表项即时移除

#### Scenario: Non-blocking delete errors are retryable and preserve local UI state
- **WHEN** 后台删除任务因数据库锁定或 IO 错误失败
- **THEN** 界面不卡死，展示带重试入口的错误提示，未落库的内存数据不被静默清空
