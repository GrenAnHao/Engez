use english_core::{LearnerProfile, TtsMode};
use english_storage::{DatabaseExport, SCHEMA_VERSION, Storage};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn fresh_v6_has_three_preference_columns_defaults_and_is_idempotent() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("user-data.db");
    let st = Storage::open(&db).unwrap();
    st.migrate().unwrap();
    assert_eq!(SCHEMA_VERSION, 7);
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);

    let conn = Connection::open(&db).unwrap();
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 21);
    let mut stmt2 = conn.prepare("PRAGMA table_info(learner_profile)").unwrap();
    let mut found: Vec<(String, String)> = Vec::new();
    {
        let rows = stmt2
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                ))
            })
            .unwrap();
        for r in rows {
            found.push(r.unwrap());
        }
    }
    let def_of = |col: &str| {
        found
            .iter()
            .find(|(n, _)| n == col)
            .map(|(_, d)| d.as_str())
    };
    assert_eq!(def_of("desired_retention"), Some("0.90"));
    assert_eq!(def_of("day_rollover_hour"), Some("4"));
    assert_eq!(def_of("listening_material_rate"), Some("1.0"));
    drop(stmt2);
    drop(conn);

    let p = st.get_learner_profile().unwrap().unwrap_or_default();
    assert_eq!(p.desired_retention, 0.90);
    assert_eq!(p.day_rollover_hour, 4);
    assert_eq!(p.listening_material_rate, 1.0);
    assert!(
        !dir.path().join("user-data.db.v5.bak").exists(),
        "fresh install does not create .v5.bak"
    );
    assert!(
        !dir.path().join("user-data.db.v6.bak").exists(),
        "fresh install does not create .v6.bak"
    );
}

#[test]
fn true_v5_schema_migrates_with_v5_bak_and_preserves_existing_values() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("user-data.db");
    {
        let st = Storage::open(&db).unwrap();
        st.migrate().unwrap();
        let p = LearnerProfile {
            tts_rate: 1.12,
            tts_mode: TtsMode::OpenAi,
            openai_tts_voice: "nova".to_owned(),
            openai_tts_model: "tts-1-hd".to_owned(),
            phonetics_onboarding_done: true,
            updated_at: 12_345,
            ..LearnerProfile::default()
        };
        st.upsert_learner_profile(&p).unwrap();
    }
    // Rebuild learner_profile to exact pre-v6 column list and set user_version = 5.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             ALTER TABLE learner_profile RENAME TO learner_profile_v6_tmp;
             CREATE TABLE learner_profile (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                goals_json TEXT NOT NULL,
                cefr_level TEXT NOT NULL CHECK (cefr_level IN ('A1','A2','B1','B2','C1')),
                daily_minutes INTEGER NOT NULL,
                active_wordbook_id TEXT,
                daily_new_words INTEGER NOT NULL,
                placement_vocab_est INTEGER,
                onboarding_completed INTEGER NOT NULL DEFAULT 0,
                tts_mode TEXT NOT NULL DEFAULT 'local',
                tts_voice TEXT,
                tts_rate REAL NOT NULL DEFAULT 1.0,
                external_ecdict_path TEXT,
                phonetics_onboarding_done INTEGER NOT NULL DEFAULT 0,
                openai_tts_voice TEXT NOT NULL DEFAULT 'alloy',
                openai_tts_model TEXT NOT NULL DEFAULT 'tts-1',
                updated_at INTEGER NOT NULL
             );
             INSERT INTO learner_profile SELECT
                id, goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, phonetics_onboarding_done, openai_tts_voice, openai_tts_model,
                updated_at
             FROM learner_profile_v6_tmp;
             DROP TABLE learner_profile_v6_tmp;
             PRAGMA user_version = 5;",
        )
        .unwrap();
    }

    let st = Storage::open(&db).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);

    let bak_path = dir.path().join("user-data.db.v5.bak");
    assert!(
        bak_path.is_file(),
        ".v5.bak created before v5->v6 migration"
    );
    let bak_conn = Connection::open(&bak_path).unwrap();
    let bak_ver: u32 = bak_conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bak_ver, 5);
    let has_v6_col_in_bak: bool = bak_conn
        .prepare(
            "SELECT 1 FROM pragma_table_info('learner_profile') WHERE name = 'desired_retention'",
        )
        .unwrap()
        .exists([])
        .unwrap();
    assert!(!has_v6_col_in_bak, ".v5.bak has pre-v6 table schema");
    drop(bak_conn);

    let p = st.get_learner_profile().unwrap().unwrap();
    assert!((p.tts_rate - 1.12).abs() < 1e-6);
    assert_eq!(p.tts_mode, TtsMode::OpenAi);
    assert_eq!(p.openai_tts_voice, "nova");
    assert_eq!(p.openai_tts_model, "tts-1-hd");
    assert!(p.phonetics_onboarding_done);
    assert_eq!(p.updated_at, 12_345);
    assert_eq!(p.desired_retention, 0.90);
    assert_eq!(p.day_rollover_hour, 4);
    assert_eq!(p.listening_material_rate, 1.0);

    // New columns round-trip via upsert and reload.
    let mut p2 = p.clone();
    p2.desired_retention = 0.84;
    p2.day_rollover_hour = 6;
    p2.listening_material_rate = 1.18;
    p2.updated_at += 100;
    st.upsert_learner_profile(&p2).unwrap();
    let reloaded = st.get_learner_profile().unwrap().unwrap();
    assert!((reloaded.desired_retention - 0.84).abs() < 1e-9);
    assert_eq!(reloaded.day_rollover_hour, 6);
    assert!((reloaded.listening_material_rate - 1.18).abs() < 1e-9);

    // User export JSON contains all three fields.
    let export = st.export_user_data(50_000).unwrap();
    assert_eq!(export.schema_version, SCHEMA_VERSION);
    let pj = serde_json::to_value(export.learner_profile.unwrap()).unwrap();
    assert_eq!(pj["day_rollover_hour"], serde_json::json!(6));
}

#[test]
fn v5_json_backup_without_new_fields_imports_with_defaults() {
    let dir = tempdir().unwrap();
    let src_dir = dir.path().join("src");
    let dst_dir = dir.path().join("dst");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();

    let src = Storage::open_with_user_dir(&src_dir.join("user-data.db"), &src_dir).unwrap();
    src.migrate().unwrap();
    let p = LearnerProfile {
        cefr_level: english_core::CefrLevel::B1,
        desired_retention: 0.88,
        day_rollover_hour: 5,
        listening_material_rate: 1.05,
        updated_at: 1_000,
        ..LearnerProfile::default()
    };
    src.upsert_learner_profile(&p).unwrap();
    let export: DatabaseExport = src.export_user_data(2_000).unwrap();
    let mut val = serde_json::to_value(&export).unwrap();
    val["schema_version"] = serde_json::json!(5);
    if let Some(obj) = val["learner_profile"].as_object_mut() {
        obj.remove("desired_retention");
        obj.remove("day_rollover_hour");
        obj.remove("listening_material_rate");
    }

    let dst = Storage::open_with_user_dir(&dst_dir.join("user-data.db"), &dst_dir).unwrap();
    dst.migrate().unwrap();
    dst.import_backup_json(&serde_json::to_string(&val).unwrap())
        .unwrap();
    let dp = dst.get_learner_profile().unwrap().unwrap();
    assert_eq!(dp.cefr_level, english_core::CefrLevel::B1);
    assert_eq!(dp.desired_retention, 0.90);
    assert_eq!(dp.day_rollover_hour, 4);
    assert_eq!(dp.listening_material_rate, 1.0);
}

#[test]
fn storage_boundary_remediation_uses_local_study_day_across_utc_midnight() {
    use english_core::{DayBoundary, Mistake, MistakeSource, RemediationDrillKind};

    let dir = tempdir().unwrap();
    let st = Storage::open(&dir.path().join("user-data.db")).unwrap();
    st.migrate().unwrap();
    let m = Mistake {
        id: uuid::Uuid::new_v4(),
        original: "he go".to_owned(),
        corrected: "he goes".to_owned(),
        error_type: Some("grammar".to_owned()),
        source: Some(MistakeSource::Speaking),
        material_id: None,
        created_at: 1,
        resolved: false,
        occurrence_count: 1,
        error_tag: Some("tense".to_owned()),
        phoneme_pair_key: None,
        detail_json: None,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 1,
    };
    st.record_or_bump_mistake(&m).unwrap();

    // 2026-12-28 00:00:00 UTC epoch ms (computed constant, no chrono import needed in storage tests):
    let mon_utc_ms = 1798416000000i64;
    let local_bj_ms = |day_offset: i64, h: i64, min: i64| -> i64 {
        mon_utc_ms + day_offset * 86_400_000 + h * 3_600_000 + min * 60_000 - 8 * 3_600_000
    };
    let ts1 = local_bj_ms(0, 4, 30);
    let ts2 = local_bj_ms(0, 9, 0);
    let b = DayBoundary::new(28_800, 4);

    let (r1, inc1) = st
        .record_mistake_remediation_with_boundary(m.id, true, RemediationDrillKind::Choice, ts1, b)
        .unwrap();
    let (r2, inc2) = st
        .record_mistake_remediation_with_boundary(
            m.id,
            true,
            RemediationDrillKind::Spelling,
            ts2,
            b,
        )
        .unwrap();
    assert!(inc1);
    assert!(!inc2);
    assert_eq!(r1.correct_streak, 1);
    assert_eq!(r2.correct_streak, 1);
    assert_eq!(r2.last_practiced_day.as_deref(), Some("2026-12-28"));
}
