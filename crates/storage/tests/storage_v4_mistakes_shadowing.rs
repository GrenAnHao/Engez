use std::collections::BTreeSet;

use english_core::{
    Mistake, MistakeErrorTag, MistakeSource, RemediationDrillKind, ShadowingAttempt,
    ShadowingSourceKind,
};
use english_storage::{SCHEMA_VERSION, Storage, schema};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn ts(y: i32, m: u32, d: u32, h: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400_000 + i64::from(h) * 3_600_000
}

fn mk_mistake(source: MistakeSource, orig: &str, corr: &str, created_at: i64) -> Mistake {
    Mistake {
        id: Uuid::new_v4(),
        original: orig.to_owned(),
        corrected: corr.to_owned(),
        error_type: None,
        source: Some(source),
        material_id: None,
        created_at,
        resolved: false,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: created_at,
    }
}

#[test]
fn fresh_v7_has_21_tables_and_idempotent_migrate() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(SCHEMA_VERSION, 7);
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);

    let conn = Connection::open(&db_path).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    let tables: BTreeSet<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(tables.len(), 21, "tables={tables:?}");
    assert!(tables.contains("shadowing_attempts"));
    assert!(tables.contains("study_active_days"));
}

#[test]
fn upgrades_v3_database_losslessly_with_v3_bak_and_widened_check() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let unresolved_id = Uuid::new_v4();
    let resolved_id = Uuid::new_v4();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V3).unwrap();
        conn.execute(
            "INSERT INTO mistakes (id, original, corrected, error_type, source, material_id, created_at, resolved)
             VALUES (?1, 'he go', 'he goes', 'grammar', 'speaking', NULL, 1000, 0)",
            rusqlite::params![unresolved_id.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mistakes (id, original, corrected, error_type, source, material_id, created_at, resolved)
             VALUES (?1, 'goed', 'went', 'tense', 'speaking', NULL, 2000, 1)",
            rusqlite::params![resolved_id.to_string()],
        )
        .unwrap();
        conn.execute_batch("PRAGMA user_version = 3;").unwrap();
    }

    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(dir.path().join("user-data.db.v3.bak").is_file());

    let u = st.get_mistake(unresolved_id).unwrap().unwrap();
    assert_eq!(u.occurrence_count, 1);
    assert_eq!(u.correct_streak, 0);
    assert!(!u.resolved);
    assert_eq!(u.updated_at, 1000);

    let r = st.get_mistake(resolved_id).unwrap().unwrap();
    assert_eq!(r.occurrence_count, 1);
    assert_eq!(r.correct_streak, 3);
    assert!(r.resolved);
    assert_eq!(r.updated_at, 2000);

    // New v4 sources are now allowed by the rebuilt CHECK constraint.
    for src in [
        MistakeSource::Vocab,
        MistakeSource::Spelling,
        MistakeSource::Pronunciation,
        MistakeSource::Grammar,
    ] {
        let mut m = mk_mistake(src, "orig", &format!("corr-{}", src.as_str()), 3000);
        m.error_tag = Some(MistakeErrorTag::VOCAB_MEANING.to_owned());
        st.insert_mistake(&m).unwrap();
    }
    assert_eq!(st.list_mistakes().unwrap().len(), 6);
}

#[test]
fn upgrades_v2_database_directly_to_v4_with_v2_bak() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
        conn.execute(
            "INSERT INTO learner_profile (
                id, goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, updated_at
             ) VALUES (1, '[\"daily\"]', 'B1', 20, 'b1-oxford', 15, 3000, 1, 'local', NULL, 1.0, NULL, 999)",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
    }

    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(dir.path().join("user-data.db.v2.bak").is_file());
    assert!(st.get_learner_profile().unwrap().is_some());
}

#[test]
fn dedup_tagging_remediation_shadowing_and_legacy_backup_import() {
    let dir = tempdir().unwrap();
    let st = Storage::open(&dir.path().join("user-data.db")).unwrap();
    st.migrate().unwrap();

    // 1. Dedup bumping on unresolved identical (source, normalized corrected, pair key).
    let mut m1 = mk_mistake(
        MistakeSource::Pronunciation,
        "sink",
        "Think!",
        ts(2026, 12, 20, 9),
    );
    m1.phoneme_pair_key = Some("s|th".to_owned());
    m1.error_tag = Some(MistakeErrorTag::PRONUNCIATION_MINIMAL_PAIR.to_owned());
    let saved1 = st.record_or_bump_mistake(&m1).unwrap();
    assert_eq!(saved1.occurrence_count, 1);

    let mut m1_dup = mk_mistake(
        MistakeSource::Pronunciation,
        "sink",
        " think ",
        ts(2026, 12, 21, 9),
    );
    m1_dup.phoneme_pair_key = Some("s|th".to_owned());
    let bumped = st.record_or_bump_mistake(&m1_dup).unwrap();
    assert_eq!(bumped.id, saved1.id);
    assert_eq!(bumped.occurrence_count, 2);
    assert_eq!(bumped.correct_streak, 0);

    // 2. Listening cause tag update + cross-day 3-streak remediation.
    let lm = mk_mistake(
        MistakeSource::Listening,
        "i go",
        "I'd like a latte",
        ts(2026, 12, 21, 10),
    );
    let lm_saved = st.record_or_bump_mistake(&lm).unwrap();
    let tagged = st
        .update_mistake_error_tag(
            lm_saved.id,
            MistakeErrorTag::LISTENING_LINKING,
            None,
            ts(2026, 12, 21, 11),
        )
        .unwrap();
    assert_eq!(
        tagged.error_tag.as_deref(),
        Some(MistakeErrorTag::LISTENING_LINKING)
    );

    let (d1, inc1) = st
        .record_mistake_remediation(
            lm_saved.id,
            true,
            RemediationDrillKind::Dictation,
            ts(2026, 12, 22, 9),
        )
        .unwrap();
    assert!(inc1 && d1.correct_streak == 1 && !d1.resolved);
    let (d1b, inc1b) = st
        .record_mistake_remediation(
            lm_saved.id,
            true,
            RemediationDrillKind::Choice,
            ts(2026, 12, 22, 18),
        )
        .unwrap();
    assert!(!inc1b && d1b.correct_streak == 1);
    let (d2, inc2) = st
        .record_mistake_remediation(
            lm_saved.id,
            true,
            RemediationDrillKind::Dictation,
            ts(2026, 12, 23, 9),
        )
        .unwrap();
    assert!(inc2 && d2.correct_streak == 2 && !d2.resolved);
    let (d3, inc3) = st
        .record_mistake_remediation(
            lm_saved.id,
            true,
            RemediationDrillKind::Choice,
            ts(2026, 12, 24, 9),
        )
        .unwrap();
    assert!(inc3 && d3.correct_streak == 3 && d3.resolved);

    // 3. Shadowing CRUD.
    let att = ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Listening,
        target_text: "Do you like coffee?".to_owned(),
        ref_audio_path: Some("fixtures/ref.mp3".to_owned()),
        ref_start_ms: Some(100),
        ref_end_ms: Some(1800),
        user_audio_path: "fixtures/user.wav".to_owned(),
        contour_score: Some(88),
        duration_ratio: Some(1.05),
        voiced_ratio: Some(0.62),
        transcript: Some("Do you like coffee".to_owned()),
        missed_words: vec!["coffee".to_owned()],
        created_at: ts(2026, 12, 25, 10),
    };
    st.insert_shadowing_attempt(&att).unwrap();
    let list = st.list_recent_shadowing_attempts(5).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].contour_score, Some(88));
    assert_eq!(list[0].missed_words, vec!["coffee"]);

    // 4. Export v4 -> import fresh DB round-trip.
    let json = st.export_all_json(ts(2026, 12, 26, 10)).unwrap();
    assert!(json.contains(&format!("\"schema_version\": {SCHEMA_VERSION}")));
    let dir2 = tempdir().unwrap();
    let st2 = Storage::open(&dir2.path().join("restored.db")).unwrap();
    st2.migrate().unwrap();
    let rep = st2.import_backup_json(&json).unwrap();
    assert_eq!(rep.shadowing_attempts, 1);
    assert_eq!(rep.mistakes, 2);
    assert_eq!(
        st2.get_mistake(lm_saved.id)
            .unwrap()
            .unwrap()
            .correct_streak,
        3
    );

    st.delete_shadowing_attempt(att.id).unwrap();
    assert!(st.list_recent_shadowing_attempts(5).unwrap().is_empty());

    // 3b. list_all_shadowing_attempts returns > 12 rows in DESC order.
    let mut inserted_ids = Vec::new();
    for i in 0..15 {
        let row = ShadowingAttempt {
            id: Uuid::new_v4(),
            source_kind: ShadowingSourceKind::Unit,
            target_text: format!("Sentence {i}"),
            ref_audio_path: None,
            ref_start_ms: None,
            ref_end_ms: None,
            user_audio_path: format!("audio/s{i}.wav"),
            contour_score: Some(60 + i),
            duration_ratio: Some(1.0),
            voiced_ratio: Some(0.5),
            transcript: None,
            missed_words: Vec::new(),
            created_at: ts(2026, 12, 1 + i as u32, 9),
        };
        inserted_ids.push(row.id);
        st.insert_shadowing_attempt(&row).unwrap();
    }
    let all_rows = st.list_all_shadowing_attempts().unwrap();
    assert_eq!(all_rows.len(), 15);
    assert_eq!(all_rows[0].id, inserted_ids[14]);
    assert_eq!(all_rows[14].id, inserted_ids[0]);
    for win in all_rows.windows(2) {
        assert!(win[0].created_at >= win[1].created_at);
    }

    // 5. Importing a legacy v3 backup omitting v4 fields and shadowing_attempts succeeds.
    let legacy_v3 = format!(
        r#"{{
          "schema_version": 3,
          "exported_at_ms": 12345,
          "materials": [],
          "segments": [],
          "items": [],
          "cards": [],
          "reviews": [],
          "mistakes": [{{
            "id": "{}",
            "original": "old err",
            "corrected": "old fixed",
            "error_type": "grammar",
            "source": "speaking",
            "material_id": null,
            "created_at": 1000,
            "resolved": true
          }}],
          "speaking_sessions": []
        }}"#,
        Uuid::new_v4()
    );
    let rep_legacy = st2.import_backup_json(&legacy_v3).unwrap();
    assert_eq!(rep_legacy.mistakes, 1);
    assert_eq!(rep_legacy.shadowing_attempts, 0);
    let legacy_loaded = st2
        .list_mistakes()
        .unwrap()
        .into_iter()
        .find(|m| m.corrected == "old fixed")
        .unwrap();
    assert_eq!(legacy_loaded.correct_streak, 3);
    assert_eq!(legacy_loaded.occurrence_count, 1);
    assert_eq!(legacy_loaded.updated_at, 1000);
}
