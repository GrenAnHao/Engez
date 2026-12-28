# v2-desktop-ux-and-navigation Specification

## Purpose
Defines the learner-centered v2 desktop shell, four-item primary navigation, distraction-free guided session UX, LingQ-style clickable reading, stage-adaptive practice hubs, unified library/mistakes management, and in-app settings on top of `antd-rune`.

## Requirements

### Requirement: Four-item learner-centered desktop navigation
The desktop shell SHALL organize primary navigation into four top-level destinations (`学习`, `专项练`, `词库与错题`, `成长与设置`), plus full-focus `Onboarding` and `GuidedSession` views, using Standard desktop density, custom Windows caption chrome, borderless sidebar menu, and visible overlay scrollbars on overflowing panes.

#### Scenario: Returning learner lands directly on populated home screen
- **WHEN** a learner with a completed profile opens the application
- **THEN** the `学习` home screen displays CEFR level badge, estimated vocabulary count, daily progress, streak, a primary "继续今日学习" CTA, visual curriculum roadmap, and an "AI 一句话定制课" entry

#### Scenario: Entering guided session removes sidebar distractions
- **WHEN** the learner launches "继续今日学习"
- **THEN** the interface switches to a centered distraction-free session layout with step progress and an explicit exit control back to `学习`

### Requirement: Four zero-setup practice modes with optional user import
The `专项练` hub SHALL expose four ready-to-use practice modes (`背词书`, `分级精读`, `阶梯精听`, `情景口语`) powered by built-in content and offline TTS by default, while keeping custom article and MP3/SRT import available under a secondary "我的素材" entry.

#### Scenario: Clicking any word in graded reader opens lookup popover
- **WHEN** a learner clicks a highlighted word token inside `分级精读`
- **THEN** an inline popover displays phonetic symbol, part of speech, Chinese definition, CEFR level, pronunciation button, familiarity toggles (`认识` / `学习中` / `忽略`), "加入复习", and optional "AI 语境深解"

#### Scenario: Listening mode adapts drill controls by stage
- **WHEN** a learner opens `阶梯精听` on a built-in unit
- **THEN** the screen offers stage-appropriate exercises (choice, cloze, full dictation, shadowing) with speed slider (`0.5×–1.5×`), line loop toggle, and hybrid TTS/audio playback

### Requirement: Unified vocabulary library and mistake notebook
The `词库与错题` screen SHALL unify word familiarity browsing (`New` / `Learning` / `Known` / `Ignored`), saved items/cards, and unresolved mistakes with filters, annotation editing, manual card creation, and a one-click "消灭错题" review trigger.

#### Scenario: Filtering and launching targeted mistake review
- **WHEN** a learner filters `词库与错题` to unresolved mistakes and clicks "消灭错题"
- **THEN** the system queues targeted practice cards from unresolved mistakes without leaving the unified workflow

### Requirement: Growth dashboard and in-app settings hub
The `成长与设置` screen SHALL display vocabulary/CEFR growth, four-skill activity metrics, review counts, mistake type breakdown, and streak alongside in-app controls for placement re-testing, CEFR level, daily goal, active wordbook, external `ecdict.sqlite` attachment, AI/ASR credentials with live test, TTS engine/voice selection with preview, and JSON export.

#### Scenario: Non-blocking asynchronous UI during I/O and network operations
- **WHEN** database loading, external ECDICT attachment, TTS synthesis, or AI requests execute
- **THEN** the UI remains responsive with visible loading/progress/error states and never runs blocking SQLite or HTTP calls inside rendering closures

### Requirement: Settings backup hub offers JSON and full ZIP backups with unified restore
「成长与设置 → 本地数据分离与备份恢复」卡片 SHALL 同时提供「导出 JSON 备份」与「导出完整 ZIP（含个人音频）」两个导出入口（均通过保存文件对话框选择路径），并提供接受 `.json` 与 `.zip` 文件的统一恢复选择器（按文件扩展名分流到 JSON 恢复或 ZIP 恢复）。导出与恢复 MUST 在非阻塞后台任务中执行，期间展示可见加载状态；完成后展示结果详情（ZIP 恢复含新增与跳过音频文件数量）或可读错误提示，恢复成功后自动刷新全部学习快照，且备份文件不含 API Key、凭据或本机绝对路径。

#### Scenario: Settings renders both export modes and unified restore picker without blocking UI
- **WHEN** 学习者打开「成长与设置」的备份恢复卡片（浅色与深色主题）
- **THEN** 能看到 JSON 导出按钮、完整 ZIP（含音频）导出按钮与同时接受 JSON/ZIP 的恢复入口，卡片文字说明导入前自动创建 `.pre-import.bak` 快照；执行恢复时界面保持响应并显示加载提示
