use std::collections::{HashMap, HashSet};

use english_core::{
    CefrLevel, LearnerGoal, LearnerProfile, PhonemeMasteryStatus, PhoneticsDiagnosticAnswer,
    PhoneticsDiagnosticRecord, TtsMode, generate_minimal_pairs,
};
use english_storage::{SCHEMA_VERSION, Storage, schema, seeds};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn phonetics_seeds_validate_and_generate_real_minimal_pairs() {
    let phonemes = seeds::load_builtin_phonemes().expect("phonemes.json should parse");
    assert_eq!(phonemes.len(), 48);

    let ids: HashSet<&str> = phonemes.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids.len(), 48, "all 48 phoneme IDs must be unique");

    let mono_count = phonemes
        .iter()
        .filter(|p| p.category == english_core::PhonemeCategory::Monophthong)
        .count();
    let diph_count = phonemes
        .iter()
        .filter(|p| p.category == english_core::PhonemeCategory::Diphthong)
        .count();
    let cons_count = phonemes
        .iter()
        .filter(|p| p.category == english_core::PhonemeCategory::Consonant)
        .count();
    let cluster_count = phonemes
        .iter()
        .filter(|p| p.category == english_core::PhonemeCategory::Cluster)
        .count();
    assert_eq!(
        (mono_count, diph_count, cons_count, cluster_count),
        (12, 8, 24, 4)
    );

    for ph in &phonemes {
        assert!(!ph.ipa_us.trim().is_empty());
        assert!(!ph.arpabet.is_empty());
        assert!(!ph.cn_near_sound.trim().is_empty());
        assert!(!ph.cn_pitfall.trim().is_empty());
        assert!(!ph.mouth_tip_zh.trim().is_empty());
        assert_eq!(ph.examples.len(), 3, "phoneme {} needs 3 examples", ph.id);
        if let Some(ref pair_id) = ph.pair_id {
            assert!(ids.contains(pair_id.as_str()), "missing pair_id {pair_id}");
        }
    }

    let packs = seeds::load_builtin_minimal_pair_packs().expect("packs json should parse");
    assert_eq!(packs.len(), 8);
    for pk in &packs {
        assert!(pk.pairs.len() >= 8, "pack {} needs >= 8 pairs", pk.id);
        let mut seen = HashSet::new();
        for pair in &pk.pairs {
            assert!(ids.contains(pair.phoneme_a.as_str()));
            assert!(ids.contains(pair.phoneme_b.as_str()));
            let key = (
                pair.word_a.to_ascii_lowercase(),
                pair.word_b.to_ascii_lowercase(),
            );
            assert!(seen.insert(key), "duplicate pair in {}", pk.id);
        }
    }

    let cmu = seeds::cmudict_entries();
    assert!(cmu.len() >= 15_000, "cmudict_core len={}", cmu.len());

    let mut lex_map: HashMap<String, english_core::LexiconEntry> =
        seeds::extended_lexicon().clone();
    for entry in seeds::load_builtin_lexicon().unwrap() {
        lex_map
            .entry(entry.lemma.to_ascii_lowercase())
            .or_insert(entry);
    }

    let ih_iy = generate_minimal_pairs("ih", "iy", cmu, &lex_map, 20);
    assert!(
        ih_iy
            .iter()
            .any(|p| p.word_a == "ship" && p.word_b == "sheep"
                || p.word_a == "sheep" && p.word_b == "ship"),
        "expected ship/sheep in generated pairs: {:?}",
        ih_iy.iter().take(10).collect::<Vec<_>>()
    );

    let th_s = generate_minimal_pairs("th", "s", cmu, &lex_map, 20);
    assert!(
        th_s.iter()
            .any(|p| p.word_a == "think" && p.word_b == "sink"
                || p.word_a == "sink" && p.word_b == "think"),
        "expected think/sink in generated pairs: {:?}",
        th_s.iter().take(10).collect::<Vec<_>>()
    );
}

#[test]
fn fresh_v3_migration_and_phonetics_crud_work() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(st.schema_version().unwrap() >= 3);
    // Re-running migrate is idempotent.
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);

    let profile = LearnerProfile {
        goals: vec![LearnerGoal::Daily],
        cefr_level: CefrLevel::A1,
        daily_minutes: 15,
        active_wordbook_id: Some("a1-survival".to_owned()),
        daily_new_words: 10,
        placement_vocab_est: Some(450),
        onboarding_completed: true,
        tts_mode: TtsMode::Local,
        local_tts_voice: None,
        openai_tts_voice: "alloy".to_owned(),
        openai_tts_model: "tts-1".to_owned(),
        tts_rate: 0.75,
        external_ecdict_path: None,
        phonetics_onboarding_done: false,
        desired_retention: 0.9,
        day_rollover_hour: 4,
        listening_material_rate: 1.0,
        updated_at: 100,
    };
    st.upsert_learner_profile(&profile).unwrap();
    st.set_phonetics_onboarding_done(true, 200).unwrap();
    assert!(
        st.get_learner_profile()
            .unwrap()
            .unwrap()
            .phonetics_onboarding_done
    );

    let play = st.record_phoneme_play("th", 300).unwrap();
    assert_eq!(play.play_count, 1);
    assert_eq!(play.status, PhonemeMasteryStatus::Learning);

    // 1 wrong + 4 correct => 4/5 = 80% => promoted to Mastered!
    let (_, _, c_wrong) = st
        .record_phoneme_drill_outcome("th", "s", false, 301)
        .unwrap();
    assert_eq!(c_wrong.pair_key, "s|th");
    assert_eq!(c_wrong.wrong, 1);
    assert_eq!(c_wrong.streak, 0);

    for i in 0..4 {
        let _ = st
            .record_phoneme_drill_outcome("s", "th", true, 302 + i)
            .unwrap();
    }
    let th_after = st.get_phoneme_progress("th").unwrap().unwrap();
    assert_eq!(th_after.status, PhonemeMasteryStatus::Mastered);
    assert_eq!(th_after.correct_count, 4);
    assert_eq!(th_after.wrong_count, 1);

    let confs = st.list_phoneme_confusions().unwrap();
    assert_eq!(confs.len(), 1);
    assert_eq!(confs[0].streak, 4);
    assert_eq!(confs[0].attempts, 5);

    let diag = PhoneticsDiagnosticRecord {
        id: Uuid::new_v4(),
        total_questions: 5,
        correct_count: 3,
        weak_packs: vec!["cn-dental-fricative".to_owned()],
        answers: vec![PhoneticsDiagnosticAnswer {
            pack_id: "cn-dental-fricative".to_owned(),
            word_a: "think".to_owned(),
            word_b: "sink".to_owned(),
            phoneme_a: "th".to_owned(),
            phoneme_b: "s".to_owned(),
            target_index: 0,
            chosen_index: 1,
            correct: false,
        }],
        created_at: 500,
    };
    st.save_phonetics_diagnostic(&diag).unwrap();
    let loaded = st.list_phonetics_diagnostics(5).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].weak_packs, vec!["cn-dental-fricative"]);

    // Full JSON round-trip preserves v3 phonetics tables.
    let json = st.export_all_json(600).unwrap();
    let dir2 = tempdir().unwrap();
    let st2 = Storage::open(&dir2.path().join("restored.db")).unwrap();
    st2.migrate().unwrap();
    let report = st2.import_backup_json(&json).unwrap();
    assert_eq!(report.phoneme_progress, 2);
    assert_eq!(report.phoneme_confusions, 1);
    assert_eq!(report.phonetics_diagnostics, 1);
}

#[test]
fn upgrades_v2_database_losslessly_with_v2_bak_and_imports_v2_backup() {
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

    let profile = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(profile.cefr_level, CefrLevel::B1);
    assert!(profile.onboarding_completed);
    assert!(!profile.phonetics_onboarding_done);

    // Importing a legacy schema_version=2 JSON backup omitting phonetics fields succeeds cleanly.
    let legacy_json = r#"{
      "schema_version": 2,
      "exported_at_ms": 12345,
      "materials": [],
      "segments": [],
      "items": [],
      "cards": [],
      "reviews": [],
      "mistakes": [],
      "speaking_sessions": [],
      "learner_profile": {
        "goals": ["travel"],
        "cefr_level": "A2",
        "daily_minutes": 15,
        "active_wordbook_id": "a2-daily",
        "daily_new_words": 10,
        "placement_vocab_est": 1500,
        "onboarding_completed": true,
        "tts_mode": "local",
        "tts_voice": null,
        "tts_rate": 0.85,
        "external_ecdict_path": null,
        "updated_at": 12345
      }
    }"#;
    let report = st.import_backup_json(legacy_json).unwrap();
    assert!(report.profile_restored);
    assert_eq!(report.phoneme_progress, 0);
    let updated = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(updated.cefr_level, CefrLevel::A2);
    assert!(!updated.phonetics_onboarding_done);
}

#[test]
fn upgrades_v1_database_directly_to_v3_preserving_materials() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        conn.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        conn.execute(
            "INSERT INTO materials (id, title, source_type, created_at, updated_at)
             VALUES (?1, 'Legacy V1 Doc', 'article', 100, 100)",
            rusqlite::params![Uuid::new_v4().to_string()],
        )
        .unwrap();
        conn.execute_batch("PRAGMA user_version = 0;").unwrap();
    }

    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(dir.path().join("user-data.db.v1.bak").is_file());
    assert_eq!(st.list_materials().unwrap().len(), 1);
    assert_eq!(st.list_materials().unwrap()[0].title, "Legacy V1 Doc");

    let play = st.record_phoneme_play("iy", 500).unwrap();
    assert_eq!(play.play_count, 1);
}
