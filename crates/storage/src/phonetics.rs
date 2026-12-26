use std::str::FromStr;

use english_core::{
    PhonemeConfusionStat, PhonemeMasteryStatus, PhonemeProgress, PhoneticsDiagnosticAnswer,
    PhoneticsDiagnosticRecord, canonical_pair_key, parse_canonical_pair_key,
    promote_phoneme_mastery,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::Result;
use crate::{Storage, parse_uuid};

impl Storage {
    pub fn list_phoneme_progress(&self) -> Result<Vec<PhonemeProgress>> {
        query_all_phoneme_progress(&self.conn)
    }

    pub fn get_phoneme_progress(&self, phoneme_id: &str) -> Result<Option<PhonemeProgress>> {
        query_phoneme_progress(&self.conn, phoneme_id)
    }

    /// Increments play count for `phoneme_id`, promoting `Unseen` -> `Learning` when applicable.
    pub fn record_phoneme_play(
        &self,
        phoneme_id: &str,
        now_ms: i64,
    ) -> Result<PhonemeProgress> {
        let id = phoneme_id.trim().to_ascii_lowercase();
        let mut prog = query_phoneme_progress(&self.conn, &id)?
            .unwrap_or_else(|| PhonemeProgress::new(id.clone()));
        prog.play_count += 1;
        prog.last_practiced_at = Some(now_ms);
        promote_phoneme_mastery(&mut prog);
        upsert_phoneme_progress(&self.conn, &prog)?;
        Ok(prog)
    }

    /// Atomically updates both phonemes' drill counters (with mastery promotion) and the canonical
    /// pair confusion stat inside a single SQLite transaction.
    pub fn record_phoneme_drill_outcome(
        &self,
        phoneme_a: &str,
        phoneme_b: &str,
        correct: bool,
        now_ms: i64,
    ) -> Result<(PhonemeProgress, PhonemeProgress, PhonemeConfusionStat)> {
        let id_a = phoneme_a.trim().to_ascii_lowercase();
        let id_b = phoneme_b.trim().to_ascii_lowercase();
        let tx = self.conn.unchecked_transaction()?;

        let mut pa =
            query_phoneme_progress(&tx, &id_a)?.unwrap_or_else(|| PhonemeProgress::new(id_a.clone()));
        let mut pb =
            query_phoneme_progress(&tx, &id_b)?.unwrap_or_else(|| PhonemeProgress::new(id_b.clone()));
        for p in [&mut pa, &mut pb] {
            if correct {
                p.correct_count += 1;
            } else {
                p.wrong_count += 1;
            }
            p.last_practiced_at = Some(now_ms);
            promote_phoneme_mastery(p);
            upsert_phoneme_progress(&tx, p)?;
        }

        let pair_key = canonical_pair_key(&id_a, &id_b);
        let (canon_a, canon_b) = parse_canonical_pair_key(&pair_key)
            .map(|(x, y)| (x.to_owned(), y.to_owned()))
            .unwrap_or_else(|| (id_a.clone(), id_b.clone()));
        let mut conf = query_phoneme_confusion(&tx, &pair_key)?.unwrap_or(PhonemeConfusionStat {
            pair_key: pair_key.clone(),
            phoneme_a: canon_a,
            phoneme_b: canon_b,
            attempts: 0,
            correct: 0,
            wrong: 0,
            streak: 0,
            last_practiced_at: None,
        });
        conf.attempts += 1;
        if correct {
            conf.correct += 1;
            conf.streak += 1;
        } else {
            conf.wrong += 1;
            conf.streak = 0;
        }
        conf.last_practiced_at = Some(now_ms);
        upsert_phoneme_confusion(&tx, &conf)?;

        tx.commit()?;
        Ok((pa, pb, conf))
    }

    pub fn set_phoneme_status(
        &self,
        phoneme_id: &str,
        status: PhonemeMasteryStatus,
        now_ms: i64,
    ) -> Result<PhonemeProgress> {
        let id = phoneme_id.trim().to_ascii_lowercase();
        let mut prog = query_phoneme_progress(&self.conn, &id)?
            .unwrap_or_else(|| PhonemeProgress::new(id.clone()));
        prog.status = status;
        prog.last_practiced_at = Some(now_ms);
        upsert_phoneme_progress(&self.conn, &prog)?;
        Ok(prog)
    }

    pub fn list_phoneme_confusions(&self) -> Result<Vec<PhonemeConfusionStat>> {
        query_all_phoneme_confusions(&self.conn)
    }

    pub fn save_phonetics_diagnostic(&self, rec: &PhoneticsDiagnosticRecord) -> Result<()> {
        upsert_phonetics_diagnostic(&self.conn, rec)
    }

    pub fn list_phonetics_diagnostics(&self, limit: usize) -> Result<Vec<PhoneticsDiagnosticRecord>> {
        let lim = limit.max(1) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, total_questions, correct_count, weak_packs_json, answers_json, created_at
             FROM phonetics_diagnostics
             ORDER BY created_at DESC, id ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![lim], |row| Ok(map_diagnostic_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_diagnostic).collect()
    }

    pub fn set_phonetics_onboarding_done(&self, done: bool, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE learner_profile
             SET phonetics_onboarding_done = ?1, updated_at = ?2
             WHERE id = 1",
            params![i32::from(done), now_ms],
        )?;
        Ok(())
    }
}

pub(crate) fn query_phoneme_progress(
    conn: &Connection,
    phoneme_id: &str,
) -> Result<Option<PhonemeProgress>> {
    let mut stmt = conn.prepare(
        "SELECT phoneme_id, status, play_count, correct_count, wrong_count, last_practiced_at
         FROM phoneme_progress WHERE phoneme_id = ?1",
    )?;
    stmt.query_row(params![phoneme_id], |row| Ok(map_progress_raw(row)))
        .optional()?
        .map(parse_progress)
        .transpose()
}

pub(crate) fn query_all_phoneme_progress(conn: &Connection) -> Result<Vec<PhonemeProgress>> {
    let mut stmt = conn.prepare(
        "SELECT phoneme_id, status, play_count, correct_count, wrong_count, last_practiced_at
         FROM phoneme_progress ORDER BY phoneme_id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_progress_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_progress).collect()
}

fn upsert_phoneme_progress(conn: &Connection, prog: &PhonemeProgress) -> Result<()> {
    conn.execute(
        "INSERT INTO phoneme_progress
         (phoneme_id, status, play_count, correct_count, wrong_count, last_practiced_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(phoneme_id) DO UPDATE SET
           status = excluded.status,
           play_count = excluded.play_count,
           correct_count = excluded.correct_count,
           wrong_count = excluded.wrong_count,
           last_practiced_at = excluded.last_practiced_at",
        params![
            prog.phoneme_id,
            prog.status.as_str(),
            prog.play_count,
            prog.correct_count,
            prog.wrong_count,
            prog.last_practiced_at,
        ],
    )?;
    Ok(())
}

fn query_phoneme_confusion(
    conn: &Connection,
    pair_key: &str,
) -> Result<Option<PhonemeConfusionStat>> {
    let mut stmt = conn.prepare(
        "SELECT pair_key, phoneme_a, phoneme_b, attempts, correct, wrong, streak, last_practiced_at
         FROM phoneme_confusion_stats WHERE pair_key = ?1",
    )?;
    stmt.query_row(params![pair_key], |row| Ok(map_confusion_raw(row)))
        .optional()?
        .map(Ok)
        .transpose()
}

pub(crate) fn query_all_phoneme_confusions(conn: &Connection) -> Result<Vec<PhonemeConfusionStat>> {
    let mut stmt = conn.prepare(
        "SELECT pair_key, phoneme_a, phoneme_b, attempts, correct, wrong, streak, last_practiced_at
         FROM phoneme_confusion_stats
         ORDER BY wrong DESC, attempts DESC, pair_key ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_confusion_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn upsert_phoneme_confusion(conn: &Connection, stat: &PhonemeConfusionStat) -> Result<()> {
    conn.execute(
        "INSERT INTO phoneme_confusion_stats
         (pair_key, phoneme_a, phoneme_b, attempts, correct, wrong, streak, last_practiced_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(pair_key) DO UPDATE SET
           attempts = excluded.attempts,
           correct = excluded.correct,
           wrong = excluded.wrong,
           streak = excluded.streak,
           last_practiced_at = excluded.last_practiced_at",
        params![
            stat.pair_key,
            stat.phoneme_a,
            stat.phoneme_b,
            stat.attempts,
            stat.correct,
            stat.wrong,
            stat.streak,
            stat.last_practiced_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn query_all_phonetics_diagnostics(
    conn: &Connection,
) -> Result<Vec<PhoneticsDiagnosticRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, total_questions, correct_count, weak_packs_json, answers_json, created_at
         FROM phonetics_diagnostics ORDER BY created_at DESC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_diagnostic_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_diagnostic).collect()
}

fn upsert_phonetics_diagnostic(conn: &Connection, rec: &PhoneticsDiagnosticRecord) -> Result<()> {
    let weak_json = serde_json::to_string(&rec.weak_packs)?;
    let answers_json = serde_json::to_string(&rec.answers)?;
    conn.execute(
        "INSERT INTO phonetics_diagnostics
         (id, total_questions, correct_count, weak_packs_json, answers_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
           total_questions = excluded.total_questions,
           correct_count = excluded.correct_count,
           weak_packs_json = excluded.weak_packs_json,
           answers_json = excluded.answers_json",
        params![
            rec.id.to_string(),
            rec.total_questions,
            rec.correct_count,
            weak_json,
            answers_json,
            rec.created_at,
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_phonetics_backup_rows(
    conn: &Connection,
    progress: &[PhonemeProgress],
    confusions: &[PhonemeConfusionStat],
    diagnostics: &[PhoneticsDiagnosticRecord],
    report: &mut crate::ImportBackupReport,
) -> Result<()> {
    for p in progress {
        upsert_phoneme_progress(conn, p)?;
        report.phoneme_progress += 1;
    }
    for c in confusions {
        upsert_phoneme_confusion(conn, c)?;
        report.phoneme_confusions += 1;
    }
    for d in diagnostics {
        upsert_phonetics_diagnostic(conn, d)?;
        report.phonetics_diagnostics += 1;
    }
    Ok(())
}

type ProgressRaw = (String, String, i32, i32, i32, Option<i64>);
type DiagnosticRaw = (String, i32, i32, String, String, i64);

fn map_progress_raw(row: &Row<'_>) -> ProgressRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_else(|_| "unseen".to_owned()),
        row.get(2).unwrap_or(0),
        row.get(3).unwrap_or(0),
        row.get(4).unwrap_or(0),
        row.get(5).unwrap_or(None),
    )
}

fn parse_progress(r: ProgressRaw) -> Result<PhonemeProgress> {
    Ok(PhonemeProgress {
        phoneme_id: r.0,
        status: PhonemeMasteryStatus::from_str(&r.1)?,
        play_count: r.2,
        correct_count: r.3,
        wrong_count: r.4,
        last_practiced_at: r.5,
    })
}

fn map_confusion_raw(row: &Row<'_>) -> PhonemeConfusionStat {
    PhonemeConfusionStat {
        pair_key: row.get(0).unwrap_or_default(),
        phoneme_a: row.get(1).unwrap_or_default(),
        phoneme_b: row.get(2).unwrap_or_default(),
        attempts: row.get(3).unwrap_or(0),
        correct: row.get(4).unwrap_or(0),
        wrong: row.get(5).unwrap_or(0),
        streak: row.get(6).unwrap_or(0),
        last_practiced_at: row.get(7).unwrap_or(None),
    }
}

fn map_diagnostic_raw(row: &Row<'_>) -> DiagnosticRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or(0),
        row.get(2).unwrap_or(0),
        row.get(3).unwrap_or_else(|_| "[]".to_owned()),
        row.get(4).unwrap_or_else(|_| "[]".to_owned()),
        row.get(5).unwrap_or_default(),
    )
}

fn parse_diagnostic(r: DiagnosticRaw) -> Result<PhoneticsDiagnosticRecord> {
    let weak_packs: Vec<String> = serde_json::from_str(&r.3)?;
    let answers: Vec<PhoneticsDiagnosticAnswer> = serde_json::from_str(&r.4)?;
    Ok(PhoneticsDiagnosticRecord {
        id: parse_uuid("phonetics_diagnostics.id", &r.0)?,
        total_questions: r.1,
        correct_count: r.2,
        weak_packs,
        answers,
        created_at: r.5,
    })
}
