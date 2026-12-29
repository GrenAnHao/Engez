use std::str::FromStr;

use english_core::{
    Mistake, RemediationDrillKind, ShadowingAttempt, ShadowingSourceKind,
    apply_remediation_transition_with_date, mistake_dedup_key,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::{
    ImportBackupReport, Result, Storage, StorageError, map_mistake_raw, parse_mistake, parse_uuid,
};

impl Storage {
    /// Inserts a mistake or merges into an existing unresolved mistake sharing the same
    /// `(source, normalized corrected text, phoneme_pair_key)` tuple by bumping
    /// `occurrence_count` and resetting `correct_streak`.
    pub fn record_or_bump_mistake(&self, m: &Mistake) -> Result<Mistake> {
        let now_ts = if m.updated_at > 0 {
            m.updated_at
        } else {
            m.created_at
        };
        let target_key = mistake_dedup_key(m.source, &m.corrected, m.phoneme_pair_key.as_deref());

        let unresolved = self.unresolved_mistakes()?;
        if let Some(mut existing) = unresolved.into_iter().find(|ex| {
            mistake_dedup_key(ex.source, &ex.corrected, ex.phoneme_pair_key.as_deref())
                == target_key
        }) {
            existing.occurrence_count = existing.occurrence_count.max(1).saturating_add(1);
            existing.correct_streak = 0;
            if !m.original.trim().is_empty() {
                existing.original = m.original.clone();
            }
            if m.error_type.is_some() {
                existing.error_type = m.error_type.clone();
            }
            if m.error_tag.is_some() {
                existing.error_tag = m.error_tag.clone();
            }
            if m.detail_json.is_some() {
                existing.detail_json = m.detail_json.clone();
            }
            if m.material_id.is_some() {
                existing.material_id = m.material_id;
            }
            existing.updated_at = now_ts.max(existing.updated_at);

            self.conn.execute(
                "UPDATE mistakes
                 SET original = ?2, error_type = ?3, material_id = ?4, error_tag = ?5,
                     detail_json = ?6, occurrence_count = ?7, correct_streak = ?8, updated_at = ?9
                 WHERE id = ?1",
                params![
                    existing.id.to_string(),
                    existing.original,
                    existing.error_type,
                    existing.material_id.map(|u| u.to_string()),
                    existing.error_tag,
                    existing.detail_json,
                    existing.occurrence_count as i64,
                    existing.correct_streak as i64,
                    existing.updated_at,
                ],
            )?;
            return Ok(existing);
        }

        let mut normalized = m.clone();
        normalized.occurrence_count = normalized.occurrence_count.max(1);
        normalized.updated_at = now_ts;
        self.insert_mistake(&normalized)?;
        Ok(normalized)
    }

    pub fn get_mistake(&self, id: Uuid) -> Result<Option<Mistake>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved,
                    error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                    last_practiced_day, last_drill_kind, updated_at
             FROM mistakes WHERE id = ?1",
        )?;
        stmt.query_row(params![id.to_string()], |row| Ok(map_mistake_raw(row)))
            .optional()?
            .map(parse_mistake)
            .transpose()
    }

    /// Updates a mistake's structured attribution `error_tag` (and optional `detail_json`).
    pub fn update_mistake_error_tag(
        &self,
        id: Uuid,
        error_tag: &str,
        detail_json: Option<&str>,
        now_ms: i64,
    ) -> Result<Mistake> {
        let affected = if let Some(detail) = detail_json {
            self.conn.execute(
                "UPDATE mistakes SET error_tag = ?2, detail_json = ?3, updated_at = ?4 WHERE id = ?1",
                params![id.to_string(), error_tag, detail, now_ms],
            )?
        } else {
            self.conn.execute(
                "UPDATE mistakes SET error_tag = ?2, updated_at = ?3 WHERE id = ?1",
                params![id.to_string(), error_tag, now_ms],
            )?
        };
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "mistake",
                id: id.to_string(),
            });
        }
        self.get_mistake(id)?.ok_or_else(|| StorageError::NotFound {
            entity: "mistake",
            id: id.to_string(),
        })
    }

    /// Applies cross-day 3-streak mastery rules and persists the updated mistake row.
    /// Returns `(updated_mistake, incremented_streak)`.
    pub fn record_mistake_remediation(
        &self,
        id: Uuid,
        passed: bool,
        drill_kind: RemediationDrillKind,
        now_ms: i64,
    ) -> Result<(Mistake, bool)> {
        self.record_mistake_remediation_with_boundary(
            id,
            passed,
            drill_kind,
            now_ms,
            english_core::DayBoundary::UTC,
        )
    }

    /// Boundary-aware variant: uses local study-day date from `boundary` for `last_practiced_day`.
    pub fn record_mistake_remediation_with_boundary(
        &self,
        id: Uuid,
        passed: bool,
        drill_kind: RemediationDrillKind,
        now_ms: i64,
        boundary: english_core::DayBoundary,
    ) -> Result<(Mistake, bool)> {
        let existing = self
            .get_mistake(id)?
            .ok_or_else(|| StorageError::NotFound {
                entity: "mistake",
                id: id.to_string(),
            })?;
        let today_date = boundary.date_or_epoch_from_ms(now_ms);
        let (updated, incremented) = apply_remediation_transition_with_date(
            &existing, passed, drill_kind, now_ms, today_date,
        );
        self.conn.execute(
            "UPDATE mistakes
             SET resolved = ?2, occurrence_count = ?3, correct_streak = ?4,
                 last_practiced_day = ?5, last_drill_kind = ?6, updated_at = ?7
             WHERE id = ?1",
            params![
                updated.id.to_string(),
                i32::from(updated.resolved),
                updated.occurrence_count as i64,
                updated.correct_streak as i64,
                updated.last_practiced_day,
                updated.last_drill_kind,
                updated.updated_at,
            ],
        )?;
        Ok((updated, incremented))
    }

    pub fn insert_shadowing_attempt(&self, a: &ShadowingAttempt) -> Result<()> {
        let missed_json = serde_json::to_string(&a.missed_words)?;
        self.conn.execute(
            "INSERT INTO shadowing_attempts (
                id, source_kind, target_text, ref_audio_path, ref_start_ms, ref_end_ms,
                user_audio_path, contour_score, duration_ratio, voiced_ratio,
                transcript, missed_words_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                a.id.to_string(),
                a.source_kind.as_str(),
                a.target_text,
                a.ref_audio_path.as_deref().map(|p| self.to_stored_audio(p)),
                a.ref_start_ms,
                a.ref_end_ms,
                self.to_stored_audio(&a.user_audio_path),
                a.contour_score,
                a.duration_ratio.map(f64::from),
                a.voiced_ratio.map(f64::from),
                a.transcript,
                missed_json,
                a.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_recent_shadowing_attempts(&self, limit: usize) -> Result<Vec<ShadowingAttempt>> {
        let lim = limit.max(1) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, source_kind, target_text, ref_audio_path, ref_start_ms, ref_end_ms,
                    user_audio_path, contour_score, duration_ratio, voiced_ratio,
                    transcript, missed_words_json, created_at
             FROM shadowing_attempts ORDER BY created_at DESC, id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![lim], |row| Ok(map_shadowing_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_shadowing)
            .map(|r| r.map(|a| self.display_shadowing(a)))
            .collect()
    }

    pub fn list_all_shadowing_attempts(&self) -> Result<Vec<ShadowingAttempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, source_kind, target_text, ref_audio_path, ref_start_ms, ref_end_ms,
                    user_audio_path, contour_score, duration_ratio, voiced_ratio,
                    transcript, missed_words_json, created_at
             FROM shadowing_attempts ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_shadowing_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_shadowing)
            .map(|r| r.map(|a| self.display_shadowing(a)))
            .collect()
    }

    pub fn update_shadowing_attempt_transcript(
        &self,
        id: uuid::Uuid,
        transcript: Option<&str>,
        missed_words: &[String],
    ) -> crate::Result<()> {
        let missed_json = serde_json::to_string(missed_words)?;
        let affected = self.conn.execute(
            "UPDATE shadowing_attempts SET transcript = ?1, missed_words_json = ?2 WHERE id = ?3",
            params![transcript, missed_json, id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "shadowing_attempt",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn delete_shadowing_attempt(&self, id: Uuid) -> Result<()> {
        let affected = self.conn.execute(
            "DELETE FROM shadowing_attempts WHERE id = ?1",
            params![id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "shadowing_attempt",
                id: id.to_string(),
            });
        }
        Ok(())
    }
}

type ShadowingRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
    String,
    Option<i32>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    i64,
);

fn map_shadowing_raw(row: &rusqlite::Row<'_>) -> ShadowingRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or_default(),
        row.get(7).unwrap_or(None),
        row.get(8).unwrap_or(None),
        row.get(9).unwrap_or(None),
        row.get(10).unwrap_or(None),
        row.get(11).unwrap_or(None),
        row.get(12).unwrap_or_default(),
    )
}

fn parse_shadowing(r: ShadowingRaw) -> Result<ShadowingAttempt> {
    let missed_words: Vec<String> =
        r.11.as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
    Ok(ShadowingAttempt {
        id: parse_uuid("shadowing_attempts.id", &r.0)?,
        source_kind: ShadowingSourceKind::from_str(&r.1)?,
        target_text: r.2,
        ref_audio_path: r.3,
        ref_start_ms: r.4,
        ref_end_ms: r.5,
        user_audio_path: r.6,
        contour_score: r.7,
        duration_ratio: r.8.map(|v| v as f32),
        voiced_ratio: r.9.map(|v| v as f32),
        transcript: r.10,
        missed_words,
        created_at: r.12,
    })
}

pub(crate) fn query_all_shadowing_attempts(conn: &Connection) -> Result<Vec<ShadowingAttempt>> {
    let mut stmt = conn.prepare(
        "SELECT id, source_kind, target_text, ref_audio_path, ref_start_ms, ref_end_ms,
                user_audio_path, contour_score, duration_ratio, voiced_ratio,
                transcript, missed_words_json, created_at
         FROM shadowing_attempts ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_shadowing_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_shadowing).collect()
}

pub(crate) fn upsert_shadowing_backup_rows(
    conn: &Connection,
    user_dir: &std::path::Path,
    attempts: &[ShadowingAttempt],
    report: &mut ImportBackupReport,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO shadowing_attempts (
            id, source_kind, target_text, ref_audio_path, ref_start_ms, ref_end_ms,
            user_audio_path, contour_score, duration_ratio, voiced_ratio,
            transcript, missed_words_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(id) DO UPDATE SET
            source_kind = excluded.source_kind,
            target_text = excluded.target_text,
            ref_audio_path = COALESCE(excluded.ref_audio_path, shadowing_attempts.ref_audio_path),
            ref_start_ms = excluded.ref_start_ms,
            ref_end_ms = excluded.ref_end_ms,
            user_audio_path = excluded.user_audio_path,
            contour_score = excluded.contour_score,
            duration_ratio = excluded.duration_ratio,
            voiced_ratio = excluded.voiced_ratio,
            transcript = excluded.transcript,
            missed_words_json = excluded.missed_words_json",
    )?;
    let mut existing_user =
        conn.prepare("SELECT user_audio_path FROM shadowing_attempts WHERE id = ?1")?;
    for a in attempts {
        let local_user: Option<String> = existing_user
            .query_row(params![a.id.to_string()], |r| r.get(0))
            .optional()?;
        let cand_user = crate::backup::normalize_incoming_opt(user_dir, Some(&a.user_audio_path));
        let merged_user =
            crate::backup::merge_audio_path(user_dir, local_user.as_deref(), cand_user.as_deref())
                .unwrap_or_default();
        let cand_ref = crate::backup::normalize_incoming_opt(user_dir, a.ref_audio_path.as_deref());
        let missed_json = serde_json::to_string(&a.missed_words)?;
        stmt.execute(params![
            a.id.to_string(),
            a.source_kind.as_str(),
            a.target_text,
            cand_ref,
            a.ref_start_ms,
            a.ref_end_ms,
            merged_user,
            a.contour_score,
            a.duration_ratio.map(f64::from),
            a.voiced_ratio.map(f64::from),
            a.transcript,
            missed_json,
            a.created_at,
        ])?;
        report.shadowing_attempts += 1;
    }
    Ok(())
}
