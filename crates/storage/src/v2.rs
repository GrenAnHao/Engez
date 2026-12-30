use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;

use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, DialogueMode, DialogueRole, DialogueSession,
    DialogueTurn, ExamWordbookScope, ExamWordbookScopes, Item, ItemKind, LearnerGoal,
    LearnerProfile, LexiconEntry, TtsMode, UnitOrigin, UnitPayload, UnitProgress, UnitStage,
    UserWordState, WordFamiliarity, Wordbook, effective_exam_wordbook_scope, is_exam_wordbook_slug,
    lemmatize_candidates,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Result, StorageError};
use crate::seeds;
use crate::{Storage, parse_uuid};

/// Index lookup without an explicit `COLLATE`, so SQLite uses the column's declared collation
/// (`NOCASE` on official ECDICT, `BINARY` on `TEXT PRIMARY KEY` exports) instead of scanning.
/// Kept public so query-plan integration tests verify the exact SQL executed in production.
pub const STARDICT_LOOKUP_EXACT_SQL: &str = "SELECT word, phonetic, translation, definition, pos, frq FROM stardict WHERE word = ?1 LIMIT 1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordbookWord {
    pub wordbook_id: String,
    pub lemma: String,
    pub ord: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SeedReport {
    pub lexicon_inserted: usize,
    pub wordbooks_inserted: usize,
    pub wordbook_words_inserted: usize,
    pub wordbook_words_pruned: usize,
    pub units_inserted: usize,
    pub scenarios_available: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExamWordbookScopeReconcileItem {
    pub slug: String,
    pub scope: ExamWordbookScope,
    pub total: usize,
    pub inserted: usize,
    pub pruned: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WordbookProgress {
    pub wordbook_id: String,
    pub total: usize,
    pub known: usize,
    pub learning: usize,
    pub ignored: usize,
    pub remaining: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportBackupReport {
    pub materials: usize,
    pub segments: usize,
    pub items: usize,
    pub cards: usize,
    pub reviews: usize,
    pub mistakes: usize,
    pub speaking_sessions: usize,
    pub word_states: usize,
    pub unit_progress: usize,
    pub dialogue_sessions: usize,
    pub dialogue_turns: usize,
    pub ai_units: usize,
    pub profile_restored: bool,
    pub phoneme_progress: usize,
    pub phoneme_confusions: usize,
    pub phonetics_diagnostics: usize,
    pub shadowing_attempts: usize,
    pub study_active_days: usize,
}

impl ImportBackupReport {
    pub fn total_records(&self) -> usize {
        self.materials
            + self.segments
            + self.items
            + self.cards
            + self.reviews
            + self.mistakes
            + self.speaking_sessions
            + self.word_states
            + self.unit_progress
            + self.dialogue_sessions
            + self.dialogue_turns
            + self.ai_units
            + self.phoneme_progress
            + self.phoneme_confusions
            + self.phonetics_diagnostics
            + self.shadowing_attempts
            + self.study_active_days
            + usize::from(self.profile_restored)
    }

    pub fn summary_zh(&self) -> String {
        let mut parts = Vec::new();
        if self.cards > 0 {
            parts.push(format!("{} 张卡片", self.cards));
        }
        if self.reviews > 0 {
            parts.push(format!("{} 条复习记录", self.reviews));
        }
        if self.word_states > 0 {
            parts.push(format!("{} 个词态", self.word_states));
        }
        if self.unit_progress > 0 {
            parts.push(format!("{} 课进度", self.unit_progress));
        }
        if self.ai_units > 0 {
            parts.push(format!("{} 节定制课", self.ai_units));
        }
        if self.materials > 0 {
            parts.push(format!("{} 份材料", self.materials));
        }
        if self.mistakes > 0 {
            parts.push(format!("{} 条错题", self.mistakes));
        }
        if self.dialogue_sessions > 0 {
            parts.push(format!("{} 段情景对话", self.dialogue_sessions));
        }
        if self.shadowing_attempts > 0 {
            parts.push(format!("{} 条跟读记录", self.shadowing_attempts));
        }
        if self.study_active_days > 0 {
            parts.push(format!("{} 天活跃时长", self.study_active_days));
        }
        if self.profile_restored {
            parts.push("学习画像已恢复".to_owned());
        }
        if parts.is_empty() {
            "未包含可恢复的新记录".to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

impl Storage {
    /// Idempotently seeds bundled offline lexicon, wordbooks (using default Core 2,000 scope for
    /// exam wordbooks), curriculum units, and validates bundled roleplay scenarios. Never
    /// overwrites existing user progress or profile rows.
    pub fn seed_builtin_assets(&self, now_ms: i64) -> Result<SeedReport> {
        self.seed_builtin_assets_with_exam_scopes(now_ms, &ExamWordbookScopes::new())
    }

    /// Idempotently seeds bundled assets while reconciling the three exam wordbooks
    /// (`cet4-core`, `cet6-core`, `ky-core`) to the configured `exam_scopes` within the same
    /// transaction. Never overwrites or deletes `user_word_states`, `items`, `cards`, or `reviews`.
    pub fn seed_builtin_assets_with_exam_scopes(
        &self,
        now_ms: i64,
        exam_scopes: &ExamWordbookScopes,
    ) -> Result<SeedReport> {
        let lexicon = seeds::load_builtin_lexicon()?;
        let wordbooks = seeds::load_builtin_wordbooks()?;
        let units = seeds::load_builtin_units()?;
        let scenarios = seeds::load_builtin_scenarios()?;

        let mut report = SeedReport {
            scenarios_available: scenarios.len(),
            ..SeedReport::default()
        };

        let tx = self.conn.unchecked_transaction()?;

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO lexicon_entries
                 (lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, example_en, example_zh)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for entry in &lexicon {
                let inserted = stmt.execute(params![
                    entry.lemma.to_ascii_lowercase(),
                    entry.phonetic,
                    entry.pos,
                    entry.zh_meaning,
                    entry.en_brief,
                    entry.cefr.map(|c| c.as_str()),
                    entry.freq_rank,
                    entry.example_en,
                    entry.example_zh,
                ])?;
                report.lexicon_inserted += inserted;
            }
        }

        {
            tx.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS exam_scope_target_lemmas (
                     lemma TEXT PRIMARY KEY
                 ) WITHOUT ROWID;",
            )?;
            let mut wb_stmt = tx.prepare(
                "INSERT OR IGNORE INTO wordbooks
                 (id, slug, title, description, cefr_range, goal_tag, word_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let mut link_stmt = tx.prepare(
                "INSERT OR IGNORE INTO wordbook_words (wordbook_id, lemma, ord)
                 VALUES (?1, ?2, ?3)",
            )?;
            let mut tmp_insert_stmt = tx.prepare(
                "INSERT OR IGNORE INTO temp.exam_scope_target_lemmas (lemma) VALUES (?1)",
            )?;
            let mut prune_stmt = tx.prepare(
                "DELETE FROM wordbook_words
                 WHERE wordbook_id = ?1
                   AND lemma NOT IN (SELECT lemma FROM temp.exam_scope_target_lemmas)",
            )?;
            let mut count_update_stmt = tx.prepare(
                "UPDATE wordbooks SET word_count = ?2 WHERE id = ?1 AND word_count != ?2",
            )?;
            for wb in &wordbooks {
                let wb_id = &wb.slug;
                let is_exam = is_exam_wordbook_slug(&wb.slug);
                let scope = if is_exam {
                    effective_exam_wordbook_scope(exam_scopes, &wb.slug)
                } else {
                    ExamWordbookScope::Core
                };
                let expanded_lemmas = seeds::expanded_wordbook_lemmas_for_scope(wb, scope);
                let inserted = wb_stmt.execute(params![
                    wb_id,
                    wb.slug,
                    wb.title,
                    wb.description,
                    wb.cefr_range,
                    wb.goal_tag,
                    expanded_lemmas.len() as i32,
                ])?;
                report.wordbooks_inserted += inserted;

                if is_exam {
                    tx.execute("DELETE FROM temp.exam_scope_target_lemmas", [])?;
                }
                for (idx, lemma) in expanded_lemmas.iter().enumerate() {
                    let lower = lemma.to_ascii_lowercase();
                    let link_inserted = link_stmt.execute(params![wb_id, &lower, idx as i32])?;
                    report.wordbook_words_inserted += link_inserted;
                    if is_exam {
                        tmp_insert_stmt.execute(params![&lower])?;
                    }
                }
                if is_exam {
                    let pruned = prune_stmt.execute(params![wb_id])?;
                    report.wordbook_words_pruned += pruned;
                    tx.execute("DELETE FROM temp.exam_scope_target_lemmas", [])?;
                }
                let actual_count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM wordbook_words WHERE wordbook_id = ?1",
                    params![wb_id],
                    |row| row.get(0),
                )?;
                count_update_stmt.execute(params![wb_id, actual_count])?;
            }
        }

        {
            let mut unit_stmt = tx.prepare(
                "INSERT OR IGNORE INTO curriculum_units
                 (id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            // Targeted UPDATE preserves unit_progress rows (avoids ON DELETE CASCADE).
            let mut unit_update_stmt = tx.prepare(
                "UPDATE curriculum_units
                 SET title = ?2, summary = ?3, est_minutes = ?4, payload_json = ?5
                 WHERE id = ?1 AND origin = 'builtin' AND payload_json != ?5",
            )?;
            for u in &units {
                let payload_json = serde_json::to_string(&u.payload)?;
                let inserted = unit_stmt.execute(params![
                    u.slug,
                    u.slug,
                    u.title,
                    u.cefr.as_str(),
                    u.goal_tag,
                    u.ord,
                    u.est_minutes,
                    UnitOrigin::Builtin.as_str(),
                    u.summary,
                    payload_json,
                    now_ms,
                ])?;
                if inserted == 0 {
                    unit_update_stmt.execute(params![
                        u.slug,
                        u.title,
                        u.summary,
                        u.est_minutes,
                        payload_json,
                    ])?;
                }
                report.units_inserted += inserted;
            }
        }

        tx.commit()?;
        Ok(report)
    }

    /// Reconciles ONLY the three exam wordbooks (`cet4-core`, `cet6-core`, `ky-core`) in a single
    /// transaction according to `exam_scopes`. Inserts missing entries via `INSERT OR IGNORE`,
    /// prunes out-of-scope links for exam wordbooks via a `WITHOUT ROWID` temporary target table,
    /// and updates `wordbooks.word_count` to actual `COUNT(*)`. Non-exam wordbooks and user
    /// learning data (`user_word_states`, `items`, `cards`, `reviews`) are never touched.
    pub fn apply_exam_wordbook_scopes(
        &self,
        exam_scopes: &ExamWordbookScopes,
    ) -> Result<Vec<ExamWordbookScopeReconcileItem>> {
        let wordbooks = seeds::load_builtin_wordbooks()?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS exam_scope_target_lemmas (
                 lemma TEXT PRIMARY KEY
             ) WITHOUT ROWID;",
        )?;

        let mut results = Vec::new();
        {
            let mut wb_stmt = tx.prepare(
                "INSERT OR IGNORE INTO wordbooks
                 (id, slug, title, description, cefr_range, goal_tag, word_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let mut link_stmt = tx.prepare(
                "INSERT OR IGNORE INTO wordbook_words (wordbook_id, lemma, ord)
                 VALUES (?1, ?2, ?3)",
            )?;
            let mut tmp_insert_stmt = tx.prepare(
                "INSERT OR IGNORE INTO temp.exam_scope_target_lemmas (lemma) VALUES (?1)",
            )?;
            let mut prune_stmt = tx.prepare(
                "DELETE FROM wordbook_words
                 WHERE wordbook_id = ?1
                   AND lemma NOT IN (SELECT lemma FROM temp.exam_scope_target_lemmas)",
            )?;
            let mut count_update_stmt = tx.prepare(
                "UPDATE wordbooks SET word_count = ?2 WHERE id = ?1 AND word_count != ?2",
            )?;

            for wb in &wordbooks {
                if !is_exam_wordbook_slug(&wb.slug) {
                    continue;
                }
                let wb_id = &wb.slug;
                let scope = effective_exam_wordbook_scope(exam_scopes, &wb.slug);
                let expanded_lemmas = seeds::expanded_wordbook_lemmas_for_scope(wb, scope);
                wb_stmt.execute(params![
                    wb_id,
                    wb.slug,
                    wb.title,
                    wb.description,
                    wb.cefr_range,
                    wb.goal_tag,
                    expanded_lemmas.len() as i32,
                ])?;

                tx.execute("DELETE FROM temp.exam_scope_target_lemmas", [])?;
                let mut inserted = 0usize;
                for (idx, lemma) in expanded_lemmas.iter().enumerate() {
                    let lower = lemma.to_ascii_lowercase();
                    inserted += link_stmt.execute(params![wb_id, &lower, idx as i32])?;
                    tmp_insert_stmt.execute(params![&lower])?;
                }
                let pruned = prune_stmt.execute(params![wb_id])?;
                tx.execute("DELETE FROM temp.exam_scope_target_lemmas", [])?;

                let actual_count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM wordbook_words WHERE wordbook_id = ?1",
                    params![wb_id],
                    |row| row.get(0),
                )?;
                count_update_stmt.execute(params![wb_id, actual_count])?;

                results.push(ExamWordbookScopeReconcileItem {
                    slug: wb.slug.clone(),
                    scope,
                    total: actual_count.max(0) as usize,
                    inserted,
                    pruned,
                });
            }
        }

        tx.commit()?;
        Ok(results)
    }

    pub fn count_lexicon_entries(&self) -> Result<usize> {
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM lexicon_entries", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    /// Total distinct built-in dictionary coverage combining SQLite `lexicon_entries`
    /// and the lazily decompressed extended ECDICT core pack.
    pub fn total_builtin_lexicon_count(&self) -> Result<usize> {
        let ext = seeds::extended_lexicon();
        let mut stmt = self.conn.prepare("SELECT lemma FROM lexicon_entries")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let extras = rows
            .into_iter()
            .filter(|lemma| !ext.contains_key(&lemma.to_ascii_lowercase()))
            .count();
        Ok(ext.len() + extras)
    }

    pub fn get_learner_profile(&self) -> Result<Option<LearnerProfile>> {
        let mut stmt = self.conn.prepare(
            "SELECT goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                    placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                    external_ecdict_path, phonetics_onboarding_done, openai_tts_voice,
                    openai_tts_model, desired_retention, day_rollover_hour, listening_material_rate, updated_at
             FROM learner_profile WHERE id = 1",
        )?;
        stmt.query_row([], |row| Ok(map_learner_profile_raw(row)))
            .optional()?
            .map(parse_learner_profile)
            .transpose()
    }

    pub fn upsert_learner_profile(&self, profile: &LearnerProfile) -> Result<()> {
        let goals_json = serde_json::to_string(&profile.goals)?;
        self.conn.execute(
            "INSERT INTO learner_profile (
                id, goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, phonetics_onboarding_done, openai_tts_voice,
                openai_tts_model, desired_retention, day_rollover_hour, listening_material_rate, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                goals_json = excluded.goals_json,
                cefr_level = excluded.cefr_level,
                daily_minutes = excluded.daily_minutes,
                active_wordbook_id = excluded.active_wordbook_id,
                daily_new_words = excluded.daily_new_words,
                placement_vocab_est = excluded.placement_vocab_est,
                onboarding_completed = excluded.onboarding_completed,
                tts_mode = excluded.tts_mode,
                tts_voice = excluded.tts_voice,
                tts_rate = excluded.tts_rate,
                external_ecdict_path = excluded.external_ecdict_path,
                phonetics_onboarding_done = excluded.phonetics_onboarding_done,
                openai_tts_voice = excluded.openai_tts_voice,
                openai_tts_model = excluded.openai_tts_model,
                desired_retention = excluded.desired_retention,
                day_rollover_hour = excluded.day_rollover_hour,
                listening_material_rate = excluded.listening_material_rate,
                updated_at = excluded.updated_at
             WHERE learner_profile.updated_at <= excluded.updated_at",
            params![
                goals_json,
                profile.cefr_level.as_str(),
                profile.daily_minutes,
                profile.active_wordbook_id,
                profile.daily_new_words,
                profile.placement_vocab_est,
                i32::from(profile.onboarding_completed),
                profile.tts_mode.as_str(),
                profile.local_tts_voice,
                profile.tts_rate,
                profile.external_ecdict_path,
                i32::from(profile.phonetics_onboarding_done),
                profile.openai_tts_voice,
                profile.openai_tts_model,
                profile.desired_retention,
                profile.day_rollover_hour,
                profile.listening_material_rate,
                profile.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Attaches an external ECDICT SQLite database (`stardict` schema) in read-only mode.
    /// Existing attachment is preserved if validation fails.
    pub fn attach_external_ecdict(&mut self, path: &Path) -> Result<()> {
        if !path.is_file() {
            return Err(StorageError::InvalidExternalDict(format!(
                "file does not exist: {}",
                path.display()
            )));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(|e| {
            StorageError::InvalidExternalDict(format!("failed to open sqlite file: {e}"))
        })?;
        conn.query_row(
            "SELECT word, phonetic, translation, definition, pos, frq FROM stardict LIMIT 1",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| {
            StorageError::InvalidExternalDict(format!(
                "expected stardict(word, phonetic, translation) table: {e}"
            ))
        })?;
        let entry_count = conn
            .query_row("SELECT COUNT(*) FROM stardict", [], |row| {
                row.get::<_, i64>(0)
            })
            .ok()
            .map(|c| c.max(0) as usize);
        self.external_ecdict = Some(conn);
        self.external_ecdict_count = entry_count;
        Ok(())
    }

    pub fn detach_external_ecdict(&mut self) {
        self.external_ecdict = None;
        self.external_ecdict_count = None;
    }

    pub fn has_external_ecdict(&self) -> bool {
        self.external_ecdict.is_some()
    }

    pub fn external_ecdict_count(&self) -> Option<usize> {
        self.external_ecdict_count
    }

    /// Looks up a word by checking exact matches across SQLite `lexicon_entries`, the bundled
    /// extended ECDICT pack, and the optional external ECDICT `stardict` DB before falling back
    /// to lemmatized candidates across the same layers.
    pub fn lookup_lexicon(&self, word: &str) -> Result<Option<LexiconEntry>> {
        let trimmed = word.trim();
        let cleaned = trimmed.to_ascii_lowercase();
        if cleaned.is_empty() {
            return Ok(None);
        }

        // Exact pass across all lexicon layers so independent entries aren't hijacked by lemmatization.
        // Bundled extended rows carry curated tag/exchange/examples and must precede external rows.
        if let Some(entry) = self.lookup_lexicon_exact(&cleaned)? {
            return Ok(Some(entry));
        }
        if let Some(entry) = seeds::lookup_extended_lexicon_exact(&cleaned) {
            return Ok(Some(entry));
        }
        if let Some(ref ext) = self.external_ecdict
            // An unmounted volume, deleted table, or corrupted external file is non-fatal:
            // fall through to built-in lemmatization and external lemmatized candidates.
            && let Ok(Some(entry)) = lookup_stardict_exact(ext, trimmed)
        {
            return Ok(Some(entry));
        }

        // Lemmatized fallback pass across the same layers.
        let candidates = lemmatize_candidates(&cleaned);
        for cand in &candidates {
            if cand != &cleaned
                && let Some(entry) = self.lookup_lexicon_exact(cand)?
            {
                return Ok(Some(entry));
            }
        }
        if let Some(entry) = seeds::lookup_extended_lexicon_lemmatized(&cleaned, &candidates) {
            return Ok(Some(entry));
        }
        if let Some(ref ext) = self.external_ecdict {
            for cand in &candidates {
                // Preserve candidate priority order while treating external SQL/IO errors as a miss.
                if cand != &cleaned
                    && let Ok(Some(entry)) = lookup_stardict_exact(ext, cand)
                {
                    return Ok(Some(entry));
                }
            }
        }

        Ok(None)
    }

    pub fn lookup_lexicon_exact(&self, lemma: &str) -> Result<Option<LexiconEntry>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, example_en, example_zh
             FROM lexicon_entries WHERE lemma = ?1 LIMIT 1",
        )?;
        let mut entry_opt: Option<LexiconEntry> = stmt
            .query_row(params![lemma.trim().to_ascii_lowercase()], |row| {
                Ok(map_lexicon_entry_raw(row))
            })
            .optional()?
            .map(parse_lexicon_entry)
            .transpose()?;
        if let Some(ref mut e) = entry_opt {
            seeds::enrich_lexicon_entry_meta(e);
        }
        Ok(entry_opt)
    }

    pub fn upsert_word_state(&self, state: &UserWordState) -> Result<()> {
        let lemma = state.lemma.trim().to_ascii_lowercase();
        self.conn.execute(
            "INSERT INTO user_word_states (lemma, surface_sample, state, seen_count, lookup_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(lemma) DO UPDATE SET
                surface_sample = COALESCE(excluded.surface_sample, user_word_states.surface_sample),
                state = excluded.state,
                seen_count = excluded.seen_count,
                lookup_count = excluded.lookup_count,
                updated_at = excluded.updated_at
             WHERE user_word_states.updated_at <= excluded.updated_at",
            params![
                lemma,
                state.surface_sample,
                state.state.as_str(),
                state.seen_count,
                state.lookup_count,
                state.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn set_word_familiarity(
        &self,
        lemma: &str,
        surface_sample: Option<&str>,
        familiarity: WordFamiliarity,
        inc_seen: bool,
        inc_lookup: bool,
        now_ms: i64,
    ) -> Result<UserWordState> {
        self.with_transaction(|st| {
            let key = lemma.trim().to_ascii_lowercase();
            let existing = st.get_word_state(&key)?;
            let effective_now_ms = now_ms.max(
                existing
                    .as_ref()
                    .map(|p| p.updated_at.saturating_add(1))
                    .unwrap_or(now_ms),
            );
            let next = match existing {
                Some(prev) => UserWordState {
                    lemma: key,
                    surface_sample: surface_sample.map(str::to_owned).or(prev.surface_sample),
                    state: familiarity,
                    seen_count: prev.seen_count + i32::from(inc_seen),
                    lookup_count: prev.lookup_count + i32::from(inc_lookup),
                    updated_at: effective_now_ms,
                },
                None => UserWordState {
                    lemma: key,
                    surface_sample: surface_sample.map(str::to_owned),
                    state: familiarity,
                    seen_count: i32::from(inc_seen),
                    lookup_count: i32::from(inc_lookup),
                    updated_at: effective_now_ms,
                },
            };
            st.upsert_word_state(&next)?;
            Ok(next)
        })
    }

    pub fn get_word_state(&self, lemma: &str) -> Result<Option<UserWordState>> {
        let mut stmt = self.conn.prepare(
            "SELECT lemma, surface_sample, state, seen_count, lookup_count, updated_at
             FROM user_word_states WHERE lemma = ?1 LIMIT 1",
        )?;
        stmt.query_row(params![lemma.trim().to_ascii_lowercase()], |row| {
            Ok(map_word_state_raw(row))
        })
        .optional()?
        .map(parse_word_state)
        .transpose()
    }

    pub fn list_word_states(&self, filter: Option<WordFamiliarity>) -> Result<Vec<UserWordState>> {
        let mut stmt = self.conn.prepare(
            "SELECT lemma, surface_sample, state, seen_count, lookup_count, updated_at
             FROM user_word_states
             WHERE (?1 IS NULL OR state = ?1)
             ORDER BY updated_at DESC, lemma ASC",
        )?;
        let param = filter.map(|f| f.as_str().to_owned());
        let rows = stmt
            .query_map(params![param], |row| Ok(map_word_state_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_word_state).collect()
    }

    pub fn word_states_map(&self, lemmas: &[String]) -> Result<HashMap<String, UserWordState>> {
        if lemmas.is_empty() {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::new();
        for chunk in lemmas.chunks(400) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT lemma, surface_sample, state, seen_count, lookup_count, updated_at
                 FROM user_word_states WHERE lemma IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let params_vec: Vec<String> = chunk
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .collect();
            let rows = stmt
                .query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
                    Ok(map_word_state_raw(row))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for raw in rows {
                let state = parse_word_state(raw)?;
                out.insert(state.lemma.clone(), state);
            }
        }
        Ok(out)
    }

    pub fn list_wordbooks(&self) -> Result<Vec<Wordbook>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, description, cefr_range, goal_tag, word_count
             FROM wordbooks ORDER BY rowid ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_wordbook_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(parse_wordbook).collect())
    }

    pub fn get_wordbook_by_slug(&self, slug: &str) -> Result<Option<Wordbook>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, description, cefr_range, goal_tag, word_count
             FROM wordbooks WHERE slug = ?1 OR id = ?1 LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![slug], |row| Ok(map_wordbook_raw(row)))
            .optional()?
            .map(parse_wordbook))
    }

    pub fn enroll_wordbook(&self, wordbook_id_or_slug: &str, now_ms: i64) -> Result<Wordbook> {
        let wb = self
            .get_wordbook_by_slug(wordbook_id_or_slug)?
            .ok_or_else(|| StorageError::NotFound {
                entity: "wordbook",
                id: wordbook_id_or_slug.to_owned(),
            })?;
        if let Some(mut profile) = self.get_learner_profile()? {
            profile.active_wordbook_id = Some(wb.id.clone());
            profile.updated_at = now_ms;
            self.upsert_learner_profile(&profile)?;
        }
        Ok(wb)
    }

    pub fn wordbook_next_new_words(
        &self,
        wordbook_id_or_slug: &str,
        limit: usize,
    ) -> Result<Vec<LexiconEntry>> {
        let wb = self
            .get_wordbook_by_slug(wordbook_id_or_slug)?
            .ok_or_else(|| StorageError::NotFound {
                entity: "wordbook",
                id: wordbook_id_or_slug.to_owned(),
            })?;
        let mut stmt = self.conn.prepare(
            "SELECT w.lemma, l.phonetic, l.pos, l.zh_meaning, l.en_brief, l.cefr, l.freq_rank, l.example_en, l.example_zh
             FROM wordbook_words w
             LEFT JOIN lexicon_entries l ON l.lemma = w.lemma
             LEFT JOIN user_word_states u ON u.lemma = w.lemma
             WHERE w.wordbook_id = ?1
               AND (u.state IS NULL OR u.state = 'new')
             ORDER BY w.ord ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![wb.id, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i32>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (lemma, phonetic, pos, zh_opt, en_brief, cefr_opt, freq_rank, example_en, example_zh) in
            rows
        {
            if let Some(zh_meaning) = zh_opt {
                let cefr = cefr_opt
                    .as_deref()
                    .and_then(|c| CefrLevel::from_str(c).ok());
                let mut db_entry = LexiconEntry {
                    lemma,
                    phonetic,
                    pos,
                    zh_meaning,
                    en_brief,
                    cefr,
                    freq_rank,
                    example_en,
                    example_zh,
                    tag: None,
                    exchange: None,
                };
                seeds::enrich_lexicon_entry_meta(&mut db_entry);
                out.push(db_entry);
            } else if let Some(ext) = seeds::lookup_extended_lexicon_exact(&lemma) {
                out.push(ext);
            }
        }
        Ok(out)
    }

    pub fn wordbook_progress(&self, wordbook_id_or_slug: &str) -> Result<WordbookProgress> {
        let wb = self
            .get_wordbook_by_slug(wordbook_id_or_slug)?
            .ok_or_else(|| StorageError::NotFound {
                entity: "wordbook",
                id: wordbook_id_or_slug.to_owned(),
            })?;
        let (total, known, learning, ignored): (i64, i64, i64, i64) = self.conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN u.state = 'known' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN u.state = 'learning' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN u.state = 'ignored' THEN 1 ELSE 0 END), 0)
             FROM wordbook_words w
             LEFT JOIN user_word_states u ON u.lemma = w.lemma
             WHERE w.wordbook_id = ?1",
            params![wb.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let total = total.max(0) as usize;
        let known = known.max(0) as usize;
        let learning = learning.max(0) as usize;
        let ignored = ignored.max(0) as usize;
        let remaining = total.saturating_sub(known + learning + ignored);
        Ok(WordbookProgress {
            wordbook_id: wb.id,
            total,
            known,
            learning,
            ignored,
            remaining,
        })
    }

    pub fn list_curriculum_units(
        &self,
        cefr: Option<CefrLevel>,
        goal_tag: Option<&str>,
    ) -> Result<Vec<CurriculumUnit>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at
             FROM curriculum_units
             WHERE (?1 IS NULL OR cefr = ?1)
               AND (?2 IS NULL OR goal_tag = ?2)
             ORDER BY
               CASE cefr WHEN 'A1' THEN 0 WHEN 'A2' THEN 1 WHEN 'B1' THEN 2 WHEN 'B2' THEN 3 ELSE 4 END ASC,
               ord ASC,
               created_at ASC",
        )?;
        let cefr_param = cefr.map(|c| c.as_str().to_owned());
        let goal_param = goal_tag
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let rows = stmt
            .query_map(params![cefr_param, goal_param], |row| {
                Ok(map_curriculum_unit_raw(row))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_curriculum_unit).collect()
    }

    pub fn get_curriculum_unit(&self, id_or_slug: &str) -> Result<Option<CurriculumUnit>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at
             FROM curriculum_units WHERE id = ?1 OR slug = ?1 LIMIT 1",
        )?;
        stmt.query_row(params![id_or_slug], |row| Ok(map_curriculum_unit_raw(row)))
            .optional()?
            .map(parse_curriculum_unit)
            .transpose()
    }

    pub fn insert_curriculum_unit(&self, unit: &CurriculumUnit) -> Result<()> {
        let payload_json = serde_json::to_string(&unit.payload)?;
        self.conn.execute(
            "INSERT INTO curriculum_units
             (id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                unit.id,
                unit.slug,
                unit.title,
                unit.cefr.as_str(),
                unit.goal_tag,
                unit.ord,
                unit.est_minutes,
                unit.origin.as_str(),
                unit.summary,
                payload_json,
                unit.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_unit_progress(&self) -> Result<Vec<UnitProgress>> {
        let mut stmt = self.conn.prepare(
            "SELECT unit_id, stage, best_score, last_step_idx, completed_at, updated_at
             FROM unit_progress ORDER BY updated_at DESC, unit_id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_unit_progress_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_unit_progress).collect()
    }

    pub fn get_unit_progress(&self, unit_id: &str) -> Result<Option<UnitProgress>> {
        let mut stmt = self.conn.prepare(
            "SELECT unit_id, stage, best_score, last_step_idx, completed_at, updated_at
             FROM unit_progress WHERE unit_id = ?1 LIMIT 1",
        )?;
        stmt.query_row(params![unit_id], |row| Ok(map_unit_progress_raw(row)))
            .optional()?
            .map(parse_unit_progress)
            .transpose()
    }

    pub fn upsert_unit_progress(&self, p: &UnitProgress) -> Result<()> {
        self.conn.execute(
            "INSERT INTO unit_progress (unit_id, stage, best_score, last_step_idx, completed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(unit_id) DO UPDATE SET
                stage = CASE
                    WHEN unit_progress.stage = 'completed' OR excluded.stage = 'completed' THEN 'completed'
                    WHEN unit_progress.stage = 'in_progress' OR excluded.stage = 'in_progress' THEN 'in_progress'
                    ELSE excluded.stage
                END,
                best_score = CASE
                    WHEN excluded.best_score IS NULL THEN unit_progress.best_score
                    WHEN unit_progress.best_score IS NULL THEN excluded.best_score
                    WHEN excluded.best_score > unit_progress.best_score THEN excluded.best_score
                    ELSE unit_progress.best_score
                END,
                last_step_idx = CASE
                    WHEN excluded.updated_at > unit_progress.updated_at THEN excluded.last_step_idx
                    ELSE MAX(unit_progress.last_step_idx, excluded.last_step_idx)
                END,
                completed_at = COALESCE(unit_progress.completed_at, excluded.completed_at),
                updated_at = MAX(unit_progress.updated_at, excluded.updated_at)",
            params![
                p.unit_id,
                p.stage.as_str(),
                p.best_score,
                p.last_step_idx,
                p.completed_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn insert_dialogue_session(&self, s: &DialogueSession) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dialogue_sessions (id, scenario_id, scenario_title, cefr, mode, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                s.id.to_string(),
                s.scenario_id,
                s.scenario_title,
                s.cefr.as_str(),
                s.mode.as_str(),
                s.created_at,
                s.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_dialogue_sessions(&self) -> Result<Vec<DialogueSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, scenario_id, scenario_title, cefr, mode, created_at, updated_at
             FROM dialogue_sessions ORDER BY updated_at DESC, created_at DESC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_dialogue_session_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_dialogue_session).collect()
    }

    pub fn insert_dialogue_turn(&self, t: &DialogueTurn) -> Result<()> {
        let stored_audio = t.audio_path.as_deref().map(|p| self.to_stored_audio(p));
        let tx = self.conn.unchecked_transaction()?;
        insert_dialogue_turn_conn(&tx, t, stored_audio)?;
        tx.commit()?;
        Ok(())
    }

    /// Inserts all `turns` and updates their sessions' `updated_at` in a single transaction.
    pub fn insert_dialogue_turns_tx(&self, turns: &[DialogueTurn]) -> crate::Result<()> {
        if turns.is_empty() {
            return Ok(());
        }
        self.with_transaction(|st| {
            for t in turns {
                let stored_audio = t.audio_path.as_deref().map(|p| st.to_stored_audio(p));
                insert_dialogue_turn_conn(&st.conn, t, stored_audio)?;
            }
            Ok(())
        })
    }

    pub fn dialogue_turns(&self, session_id: Uuid) -> Result<Vec<DialogueTurn>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, turn_idx, role, text, translation, natural_rewrite, issues_json, hints_json, audio_path, created_at
             FROM dialogue_turns WHERE session_id = ?1 ORDER BY turn_idx ASC",
        )?;
        let rows = stmt
            .query_map(params![session_id.to_string()], |row| {
                Ok(map_dialogue_turn_raw(row))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_dialogue_turn)
            .map(|r| r.map(|t| self.display_dialogue_turn(t)))
            .collect()
    }

    /// Ensures a deduplicated `word` item and FSRS `word` card exist for `lemma`.
    /// Returns `(item, card, created_new)`.
    pub fn ensure_word_card(
        &self,
        lemma: &str,
        meaning: &str,
        example: Option<&str>,
        tags: Option<&str>,
        now_ms: i64,
    ) -> Result<(Item, Card, bool)> {
        self.with_transaction(|st| {
            let clean = lemma.trim().to_ascii_lowercase();
            let existing_item = st.find_item_by_text(ItemKind::Word, &clean)?;
            if let Some(item) = existing_item {
                let cards = st.list_cards_by_item(item.id)?;
                if let Some(word_card) = cards.into_iter().find(|c| c.card_type == CardType::Word) {
                    return Ok((item, word_card, false));
                }
                let card = build_word_card(item.id, &clean, meaning, now_ms);
                st.insert_card(&card)?;
                return Ok((item, card, true));
            }

            let item = Item {
                id: Uuid::new_v4(),
                kind: ItemKind::Word,
                text: clean.clone(),
                translation: Some(meaning.to_owned()),
                note: example.map(str::to_owned),
                source_material_id: None,
                source_segment_id: None,
                tags: tags.map(str::to_owned),
                created_at: now_ms,
            };
            let card = build_word_card(item.id, &clean, meaning, now_ms);
            st.insert_item(&item)?;
            st.insert_card(&card)?;
            Ok((item, card, true))
        })
    }
}

fn insert_dialogue_turn_conn(
    conn: &Connection,
    t: &DialogueTurn,
    stored_audio: Option<String>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dialogue_turns
         (id, session_id, turn_idx, role, text, translation, natural_rewrite, issues_json, hints_json, audio_path, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            t.id.to_string(),
            t.session_id.to_string(),
            t.turn_idx,
            t.role.as_str(),
            t.text,
            t.translation,
            t.natural_rewrite,
            t.issues_json,
            t.hints_json,
            stored_audio,
            t.created_at,
        ],
    )?;
    conn.execute(
        "UPDATE dialogue_sessions SET updated_at = ?1 WHERE id = ?2",
        params![t.created_at, t.session_id.to_string()],
    )?;
    Ok(())
}

fn build_word_card(item_id: Uuid, lemma: &str, meaning: &str, now_ms: i64) -> Card {
    Card {
        id: Uuid::new_v4(),
        item_id,
        card_type: CardType::Word,
        front: lemma.to_owned(),
        back: meaning.to_owned(),
        due: now_ms,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: now_ms,
    }
}

fn lookup_stardict_by_key(conn: &Connection, key: &str) -> Result<Option<LexiconEntry>> {
    let mut stmt = conn.prepare_cached(STARDICT_LOOKUP_EXACT_SQL)?;
    let row = stmt
        .query_row(params![key], |row| {
            let w: String = row.get(0)?;
            let phonetic: Option<String> = row.get(1)?;
            let translation: Option<String> = row.get(2)?;
            let definition: Option<String> = row.get(3)?;
            let pos: Option<String> = row.get(4)?;
            let frq: Option<i32> = row.get(5).ok();
            Ok((w, phonetic, translation, definition, pos, frq))
        })
        .optional()?;
    Ok(row.map(
        |(w, phonetic, translation, definition, pos, frq)| LexiconEntry {
            lemma: w.to_ascii_lowercase(),
            phonetic: phonetic.filter(|s| !s.trim().is_empty()),
            pos: pos.filter(|s| !s.trim().is_empty()),
            zh_meaning: translation
                .filter(|s| !s.trim().is_empty())
                .or_else(|| definition.clone())
                .unwrap_or_default(),
            en_brief: definition.filter(|s| !s.trim().is_empty()),
            cefr: None,
            freq_rank: frq.filter(|&r| r > 0),
            example_en: None,
            example_zh: None,
            tag: None,
            exchange: None,
        },
    ))
}

fn lookup_stardict_exact(conn: &Connection, word: &str) -> Result<Option<LexiconEntry>> {
    if let Some(entry) = lookup_stardict_by_key(conn, word)? {
        return Ok(Some(entry));
    }

    // Case-variant `=` probes reuse one cached SQL statement and keep deterministic priority,
    // unlike `IN (...) LIMIT 1` (index order) or `COLLATE NOCASE` on a BINARY column (index scan).
    let lower = word.to_ascii_lowercase();
    let mut title_case = lower.clone();
    if let Some(first) = title_case.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    let upper = lower.to_ascii_uppercase();
    let mut variants: Vec<String> = Vec::with_capacity(3);
    for variant in [lower, title_case, upper] {
        if variant != word && !variants.contains(&variant) {
            variants.push(variant);
        }
    }
    for variant in &variants {
        if let Some(entry) = lookup_stardict_by_key(conn, variant)? {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

pub(crate) fn query_learner_profile(conn: &Connection) -> Result<Option<LearnerProfile>> {
    let mut stmt = conn.prepare(
        "SELECT goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, phonetics_onboarding_done, openai_tts_voice,
                openai_tts_model, desired_retention, day_rollover_hour, listening_material_rate, updated_at
         FROM learner_profile WHERE id = 1",
    )?;
    stmt.query_row([], |row| Ok(map_learner_profile_raw(row)))
        .optional()?
        .map(parse_learner_profile)
        .transpose()
}

pub(crate) fn query_all_lexicon_entries(conn: &Connection) -> Result<Vec<LexiconEntry>> {
    let mut stmt = conn.prepare(
        "SELECT lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, example_en, example_zh
         FROM lexicon_entries ORDER BY COALESCE(freq_rank, 999999) ASC, lemma ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_lexicon_entry_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_lexicon_entry).collect()
}

pub(crate) fn query_all_word_states(conn: &Connection) -> Result<Vec<UserWordState>> {
    let mut stmt = conn.prepare(
        "SELECT lemma, surface_sample, state, seen_count, lookup_count, updated_at
         FROM user_word_states ORDER BY lemma ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_word_state_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_word_state).collect()
}

pub(crate) fn query_all_wordbooks(conn: &Connection) -> Result<Vec<Wordbook>> {
    let mut stmt = conn.prepare(
        "SELECT id, slug, title, description, cefr_range, goal_tag, word_count
         FROM wordbooks ORDER BY slug ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_wordbook_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().map(parse_wordbook).collect())
}

pub(crate) fn query_all_wordbook_words(conn: &Connection) -> Result<Vec<WordbookWord>> {
    let mut stmt = conn.prepare(
        "SELECT wordbook_id, lemma, ord
         FROM wordbook_words ORDER BY wordbook_id ASC, ord ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(WordbookWord {
                wordbook_id: row.get(0)?,
                lemma: row.get(1)?,
                ord: row.get(2)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn query_all_curriculum_units(conn: &Connection) -> Result<Vec<CurriculumUnit>> {
    let mut stmt = conn.prepare(
        "SELECT id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at
         FROM curriculum_units ORDER BY cefr ASC, ord ASC, slug ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_curriculum_unit_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_curriculum_unit).collect()
}

pub(crate) fn query_ai_generated_curriculum_units(
    conn: &Connection,
) -> Result<Vec<CurriculumUnit>> {
    let mut stmt = conn.prepare(
        "SELECT id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at
         FROM curriculum_units WHERE origin = 'ai_generated' ORDER BY cefr ASC, ord ASC, slug ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_curriculum_unit_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_curriculum_unit).collect()
}

pub(crate) fn query_all_unit_progress(conn: &Connection) -> Result<Vec<UnitProgress>> {
    let mut stmt = conn.prepare(
        "SELECT unit_id, stage, best_score, last_step_idx, completed_at, updated_at
         FROM unit_progress ORDER BY unit_id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_unit_progress_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_unit_progress).collect()
}

pub(crate) fn query_all_dialogue_sessions(conn: &Connection) -> Result<Vec<DialogueSession>> {
    let mut stmt = conn.prepare(
        "SELECT id, scenario_id, scenario_title, cefr, mode, created_at, updated_at
         FROM dialogue_sessions ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_dialogue_session_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_dialogue_session).collect()
}

pub(crate) fn query_all_dialogue_turns(conn: &Connection) -> Result<Vec<DialogueTurn>> {
    let mut stmt = conn.prepare(
        "SELECT id, session_id, turn_idx, role, text, translation, natural_rewrite, issues_json, hints_json, audio_path, created_at
         FROM dialogue_turns ORDER BY session_id ASC, turn_idx ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_dialogue_turn_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_dialogue_turn).collect()
}

type LearnerProfileRaw = (
    String,
    String,
    i32,
    Option<String>,
    i32,
    Option<i32>,
    i32,
    String,
    Option<String>,
    f64,
    Option<String>,
    i32,
    String,
    String,
    f64,
    i32,
    f64,
    i64,
);
type LexiconEntryRaw = (
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<String>,
    Option<String>,
);
type WordStateRaw = (String, Option<String>, String, i32, i32, i64);
type WordbookRaw = (String, String, String, String, String, String, i32);
type CurriculumUnitRaw = (
    String,
    String,
    String,
    String,
    String,
    i32,
    i32,
    String,
    String,
    String,
    i64,
);
type UnitProgressRaw = (String, String, Option<i32>, i32, Option<i64>, i64);
type DialogueSessionRaw = (String, String, String, String, String, i64, i64);
type DialogueTurnRaw = (
    String,
    String,
    i32,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);

fn map_learner_profile_raw(row: &Row<'_>) -> LearnerProfileRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or(20),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(15),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(0),
        row.get(7).unwrap_or_else(|_| "local".to_owned()),
        row.get(8).unwrap_or(None),
        row.get(9).unwrap_or(1.0),
        row.get(10).unwrap_or(None),
        row.get(11).unwrap_or(0),
        row.get(12).unwrap_or_else(|_| "alloy".to_owned()),
        row.get(13).unwrap_or_else(|_| "tts-1".to_owned()),
        row.get(14).unwrap_or(0.90),
        row.get(15).unwrap_or(4),
        row.get(16).unwrap_or(1.0),
        row.get(17).unwrap_or_default(),
    )
}

fn parse_learner_profile(r: LearnerProfileRaw) -> Result<LearnerProfile> {
    let goals: Vec<LearnerGoal> = serde_json::from_str(&r.0)?;
    Ok(LearnerProfile {
        goals,
        cefr_level: CefrLevel::from_str(&r.1)?,
        daily_minutes: r.2,
        active_wordbook_id: r.3,
        daily_new_words: r.4,
        placement_vocab_est: r.5,
        onboarding_completed: r.6 != 0,
        tts_mode: TtsMode::from_str(&r.7)?,
        local_tts_voice: r.8,
        openai_tts_voice: if r.12.trim().is_empty() {
            "alloy".to_owned()
        } else {
            r.12
        },
        openai_tts_model: if r.13.trim().is_empty() {
            "tts-1".to_owned()
        } else {
            r.13
        },
        tts_rate: r.9,
        external_ecdict_path: r.10,
        phonetics_onboarding_done: r.11 != 0,
        desired_retention: r.14,
        day_rollover_hour: r.15,
        listening_material_rate: r.16,
        updated_at: r.17,
    })
}

fn map_lexicon_entry_raw(row: &Row<'_>) -> LexiconEntryRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or(None),
        row.get(2).unwrap_or(None),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or(None),
        row.get(8).unwrap_or(None),
    )
}

fn parse_lexicon_entry(r: LexiconEntryRaw) -> Result<LexiconEntry> {
    Ok(LexiconEntry {
        lemma: r.0,
        phonetic: r.1,
        pos: r.2,
        zh_meaning: r.3,
        en_brief: r.4,
        cefr: r.5.map(|c| CefrLevel::from_str(&c)).transpose()?,
        freq_rank: r.6,
        example_en: r.7,
        example_zh: r.8,
        tag: None,
        exchange: None,
    })
}

fn map_word_state_raw(row: &Row<'_>) -> WordStateRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or(None),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(0),
        row.get(4).unwrap_or(0),
        row.get(5).unwrap_or_default(),
    )
}

fn parse_word_state(r: WordStateRaw) -> Result<UserWordState> {
    Ok(UserWordState {
        lemma: r.0,
        surface_sample: r.1,
        state: WordFamiliarity::from_str(&r.2)?,
        seen_count: r.3,
        lookup_count: r.4,
        updated_at: r.5,
    })
}

fn map_wordbook_raw(row: &Row<'_>) -> WordbookRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or(0),
    )
}

fn parse_wordbook(r: WordbookRaw) -> Wordbook {
    Wordbook {
        id: r.0,
        slug: r.1,
        title: r.2,
        description: r.3,
        cefr_range: r.4,
        goal_tag: r.5,
        word_count: r.6,
    }
}

fn map_curriculum_unit_raw(row: &Row<'_>) -> CurriculumUnitRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or(0),
        row.get(6).unwrap_or(12),
        row.get(7).unwrap_or_else(|_| "builtin".to_owned()),
        row.get(8).unwrap_or_default(),
        row.get(9).unwrap_or_default(),
        row.get(10).unwrap_or_default(),
    )
}

fn parse_curriculum_unit(r: CurriculumUnitRaw) -> Result<CurriculumUnit> {
    let payload: UnitPayload = serde_json::from_str(&r.9)?;
    Ok(CurriculumUnit {
        id: r.0,
        slug: r.1,
        title: r.2,
        cefr: CefrLevel::from_str(&r.3)?,
        goal_tag: r.4,
        ord: r.5,
        est_minutes: r.6,
        origin: UnitOrigin::from_str(&r.7)?,
        summary: r.8,
        payload,
        created_at: r.10,
    })
}

fn map_unit_progress_raw(row: &Row<'_>) -> UnitProgressRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_else(|_| "not_started".to_owned()),
        row.get(2).unwrap_or(None),
        row.get(3).unwrap_or(0),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or_default(),
    )
}

fn parse_unit_progress(r: UnitProgressRaw) -> Result<UnitProgress> {
    Ok(UnitProgress {
        unit_id: r.0,
        stage: UnitStage::from_str(&r.1)?,
        best_score: r.2,
        last_step_idx: r.3,
        completed_at: r.4,
        updated_at: r.5,
    })
}

fn map_dialogue_session_raw(row: &Row<'_>) -> DialogueSessionRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or_default(),
    )
}

fn parse_dialogue_session(r: DialogueSessionRaw) -> Result<DialogueSession> {
    Ok(DialogueSession {
        id: parse_uuid("dialogue_sessions.id", &r.0)?,
        scenario_id: r.1,
        scenario_title: r.2,
        cefr: CefrLevel::from_str(&r.3)?,
        mode: DialogueMode::from_str(&r.4)?,
        created_at: r.5,
        updated_at: r.6,
    })
}

fn map_dialogue_turn_raw(row: &Row<'_>) -> DialogueTurnRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or(0),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or(None),
        row.get(8).unwrap_or(None),
        row.get(9).unwrap_or(None),
        row.get(10).unwrap_or_default(),
    )
}

fn parse_dialogue_turn(r: DialogueTurnRaw) -> Result<DialogueTurn> {
    Ok(DialogueTurn {
        id: parse_uuid("dialogue_turns.id", &r.0)?,
        session_id: parse_uuid("dialogue_turns.session_id", &r.1)?,
        turn_idx: r.2,
        role: DialogueRole::from_str(&r.3)?,
        text: r.4,
        translation: r.5,
        natural_rewrite: r.6,
        issues_json: r.7,
        hints_json: r.8,
        audio_path: r.9,
        created_at: r.10,
    })
}

#[allow(clippy::too_many_arguments)] // One parameter slice per backup table merged in a single transaction.
pub(crate) fn upsert_v2_backup_rows(
    conn: &Connection,
    user_dir: &std::path::Path,
    profile: Option<&LearnerProfile>,
    lexicon_entries: &[LexiconEntry],
    user_word_states: &[UserWordState],
    wordbooks: &[Wordbook],
    wordbook_words: &[WordbookWord],
    curriculum_units: &[CurriculumUnit],
    unit_progress: &[UnitProgress],
    dialogue_sessions: &[DialogueSession],
    dialogue_turns: &[DialogueTurn],
    report: &mut ImportBackupReport,
) -> Result<()> {
    if let Some(p) = profile {
        let goals_json = serde_json::to_string(&p.goals)?;
        let changed = conn.execute(
            "INSERT INTO learner_profile (
                id, goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, phonetics_onboarding_done, openai_tts_voice,
                openai_tts_model, desired_retention, day_rollover_hour, listening_material_rate, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                goals_json = excluded.goals_json,
                cefr_level = excluded.cefr_level,
                daily_minutes = excluded.daily_minutes,
                active_wordbook_id = excluded.active_wordbook_id,
                daily_new_words = excluded.daily_new_words,
                placement_vocab_est = excluded.placement_vocab_est,
                onboarding_completed = excluded.onboarding_completed,
                tts_mode = excluded.tts_mode,
                tts_voice = excluded.tts_voice,
                tts_rate = excluded.tts_rate,
                external_ecdict_path = COALESCE(excluded.external_ecdict_path, learner_profile.external_ecdict_path),
                phonetics_onboarding_done = excluded.phonetics_onboarding_done,
                openai_tts_voice = excluded.openai_tts_voice,
                openai_tts_model = excluded.openai_tts_model,
                desired_retention = excluded.desired_retention,
                day_rollover_hour = excluded.day_rollover_hour,
                listening_material_rate = excluded.listening_material_rate,
                updated_at = excluded.updated_at
             WHERE learner_profile.updated_at <= excluded.updated_at",
            params![
                goals_json,
                p.cefr_level.as_str(),
                p.daily_minutes,
                p.active_wordbook_id,
                p.daily_new_words,
                p.placement_vocab_est,
                i32::from(p.onboarding_completed),
                p.tts_mode.as_str(),
                p.local_tts_voice,
                p.tts_rate,
                p.external_ecdict_path,
                i32::from(p.phonetics_onboarding_done),
                p.openai_tts_voice,
                p.openai_tts_model,
                p.desired_retention,
                p.day_rollover_hour,
                p.listening_material_rate,
                p.updated_at,
            ],
        )?;
        report.profile_restored = changed > 0;
    }

    {
        let mut stmt = conn.prepare(
            "INSERT OR IGNORE INTO lexicon_entries
             (lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, example_en, example_zh)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for entry in lexicon_entries {
            stmt.execute(params![
                entry.lemma.to_ascii_lowercase(),
                entry.phonetic,
                entry.pos,
                entry.zh_meaning,
                entry.en_brief,
                entry.cefr.map(|c| c.as_str()),
                entry.freq_rank,
                entry.example_en,
                entry.example_zh,
            ])?;
        }
    }

    {
        let mut stmt = conn.prepare(
            "INSERT INTO user_word_states
             (lemma, surface_sample, state, seen_count, lookup_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(lemma) DO UPDATE SET
                surface_sample = COALESCE(excluded.surface_sample, user_word_states.surface_sample),
                state = CASE WHEN excluded.updated_at >= user_word_states.updated_at THEN excluded.state ELSE user_word_states.state END,
                seen_count = MAX(user_word_states.seen_count, excluded.seen_count),
                lookup_count = MAX(user_word_states.lookup_count, excluded.lookup_count),
                updated_at = MAX(user_word_states.updated_at, excluded.updated_at)",
        )?;
        for ws in user_word_states {
            stmt.execute(params![
                ws.lemma.to_ascii_lowercase(),
                ws.surface_sample,
                ws.state.as_str(),
                ws.seen_count,
                ws.lookup_count,
                ws.updated_at,
            ])?;
            report.word_states += 1;
        }
    }

    {
        let mut stmt = conn.prepare(
            "INSERT OR IGNORE INTO wordbooks
             (id, slug, title, description, cefr_range, goal_tag, word_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for wb in wordbooks {
            stmt.execute(params![
                wb.id,
                wb.slug,
                wb.title,
                wb.description,
                wb.cefr_range,
                wb.goal_tag,
                wb.word_count,
            ])?;
        }
    }

    {
        let mut exists_wb = conn.prepare("SELECT EXISTS(SELECT 1 FROM wordbooks WHERE id = ?1)")?;
        let mut stmt = conn.prepare(
            "INSERT OR IGNORE INTO wordbook_words (wordbook_id, lemma, ord)
             VALUES (?1, ?2, ?3)",
        )?;
        for ww in wordbook_words {
            let wb_ok: bool = exists_wb.query_row(params![ww.wordbook_id], |r| r.get(0))?;
            if wb_ok {
                stmt.execute(params![
                    ww.wordbook_id,
                    ww.lemma.to_ascii_lowercase(),
                    ww.ord,
                ])?;
            }
        }
    }

    {
        let mut insert_builtin = conn.prepare(
            "INSERT OR IGNORE INTO curriculum_units
             (id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        let mut slug_owner = conn.prepare("SELECT id FROM curriculum_units WHERE slug = ?1")?;
        let mut upsert_ai = conn.prepare(
            "INSERT INTO curriculum_units
             (id, slug, title, cefr, goal_tag, ord, est_minutes, origin, summary, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                cefr = excluded.cefr,
                goal_tag = excluded.goal_tag,
                ord = excluded.ord,
                est_minutes = excluded.est_minutes,
                summary = excluded.summary,
                payload_json = excluded.payload_json",
        )?;
        for u in curriculum_units {
            let payload_json = serde_json::to_string(&u.payload)?;
            if u.origin == UnitOrigin::Builtin {
                insert_builtin.execute(params![
                    u.id,
                    u.slug,
                    u.title,
                    u.cefr.as_str(),
                    u.goal_tag,
                    u.ord,
                    u.est_minutes,
                    u.origin.as_str(),
                    u.summary,
                    payload_json,
                    u.created_at,
                ])?;
            } else {
                let existing_id: Option<String> = slug_owner
                    .query_row(params![u.slug], |r| r.get(0))
                    .optional()?;
                if existing_id.as_deref().is_some_and(|id| id != u.id) {
                    continue;
                }
                upsert_ai.execute(params![
                    u.id,
                    u.slug,
                    u.title,
                    u.cefr.as_str(),
                    u.goal_tag,
                    u.ord,
                    u.est_minutes,
                    u.origin.as_str(),
                    u.summary,
                    payload_json,
                    u.created_at,
                ])?;
                report.ai_units += 1;
            }
        }
    }

    {
        let mut exists_unit =
            conn.prepare("SELECT EXISTS(SELECT 1 FROM curriculum_units WHERE id = ?1)")?;
        let mut stmt = conn.prepare(
            "INSERT INTO unit_progress
             (unit_id, stage, best_score, last_step_idx, completed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(unit_id) DO UPDATE SET
                stage = excluded.stage,
                best_score = excluded.best_score,
                last_step_idx = excluded.last_step_idx,
                completed_at = excluded.completed_at,
                updated_at = excluded.updated_at
             WHERE unit_progress.updated_at <= excluded.updated_at",
        )?;
        for p in unit_progress {
            let unit_ok: bool = exists_unit.query_row(params![p.unit_id], |r| r.get(0))?;
            if unit_ok {
                stmt.execute(params![
                    p.unit_id,
                    p.stage.as_str(),
                    p.best_score,
                    p.last_step_idx,
                    p.completed_at,
                    p.updated_at,
                ])?;
                report.unit_progress += 1;
            }
        }
    }

    {
        let mut stmt = conn.prepare(
            "INSERT INTO dialogue_sessions
             (id, scenario_id, scenario_title, cefr, mode, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                scenario_id = excluded.scenario_id,
                scenario_title = excluded.scenario_title,
                cefr = excluded.cefr,
                mode = excluded.mode,
                updated_at = excluded.updated_at",
        )?;
        for s in dialogue_sessions {
            stmt.execute(params![
                s.id.to_string(),
                s.scenario_id,
                s.scenario_title,
                s.cefr.as_str(),
                s.mode.as_str(),
                s.created_at,
                s.updated_at,
            ])?;
            report.dialogue_sessions += 1;
        }
    }

    {
        let mut exists_session =
            conn.prepare("SELECT EXISTS(SELECT 1 FROM dialogue_sessions WHERE id = ?1)")?;
        let mut idx_owner =
            conn.prepare("SELECT id FROM dialogue_turns WHERE session_id = ?1 AND turn_idx = ?2")?;
        let mut stmt = conn.prepare(
            "INSERT INTO dialogue_turns
             (id, session_id, turn_idx, role, text, translation, natural_rewrite, issues_json, hints_json, audio_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                role = excluded.role,
                text = excluded.text,
                translation = excluded.translation,
                natural_rewrite = excluded.natural_rewrite,
                issues_json = excluded.issues_json,
                hints_json = excluded.hints_json,
                audio_path = excluded.audio_path",
        )?;
        let mut existing_dt_audio =
            conn.prepare("SELECT audio_path FROM dialogue_turns WHERE id = ?1")?;
        for t in dialogue_turns {
            let sid = t.session_id.to_string();
            let tid = t.id.to_string();
            let session_ok: bool = exists_session.query_row(params![sid], |r| r.get(0))?;
            if !session_ok {
                continue;
            }
            let existing_id: Option<String> = idx_owner
                .query_row(params![sid, t.turn_idx], |r| r.get(0))
                .optional()?;
            if existing_id.as_deref().is_some_and(|id| id != tid) {
                continue;
            }
            let local_dt: Option<String> = existing_dt_audio
                .query_row(params![&tid], |r| r.get(0))
                .optional()?
                .flatten();
            let cand_dt = crate::backup::normalize_incoming_opt(user_dir, t.audio_path.as_deref());
            let merged_dt =
                crate::backup::merge_audio_path(user_dir, local_dt.as_deref(), cand_dt.as_deref());
            stmt.execute(params![
                tid,
                sid,
                t.turn_idx,
                t.role.as_str(),
                t.text,
                t.translation,
                t.natural_rewrite,
                t.issues_json,
                t.hints_json,
                merged_dt,
                t.created_at,
            ])?;
            report.dialogue_turns += 1;
        }
    }

    Ok(())
}
