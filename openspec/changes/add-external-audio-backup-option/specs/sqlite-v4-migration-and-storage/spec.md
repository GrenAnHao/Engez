# Spec Delta

## MODIFIED Requirements

### Requirement: Full ZIP backup with personal audio and safe non-overwriting restore
系统 SHALL 提供含音频的完整 ZIP 备份导出与恢复：默认关闭外部音频副本开关时，ZIP 仅含净化后的 `backup.json` 与扁平 `audio/<filename>` 普通文件条目，布局与旧版完全一致；开启开关且确有外部文件打包时，ZIP 额外允许含扁平 `external_audio/<单段安全文件名>` 普通文件条目及 `backup.json` 内的可选对照清单。恢复审查 MUST 拒绝 zip-slip、绝对路径、反斜杠、盘符冒号、`..`、非 UTF-8 名、`external_audio/` 下的子目录/嵌套或目录条目、符号链接、重名与 `backup.json` 以外的非白名单文件（延续 `zip 9` 条目一致性校验），校验 JSON、各音频单文件与总字节预算、外部音频独立预算与数量上限、清单版本与双向一致性，并在写库前做一次 `.pre-import.bak` 快照。同名本地音频与已存在的恢复目标 MUST 跳过不覆盖，新音频经 `.import-<uuid>.tmp` 临时文件 `rename` 落盘后再单事务合并数据库。

#### Scenario: Full ZIP round-trip restores both records and audio files on another directory
- **WHEN** 在机器目录 A 导出含个人录音的完整 ZIP 备份，并在一个没有这些音频文件的全新目录 B（指向其自身 `user_dir`）导入该 ZIP
- **THEN** 目录 B 的 `<user_dir_B>/audio/` 出现对应的录音/音频文件，导出的相对引用在新目录下解析为真实存在的绝对文件且能播放，个人记录、错题、进度与跟读历史一并恢复

#### Scenario: Restore ZIP never overwrites existing local audio and skips zip-slip archives
- **WHEN** 目标目录 `audio/<name>` 已存在一个本地同名文件（内容与 ZIP 内不同），导入包含该条目的 ZIP；另有一个包含 `../escape.txt` 条目的恶意 ZIP 尝试导入
- **THEN** 第一个导入完成后本地同名原文件字节内容保持不变且报告了跳过数量；第二个恶意 ZIP 被直接拒绝，数据库与 `user_dir` 父目录外均未产生或修改任何文件

#### Scenario: Default-off export layout is identical to legacy ZIP layout
- **WHEN** 数据库同时含有位于 `<user_dir>/audio` 的录音与位于外部目录的原始音频，在外部音频副本开关关闭（默认）时导出完整 ZIP
- **THEN** ZIP 内条目名集合只包含一个 `backup.json` 与扁平 `audio/<filename>`，不含任何 `external_audio` 条目，`backup.json` 顶层不含 `external_audio` 键且 `schema_version` 为当前版本 `6`

#### Scenario: Non-compliant external_audio entries or budgets are rejected before snapshot and writes
- **WHEN** 分别导入包含以下内容的 ZIP：`external_audio/sub/x.mp3`（嵌套）、`external_audio/../x.mp3`、`external_audio\evil.mp3`（反斜杠）、`external_audio/` 下的目录条目、Unix 模式构造的符号链接 `external_audio/link.mp3`、重名 `external_audio/a.mp3`、超过外部单文件/外部总量/外部数量/总音频预算的外部条目，或含未在 `backup.json` 清单声明的外部条目
- **THEN** 每个 ZIP 都在生成或替换 `.pre-import.bak` 之前返回备份无效错误，数据库内容不变、`<user_dir>/audio` 未新增或修改文件，也不残留 `.import-*.tmp` 临时文件

#### Scenario: Malformed or mismatched external manifest is rejected atomically
- **WHEN** 导入的 ZIP 含合规命名的 `external_audio/0001-a.mp3` 但 `backup.json` 缺少清单、`version` 不为 1、清单未列出该条目、清单指向 ZIP 中不存在的 `external_audio` 条目、`refs` 为空或引用了 `backup.json` 中不存在的记录 ID、或同一 `(field, id)` 被映射两次
- **THEN** 导入在写 `.pre-import.bak` 与落盘前整体拒绝并返回备份无效错误，数据库与磁盘均无任何变化

### Requirement: Backup export strips machine absolute paths and non-portable references
个人数据备份导出（独立 JSON 导出，以及 ZIP 内 `backup.json`）中的用户音频引用 MUST 为相对 `"audio/..."`；未随包恢复映射的非便携外部文件或缓存绝对引用 MUST 在行内字段置 `None`（非空字符串列置 `""`），`source_uri` 与 `external_ecdict_path` 等本机绝对路径字段 MUST 清空。即使开启外部音频副本打包，对照清单也只记录 ZIP 内部条目名与记录 ID/字段标识，导出内容与清单 MUST NOT 含 AI Key 或任何原外部文件、用户目录或数据目录的机器绝对路径。

#### Scenario: Export JSON contains relative audio refs and zero machine paths
- **WHEN** 用户拥有位于 `<user_dir>/audio` 的个人录音、位于外部的原始导入音频路径、TTS 缓存参考路径、本地 `source_uri` 文件路径和已设置的外部词典路径，执行 `export_user_data_json`
- **THEN** JSON 中个人录音引用均为 `"audio/<file>"`，外部文件/缓存引用与 `source_uri` 绝对路径和 `external_ecdict_path` 均为 `None` 或 `""`，且整个 JSON 字符串不包含当前 `user_dir` 或 `data_dir` 的绝对路径前缀，也不含 `api_key`

#### Scenario: External-audio-enabled ZIP backup.json and manifest contain zero machine absolute paths
- **WHEN** 开启外部音频副本开关后导出含外部原始音频（路径含中文、空格或反斜杠目录）的完整 ZIP，读取 ZIP 内 `backup.json` 文本检查
- **THEN** `backup.json` 及其中的 `external_audio` 对照清单不包含外部原文件绝对路径、`<user_dir>` 或 `<data_dir>` 绝对路径前缀（原始字符串、转义反斜杠与正斜杠形式均不出现），不含 `api_key` 与 `external_ecdict_path` 值，且对应行内外部音频字段仍为 `None` 或 `""`

## ADDED Requirements

### Requirement: Optional external audio bundling is read-only and budgeted
开启「包含引用的外部音频副本」后导出完整 ZIP 时，系统 SHALL 只读复制数据库材料音频、口语会话音频、对话轮次音频、跟读个人录音与听力卡引用所指向但不在 `<user_dir>/audio` 直接目录下的外部普通文件到扁平 `external_audio/<序号>-<安全扁平名>` 条目：绝不移动、修改或删除原文件，不跟随或打包符号链接与特殊文件；同一源文件被多处引用只打包一次并绑定全部目标引用，同名不同内容文件以不同条目名共存。条目名 MUST 为安全单段 ASCII 名（不含 `/`、`\`、`:`、`..` 或控制字符）。导出侧 MUST 对超单文件/外部总预算/数量/总音频预算、缺失或不可读的外部文件跳过打包并在结果中报告跳过数量，不中断其余备份导出。

#### Scenario: Same basename external files never overwrite and shared file deduplicates
- **WHEN** 数据库引用外部目录 A 的 `lesson.mp3`（内容 X，同时被一条材料和一张听力卡引用）、外部目录 B 的同名 `lesson.mp3`（内容 Y）以及一个指向内容 X 文件的符号链接路径，开启开关导出 ZIP
- **THEN** ZIP 中只为内容 X 与内容 Y 各生成一个不同名的 `external_audio/` 普通文件条目（序号前缀不同互不覆盖），内容 X 的条目在清单中同时绑定材料与听力卡两条引用，符号链接源被跳过并计入跳过数量，且目录 A/B 中原始文件的内容、修改时间与存在性均保持不变

#### Scenario: Non-UTF8 or special-character source names become safe ASCII entries
- **WHEN** 外部被引用文件的名字包含非 UTF-8 字节（Unix）或 `..`、空格、中文、引号、`#` 等特殊字符，开启开关导出 ZIP
- **THEN** 对应 ZIP 条目名为合法 UTF-8 且为 `external_audio/` 加单段安全 ASCII 文件名（仅字母数字、`_`、`-`、`.`，无 `..` 与路径分隔符），导入该 ZIP 时静态白名单审查通过

### Requirement: Restored external audio uses owned UUID files and transactional mapping
恢复含外部副本与合规清单的 ZIP 时，系统 SHALL 在 `.pre-import.bak` 快照成功后把外部副本写入 `<user_dir>/audio/` 下以 36 位连字符 UUID 为主文件名（`<uuid>.<安全扩展名>`）的非符号链接普通文件（与既有受管个人音频文件回收白名单规则一致），绝不覆盖已有文件（同内容同名文件可复用并计入跳过）。随后 MUST 在合并数据库的同一事务内只把清单绑定的记录字段映射为对应的相对 `"audio/<落盘文件名>"` 引用，并继续遵守既有时间戳防旧备份回滚、本机有效音频保护与孤立记录跳过规则；未在清单中绑定的本地已有行与其它未映射引用 MUST NOT 被改动。日后删除记录时这些恢复文件与普通受管个人音频遵循完全相同的引用检查与文件回收规则。

#### Scenario: Cross-machine restore materializes external audio and rewires material and card references
- **WHEN** 机器 A 上某外部原始文件同时被一条材料与一张听力卡的 `front` 引用，开启开关导出 ZIP 后在与 A 外部路径不存在或不同的机器目录 B（全新 `user_dir`）导入
- **THEN** 目录 B 的 `<user_dir_B>/audio/` 中出现一个（而非两个）36 位 UUID 命名的普通音频文件且字节与源文件一致，恢复后的该材料与听力卡读回的 `audio_path` 均解析到该真实存在文件，`backup.json` 与 SQLite 中存储为 `audio/<文件名>` 相对形式，原外部文件未被复制到目录 B 的原机器路径

#### Scenario: Timestamp conflict and unreferenced local rows keep their local audio paths
- **WHEN** 目录 B 本地已有一条同 ID 但 `updated_at` 比备份更新的材料（`audio_path` 指向存在的本机文件 M）以及另一条不在清单中的本地材料（`audio_path` 指向存在的外部文件 L），导入携带旧时间戳与外部副本映射的较旧 ZIP
- **THEN** 导入成功后材料 1 因本地 `updated_at` 较新不被旧备份行覆盖，其 `audio_path` 仍指向 M；不在清单中的材料 2 的 `audio_path` 保持 L 不变，新插入或按时间戳允许更新的清单绑定行才指向恢复的 `audio/<UUID>.<ext>` 文件

#### Scenario: Restored external audio obeys shared-reference reclamation on later deletion
- **WHEN** 在外部副本恢复后，某恢复的 `<user_dir>/audio/<uuid>.mp3` 同时被恢复的材料与一张听力卡引用，用户先删除该材料、随后再删除引用它的最后一张卡片
- **THEN** 删除材料时因听力卡仍引用该文件而保留磁盘文件，删除最后一张引用卡片后该文件位于 `audio/` 且为 UUID 命名且不再被引用而被正常回收；源机器原始外部文件（若在本机）始终不被删除

### Requirement: Legacy and new version backup compatibility matrix
默认关闭外部音频副本时导出的 ZIP 与 `backup.json` MUST 可被旧版与新版双向无缝导入导出。开启开关并实际打包了外部副本的 ZIP 在 `schema_version` 仍为当前 `6` 且含可选清单字段的情况下：新版导入器 SHALL 完整恢复外部音频与映射；旧版 ZIP 导入器因只接受 `backup.json` 与 `audio/<filename>` 会在静态审查阶段以「非预期的文件条目」错误拒绝 `external_audio/...`，拒绝发生在生成 `.pre-import.bak` 和任何数据库/磁盘修改之前（不半恢复）。若单独提取该 ZIP 的 `backup.json` 给旧版 JSON 导入器，旧版忽略未知顶层清单字段并按既有剥离语义导入记录。

#### Scenario: Switch-off ZIP passes legacy whitelist and legacy strict JSON shape
- **WHEN** 使用默认关闭开关导出含受管个人录音与外部引用的 ZIP，用仅允许 `backup.json` 和单段 `audio/<filename>` 的旧版白名单规则以及不含 `external_audio` 字段且拒绝未知字段的旧版 JSON 结构镜像校验其内容与条目名
- **THEN** ZIP 全部条目名通过旧版白名单，`backup.json` 反序列化到拒绝未知字段的旧版结构不报错且 `schema_version` 等于旧版支持的当前版本 `6`

#### Scenario: External-enabled ZIP is rejected cleanly by legacy ZIP rules and ignored field in legacy JSON
- **WHEN** 用模拟旧版白名单（仅 `backup.json` 与 `audio/<filename>`）审查一份开关开启后实际包含外部副本的 ZIP，并将其中 `backup.json` 解析到不含 `external_audio` 字段（但未启用拒绝未知字段）的旧版 JSON 结构
- **THEN** 旧版 ZIP 白名单在第一个 `external_audio/...` 条目处即判定为非预期文件条目而失败（对应旧版在快照与写库前返回错误），而单独解析 `backup.json` 到旧版结构成功、忽略清单键且外部音频引用为 `None` 或 `""`
