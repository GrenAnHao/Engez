use std::io::{Read as _, Write as _};

use english_core::{
    Card, CardType, CurriculumUnit, Item, ItemKind, LearnerProfile, ListeningCardFront, Material,
    MaterialSourceType, ShadowingAttempt, ShadowingSourceKind, SpeakingSession, UnitOrigin,
    UnitPayload, UnitProgress, UnitStage, UserWordState, WordFamiliarity,
};
use english_storage::{BackupScope, DatabaseExport, SCHEMA_VERSION, Storage, ZipBackupLimits};
use rusqlite::{Connection, params};
use tempfile::tempdir;
use uuid::Uuid;
use zip::write::SimpleFileOptions;

fn open_at(user_dir: &std::path::Path) -> Storage {
    std::fs::create_dir_all(user_dir).unwrap();
    std::fs::create_dir_all(user_dir.join("audio")).unwrap();
    let st = Storage::open_with_user_dir(&user_dir.join("user-data.db"), user_dir).unwrap();
    st.migrate().unwrap();
    st
}

fn mk_item(id: Uuid, mat_id: Option<Uuid>) -> Item {
    Item {
        id,
        kind: ItemKind::Word,
        text: format!("word-{id}"),
        translation: Some("释义".to_owned()),
        note: None,
        source_material_id: mat_id,
        source_segment_id: None,
        tags: None,
        created_at: 1_000,
    }
}

fn mk_card(id: Uuid, item_id: Uuid, front: String, last_review: Option<i64>) -> Card {
    Card {
        id,
        item_id,
        card_type: CardType::Word,
        front,
        back: "back".to_owned(),
        due: 50_000,
        stability: 2.5,
        difficulty: 5.0,
        reps: 3,
        lapses: 0,
        last_review,
        created_at: 1_000,
    }
}

#[test]
fn relative_user_audio_paths_bijection_legacy_normalize_and_rebind() {
    let dir = tempdir().unwrap();
    let user_dir = dir.path().join("custom-user-root");
    let audio_dir = user_dir.join("audio");
    let st = open_at(&user_dir);

    let wav_file = audio_dir.join("rec-sample.wav");
    std::fs::write(&wav_file, b"wav-bytes").unwrap();
    let abs_audio = wav_file.to_string_lossy().into_owned();

    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    st.insert_material(&Material {
        id: mat_id,
        title: "Recording".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: None,
        audio_path: Some(abs_audio.clone()),
        duration_ms: Some(5_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    st.insert_item(&mk_item(item_id, Some(mat_id))).unwrap();
    let front = ListeningCardFront {
        material_id: mat_id,
        segment_id: None,
        audio_path: abs_audio.clone(),
        start_ms: 0,
        end_ms: 1_000,
    }
    .to_json()
    .unwrap();
    st.insert_card(&mk_card(card_id, item_id, front, Some(1_500)))
        .unwrap();
    st.insert_speaking_session(&SpeakingSession {
        id: Uuid::new_v4(),
        item_id,
        audio_path: abs_audio.clone(),
        transcript: None,
        feedback_json: None,
        created_at: 2_000,
    })
    .unwrap();

    // Raw SQLite stores relative "audio/..." strings (column and inside front JSON).
    let conn = Connection::open(user_dir.join("user-data.db")).unwrap();
    let raw_mat_path: String = conn
        .query_row(
            "SELECT audio_path FROM materials WHERE id = ?1",
            params![mat_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_mat_path, "audio/rec-sample.wav");
    let raw_front: String = conn
        .query_row(
            "SELECT front FROM cards WHERE id = ?1",
            params![card_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        ListeningCardFront::from_json(&raw_front)
            .unwrap()
            .audio_path,
        "audio/rec-sample.wav"
    );
    let raw_ses_path: String = conn
        .query_row("SELECT audio_path FROM speaking_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw_ses_path, "audio/rec-sample.wav");
    drop(conn);

    // Public getters resolve back to identical display absolute path.
    assert_eq!(
        st.get_material(mat_id)
            .unwrap()
            .unwrap()
            .audio_path
            .as_deref(),
        Some(abs_audio.as_str())
    );
    let cards = st.list_cards().unwrap();
    assert_eq!(
        ListeningCardFront::from_json(&cards[0].front)
            .unwrap()
            .audio_path,
        abs_audio
    );
    assert_eq!(
        st.list_speaking_sessions().unwrap()[0].audio_path,
        abs_audio
    );

    // Legacy absolute rows (simulated via raw SQL) normalize during migrate() idempotently.
    let conn = Connection::open(user_dir.join("user-data.db")).unwrap();
    conn.execute("UPDATE materials SET audio_path = ?1", params![abs_audio])
        .unwrap();
    drop(conn);
    st.migrate().unwrap();
    st.migrate().unwrap();
    let conn = Connection::open(user_dir.join("user-data.db")).unwrap();
    let raw_after: String = conn
        .query_row(
            "SELECT audio_path FROM materials WHERE id = ?1",
            params![mat_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(raw_after, "audio/rec-sample.wav");
    drop(conn);
    assert_eq!(
        st.get_material(mat_id)
            .unwrap()
            .unwrap()
            .audio_path
            .as_deref(),
        Some(abs_audio.as_str())
    );

    // Move folder to another user_dir: open_with_user_dir rebinds to new root and file is found.
    let user_dir2 = dir.path().join("moved-user-root");
    std::fs::create_dir_all(user_dir2.join("audio")).unwrap();
    {
        let c = Connection::open(user_dir.join("user-data.db")).unwrap();
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    }
    std::fs::copy(
        user_dir.join("user-data.db"),
        user_dir2.join("user-data.db"),
    )
    .unwrap();
    std::fs::copy(&wav_file, user_dir2.join("audio/rec-sample.wav")).unwrap();
    let st2 = Storage::open_with_user_dir(&user_dir2.join("user-data.db"), &user_dir2).unwrap();
    st2.migrate().unwrap();
    let relocated = st2
        .get_material(mat_id)
        .unwrap()
        .unwrap()
        .audio_path
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(&relocated),
        user_dir2.join("audio/rec-sample.wav")
    );
    assert!(std::path::Path::new(&relocated).is_file());
}

#[test]
fn export_user_data_strips_all_machine_paths_and_secrets() {
    let dir = tempdir().unwrap();
    let user_dir = dir.path().join("user-data");
    let st = open_at(&user_dir);
    std::fs::create_dir_all(user_dir.join("audio")).unwrap();

    let local_wav = user_dir.join("audio/mine.wav");
    std::fs::write(&local_wav, b"wav").unwrap();
    let mat_ok_id = Uuid::new_v4();
    let mat_ext_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();

    st.insert_material(&Material {
        id: mat_ok_id,
        title: "LocalRec".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: Some("https://example.com/lesson".to_owned()),
        raw_text: None,
        audio_path: Some(local_wav.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
    st.insert_material(&Material {
        id: mat_ext_id,
        title: "External".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: Some("/machine/private/source.mp3".to_owned()),
        raw_text: None,
        audio_path: Some("/machine/private/original.mp3".to_owned()),
        duration_ms: Some(2_000),
        created_at: 2,
        updated_at: 2,
    })
    .unwrap();
    st.insert_item(&mk_item(item_id, None)).unwrap();

    let ext_front = ListeningCardFront {
        material_id: mat_ext_id,
        segment_id: None,
        audio_path: "/machine/private/original.mp3".to_owned(),
        start_ms: 0,
        end_ms: 500,
    }
    .to_json()
    .unwrap();
    st.insert_card(&mk_card(Uuid::new_v4(), item_id, ext_front, Some(1)))
        .unwrap();
    st.insert_speaking_session(&SpeakingSession {
        id: Uuid::new_v4(),
        item_id,
        audio_path: local_wav.to_string_lossy().into_owned(),
        transcript: None,
        feedback_json: None,
        created_at: 5,
    })
    .unwrap();
    st.insert_shadowing_attempt(&ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Unit,
        target_text: "t".to_owned(),
        ref_audio_path: Some("/machine/cache/tts/hash.mp3".to_owned()),
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: local_wav.to_string_lossy().into_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: 6,
    })
    .unwrap();
    let prof = LearnerProfile {
        external_ecdict_path: Some("/machine/dict/ecdict.sqlite".to_owned()),
        ..LearnerProfile::default()
    };
    st.upsert_learner_profile(&prof).unwrap();

    let json = st.export_user_data_json(100).unwrap();
    assert!(
        !json.contains(&user_dir.to_string_lossy().to_string()),
        "export must not contain user_dir abs path"
    );
    assert!(!json.contains("/machine/private/"));
    assert!(!json.contains("/machine/cache/"));
    assert!(!json.contains("/machine/dict/"));
    assert!(!json.contains("api_key"));

    let parsed: DatabaseExport = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.backup_scope, BackupScope::UserData);
    let m_ok = parsed.materials.iter().find(|m| m.id == mat_ok_id).unwrap();
    assert_eq!(m_ok.audio_path.as_deref(), Some("audio/mine.wav"));
    assert_eq!(
        m_ok.source_uri.as_deref(),
        Some("https://example.com/lesson")
    );
    let m_ext = parsed
        .materials
        .iter()
        .find(|m| m.id == mat_ext_id)
        .unwrap();
    assert_eq!(m_ext.audio_path, None);
    assert_eq!(m_ext.source_uri, None);
    assert_eq!(parsed.speaking_sessions[0].audio_path, "audio/mine.wav");
    assert_eq!(
        parsed.shadowing_attempts[0].user_audio_path,
        "audio/mine.wav"
    );
    assert_eq!(parsed.shadowing_attempts[0].ref_audio_path, None);
    let exported_card = parsed.cards.iter().find(|c| c.back == "back").unwrap();
    assert_eq!(
        ListeningCardFront::from_json(&exported_card.front)
            .unwrap()
            .audio_path,
        ""
    );
    assert_eq!(parsed.learner_profile.unwrap().external_ecdict_path, None);
}

#[test]
fn older_backup_never_rolls_back_newer_records_and_keeps_local_valid_audio() {
    let dir = tempdir().unwrap();
    let user_dir = dir.path().join("user");
    let st = open_at(&user_dir);

    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    st.insert_material(&Material {
        id: mat_id,
        title: "Original Title".to_owned(),
        source_type: MaterialSourceType::Article,
        source_uri: None,
        raw_text: Some("text".to_owned()),
        audio_path: None,
        duration_ms: None,
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    st.insert_item(&mk_item(item_id, None)).unwrap();
    st.insert_card(&mk_card(card_id, item_id, "apple".to_owned(), Some(2_000)))
        .unwrap();
    st.upsert_word_state(&UserWordState {
        lemma: "apple".to_owned(),
        surface_sample: Some("apple".to_owned()),
        state: WordFamiliarity::Learning,
        seen_count: 3,
        lookup_count: 1,
        updated_at: 2_000,
    })
    .unwrap();

    // Curriculum unit + unit_progress at older stage.
    let unit_id = "u-backup-test";
    st.insert_curriculum_unit(&CurriculumUnit {
        id: unit_id.to_owned(),
        slug: unit_id.to_owned(),
        title: "Test Unit".to_owned(),
        cefr: english_core::CefrLevel::B1,
        goal_tag: "daily".to_owned(),
        ord: 1,
        est_minutes: 10,
        origin: UnitOrigin::AiGenerated,
        summary: "s".to_owned(),
        payload: UnitPayload {
            lines: Vec::new(),
            key_vocab: Vec::new(),
            exercises: Vec::new(),
            speaking_prompts: Vec::new(),
        },
        created_at: 1_000,
    })
    .unwrap();
    st.upsert_unit_progress(&UnitProgress {
        unit_id: unit_id.to_owned(),
        stage: UnitStage::InProgress,
        best_score: Some(50),
        last_step_idx: 1,
        completed_at: None,
        updated_at: 2_000,
    })
    .unwrap();

    let prof_old = LearnerProfile {
        cefr_level: english_core::CefrLevel::A2,
        updated_at: 2_000,
        ..LearnerProfile::default()
    };
    st.upsert_learner_profile(&prof_old).unwrap();

    // Export snapshot T1.
    let backup_json = st.export_user_data_json(3_000).unwrap();

    // Advance local state AFTER export (simulate continued study).
    st.update_card_schedule_full(card_id, 999_999, 30.0, 3.0, 9, 1, 99_000)
        .unwrap();
    st.upsert_word_state(&UserWordState {
        lemma: "apple".to_owned(),
        surface_sample: Some("apple".to_owned()),
        state: WordFamiliarity::Known,
        seen_count: 12,
        lookup_count: 5,
        updated_at: 50_000,
    })
    .unwrap();
    st.upsert_unit_progress(&UnitProgress {
        unit_id: unit_id.to_owned(),
        stage: UnitStage::Completed,
        best_score: Some(98),
        last_step_idx: 5,
        completed_at: Some(55_000),
        updated_at: 60_000,
    })
    .unwrap();
    let mut prof_new = st.get_learner_profile().unwrap().unwrap();
    prof_new.cefr_level = english_core::CefrLevel::C1;
    prof_new.external_ecdict_path = Some("/local/machine/ecdict.sqlite".to_owned());
    prof_new.updated_at = 70_000;
    st.upsert_learner_profile(&prof_new).unwrap();

    // Create a valid local audio file and point local material to it at newer updated_at.
    let local_keep = user_dir.join("audio/local-keep.wav");
    std::fs::write(&local_keep, b"local-keep").unwrap();
    {
        let conn = Connection::open(user_dir.join("user-data.db")).unwrap();
        conn.execute(
            "UPDATE materials SET audio_path = ?1, updated_at = 40_000 WHERE id = ?2",
            params![local_keep.to_string_lossy(), mat_id.to_string()],
        )
        .unwrap();
    }

    // Import the OLDER backup (overlaps card/item/word/progress/profile).
    let rep = st.import_backup_json(&backup_json).unwrap();
    assert!(rep.cards > 0);

    // Pre-import snapshot exists and contains pre-import card reps = 9.
    let bak_path = user_dir.join("user-data.db.pre-import.bak");
    assert!(bak_path.is_file());
    let bak_storage = Storage::open(&bak_path).unwrap();
    let bak_cards = bak_storage.list_cards_by_item(item_id).unwrap();
    assert_eq!(bak_cards.len(), 1);
    assert_eq!(
        bak_cards[0].reps, 9,
        ".pre-import.bak holds pre-import DB state"
    );
    // Release the .pre-import.bak handle before the next import replaces it (Windows file locking).
    drop(bak_storage);

    // Card SRS not rolled back.
    let c = st
        .list_cards_by_item(item_id)
        .unwrap()
        .into_iter()
        .find(|c| c.id == card_id)
        .unwrap();
    assert_eq!(c.reps, 9);
    assert_eq!(c.due, 999_999);
    assert_eq!(c.last_review, Some(99_000));

    // Word state: state stays newer Known, seen_count MAX merges to 12.
    let conn = Connection::open(user_dir.join("user-data.db")).unwrap();
    let (st_str, seen): (String, i32) = conn
        .query_row(
            "SELECT state, seen_count FROM user_word_states WHERE lemma = 'apple'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(st_str, "known");
    assert_eq!(seen, 12);

    // Unit progress stage not rolled back.
    drop(conn);
    let up = st.get_unit_progress(unit_id).unwrap().unwrap();
    assert_eq!(up.stage, UnitStage::Completed);
    assert_eq!(up.updated_at, 60_000);

    // Profile newer level kept, and target machine's external_ecdict_path preserved.
    let p = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(p.cefr_level, english_core::CefrLevel::C1);
    assert_eq!(
        p.external_ecdict_path.as_deref(),
        Some("/local/machine/ecdict.sqlite")
    );

    // Even a NEWER material backup row with broken/missing absolute audio path never replaces local valid audio.
    let mut val: serde_json::Value = serde_json::from_str(&backup_json).unwrap();
    val["schema_version"] = serde_json::json!(SCHEMA_VERSION);
    let m_arr = val["materials"].as_array_mut().unwrap();
    m_arr[0]["title"] = serde_json::json!("Newer Title");
    m_arr[0]["updated_at"] = serde_json::json!(90_000);
    m_arr[0]["audio_path"] = serde_json::json!("/other-machine/nonexistent/audio.wav");
    // Also update raw text to check non-audio fields still update on newer rows (raw_text update if allowed by import SQL).
    st.import_backup_json(&serde_json::to_string(&val).unwrap())
        .unwrap();
    let m_after = st.get_material(mat_id).unwrap().unwrap();
    assert_eq!(
        m_after.title, "Newer Title",
        "newer non-audio field applied"
    );
    assert_eq!(
        m_after.audio_path.as_deref().map(std::path::PathBuf::from),
        Some(local_keep.clone()),
        "local existing audio path preserved over missing incoming path"
    );
    assert!(std::path::Path::new(&m_after.audio_path.unwrap()).is_file());

    // Also unit_progress/mistakes WHERE guard blocks stale row even if fields differ.
}

#[cfg(unix)]
#[test]
fn pre_import_snapshot_failure_aborts_import_without_db_changes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let user_dir = dir.path().join("user");
    let st = open_at(&user_dir);
    let item_id = Uuid::new_v4();
    st.insert_item(&mk_item(item_id, None)).unwrap();
    let exported = st.export_user_data_json(10).unwrap();

    // Make directory read-only so VACUUM INTO temp snapshot file cannot be created.
    let mut perms = std::fs::metadata(&user_dir).unwrap().permissions();
    perms.set_mode(0o555);
    std::fs::set_permissions(&user_dir, perms).unwrap();

    let res = st.import_backup_json(&exported);

    // Restore permissions immediately for cleanup.
    let mut restore = std::fs::metadata(&user_dir).unwrap().permissions();
    restore.set_mode(0o755);
    std::fs::set_permissions(&user_dir, restore).unwrap();

    assert!(res.is_err(), "snapshot failure must abort import");
    assert!(st.list_items(None, None).unwrap().len() == 1);
    assert!(!user_dir.join("user-data.db.pre-import.bak").exists());
}

#[test]
fn full_zip_round_trip_never_overwrites_local_and_rejects_zipslip() {
    let dir_a = tempdir().unwrap();
    let user_a = dir_a.path().join("userA");
    let st_a = open_at(&user_a);
    let a1 = user_a.join("audio/rec1.wav");
    let a2 = user_a.join("audio/rec2.wav");
    std::fs::write(&a1, b"WAV-ONE-CONTENT").unwrap();
    std::fs::write(&a2, b"MP3-TWO-CONTENT").unwrap();
    let mat_id = Uuid::new_v4();
    st_a.insert_material(&Material {
        id: mat_id,
        title: "Zip Mat".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: None,
        audio_path: Some(a1.to_string_lossy().into_owned()),
        duration_ms: Some(3_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();

    let zip_path = dir_a.path().join("full-backup.zip");
    let zrep = st_a.export_user_data_zip(&zip_path, 5_000).unwrap();
    assert_eq!(
        zrep.audio_files, 2,
        "both regular files in user audio dir packed"
    );
    assert_eq!(
        zrep.audio_bytes as usize,
        b"WAV-ONE-CONTENT".len() + b"MP3-TWO-CONTENT".len()
    );

    // Verify backup.json inside zip has no absolute machine paths.
    {
        let f = std::fs::File::open(&zip_path).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        let mut j = String::new();
        z.by_name("backup.json")
            .unwrap()
            .read_to_string(&mut j)
            .unwrap();
        assert!(!j.contains(&user_a.to_string_lossy().to_string()));
    }

    // Fresh target directory B: restores both records and files.
    let dir_b = tempdir().unwrap();
    let user_b = dir_b.path().join("userB");
    let st_b = open_at(&user_b);
    let zimp = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(zimp.extracted_audio_files, 2);
    assert_eq!(zimp.skipped_existing_audio_files, 0);
    assert!(user_b.join("audio/rec1.wav").is_file());
    assert_eq!(
        std::fs::read(user_b.join("audio/rec1.wav")).unwrap(),
        b"WAV-ONE-CONTENT"
    );
    let restored_mat = st_b.get_material(mat_id).unwrap().unwrap();
    assert_eq!(
        restored_mat
            .audio_path
            .as_deref()
            .map(std::path::PathBuf::from),
        Some(user_b.join("audio/rec1.wav"))
    );
    assert!(user_b.join("user-data.db.pre-import.bak").is_file());

    // Re-import: local existing files modified locally are NEVER overwritten.
    std::fs::write(user_b.join("audio/rec1.wav"), b"LOCAL-MODIFIED").unwrap();
    let zimp2 = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(zimp2.extracted_audio_files, 0);
    assert_eq!(zimp2.skipped_existing_audio_files, 2);
    assert_eq!(
        std::fs::read(user_b.join("audio/rec1.wav")).unwrap(),
        b"LOCAL-MODIFIED"
    );

    // Malicious entry paths rejected before touching DB or filesystem.
    let valid_json = st_a.export_user_data_json(5_000).unwrap();
    for bad_name in [
        "../escape.txt",
        "/abs-escape.txt",
        "C:/evil.txt",
        "audio/sub/nested.wav",
        "extra.bin",
    ] {
        let bad_zip = dir_a.path().join(format!("bad-{}.zip", Uuid::new_v4()));
        write_test_zip(&bad_zip, &valid_json, bad_name, b"x", None);
        let before_count = st_b.list_materials().unwrap().len();
        let res = st_b.import_backup_zip(&bad_zip);
        assert!(res.is_err(), "must reject bad entry {bad_name}");
        assert_eq!(st_b.list_materials().unwrap().len(), before_count);
        assert!(!dir_b.path().join("escape.txt").exists());
        assert!(!dir_a.path().join("escape.txt").exists());
    }

    // Symlink unix mode entry rejected.
    // zip writer's unix_permissions masks to 0o777; craft S_IFLNK in central directory external attributes.
    let sym_zip = dir_a.path().join("sym.zip");
    write_test_zip(
        &sym_zip,
        &valid_json,
        "audio/sym.wav",
        b"target",
        Some(0o777),
    );
    let mut raw = std::fs::read(&sym_zip).unwrap();
    let mut pos = 0;
    let mut patched = false;
    while pos + 46 <= raw.len() {
        if &raw[pos..pos + 4] == b"PK\x01\x02" {
            // local file header length fields to compute name length
            let name_len = u16::from_le_bytes([raw[pos + 28], raw[pos + 29]]) as usize;
            if pos + 46 + name_len <= raw.len()
                && &raw[pos + 46..pos + 46 + name_len] == b"audio/sym.wav"
            {
                let ext_attr = (0o120777u32 << 16).to_le_bytes();
                raw[pos + 38..pos + 42].copy_from_slice(&ext_attr);
                patched = true;
            }
        }
        pos += 1;
    }
    assert!(
        patched,
        "must locate central directory header for audio/sym.wav"
    );
    std::fs::write(&sym_zip, &raw).unwrap();
    assert!(st_b.import_backup_zip(&sym_zip).is_err());

    // Byte-budget limits enforced.
    let small_limits = ZipBackupLimits {
        max_json_bytes: 50,
        ..ZipBackupLimits::default()
    };
    assert!(
        st_b.import_backup_zip_with_limits(&zip_path, &small_limits)
            .is_err()
    );
    let audio_limits = ZipBackupLimits {
        max_total_audio_bytes: 4,
        ..ZipBackupLimits::default()
    };
    assert!(
        st_b.import_backup_zip_with_limits(&zip_path, &audio_limits)
            .is_err()
    );
}

fn write_test_zip(
    path: &std::path::Path,
    json: &str,
    extra_name: &str,
    extra_bytes: &[u8],
    unix_mode: Option<u32>,
) {
    let mut opts =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    if let Some(m) = unix_mode {
        opts = opts.system(zip::System::Unix).unix_permissions(m);
    }
    let f = std::fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    zw.start_file("backup.json", opts).unwrap();
    zw.write_all(json.as_bytes()).unwrap();
    zw.start_file(extra_name, opts).unwrap();
    zw.write_all(extra_bytes).unwrap();
    zw.finish().unwrap();
}
