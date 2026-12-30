use std::io::{Read as _, Write as _};

use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, DialogueMode, DialogueRole, DialogueSession,
    DialogueTurn, Item, ItemKind, LearnerProfile, ListeningCardFront, Material, MaterialSourceType,
    ShadowingAttempt, ShadowingSourceKind, SpeakingSession, UnitOrigin, UnitPayload, UnitProgress,
    UnitStage, UserWordState, WordFamiliarity,
};
use english_storage::{
    BackupScope, DatabaseExport, EXTERNAL_AUDIO_MANIFEST_VERSION, ExternalAudioBundleEntry,
    ExternalAudioManifest, ExternalAudioRef, ExternalAudioRefField, RawExternalAudioRef,
    SCHEMA_VERSION, Storage, ZipBackupLimits, write_user_data_zip_from_export_with_options,
};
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyDatabaseExportMirror {
    schema_version: u32,
    exported_at_ms: i64,
    #[serde(default)]
    backup_scope: serde_json::Value,
    materials: Vec<serde_json::Value>,
    segments: Vec<serde_json::Value>,
    items: Vec<serde_json::Value>,
    cards: Vec<serde_json::Value>,
    reviews: Vec<serde_json::Value>,
    mistakes: Vec<serde_json::Value>,
    speaking_sessions: Vec<serde_json::Value>,
    #[serde(default)]
    learner_profile: Option<serde_json::Value>,
    #[serde(default)]
    lexicon_entries: Vec<serde_json::Value>,
    #[serde(default)]
    user_word_states: Vec<serde_json::Value>,
    #[serde(default)]
    wordbooks: Vec<serde_json::Value>,
    #[serde(default)]
    wordbook_words: Vec<serde_json::Value>,
    #[serde(default)]
    curriculum_units: Vec<serde_json::Value>,
    #[serde(default)]
    unit_progress: Vec<serde_json::Value>,
    #[serde(default)]
    dialogue_sessions: Vec<serde_json::Value>,
    #[serde(default)]
    dialogue_turns: Vec<serde_json::Value>,
    #[serde(default)]
    phoneme_progress: Vec<serde_json::Value>,
    #[serde(default)]
    phoneme_confusion_stats: Vec<serde_json::Value>,
    #[serde(default)]
    phonetics_diagnostics: Vec<serde_json::Value>,
    #[serde(default)]
    shadowing_attempts: Vec<serde_json::Value>,
    #[serde(default)]
    study_active_days: Vec<serde_json::Value>,
}

fn read_zip_entries_and_json(path: &std::path::Path) -> (Vec<String>, String) {
    let f = std::fs::File::open(path).unwrap();
    let mut z = zip::ZipArchive::new(f).unwrap();
    let mut names = Vec::new();
    for i in 0..z.len() {
        let e = z.by_index(i).unwrap();
        names.push(e.name().unwrap().into_owned());
    }
    let mut json = String::new();
    z.by_name("backup.json")
        .unwrap()
        .read_to_string(&mut json)
        .unwrap();
    (names, json)
}

#[test]
fn switch_off_zip_layout_and_json_bytes_match_legacy_shape() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let ext_dir = dir.path().join("ext");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let st = open_at(&user_a);

    let managed = user_a.join("audio/rec-owned.wav");
    std::fs::write(&managed, b"MANAGED-AUDIO").unwrap();
    let ext_file = ext_dir.join("external-source.mp3");
    std::fs::write(&ext_file, b"EXTERNAL-MP3-DATA").unwrap();

    st.insert_material(&Material {
        id: Uuid::new_v4(),
        title: "Owned".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: Some("hello".to_owned()),
        audio_path: Some(managed.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    st.insert_material(&Material {
        id: Uuid::new_v4(),
        title: "External".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: Some(ext_file.to_string_lossy().into_owned()),
        raw_text: Some("world".to_owned()),
        audio_path: Some(ext_file.to_string_lossy().into_owned()),
        duration_ms: Some(2_000),
        created_at: 1_001,
        updated_at: 1_001,
    })
    .unwrap();

    let zip_default = dir.path().join("default.zip");
    let zip_off = dir.path().join("explicit-off.zip");
    let r1 = st.export_user_data_zip(&zip_default, 5_000).unwrap();
    let r2 = st
        .export_user_data_zip_with_options(&zip_off, 5_000, false, &ZipBackupLimits::default())
        .unwrap();

    assert_eq!(r1.audio_files, 1);
    assert_eq!(r1.external_audio_files, 0);
    assert_eq!(r1.external_audio_bytes, 0);
    assert_eq!(r1.skipped_external_audio_files, 0);
    assert_eq!(r2.audio_files, r1.audio_files);
    assert_eq!(r2.external_audio_files, 0);
    assert_eq!(r2.skipped_external_audio_files, 0);

    let (names1, json1) = read_zip_entries_and_json(&zip_default);
    let (names2, json2) = read_zip_entries_and_json(&zip_off);
    assert_eq!(names1, names2);
    assert_eq!(names1, vec!["backup.json", "audio/rec-owned.wav"]);
    assert_eq!(json1, json2);
    assert!(!json1.contains("external_audio"));
    assert!(!json1.contains(&ext_dir.to_string_lossy().to_string()));

    // Legacy strict mirror (with deny_unknown_fields and NO external_audio field) accepts it.
    let parsed: LegacyDatabaseExportMirror = serde_json::from_str(&json1).unwrap();
    assert_eq!(parsed.schema_version, SCHEMA_VERSION);
}

#[test]
fn external_zip_export_dedups_skips_overruns_and_preserves_sources() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let ext_a = dir.path().join("extA");
    let ext_b = dir.path().join("extB");
    std::fs::create_dir_all(&ext_a).unwrap();
    std::fs::create_dir_all(&ext_b).unwrap();
    let st = open_at(&user_a);

    let managed = user_a.join("audio/managed.wav");
    std::fs::write(&managed, b"MANAGED-1234").unwrap();

    // Same basename `lesson.mp3` in two directories with different bytes.
    let shared_x = ext_a.join("lesson.mp3");
    let other_y = ext_b.join("lesson.mp3");
    let oversize_z = ext_b.join("huge.mp3");
    std::fs::write(&shared_x, b"SHARED-X-CONTENT-16").unwrap();
    std::fs::write(&other_y, b"OTHER-Y-CONTENT-15").unwrap();
    std::fs::write(&oversize_z, vec![b'Z'; 400]).unwrap();
    let mtime_x = std::fs::metadata(&shared_x).unwrap().modified().unwrap();

    let mat_x = Uuid::new_v4();
    let mat_y = Uuid::new_v4();
    let mat_z = Uuid::new_v4();
    let mat_ref_only = Uuid::new_v4();
    for (id, title, path) in [
        (mat_x, "Mat X", &shared_x),
        (mat_y, "Mat Y", &other_y),
        (mat_z, "Mat Z", &oversize_z),
    ] {
        st.insert_material(&Material {
            id,
            title: title.to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: Some(path.to_string_lossy().into_owned()),
            raw_text: Some(title.to_owned()),
            audio_path: Some(path.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
    }

    // Listening card also references shared_x -> must dedup with mat_x!
    let item_x = Uuid::new_v4();
    st.insert_item(&mk_item(item_x, Some(mat_x))).unwrap();
    let card_x = Uuid::new_v4();
    let front_x = ListeningCardFront {
        material_id: mat_x,
        segment_id: None,
        audio_path: shared_x.to_string_lossy().into_owned(),
        start_ms: 0,
        end_ms: 1_000,
    }
    .to_json()
    .unwrap();
    st.insert_card(&Card {
        id: card_x,
        item_id: item_x,
        card_type: CardType::Listening,
        front: front_x,
        back: "back".to_owned(),
        due: 2_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    })
    .unwrap();

    // Shadowing ref_audio_path pointing to external file must NOT be bundled.
    let ref_only_file = ext_a.join("ref-only.mp3");
    std::fs::write(&ref_only_file, b"REF-ONLY").unwrap();
    st.insert_shadowing_attempt(&ShadowingAttempt {
        id: mat_ref_only,
        source_kind: ShadowingSourceKind::Unit,
        target_text: "hello".to_owned(),
        ref_audio_path: Some(ref_only_file.to_string_lossy().into_owned()),
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: managed.to_string_lossy().into_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: 1_000,
    })
    .unwrap();

    // Optional Unix symlink source -> must be skipped, never followed.
    #[cfg(unix)]
    {
        let sym_src = ext_a.join("sym-lesson.mp3");
        std::os::unix::fs::symlink(&shared_x, &sym_src).unwrap();
        st.insert_material(&Material {
            id: Uuid::new_v4(),
            title: "Sym".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: Some("sym".to_owned()),
            audio_path: Some(sym_src.to_string_lossy().into_owned()),
            duration_ms: Some(500),
            created_at: 1_002,
            updated_at: 1_002,
        })
        .unwrap();
    }

    // 1. Normal budget: X, Y, Z bundled with unique names; X deduped (2 refs); symlink skipped.
    let zip_normal = dir.path().join("ext-normal.zip");
    let rep_normal = st
        .export_user_data_zip_with_options(&zip_normal, 6_000, true, &ZipBackupLimits::default())
        .unwrap();
    assert_eq!(rep_normal.audio_files, 1);
    assert_eq!(rep_normal.external_audio_files, 3);
    assert_eq!(
        rep_normal.external_audio_bytes as usize,
        b"SHARED-X-CONTENT-16".len() + b"OTHER-Y-CONTENT-15".len() + 400
    );
    #[cfg(unix)]
    assert_eq!(rep_normal.skipped_external_audio_files, 1);
    #[cfg(not(unix))]
    assert_eq!(rep_normal.skipped_external_audio_files, 0);

    let (names_n, json_n) = read_zip_entries_and_json(&zip_normal);
    assert!(!json_n.contains(&ext_a.to_string_lossy().to_string()));
    assert!(!json_n.contains(&ext_b.to_string_lossy().to_string()));
    let ext_entries: Vec<&String> = names_n
        .iter()
        .filter(|n| n.starts_with("external_audio/"))
        .collect();
    assert_eq!(ext_entries.len(), 3);
    let parsed_n: DatabaseExport = serde_json::from_str(&json_n).unwrap();
    let manifest = parsed_n.external_audio.as_ref().expect("manifest present");
    assert_eq!(manifest.version, EXTERNAL_AUDIO_MANIFEST_VERSION);
    assert_eq!(manifest.files.len(), 3);
    let shared_bundle = manifest
        .files
        .iter()
        .find(|b| {
            b.refs.contains(&ExternalAudioRef {
                field: ExternalAudioRefField::MaterialAudio,
                id: mat_x.to_string(),
            })
        })
        .expect("shared bundle");
    assert!(shared_bundle.refs.contains(&ExternalAudioRef {
        field: ExternalAudioRefField::CardFrontAudio,
        id: card_x.to_string(),
    }));
    assert_eq!(shared_bundle.refs.len(), 2);

    // 2. Tight single-file budget (100 bytes): huge.mp3 (400B) skipped, X & Y succeed.
    let zip_tight = dir.path().join("ext-tight.zip");
    let tight = ZipBackupLimits {
        max_single_external_audio_bytes: 100,
        ..ZipBackupLimits::default()
    };
    let rep_tight = st
        .export_user_data_zip_with_options(&zip_tight, 6_001, true, &tight)
        .unwrap();
    assert_eq!(rep_tight.audio_files, 1);
    assert_eq!(rep_tight.external_audio_files, 2);
    #[cfg(unix)]
    assert_eq!(rep_tight.skipped_external_audio_files, 2);
    #[cfg(not(unix))]
    assert_eq!(rep_tight.skipped_external_audio_files, 1);

    // Source files completely untouched (bytes + mtime) and no leftover .tmp-* zip files.
    assert_eq!(std::fs::read(&shared_x).unwrap(), b"SHARED-X-CONTENT-16");
    assert_eq!(
        std::fs::metadata(&shared_x).unwrap().modified().unwrap(),
        mtime_x
    );
    let leftover_tmp: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftover_tmp.is_empty());
}

fn write_multi_test_zip(
    path: &std::path::Path,
    json: &str,
    entries: &[(&str, &[u8], bool, Option<u32>)],
) {
    let f = std::fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let base_opts =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zw.start_file("backup.json", base_opts).unwrap();
    zw.write_all(json.as_bytes()).unwrap();
    for (name, data, is_dir, unix_mode) in entries {
        let mut opts = base_opts;
        if let Some(m) = unix_mode {
            opts = opts.system(zip::System::Unix).unix_permissions(*m);
        }
        if *is_dir {
            zw.add_directory(*name, opts).unwrap();
        } else {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
    }
    zw.finish().unwrap();
}

#[test]
fn import_zip_rejects_bad_external_paths_budgets_and_manifest_before_snapshot() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    let ext_dir = dir.path().join("ext");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let st_a = open_at(&user_a);
    let st_b = open_at(&user_b);

    let ext_file = ext_dir.join("clip.mp3");
    std::fs::write(&ext_file, b"EXT-CLIP-16BYTES").unwrap();
    let mat_id = Uuid::new_v4();
    st_a.insert_material(&Material {
        id: mat_id,
        title: "Mat A".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: Some("hello".to_owned()),
        audio_path: Some(ext_file.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    let item_id = Uuid::new_v4();
    st_a.insert_item(&mk_item(item_id, Some(mat_id))).unwrap();
    let plain_card_id = Uuid::new_v4();
    st_a.insert_card(&Card {
        id: plain_card_id,
        item_id,
        card_type: CardType::Word,
        front: "not-json-listening-front".to_owned(),
        back: "back".to_owned(),
        due: 2_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    })
    .unwrap();

    // Sentinel pre-import snapshot on B: every rejected import MUST NOT overwrite it!
    let pre_bak = user_b.join("user-data.db.pre-import.bak");
    let sentinel = b"PRE-IMPORT-SENTINEL-DO-NOT-TOUCH";
    std::fs::write(&pre_bak, sentinel).unwrap();

    let assert_b_untouched = |label: &str| {
        assert_eq!(
            std::fs::read(&pre_bak).unwrap(),
            sentinel,
            "{label}: .pre-import.bak must remain untouched"
        );
        assert_eq!(
            st_b.list_materials().unwrap().len(),
            0,
            "{label}: DB must remain untouched"
        );
        let audio_entries: Vec<_> = std::fs::read_dir(user_b.join("audio"))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(
            audio_entries.is_empty(),
            "{label}: user_b/audio must have no files or temp staging dirs: {audio_entries:?}"
        );
    };

    let base_export = st_a.export_user_data(2_000).unwrap();
    let base_json = serde_json::to_string(&base_export).unwrap();

    // 1. Bad path shapes & directory entries inside external_audio/
    for (label, name, is_dir) in [
        ("nested", "external_audio/sub/x.mp3", false),
        ("dotdot", "external_audio/../x.mp3", false),
        ("backslash", r"external_audio\evil.mp3", false),
        ("drive", "external_audio/C:evil.mp3", false),
        ("hidden", "external_audio/.hidden.mp3", false),
        ("ext-root-dir", "external_audio/", true),
        ("ext-sub-dir", "external_audio/sub/", true),
    ] {
        let p = dir.path().join(format!("bad-path-{label}.zip"));
        write_multi_test_zip(&p, &base_json, &[(name, b"abc", is_dir, None)]);
        assert!(st_b.import_backup_zip(&p).is_err(), "must reject {label}");
        assert_b_untouched(label);
    }

    // 2. Unix symlink entry inside external_audio/ (works identically on Linux & Windows)
    let sym_zip = dir.path().join("ext-sym.zip");
    let mut exp_sym = base_export.clone();
    exp_sym.external_audio = Some(ExternalAudioManifest {
        version: 1,
        files: vec![ExternalAudioBundleEntry {
            entry: "external_audio/0001-link.mp3".to_owned(),
            refs: vec![ExternalAudioRef {
                field: ExternalAudioRefField::MaterialAudio,
                id: mat_id.to_string(),
            }],
        }],
    });
    write_multi_test_zip(
        &sym_zip,
        &serde_json::to_string(&exp_sym).unwrap(),
        &[(
            "external_audio/0001-link.mp3",
            b"target",
            false,
            Some(0o777),
        )],
    );
    let mut raw = std::fs::read(&sym_zip).unwrap();
    let mut pos = 0;
    let mut patched = false;
    while pos + 46 <= raw.len() {
        if &raw[pos..pos + 4] == b"PK\x01\x02" {
            let name_len = u16::from_le_bytes([raw[pos + 28], raw[pos + 29]]) as usize;
            if pos + 46 + name_len <= raw.len()
                && &raw[pos + 46..pos + 46 + name_len] == b"external_audio/0001-link.mp3"
            {
                let ext_attr = (0o120777u32 << 16).to_le_bytes();
                raw[pos + 38..pos + 42].copy_from_slice(&ext_attr);
                patched = true;
            }
        }
        pos += 1;
    }
    assert!(patched);
    std::fs::write(&sym_zip, &raw).unwrap();
    assert!(st_b.import_backup_zip(&sym_zip).is_err());
    assert_b_untouched("unix-symlink");

    // 3. Non-UTF-8 entry name patched in both local & central headers
    let non_utf8_zip = dir.path().join("ext-non-utf8.zip");
    write_multi_test_zip(
        &non_utf8_zip,
        &base_json,
        &[("external_audio/0001-aaaa.mp3", b"abc", false, None)],
    );
    let mut raw_u = std::fs::read(&non_utf8_zip).unwrap();
    let needle = b"external_audio/0001-aaaa.mp3";
    let repl = b"external_audio/0001-\xff\xfeaa.mp3";
    assert_eq!(needle.len(), repl.len());
    let mut hits = 0;
    let mut i = 0;
    while i + needle.len() <= raw_u.len() {
        if &raw_u[i..i + needle.len()] == needle {
            raw_u[i..i + needle.len()].copy_from_slice(repl);
            hits += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    assert!(hits >= 2, "must patch both local and central headers");
    std::fs::write(&non_utf8_zip, &raw_u).unwrap();
    assert!(st_b.import_backup_zip(&non_utf8_zip).is_err());
    assert_b_untouched("non-utf8");

    // 4. Malformed / mismatched manifests
    let make_manifest_zip =
        |name: &str, m: Option<ExternalAudioManifest>, entries: &[(&str, &[u8])]| {
            let mut ex = base_export.clone();
            ex.external_audio = m;
            let p = dir.path().join(format!("bad-manifest-{name}.zip"));
            let wrapped: Vec<(&str, &[u8], bool, Option<u32>)> =
                entries.iter().map(|(n, b)| (*n, *b, false, None)).collect();
            write_multi_test_zip(&p, &serde_json::to_string(&ex).unwrap(), &wrapped);
            p
        };

    let bad_manifest_cases = vec![
        (
            "orphan-entry-no-manifest",
            make_manifest_zip("orphan", None, &[("external_audio/0001-a.mp3", b"abc")]),
        ),
        (
            "manifest-without-zip-entries",
            make_manifest_zip(
                "missing-entry",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![ExternalAudioRef {
                            field: ExternalAudioRefField::MaterialAudio,
                            id: mat_id.to_string(),
                        }],
                    }],
                }),
                &[],
            ),
        ),
        (
            "empty-manifest-with-no-entries",
            make_manifest_zip(
                "empty-manifest",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![],
                }),
                &[],
            ),
        ),
        (
            "bad-version",
            make_manifest_zip(
                "bad-ver",
                Some(ExternalAudioManifest {
                    version: 2,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![ExternalAudioRef {
                            field: ExternalAudioRefField::MaterialAudio,
                            id: mat_id.to_string(),
                        }],
                    }],
                }),
                &[("external_audio/0001-a.mp3", b"abc")],
            ),
        ),
        (
            "empty-refs",
            make_manifest_zip(
                "empty-refs",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![],
                    }],
                }),
                &[("external_audio/0001-a.mp3", b"abc")],
            ),
        ),
        (
            "unknown-record-id",
            make_manifest_zip(
                "unknown-id",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![ExternalAudioRef {
                            field: ExternalAudioRefField::MaterialAudio,
                            id: Uuid::new_v4().to_string(),
                        }],
                    }],
                }),
                &[("external_audio/0001-a.mp3", b"abc")],
            ),
        ),
        (
            "unparseable-card-front-target",
            make_manifest_zip(
                "bad-card-front",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![ExternalAudioRef {
                            field: ExternalAudioRefField::CardFrontAudio,
                            id: plain_card_id.to_string(),
                        }],
                    }],
                }),
                &[("external_audio/0001-a.mp3", b"abc")],
            ),
        ),
        (
            "duplicate-ref-target",
            make_manifest_zip(
                "dup-ref",
                Some(ExternalAudioManifest {
                    version: 1,
                    files: vec![ExternalAudioBundleEntry {
                        entry: "external_audio/0001-a.mp3".to_owned(),
                        refs: vec![
                            ExternalAudioRef {
                                field: ExternalAudioRefField::MaterialAudio,
                                id: mat_id.to_string(),
                            },
                            ExternalAudioRef {
                                field: ExternalAudioRefField::MaterialAudio,
                                id: mat_id.to_string(),
                            },
                        ],
                    }],
                }),
                &[("external_audio/0001-a.mp3", b"abc")],
            ),
        ),
    ];
    for (label, p) in bad_manifest_cases {
        assert!(st_b.import_backup_zip(&p).is_err(), "must reject {label}");
        assert_b_untouched(label);
    }

    // 5. All 4 budget ceilings rejected before snapshot/writes
    let valid_ext_zip = dir.path().join("valid-for-budget.zip");
    st_a.export_user_data_zip_with_options(
        &valid_ext_zip,
        3_000,
        true,
        &ZipBackupLimits::default(),
    )
    .unwrap();
    for (label, lim) in [
        (
            "max-ext-files",
            ZipBackupLimits {
                max_external_audio_files: 0,
                ..ZipBackupLimits::default()
            },
        ),
        (
            "max-single-ext-bytes",
            ZipBackupLimits {
                max_single_external_audio_bytes: 4,
                ..ZipBackupLimits::default()
            },
        ),
        (
            "max-total-ext-bytes",
            ZipBackupLimits {
                max_total_external_audio_bytes: 4,
                ..ZipBackupLimits::default()
            },
        ),
        (
            "max-combined-total-audio-bytes",
            ZipBackupLimits {
                max_total_audio_bytes: 4,
                ..ZipBackupLimits::default()
            },
        ),
    ] {
        assert!(
            st_b.import_backup_zip_with_limits(&valid_ext_zip, &lim)
                .is_err(),
            "must reject budget {label}"
        );
        assert_b_untouched(label);
    }
}

#[test]
fn external_audio_zip_roundtrip_maps_uuid_files_and_reuses_safely() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    let ext_a = dir.path().join("extA");
    let ext_b = dir.path().join("extB");
    std::fs::create_dir_all(&ext_a).unwrap();
    std::fs::create_dir_all(&ext_b).unwrap();
    let st_a = open_at(&user_a);

    let ext_src = ext_a.join("lecture.mp3");
    let ext_bytes = b"SHARED-LECTURE-MP3-PAYLOAD-2026";
    std::fs::write(&ext_src, ext_bytes).unwrap();

    let mat_shared = Uuid::new_v4();
    let mat_newer_conflict = Uuid::new_v4();
    st_a.insert_material(&Material {
        id: mat_shared,
        title: "Shared External".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: Some(ext_src.to_string_lossy().into_owned()),
        raw_text: Some("shared text".to_owned()),
        audio_path: Some(ext_src.to_string_lossy().into_owned()),
        duration_ms: Some(2_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    st_a.insert_material(&Material {
        id: mat_newer_conflict,
        title: "Older Backup Version".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: Some("old".to_owned()),
        audio_path: Some(ext_src.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();

    let item_id = Uuid::new_v4();
    st_a.insert_item(&mk_item(item_id, Some(mat_shared)))
        .unwrap();
    let card_id = Uuid::new_v4();
    let front_json = ListeningCardFront {
        material_id: mat_shared,
        segment_id: None,
        audio_path: ext_src.to_string_lossy().into_owned(),
        start_ms: 0,
        end_ms: 2_000,
    }
    .to_json()
    .unwrap();
    st_a.insert_card(&Card {
        id: card_id,
        item_id,
        card_type: CardType::Listening,
        front: front_json,
        back: "back".to_owned(),
        due: 5_000,
        stability: 1.5,
        difficulty: 4.0,
        reps: 1,
        lapses: 0,
        last_review: Some(1_500),
        created_at: 1_000,
    })
    .unwrap();

    // Exercise the remaining 3 ExternalAudioRefField variants end-to-end:
    // SpeakingSessionAudio, DialogueTurnAudio, and ShadowingUserAudio.
    let spk_id = Uuid::new_v4();
    st_a.insert_speaking_session(&SpeakingSession {
        id: spk_id,
        item_id,
        audio_path: ext_src.to_string_lossy().into_owned(),
        transcript: Some("hello world".to_owned()),
        feedback_json: None,
        created_at: 1_200,
    })
    .unwrap();

    let dlg_sess_id = Uuid::new_v4();
    let dlg_turn_id = Uuid::new_v4();
    st_a.insert_dialogue_session(&DialogueSession {
        id: dlg_sess_id,
        scenario_id: "cafe".to_owned(),
        scenario_title: "Cafe Order".to_owned(),
        cefr: CefrLevel::B1,
        mode: DialogueMode::AiRoleplay,
        created_at: 1_300,
        updated_at: 1_300,
    })
    .unwrap();
    st_a.insert_dialogue_turn(&DialogueTurn {
        id: dlg_turn_id,
        session_id: dlg_sess_id,
        turn_idx: 0,
        role: DialogueRole::User,
        text: "One coffee please.".to_owned(),
        translation: None,
        natural_rewrite: None,
        issues_json: None,
        hints_json: None,
        audio_path: Some(ext_src.to_string_lossy().into_owned()),
        created_at: 1_300,
    })
    .unwrap();

    let ref_only_ext = ext_a.join("ref-only.wav");
    std::fs::write(&ref_only_ext, b"REF-AUDIO-NEVER-BUNDLED").unwrap();
    let shd_id = Uuid::new_v4();
    st_a.insert_shadowing_attempt(&ShadowingAttempt {
        id: shd_id,
        source_kind: ShadowingSourceKind::Unit,
        target_text: "Good morning".to_owned(),
        ref_audio_path: Some(ref_only_ext.to_string_lossy().into_owned()),
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: ext_src.to_string_lossy().into_owned(),
        contour_score: Some(88),
        duration_ratio: Some(1.0),
        voiced_ratio: Some(0.8),
        transcript: Some("Good morning".to_owned()),
        missed_words: Vec::new(),
        created_at: 1_400,
    })
    .unwrap();

    let zip_path = dir.path().join("with-external.zip");
    let exp_rep = st_a
        .export_user_data_zip_with_options(&zip_path, 5_000, true, &ZipBackupLimits::default())
        .unwrap();
    assert_eq!(exp_rep.external_audio_files, 1);

    // Simulate legacy ZIP whitelist: MUST fail on first external_audio/ entry;
    // while standalone backup.json parses cleanly when external_audio is ignored!
    {
        let (names, json) = read_zip_entries_and_json(&zip_path);
        let legacy_rejected = names.iter().any(|n| {
            n != "backup.json"
                && !n
                    .strip_prefix("audio/")
                    .is_some_and(|p| !p.is_empty() && !p.contains('/'))
        });
        assert!(legacy_rejected, "legacy whitelist rejects external_audio/");
        let parsed: DatabaseExport = serde_json::from_str(&json).unwrap();
        assert!(parsed.materials.iter().all(|m| m.audio_path.is_none()));
    }

    // Prepare Machine B with:
    // - newer local version of mat_newer_conflict pointing to local file M
    // - unmapped local material pointing to external file L
    let st_b = open_at(&user_b);
    let local_m = ext_b.join("local-m.mp3");
    let local_l = ext_b.join("local-l.mp3");
    std::fs::write(&local_m, b"LOCAL-M").unwrap();
    std::fs::write(&local_l, b"LOCAL-L").unwrap();
    let mat_unmapped = Uuid::new_v4();
    st_b.insert_material(&Material {
        id: mat_newer_conflict,
        title: "Newer Local Version".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: Some("new".to_owned()),
        audio_path: Some(local_m.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 9_999,
    })
    .unwrap();
    st_b.insert_material(&Material {
        id: mat_unmapped,
        title: "Unmapped Local".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: Some("local".to_owned()),
        audio_path: Some(local_l.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();

    // Remove source ext_a so B truly cannot see A's original machine path.
    std::fs::remove_dir_all(&ext_a).unwrap();

    let imp1 = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(imp1.extracted_external_audio_files, 1);
    assert_eq!(imp1.skipped_existing_external_audio_files, 0);

    // Exactly ONE 36-char UUID .mp3 file materialized inside user_b/audio/.
    let audio_files: Vec<_> = std::fs::read_dir(user_b.join("audio"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .collect();
    assert_eq!(audio_files.len(), 1);
    let restored_fname = audio_files[0].file_name().to_string_lossy().into_owned();
    let stem = std::path::Path::new(&restored_fname)
        .file_stem()
        .unwrap()
        .to_string_lossy();
    assert_eq!(stem.len(), 36);
    assert!(Uuid::parse_str(&stem).is_ok());
    assert!(restored_fname.ends_with(".mp3"));
    assert_eq!(std::fs::read(audio_files[0].path()).unwrap(), ext_bytes);

    // Public getters resolve to the exact file; raw SQL stores relative `audio/<uuid>.mp3`.
    let m_shared = st_b.get_material(mat_shared).unwrap().unwrap();
    assert_eq!(
        m_shared.audio_path.as_deref().map(std::path::PathBuf::from),
        Some(user_b.join("audio").join(&restored_fname))
    );
    let cards_b = st_b.list_cards_by_item(item_id).unwrap();
    assert_eq!(cards_b.len(), 1);
    let parsed_front = ListeningCardFront::from_json(&cards_b[0].front).unwrap();
    assert_eq!(
        std::path::PathBuf::from(&parsed_front.audio_path),
        user_b.join("audio").join(&restored_fname)
    );
    let spk_b = st_b.list_speaking_sessions().unwrap();
    assert_eq!(spk_b.len(), 1);
    assert_eq!(
        std::path::PathBuf::from(&spk_b[0].audio_path),
        user_b.join("audio").join(&restored_fname)
    );
    let turns_b = st_b.dialogue_turns(dlg_sess_id).unwrap();
    assert_eq!(turns_b.len(), 1);
    assert_eq!(
        turns_b[0]
            .audio_path
            .as_deref()
            .map(std::path::PathBuf::from),
        Some(user_b.join("audio").join(&restored_fname))
    );
    let shd_b = st_b.list_all_shadowing_attempts().unwrap();
    assert_eq!(shd_b.len(), 1);
    assert_eq!(
        std::path::PathBuf::from(&shd_b[0].user_audio_path),
        user_b.join("audio").join(&restored_fname)
    );
    assert_eq!(
        shd_b[0].ref_audio_path, None,
        "ref_audio_path must remain stripped and never bundled as external audio"
    );
    {
        let raw_conn = Connection::open(user_b.join("user-data.db")).unwrap();
        let expected_rel = format!("audio/{restored_fname}");
        let stored_mat_path: String = raw_conn
            .query_row(
                "SELECT audio_path FROM materials WHERE id = ?1",
                params![mat_shared.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_mat_path, expected_rel);
        let stored_spk_path: String = raw_conn
            .query_row(
                "SELECT audio_path FROM speaking_sessions WHERE id = ?1",
                params![spk_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_spk_path, expected_rel);
        let stored_dlg_path: String = raw_conn
            .query_row(
                "SELECT audio_path FROM dialogue_turns WHERE id = ?1",
                params![dlg_turn_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_dlg_path, expected_rel);
        let stored_shd_path: String = raw_conn
            .query_row(
                "SELECT user_audio_path FROM shadowing_attempts WHERE id = ?1",
                params![shd_id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_shd_path, expected_rel);
    }

    // Timestamp conflict & unmapped local row both kept their local audio paths untouched.
    let m_conflict = st_b.get_material(mat_newer_conflict).unwrap().unwrap();
    assert_eq!(m_conflict.title, "Newer Local Version");
    assert_eq!(
        m_conflict
            .audio_path
            .as_deref()
            .map(std::path::PathBuf::from),
        Some(local_m)
    );
    let m_unmapped = st_b.get_material(mat_unmapped).unwrap().unwrap();
    assert_eq!(
        m_unmapped
            .audio_path
            .as_deref()
            .map(std::path::PathBuf::from),
        Some(local_l)
    );

    // Re-importing same ZIP reuses existing same-size UUID file (0 extracted, 1 skipped).
    let imp2 = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(imp2.extracted_external_audio_files, 0);
    assert_eq!(imp2.skipped_existing_external_audio_files, 1);

    // Collision with different-size file at preferred UUID name: MUST NOT overwrite, allocates fresh UUID.
    std::fs::write(user_b.join("audio").join(&restored_fname), b"DIFF-SIZE").unwrap();
    let imp3 = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(imp3.extracted_external_audio_files, 1);
    assert_eq!(imp3.skipped_existing_external_audio_files, 0);
    assert_eq!(
        std::fs::read(user_b.join("audio").join(&restored_fname)).unwrap(),
        b"DIFF-SIZE",
        "existing colliding file must never be overwritten"
    );
    let m_after_collision = st_b.get_material(mat_shared).unwrap().unwrap();
    let fallback_path = std::path::PathBuf::from(m_after_collision.audio_path.unwrap());
    assert_ne!(fallback_path, user_b.join("audio").join(&restored_fname));
    assert_eq!(std::fs::read(&fallback_path).unwrap(), ext_bytes);

    // Standalone JSON import of backup.json from the ZIP ignores external_audio manifest (no ghost paths).
    let dir_c = tempdir().unwrap();
    let user_c = dir_c.path().join("userC");
    let st_c = open_at(&user_c);
    let (_, zip_json) = read_zip_entries_and_json(&zip_path);
    st_c.import_backup_json(&zip_json).unwrap();
    let m_c = st_c.get_material(mat_shared).unwrap().unwrap();
    assert_eq!(
        m_c.audio_path, None,
        "JSON-only import must ignore external_audio manifest and leave unbundled path as None"
    );
}

#[cfg(unix)]
#[test]
fn unreadable_external_audio_is_skipped_without_aborting_zip_export() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    let ext_dir = dir.path().join("ext");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let st_a = open_at(&user_a);

    let readable = ext_dir.join("good.mp3");
    let unreadable = ext_dir.join("locked.mp3");
    std::fs::write(&readable, b"READABLE-AUDIO-DATA").unwrap();
    std::fs::write(&unreadable, b"SECRET-UNREADABLE").unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();

    // Only enforce when the OS actually denies reading (non-root runners).
    let actually_unreadable = std::fs::File::open(&unreadable).is_err();
    if actually_unreadable {
        let m_good = Uuid::new_v4();
        let m_locked = Uuid::new_v4();
        st_a.insert_material(&Material {
            id: m_good,
            title: "Readable".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(readable.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
        st_a.insert_material(&Material {
            id: m_locked,
            title: "Locked".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(unreadable.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_001,
            updated_at: 1_001,
        })
        .unwrap();

        let zip_path = dir.path().join("skip-unreadable.zip");
        let rep = st_a
            .export_user_data_zip_with_options(&zip_path, 5_000, true, &ZipBackupLimits::default())
            .unwrap();
        assert_eq!(rep.external_audio_files, 1);
        assert_eq!(rep.skipped_external_audio_files, 1);

        let st_b = open_at(&user_b);
        let imp = st_b.import_backup_zip(&zip_path).unwrap();
        assert_eq!(imp.extracted_external_audio_files, 1);
        assert!(
            st_b.get_material(m_good)
                .unwrap()
                .unwrap()
                .audio_path
                .is_some()
        );
        assert_eq!(
            st_b.get_material(m_locked).unwrap().unwrap().audio_path,
            None
        );
    }

    // Restore permissions so tempdir cleanup always succeeds.
    let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644));
}

#[test]
fn write_zip_filters_stale_and_duplicate_external_refs_so_import_validates_cleanly() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    let ext_dir = dir.path().join("ext");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let st_a = open_at(&user_a);

    let f1 = ext_dir.join("clip1.mp3");
    let f2 = ext_dir.join("clip2.mp3");
    std::fs::write(&f1, b"CLIP-1-AUDIO").unwrap();
    std::fs::write(&f2, b"CLIP-2-AUDIO").unwrap();

    let mat_id = Uuid::new_v4();
    st_a.insert_material(&Material {
        id: mat_id,
        title: "Valid Mat".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: None,
        raw_text: None,
        audio_path: Some(f1.to_string_lossy().into_owned()),
        duration_ms: Some(1_000),
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();

    let export = st_a.export_user_data(5_000).unwrap();
    let stale_id = Uuid::new_v4().to_string();
    let uppercase_valid_id = mat_id.to_string().to_ascii_uppercase();
    let raw_refs = vec![
        // Valid target with non-lowercase UUID string: must be normalized & kept.
        RawExternalAudioRef {
            raw_path: f1.to_string_lossy().into_owned(),
            target: ExternalAudioRef {
                field: ExternalAudioRefField::MaterialAudio,
                id: uppercase_valid_id,
            },
        },
        // Duplicate of same (field, id) pointing to a second file: must be deduplicated.
        RawExternalAudioRef {
            raw_path: f2.to_string_lossy().into_owned(),
            target: ExternalAudioRef {
                field: ExternalAudioRefField::MaterialAudio,
                id: mat_id.to_string(),
            },
        },
        // Stale target absent from export snapshot: must be filtered out before writing manifest.
        RawExternalAudioRef {
            raw_path: f2.to_string_lossy().into_owned(),
            target: ExternalAudioRef {
                field: ExternalAudioRefField::MaterialAudio,
                id: stale_id,
            },
        },
    ];

    let zip_path = dir.path().join("filtered.zip");
    let rep = write_user_data_zip_from_export_with_options(
        &export,
        &user_a,
        &zip_path,
        &raw_refs,
        &ZipBackupLimits::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(rep.external_audio_files, 1);

    let st_b = open_at(&user_b);
    let imp = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(imp.extracted_external_audio_files, 1);
    let restored_path = st_b
        .get_material(mat_id)
        .unwrap()
        .unwrap()
        .audio_path
        .unwrap();
    assert_eq!(std::fs::read(restored_path).unwrap(), b"CLIP-1-AUDIO");
}
