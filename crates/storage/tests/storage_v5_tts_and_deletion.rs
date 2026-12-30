use english_core::{LearnerGoal, LearnerProfile, TtsMode};
use english_storage::{SCHEMA_VERSION, Storage, schema};
use rusqlite::{Connection, params};
use tempfile::tempdir;
use uuid::Uuid;

fn seed_profile(st: &Storage, prof: &LearnerProfile) {
    st.upsert_learner_profile(prof).unwrap();
}

#[test]
fn fresh_v5_has_21_tables_and_openai_tts_columns() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(SCHEMA_VERSION, 7);
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);

    let conn = Connection::open(&db_path).unwrap();
    let table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(table_count, 21);

    let prof = LearnerProfile {
        tts_mode: TtsMode::OpenAi,
        local_tts_voice: Some("Microsoft David".to_owned()),
        openai_tts_voice: "nova".to_owned(),
        openai_tts_model: "tts-1-hd".to_owned(),
        ..LearnerProfile::default()
    };
    seed_profile(&st, &prof);
    let loaded = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(loaded.local_tts_voice.as_deref(), Some("Microsoft David"));
    assert_eq!(loaded.openai_tts_voice, "nova");
    assert_eq!(loaded.openai_tts_model, "tts-1-hd");
    assert_eq!(loaded.tts_mode, TtsMode::OpenAi);
}

#[test]
fn v4_to_v5_creates_v4_bak_normalizes_edge_and_preserves_local_voice() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V3).unwrap();
        conn.execute_batch(
            "ALTER TABLE learner_profile ADD COLUMN phonetics_onboarding_done INTEGER NOT NULL DEFAULT 0;",
        )
        .unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V4).unwrap();
        conn.execute(
            "INSERT INTO learner_profile (
                id, goals_json, cefr_level, daily_minutes, active_wordbook_id, daily_new_words,
                placement_vocab_est, onboarding_completed, tts_mode, tts_voice, tts_rate,
                external_ecdict_path, phonetics_onboarding_done, updated_at
             ) VALUES (1, '[\"daily\"]', 'A2', 20, 'a2-daily', 15, 2000, 1, 'edge', 'Microsoft Zira', 0.85, NULL, 0, 777)",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA user_version = 4;").unwrap();
    }

    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    let bak = dir.path().join("user-data.db.v4.bak");
    assert!(bak.is_file() && bak.metadata().unwrap().len() > 0);
    assert!(!dir.path().join("user-data.db.v6.bak").exists());
    let bak_bytes = std::fs::read(&bak).unwrap();

    let prof = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(prof.tts_mode, TtsMode::Local);
    assert_eq!(prof.local_tts_voice.as_deref(), Some("Microsoft Zira"));
    assert_eq!(prof.openai_tts_voice, "alloy");
    assert_eq!(prof.openai_tts_model, "tts-1");
    assert_eq!(prof.updated_at, 777);

    // Re-running migrate must not overwrite the v4 checkpoint backup.
    std::thread::sleep(std::time::Duration::from_millis(20));
    st.migrate().unwrap();
    assert_eq!(std::fs::read(&bak).unwrap(), bak_bytes);
}

#[test]
fn v3_direct_to_v5_uses_v3_bak_and_legacy_v4_json_import_maps_tts_voice() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V3).unwrap();
        conn.execute_batch("PRAGMA user_version = 3;").unwrap();
    }
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(dir.path().join("user-data.db.v3.bak").is_file());
    assert!(!dir.path().join("user-data.db.v4.bak").exists());
    assert!(!dir.path().join("user-data.db.v6.bak").exists());

    let legacy_prof = LearnerProfile {
        local_tts_voice: Some("Microsoft David Desktop".to_owned()),
        goals: vec![LearnerGoal::Travel],
        ..LearnerProfile::default()
    };
    seed_profile(&st, &legacy_prof);

    // Build a v4-style JSON export: schema_version = 4, tts_mode = "edge", legacy "tts_voice".
    let json = st.export_user_data_json(2_000).unwrap();
    let mut val: serde_json::Value = serde_json::from_str(&json).unwrap();
    val["schema_version"] = serde_json::json!(4);
    val["learner_profile"]["tts_mode"] = serde_json::json!("edge");
    val["learner_profile"]["tts_voice"] = serde_json::json!("Microsoft David Desktop");
    let obj = val["learner_profile"].as_object_mut().unwrap();
    obj.remove("local_tts_voice");
    obj.remove("openai_tts_voice");
    obj.remove("openai_tts_model");

    let dir2 = tempdir().unwrap();
    let st2 = Storage::open(&dir2.path().join("user-data.db")).unwrap();
    st2.migrate().unwrap();
    st2.import_backup_json(&serde_json::to_string(&val).unwrap())
        .unwrap();
    let restored = st2.get_learner_profile().unwrap().unwrap();
    assert_eq!(restored.tts_mode, TtsMode::Local);
    assert_eq!(
        restored.local_tts_voice.as_deref(),
        Some("Microsoft David Desktop")
    );
    assert_eq!(restored.openai_tts_voice, "alloy");
    assert_eq!(restored.openai_tts_model, "tts-1");
}

#[test]
fn delete_card_cascades_reviews_and_audio_reference_checks_cover_all_tables() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();

    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card1 = Uuid::new_v4();
    let card2 = Uuid::new_v4();
    let shared_audio = dir.path().join("shared.wav").to_string_lossy().into_owned();
    let session_audio = dir.path().join("sess.wav").to_string_lossy().into_owned();
    let user_sh_audio = dir
        .path()
        .join("sh_user.wav")
        .to_string_lossy()
        .into_owned();

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute(
            "INSERT INTO materials (id, title, source_type, audio_path, created_at, updated_at) VALUES (?1, 'M', 'audio', ?2, 1, 1)",
            params![mat_id.to_string(), shared_audio],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items (id, kind, text, source_material_id, created_at) VALUES (?1, 'listening_clip', 'hi', ?2, 1)",
            params![item_id.to_string(), mat_id.to_string()],
        )
        .unwrap();
        let front = serde_json::json!({
            "material_id": mat_id.to_string(),
            "segment_id": null,
            "audio_path": shared_audio,
            "start_ms": 0,
            "end_ms": 1000
        })
        .to_string();
        conn.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, created_at) VALUES (?1, ?2, 'listening', ?3, 'hi', 0, 1)",
            params![card1.to_string(), item_id.to_string(), front],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, created_at) VALUES (?1, ?2, 'word', 'hello', '你好', 0, 1)",
            params![card2.to_string(), item_id.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at) VALUES (?1, ?2, 3, 10)",
            params![Uuid::new_v4().to_string(), card1.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO speaking_sessions (id, item_id, audio_path, created_at) VALUES (?1, ?2, ?3, 10)",
            params![Uuid::new_v4().to_string(), item_id.to_string(), session_audio],
        )
        .unwrap();
        let sh_id = Uuid::new_v4();
        conn.execute(
            "INSERT INTO shadowing_attempts (id, source_kind, target_text, ref_audio_path, user_audio_path, created_at)
             VALUES (?1, 'custom', 'hi', ?2, ?3, 10)",
            params![sh_id.to_string(), session_audio, user_sh_audio],
        )
        .unwrap();
    }

    // shared_audio is referenced by both materials and cards.front.
    assert!(st.is_audio_path_referenced(&shared_audio).unwrap());
    assert!(st.is_audio_path_referenced(&session_audio).unwrap());
    assert!(st.is_audio_path_referenced(&user_sh_audio).unwrap());
    assert!(
        !st.is_audio_path_referenced(&dir.path().join("never.wav").to_string_lossy())
            .unwrap()
    );
    assert!(
        st.is_audio_path_referenced("").unwrap(),
        "empty path must never be treated as unreferenced"
    );

    // Deleting card2 cascades its reviews (create one for card2 first), keeps item.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at) VALUES (?1, ?2, 3, 11)",
            params![Uuid::new_v4().to_string(), card2.to_string()],
        )
        .unwrap();
    }
    st.delete_card(card2).unwrap();
    assert!(
        st.delete_card(card2).is_err(),
        "second delete returns NotFound"
    );
    {
        let conn = Connection::open(&db_path).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM reviews WHERE card_id = ?1",
                params![card2.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
    }

    // Item candidates include speaking_sessions audio and card front audio; after item deletion
    // shared_audio is still referenced by material & shadowing session_audio is still referenced by ref_audio? No: ref_audio is never counted!
    // Note: session_audio IS referenced in shadowing_attempts.ref_audio_path above — verify ref_audio_path is NOT treated as a reference:
    // (is_audio_path_referenced must only check user_audio_path on shadowing_attempts).
    let sh_ref_only = dir
        .path()
        .join("ref_only.mp3")
        .to_string_lossy()
        .into_owned();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO shadowing_attempts (id, source_kind, target_text, ref_audio_path, user_audio_path, created_at)
             VALUES (?1, 'custom', 'ref', ?2, ?3, 11)",
            params![Uuid::new_v4().to_string(), sh_ref_only, dir.path().join("another_user.wav").to_string_lossy().to_string()],
        )
        .unwrap();
    }
    assert!(
        !st.is_audio_path_referenced(&sh_ref_only).unwrap(),
        "shadowing ref_audio_path is not counted as a user-audio reference"
    );

    let item_cands = st.audio_candidates_for_item(item_id).unwrap();
    assert!(item_cands.contains(&session_audio));
    assert!(item_cands.contains(&shared_audio));
    st.delete_item(item_id).unwrap();
    assert!(
        st.is_audio_path_referenced(&shared_audio).unwrap(),
        "material row still references shared_audio after item delete"
    );
    assert!(
        !st.is_audio_path_referenced(&session_audio).unwrap(),
        "session_audio no longer referenced once speaking_session is gone (ref_audio_path ignored)"
    );
    assert_eq!(st.list_cards_by_item(item_id).unwrap().len(), 0);

    // Shadowing user recording only: ref_audio never returned as candidate.
    let sh_row: Vec<(Uuid, Option<String>)> = {
        let conn = Connection::open(&db_path).unwrap();
        let mut stmt = conn
            .prepare("SELECT id, ref_audio_path FROM shadowing_attempts")
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                let s: String = r.get(0)?;
                Ok((Uuid::parse_str(&s).unwrap(), None::<String>))
            })
            .unwrap();
        rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
    };
    let mut found_user_cand = false;
    for (sid, _) in sh_row {
        if let Some(c) = st.user_audio_candidate_for_shadowing_attempt(sid).unwrap()
            && c == user_sh_audio
        {
            found_user_cand = true;
        }
    }
    assert!(found_user_cand);

    let mat_cands = st.audio_candidates_for_material(mat_id).unwrap();
    assert_eq!(mat_cands, vec![shared_audio.clone()]);
    st.delete_material(mat_id).unwrap();
    assert!(!st.is_audio_path_referenced(&shared_audio).unwrap());
}

#[test]
fn upsert_learner_profile_rejects_strictly_older_updated_at() {
    let dir = tempdir().unwrap();
    let st = Storage::open(&dir.path().join("u.db")).unwrap();
    st.migrate().unwrap();

    let mut newer = LearnerProfile {
        cefr_level: english_core::CefrLevel::B2,
        openai_tts_voice: "nova".to_owned(),
        updated_at: 5_000,
        ..LearnerProfile::default()
    };
    st.upsert_learner_profile(&newer).unwrap();

    let mut older = newer.clone();
    older.cefr_level = english_core::CefrLevel::A1;
    older.openai_tts_voice = "alloy".to_owned();
    older.updated_at = 4_999;
    st.upsert_learner_profile(&older).unwrap();
    let after_old = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(after_old.cefr_level, english_core::CefrLevel::B2);
    assert_eq!(after_old.openai_tts_voice, "nova");
    assert_eq!(after_old.updated_at, 5_000);

    newer.cefr_level = english_core::CefrLevel::C1;
    st.upsert_learner_profile(&newer).unwrap();
    assert_eq!(
        st.get_learner_profile().unwrap().unwrap().cefr_level,
        english_core::CefrLevel::C1
    );
}
