/// SQLite schema version 7: keeps all 20 tables from v6 (including the 18-column `learner_profile`)
/// and adds the independent `study_active_days` table (21 business tables total) to persist real
/// foreground active study milliseconds per local study day (`YYYY-MM-DD`).
pub const SCHEMA_VERSION: u32 = 7;

pub const MIGRATION_SQL_V1: &str = r#"
CREATE TABLE IF NOT EXISTS materials (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  source_type TEXT NOT NULL CHECK(source_type IN ('article','audio','video','topic')),
  source_uri TEXT,
  raw_text TEXT,
  audio_path TEXT,
  duration_ms INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS segments (
  id TEXT PRIMARY KEY,
  material_id TEXT NOT NULL REFERENCES materials(id) ON DELETE CASCADE,
  idx INTEGER NOT NULL,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  text TEXT NOT NULL,
  translation TEXT,
  UNIQUE(material_id, idx)
);

CREATE TABLE IF NOT EXISTS items (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('word','sentence','listening_clip','speaking_prompt')),
  text TEXT NOT NULL,
  translation TEXT,
  note TEXT,
  source_material_id TEXT REFERENCES materials(id) ON DELETE SET NULL,
  source_segment_id TEXT REFERENCES segments(id) ON DELETE SET NULL,
  tags TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS cards (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  card_type TEXT NOT NULL CHECK(card_type IN ('word','sentence','listening','speaking')),
  front TEXT NOT NULL,
  back TEXT NOT NULL,
  due INTEGER NOT NULL,
  stability REAL NOT NULL DEFAULT 0,
  difficulty REAL NOT NULL DEFAULT 0,
  reps INTEGER NOT NULL DEFAULT 0,
  lapses INTEGER NOT NULL DEFAULT 0,
  last_review INTEGER,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cards_due ON cards(due);

CREATE TABLE IF NOT EXISTS reviews (
  id TEXT PRIMARY KEY,
  card_id TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
  rating INTEGER NOT NULL CHECK(rating BETWEEN 1 AND 4),
  reviewed_at INTEGER NOT NULL,
  elapsed_ms INTEGER
);

CREATE TABLE IF NOT EXISTS mistakes (
  id TEXT PRIMARY KEY,
  original TEXT NOT NULL,
  corrected TEXT NOT NULL,
  error_type TEXT,
  source TEXT CHECK(source IN ('speaking','writing','listening')),
  material_id TEXT,
  created_at INTEGER NOT NULL,
  resolved INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS speaking_sessions (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  audio_path TEXT NOT NULL,
  transcript TEXT,
  feedback_json TEXT,
  created_at INTEGER NOT NULL
);
"#;

pub const MIGRATION_SQL_V2: &str = r#"
CREATE TABLE IF NOT EXISTS learner_profile (
  id INTEGER PRIMARY KEY CHECK(id = 1),
  goals_json TEXT NOT NULL,
  cefr_level TEXT NOT NULL CHECK(cefr_level IN ('A1','A2','B1','B2','C1')),
  daily_minutes INTEGER NOT NULL DEFAULT 20,
  active_wordbook_id TEXT,
  daily_new_words INTEGER NOT NULL DEFAULT 15,
  placement_vocab_est INTEGER,
  onboarding_completed INTEGER NOT NULL DEFAULT 0,
  tts_mode TEXT NOT NULL DEFAULT 'local' CHECK(tts_mode IN ('local','openai','edge')),
  tts_voice TEXT,
  tts_rate REAL NOT NULL DEFAULT 1.0,
  external_ecdict_path TEXT,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS lexicon_entries (
  lemma TEXT PRIMARY KEY,
  phonetic TEXT,
  pos TEXT,
  zh_meaning TEXT NOT NULL,
  en_brief TEXT,
  cefr TEXT CHECK(cefr IN ('A1','A2','B1','B2','C1')),
  freq_rank INTEGER,
  example_en TEXT,
  example_zh TEXT
);
CREATE INDEX IF NOT EXISTS idx_lexicon_cefr ON lexicon_entries(cefr, freq_rank);

CREATE TABLE IF NOT EXISTS user_word_states (
  lemma TEXT PRIMARY KEY,
  surface_sample TEXT,
  state TEXT NOT NULL CHECK(state IN ('new','learning','known','ignored')),
  seen_count INTEGER NOT NULL DEFAULT 0,
  lookup_count INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_word_states_state ON user_word_states(state);

CREATE TABLE IF NOT EXISTS wordbooks (
  id TEXT PRIMARY KEY,
  slug TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  description TEXT NOT NULL,
  cefr_range TEXT NOT NULL,
  goal_tag TEXT NOT NULL,
  word_count INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS wordbook_words (
  wordbook_id TEXT NOT NULL REFERENCES wordbooks(id) ON DELETE CASCADE,
  lemma TEXT NOT NULL,
  ord INTEGER NOT NULL,
  PRIMARY KEY (wordbook_id, lemma)
);

CREATE TABLE IF NOT EXISTS curriculum_units (
  id TEXT PRIMARY KEY,
  slug TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  cefr TEXT NOT NULL CHECK(cefr IN ('A1','A2','B1','B2','C1')),
  goal_tag TEXT NOT NULL,
  ord INTEGER NOT NULL,
  est_minutes INTEGER NOT NULL DEFAULT 12,
  origin TEXT NOT NULL CHECK(origin IN ('builtin','ai_generated')),
  summary TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_units_cefr ON curriculum_units(cefr, ord);

CREATE TABLE IF NOT EXISTS unit_progress (
  unit_id TEXT PRIMARY KEY REFERENCES curriculum_units(id) ON DELETE CASCADE,
  stage TEXT NOT NULL CHECK(stage IN ('not_started','in_progress','completed')),
  best_score INTEGER,
  last_step_idx INTEGER NOT NULL DEFAULT 0,
  completed_at INTEGER,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS dialogue_sessions (
  id TEXT PRIMARY KEY,
  scenario_id TEXT NOT NULL,
  scenario_title TEXT NOT NULL,
  cefr TEXT NOT NULL,
  mode TEXT NOT NULL CHECK(mode IN ('ai_roleplay','offline_shadow')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS dialogue_turns (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES dialogue_sessions(id) ON DELETE CASCADE,
  turn_idx INTEGER NOT NULL,
  role TEXT NOT NULL CHECK(role IN ('user','assistant')),
  text TEXT NOT NULL,
  translation TEXT,
  natural_rewrite TEXT,
  issues_json TEXT,
  hints_json TEXT,
  audio_path TEXT,
  created_at INTEGER NOT NULL,
  UNIQUE(session_id, turn_idx)
);
"#;

pub const MIGRATION_SQL_V3: &str = r#"
CREATE TABLE IF NOT EXISTS phoneme_progress (
  phoneme_id TEXT PRIMARY KEY,
  status TEXT NOT NULL DEFAULT 'unseen' CHECK(status IN ('unseen','learning','mastered')),
  play_count INTEGER NOT NULL DEFAULT 0,
  correct_count INTEGER NOT NULL DEFAULT 0,
  wrong_count INTEGER NOT NULL DEFAULT 0,
  last_practiced_at INTEGER
);

CREATE TABLE IF NOT EXISTS phoneme_confusion_stats (
  pair_key TEXT PRIMARY KEY,
  phoneme_a TEXT NOT NULL,
  phoneme_b TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  correct INTEGER NOT NULL DEFAULT 0,
  wrong INTEGER NOT NULL DEFAULT 0,
  streak INTEGER NOT NULL DEFAULT 0,
  last_practiced_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_phoneme_confusion_wrong
  ON phoneme_confusion_stats(wrong DESC, attempts DESC);

CREATE TABLE IF NOT EXISTS phonetics_diagnostics (
  id TEXT PRIMARY KEY,
  total_questions INTEGER NOT NULL,
  correct_count INTEGER NOT NULL,
  weak_packs_json TEXT NOT NULL,
  answers_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_phonetics_diag_created
  ON phonetics_diagnostics(created_at DESC);
"#;

pub const MISTAKES_REBUILD_SQL_V4: &str = r#"
CREATE TABLE mistakes_new (
  id TEXT PRIMARY KEY,
  original TEXT NOT NULL,
  corrected TEXT NOT NULL,
  error_type TEXT,
  source TEXT CHECK(source IN ('speaking','writing','listening','vocab','spelling','pronunciation','grammar')),
  material_id TEXT,
  created_at INTEGER NOT NULL,
  resolved INTEGER NOT NULL DEFAULT 0,
  error_tag TEXT,
  phoneme_pair_key TEXT,
  detail_json TEXT,
  occurrence_count INTEGER NOT NULL DEFAULT 1,
  correct_streak INTEGER NOT NULL DEFAULT 0,
  last_practiced_day TEXT,
  last_drill_kind TEXT,
  updated_at INTEGER NOT NULL DEFAULT 0
);
INSERT INTO mistakes_new (
  id, original, corrected, error_type, source, material_id, created_at, resolved,
  error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
  last_practiced_day, last_drill_kind, updated_at
)
SELECT
  id, original, corrected, error_type, source, material_id, created_at, resolved,
  NULL, NULL, NULL, 1,
  CASE WHEN resolved = 1 THEN 3 ELSE 0 END,
  NULL, NULL, created_at
FROM mistakes;
DROP TABLE mistakes;
ALTER TABLE mistakes_new RENAME TO mistakes;
CREATE INDEX IF NOT EXISTS idx_mistakes_resolved_updated ON mistakes(resolved, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_mistakes_source ON mistakes(source);
CREATE INDEX IF NOT EXISTS idx_mistakes_tag ON mistakes(error_tag);
"#;

pub const MISTAKES_INDEXES_SQL_V4: &str = r#"
CREATE INDEX IF NOT EXISTS idx_mistakes_resolved_updated ON mistakes(resolved, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_mistakes_source ON mistakes(source);
CREATE INDEX IF NOT EXISTS idx_mistakes_tag ON mistakes(error_tag);
"#;

pub const MIGRATION_SQL_V4: &str = r#"
CREATE TABLE IF NOT EXISTS shadowing_attempts (
  id TEXT PRIMARY KEY,
  source_kind TEXT NOT NULL CHECK(source_kind IN ('unit','roleplay','listening','mistake','custom')),
  target_text TEXT NOT NULL,
  ref_audio_path TEXT,
  ref_start_ms INTEGER,
  ref_end_ms INTEGER,
  user_audio_path TEXT NOT NULL,
  contour_score INTEGER,
  duration_ratio REAL,
  voiced_ratio REAL,
  transcript TEXT,
  missed_words_json TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_shadowing_created ON shadowing_attempts(created_at DESC);
"#;

/// Pure non-breaking secondary indexes maintained by the idempotent `migrate()` transaction.
pub const MIGRATION_SQL_SECONDARY_INDEXES: &str = r#"
CREATE INDEX IF NOT EXISTS idx_items_kind_text ON items(kind, text);
CREATE INDEX IF NOT EXISTS idx_cards_item_id ON cards(item_id);
CREATE INDEX IF NOT EXISTS idx_cards_reps_created_at ON cards(reps, created_at);
CREATE INDEX IF NOT EXISTS idx_reviews_card_id ON reviews(card_id);
CREATE INDEX IF NOT EXISTS idx_reviews_reviewed_at ON reviews(reviewed_at);
CREATE INDEX IF NOT EXISTS idx_speaking_sessions_item_id ON speaking_sessions(item_id);
CREATE INDEX IF NOT EXISTS idx_materials_audio_path ON materials(audio_path);
CREATE INDEX IF NOT EXISTS idx_speaking_sessions_audio_path ON speaking_sessions(audio_path);
CREATE INDEX IF NOT EXISTS idx_shadowing_attempts_user_audio_path ON shadowing_attempts(user_audio_path);
CREATE INDEX IF NOT EXISTS idx_dialogue_turns_audio_path ON dialogue_turns(audio_path);
"#;

pub const MIGRATION_SQL_V7: &str = r#"
CREATE TABLE IF NOT EXISTS study_active_days (
  study_day TEXT PRIMARY KEY,
  active_ms INTEGER NOT NULL DEFAULT 0 CHECK (active_ms >= 0),
  updated_at INTEGER NOT NULL
);
"#;

pub const MIGRATION_SQL: &str = MIGRATION_SQL_V1;
