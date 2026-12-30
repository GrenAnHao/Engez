use std::collections::{BTreeMap, HashMap};

use english_core::{StudyActiveDay, is_valid_study_day_key};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Storage;
use crate::error::{Result, StorageError};
use crate::v2::ImportBackupReport;

pub(crate) fn query_all_study_active_days(conn: &Connection) -> Result<Vec<StudyActiveDay>> {
    let mut stmt = conn.prepare(
        "SELECT study_day, active_ms, updated_at
         FROM study_active_days
         ORDER BY study_day ASC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(StudyActiveDay {
                study_day: row.get(0)?,
                active_ms: row.get(1)?,
                updated_at: row.get(2)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn upsert_study_active_backup_rows(
    tx: &Connection,
    rows: &[StudyActiveDay],
    report: &mut ImportBackupReport,
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare(
        "INSERT INTO study_active_days (study_day, active_ms, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(study_day) DO UPDATE SET
             active_ms = MAX(study_active_days.active_ms, excluded.active_ms),
             updated_at = MAX(study_active_days.updated_at, excluded.updated_at)",
    )?;
    for row in rows {
        if !is_valid_study_day_key(&row.study_day) || row.active_ms < 0 {
            continue;
        }
        stmt.execute(params![row.study_day, row.active_ms, row.updated_at])?;
        report.study_active_days += 1;
    }
    Ok(())
}

impl Storage {
    /// Atomically adds positive active-study millisecond deltas for one or more local study days
    /// (`YYYY-MM-DD`) in a single SQLite transaction, returning the post-commit totals for each
    /// updated day.
    ///
    /// - Rejects any malformed `study_day` key without writing anything.
    /// - Ignores non-positive deltas; when no positive deltas remain, returns an empty map without
    ///   opening a write transaction.
    pub fn add_study_active_batch(
        &self,
        deltas: &[(String, i64)],
        now_ms: i64,
    ) -> Result<HashMap<String, i64>> {
        let mut positive: BTreeMap<&str, i64> = BTreeMap::new();
        for (day, delta_ms) in deltas {
            if !is_valid_study_day_key(day) {
                return Err(StorageError::InvalidDatabase(format!(
                    "非法学习日键：{day}（必须为 YYYY-MM-DD）"
                )));
            }
            if *delta_ms > 0 {
                positive
                    .entry(day.as_str())
                    .and_modify(|v| *v = v.saturating_add(*delta_ms))
                    .or_insert(*delta_ms);
            }
        }
        if positive.is_empty() {
            return Ok(HashMap::new());
        }

        let tx = self.conn.unchecked_transaction()?;
        let mut totals = HashMap::with_capacity(positive.len());
        {
            let mut upsert = tx.prepare(
                "INSERT INTO study_active_days (study_day, active_ms, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(study_day) DO UPDATE SET
                     active_ms = study_active_days.active_ms + excluded.active_ms,
                     updated_at = MAX(study_active_days.updated_at, excluded.updated_at)",
            )?;
            let mut select =
                tx.prepare("SELECT active_ms FROM study_active_days WHERE study_day = ?1")?;
            for (day, delta_ms) in positive {
                upsert.execute(params![day, delta_ms, now_ms])?;
                let total: i64 = select.query_row(params![day], |r| r.get(0))?;
                totals.insert(day.to_owned(), total);
            }
        }
        tx.commit()?;
        Ok(totals)
    }

    /// Returns persisted foreground active milliseconds for `study_day` (`0` when no row exists).
    pub fn get_study_active_ms(&self, study_day: &str) -> Result<i64> {
        let val: Option<i64> = self
            .conn
            .query_row(
                "SELECT active_ms FROM study_active_days WHERE study_day = ?1",
                params![study_day],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or(0).max(0))
    }

    /// Lists all persisted study active day rows ordered by `study_day ASC`.
    pub fn list_study_active_days(&self) -> Result<Vec<StudyActiveDay>> {
        query_all_study_active_days(&self.conn)
    }
}
