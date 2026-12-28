# ai-lesson-generator-and-roleplay-coach Specification

## Purpose
Extends the desktop app with on-demand AI generation of level-matched `i+1` lessons, multi-turn situational roleplay coaching with expression/grammar feedback, in-app credential management with connectivity testing, and clean offline fallback when no API key is configured.

## Requirements

### Requirement: On-demand AI custom lesson generation
When an AI API key is configured, the system SHALL generate a structured `i+1` micro-lesson unit tailored to the learner's topic prompt, CEFR level, learning goals, known vocabulary sample, and recent unresolved mistakes, and persist it into the local curriculum library.

#### Scenario: Generating a custom lesson from a one-line prompt
- **WHEN** a `B1` learner enters "product launch standup" and clicks "生成今日定制课"
- **THEN** the system requests strict JSON output with bilingual lines, key expressions, stage-matched drills, and speaking prompts, validates the schema, persists it with origin `ai_generated`, and opens it for study

#### Scenario: Invalid or unreachable AI response surfaces retryable error
- **WHEN** the AI endpoint times out, returns HTTP error, or produces invalid JSON
- **THEN** the system returns a structured retryable error without saving corrupt unit data or blocking the UI thread

### Requirement: Multi-turn AI situational roleplay coach
The system SHALL support multi-turn conversational roleplay across built-in and custom scenarios, returning the coach's reply, Chinese translation, a more natural rewrite of the learner's utterance, structured expression/grammar issues (without phoneme scoring), and level-appropriate next-turn hints.

#### Scenario: Completing a roleplay turn and capturing corrections
- **WHEN** a learner submits a spoken (transcribed) or typed turn during a roleplay session
- **THEN** the system persists both turns, displays the coach reply, translation, natural rewrite, and up to 3 expression/grammar issues, and lets the learner save selected issues to the mistakes notebook and FSRS speaking queue

#### Scenario: Roleplay without API key offers offline fallback
- **WHEN** a learner opens Situational Speaking without an AI API key configured
- **THEN** the system displays an actionable prompt linking to Settings while keeping all bundled scenario lines, offline TTS demo playback, and local recording/shadowing usable

### Requirement: In-app AI and ASR configuration with connection test
The system SHALL allow learners to view and edit AI base URL, model, API key, Whisper model, and optional local `whisper.cpp` paths inside Settings, persist them to local `config.toml` (never SQLite), preserve environment-variable precedence, and test live connectivity from Settings.

#### Scenario: Saving configuration persists securely outside SQLite
- **WHEN** a learner enters AI settings and clicks "保存并测试连接"
- **THEN** the system writes the configuration to `<data_dir>/config.toml`, performs a live connectivity check with timeout, shows pass/fail latency feedback, and keeps secrets out of the SQLite database and JSON exports

#### Scenario: Environment variable overrides show read-only indicator
- **WHEN** an AI credential or base URL is provided via environment variable
- **THEN** Settings indicates that the active value is overridden by the environment variable instead of silently pretending the file value took effect
