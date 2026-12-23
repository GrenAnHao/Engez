# Tasks

## 1. Phase 0 — Schema v2, Domain Models & Bundled Offline Assets

- [x] 1.1 Add `crates/core/src/{profile,lexicon,curriculum,session}.rs` implementing `LearnerGoal`, `CefrLevel`, `TtsMode`, `LearnerProfile`, `StageProfile`, `PlacementEngine`, `WordFamiliarity`, `tokenize_for_reading`, `lemmatize_candidates`, `estimate_vocab_size`, `Wordbook`, `CurriculumUnit`, `Exercise`, `RoleplayScenario`, and `GuidedSession`; verify `cargo test -p english-core` passes covering placement step-up/step-down, inflection lemmatization, stage-profile defaults (A1–C1), and guided session step sequencing.
- [x] 1.2 Upgrade `crates/storage/src/schema.rs` to `SCHEMA_VERSION = 2` with `PRAGMA user_version`, automatic one-time `english-studio.db.v1.bak` backup hook on v1→v2 upgrade, and the 9 additive v2 tables (`learner_profile`, `lexicon_entries`, `user_word_states`, `wordbooks`, `wordbook_words`, `curriculum_units`, `unit_progress`, `dialogue_sessions`, `dialogue_turns`); verify `cargo test -p english-storage` tests fresh v2 creation, idempotent re-migration, and lossless v1→v2 data preservation.
- [x] 1.3 Add `assets/lexicon/core_lexicon.json` (core A1–C1 English-Chinese entries with phonetic, POS, zh meaning, CEFR, frequency rank, and example sentences) and `assets/curriculum/{wordbooks,units,roleplay_scenarios,placement_bank}.json` (6 graded wordbooks, ≥15 rich A1–C1 thematic units covering all 5 goals, ≥30 roleplay scenarios, and adaptive placement bank); verify a schema-validation test parses every JSON file into `english-core` types without errors or missing references.
- [x] 1.4 Implement idempotent startup seeders in `english-storage` for lexicon, wordbooks, curriculum units, and roleplay scenarios, and extend `DatabaseExport` to emit `schema_version: 2` with all v1 and v2 tables (excluding secrets); verify integration tests confirm repeated seeding never duplicates rows or resets user progress and export JSON round-trips cleanly.

## 2. Phase 1 — Offline Lexicon, External ECDICT & LingQ Word-State Engine

- [x] 2.1 Implement `Storage` methods for `learner_profile` CRUD, `lexicon_entries` lookup (exact + `lemmatize_candidates` fallback), `user_word_states` batch read/upsert, `wordbooks` listing/enrollment/daily new-word batch query, `curriculum_units` listing/insert/progress upsert, and `dialogue_sessions`/`dialogue_turns` persistence; verify each new public method has at least one temp-file SQLite integration test in `crates/storage/tests/`.
- [x] 2.2 Implement optional read-only external `ecdict.sqlite` (`stardict` schema) attachment and validation in `english-storage`, querying it as fallback after `lexicon_entries`; verify integration tests cover valid mock `stardict` lookup, missing/invalid schema rejection, and safe fallback when detached.
- [x] 2.3 Verify `cargo test -p english-core -p english-storage` passes with zero warnings and zero UI crate dependencies.

## 3. Phase 2 — Hybrid TTS & Audio Engine

- [x] 3.1 Implement `TtsEngine` in `crates/audio` wrapping `rune::Speech` with English voice enumeration, auto-selection, `0.5×–1.5×` rate mapping, multi-line queue playback, stop control, and word/sentence boundary event polling (`FakeSpeech` compatible); verify `cargo test -p english-audio` tests voice discovery, rate clamping, queue advancement, boundary events, and missing-voice error handling.
- [x] 3.2 Implement `HybridAudioPlayer` in `crates/audio` coordinating cached audio file playback (via existing `AudioController`) and offline `TtsEngine` fallback without unexpected autoplay; verify unit tests cover cache-hit file path dispatch, fallback to `TtsEngine` when cache file is absent, and existing MP3/WAV segment/recording tests stay green.
- [x] 3.3 Add `synthesize_speech_openai` (OpenAI-compatible `/v1/audio/speech`) and deterministic SHA-256 cache-key helpers (adding pure-Rust `sha2` dependency) in `crates/ai`, plus an optional feature-gated `edge-tts` module; verify mock HTTP tests confirm MP3 bytes returned, cache key stability across normalized inputs, and structured retryable errors on timeout/HTTP failure.

## 4. Phase 3 — AI Lesson Generator, Multi-Turn Roleplay Coach & In-App Config

- [x] 4.1 Add `AiClient::generate_custom_unit`, `AiClient::reply_roleplay`, and `AiClient::test_connection` in `crates/ai` with strict JSON validation, CEFR/known-words/mistakes prompt injection, and expression/grammar-only feedback (no phoneme scoring); verify mock HTTP integration tests cover valid responses, fenced JSON, HTTP errors, invalid JSON, and timeouts.
- [x] 4.2 Extend `AiConfig` with `load_with_sources` (reporting `Env` / `File` / `Default` precedence per field) and `save_to_file` updating `<data_dir>/config.toml` safely without writing secrets to SQLite; verify unit tests cover TOML round-trip, partial section preservation, and env-var override detection.
- [x] 4.3 Verify `cargo test -p english-ai` passes with zero warnings.

## 5. Phase 4 — Onboarding, 4-Tab Shell, Guided 15-Min Session & Unit Roadmap

- [x] 5.1 Refactor `crates/app` `AppState`, `events.rs`, and startup flow to load v2 snapshot + seed offline assets + `config.toml` asynchronously via `spawn_blocking`, routing users without completed profile to `Onboarding` (while preserving existing v1 records with a reassuring banner). Verify `cargo test -p english-app` covers clean v2 startup and v1→v2 upgrade routing.
- [x] 5.2 Build `Onboarding` view (goals multi-select, A1–C1 self-select OR 10-question adaptive placement test with TTS audio button, daily minutes) auto-enrolling a matching wordbook and curriculum track; verify headless UI interaction tests complete both self-select and adaptive-test flows and persist `learner_profile`.
- [x] 5.3 Refactor `crates/app/src/views/mod.rs` to the 4-item primary sidebar navigation (`学习`, `专项练`, `词库与错题`, `成长与设置`) using `DensityProfile::Standard`, `Menu::bordered(false)`, `ScrollArea`, and custom Windows 11 titlebar chrome, and implement the `学习` home screen (CEFR badge, estimated vocab, daily progress, streak, primary「继续今日学习」CTA, visual unit roadmap, and「AI 一句话定制课」prompt card). Verify `shell_smoke` renders every route cleanly with zero duplicate keys or warnings.
- [x] 5.4 Implement the distraction-free `GuidedSession` immersive view sequencing `WarmupReview` (skipped gracefully when 0 due) → `UnitListenRead` → `UnitVocab` → `UnitDrill` → `UnitSpeaking` → `Summary` with persisted `unit_progress` and next-unit unlock; verify end-to-end integration test completes a Day-1 session (A1 & B1) and unlocks the next unit.

## 6. Phase 5 — Four Zero-Setup Practice Modes & Unified Library

- [x] 6.1 Implement `专项练 → 背词书` view with wordbook switcher, daily new-word batch, TTS pronunciation, `认识` (`Known`) and `加入复习` (`Learning` + deduplicated FSRS `word` card) actions; verify integration test exercises wordbook selection, daily progression, and FSRS card creation.
- [x] 6.2 Implement `专项练 → 分级精读` with LingQ-style clickable tokenized paragraphs (`New` blue / `Learning` amber / `Known`/`Ignored` plain), instant offline lookup `Popover` (phonetic, POS, meaning, CEFR, TTS, state toggles,「加入复习」, optional「AI 语境深解」), bilingual toggle per stage profile, and secondary「我的素材」tab retaining v1 article paste/import; verify integration tests confirm token clicks resolve inflected words offline, state syncs across lessons, and cards are created cleanly.
- [x] 6.3 Implement `专项练 → 阶梯精听` over built-in units (stage-adapted Choice / Cloze / Dictation / Shadowing, `0.5×–1.5×` speed slider, line loop, hybrid TTS/cached audio playback with active-line highlight, dictation error → `listening` card) plus secondary「我的素材」MP3/SRT import; verify integration tests cover A1 choice/cloze mode, B2 dictation → `listening` card, and TTS fallback when offline.
- [x] 6.4 Implement `专项练 → 情景口语` with 30+ built-in scenarios, multi-turn AI roleplay (voice via recording+ASR or text input, coach reply + translation, natural rewrite, up to 3 expression/grammar issues, tiered next-turn hints, one-click save to `mistakes` & `speaking` card), and full offline shadowing fallback without API key; verify integration tests cover mocked multi-turn AI exchange and no-key offline shadowing.
- [x] 6.5 Implement unified `词库与错题` view combining word familiarity filters (`陌生 / 学习中 / 已掌握`), saved items/cards with annotation editing & manual card creation, and unresolved mistakes list with one-click「消灭错题」review queue; verify integration test filters by state, resolves a mistake, and launches mistake-targeted practice.

## 7. Phase 6 — Growth Dashboard, In-App Settings & End-to-End Verification

- [x] 7.1 Implement `成长与设置` view displaying vocab/CEFR growth, 4-skill activity metrics, review counts, mistake type breakdown, and streak alongside full in-app controls: placement re-test, CEFR switch, daily target, active wordbook, external `ecdict.sqlite` `FilePicker` with validation feedback, AI/ASR/`whisper.cpp` fields with env-override badges and「保存并测试连接」, TTS mode (`local` / `openai` / `edge`) + voice selector + preview button, and v2 JSON export; verify tests cover config persistence, env-override indicator, and JSON export excluding secrets.
- [x] 7.2 Run `cargo test --workspace` and `cargo build -p english-app --bin english-studio` (`$env:CARGO_TARGET_DIR='E:\cargo-target-engez'`) and verify all tests pass with 0 warnings.
- [x] 7.3 Perform real desktop window visual verification via `cua-driver` (`2042×1290` Standard density, isolated `--data-dir`) across Onboarding, 10-question placement test, `学习` roadmap (A1 & B1), `GuidedSession`, `背词书`, `分级精读` (word highlight & lookup popover), `阶梯精听`, `情景口语`, `词库与错题`, and `成长与设置`; visually inspect screenshots for clipping/alignment/scrollbars, close all test windows (`0 window(s)`), and summarize verification results plus any untested online API/mic boundaries.

## Workflow follow-up

- After user review and approval of `english-studio-v2` planning artifacts, run `/opsx-apply` to execute Phases 0–6 sequentially.
- Once implemented and verified, run `/opsx-archive` to archive `english-studio-v2` and sync main specs under `openspec/specs/`.
