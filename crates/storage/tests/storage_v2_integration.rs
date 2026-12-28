use english_core::{
    CefrLevel, CurriculumUnit, DialogueMode, DialogueRole, DialogueSession, DialogueTurn,
    LearnerGoal, LearnerProfile, TtsMode, UnitOrigin, UnitPayload, UnitProgress, UnitStage,
    UserWordState, WordFamiliarity,
};
use english_storage::{DatabaseExport, SCHEMA_VERSION, Storage, StorageError, schema, seeds};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn setup_seeded() -> (tempfile::TempDir, Storage) {
    let dir = tempdir().unwrap();
    let storage = Storage::open(&dir.path().join("studio.db")).unwrap();
    storage.migrate().unwrap();
    let report = storage.seed_builtin_assets(1_000).unwrap();
    assert!(report.lexicon_inserted >= 350);
    assert!(report.wordbooks_inserted >= 6);
    assert!(report.units_inserted >= 15);
    assert!(report.scenarios_available >= 30);
    (dir, storage)
}

#[test]
fn v1_to_v2_migration_preserves_rows_and_creates_one_time_backup() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("english-studio.db");
    let mat_id = Uuid::new_v4().to_string();
    let item_id = Uuid::new_v4().to_string();
    let card_id = Uuid::new_v4().to_string();

    // Seed a pure v1 database with user_version = 0.
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        raw.execute(
            "INSERT INTO materials (id, title, source_type, raw_text, created_at, updated_at)
             VALUES (?1, 'Legacy Article', 'article', 'Old data stays safe.', 100, 100)",
            [&mat_id],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO items (id, kind, text, translation, source_material_id, created_at)
             VALUES (?1, 'word', 'resilient', '有韧性的', ?2, 100)",
            [&item_id, &mat_id],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, created_at)
             VALUES (?1, ?2, 'word', 'resilient', '有韧性的', 200, 2.5, 5.0, 3, 0, 100)",
            [&card_id, &item_id],
        )
        .unwrap();
    }

    let storage = Storage::open(&db_path).unwrap();
    storage.migrate().unwrap();

    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
    let backup = dir.path().join("english-studio.db.v1.bak");
    assert!(
        backup.is_file(),
        "expected one-time v1 backup at {backup:?}"
    );

    let mats = storage.list_materials().unwrap();
    assert_eq!(mats.len(), 1);
    assert_eq!(mats[0].title, "Legacy Article");

    let item = storage
        .find_item_by_text(english_core::ItemKind::Word, "resilient")
        .unwrap()
        .expect("v1 item must survive migration");
    assert_eq!(item.translation.as_deref(), Some("有韧性的"));

    // Repeated migrate is idempotent and does not fail or overwrite backup.
    let backup_len = std::fs::metadata(&backup).unwrap().len();
    storage.migrate().unwrap();
    assert_eq!(std::fs::metadata(&backup).unwrap().len(), backup_len);
}

#[test]
fn seeding_is_idempotent_preserves_progress_and_exports_v2_json() {
    let (_dir, storage) = setup_seeded();
    let initial_lex_count = storage.count_lexicon_entries().unwrap();
    assert!(initial_lex_count >= 350);

    let units = storage.list_curriculum_units(None, None).unwrap();
    let first_unit = &units[0];
    storage
        .upsert_unit_progress(&UnitProgress {
            unit_id: first_unit.id.clone(),
            stage: UnitStage::Completed,
            best_score: Some(92),
            last_step_idx: 5,
            completed_at: Some(2_000),
            updated_at: 2_000,
        })
        .unwrap();

    // Seed again: 0 new rows, existing progress untouched.
    let second = storage.seed_builtin_assets(3_000).unwrap();
    assert_eq!(second.lexicon_inserted, 0);
    assert_eq!(second.wordbooks_inserted, 0);
    assert_eq!(second.wordbook_words_inserted, 0);
    assert_eq!(second.units_inserted, 0);
    assert_eq!(storage.count_lexicon_entries().unwrap(), initial_lex_count);

    let progress = storage
        .get_unit_progress(&first_unit.id)
        .unwrap()
        .expect("progress must remain after re-seeding");
    assert_eq!(progress.stage, UnitStage::Completed);
    assert_eq!(progress.best_score, Some(92));

    let profile = LearnerProfile {
        goals: vec![LearnerGoal::Daily, LearnerGoal::Career],
        cefr_level: CefrLevel::B1,
        daily_minutes: 25,
        active_wordbook_id: Some("b1-oxford".to_owned()),
        daily_new_words: 20,
        placement_vocab_est: Some(3100),
        onboarding_completed: true,
        tts_mode: TtsMode::Local,
        local_tts_voice: Some("Microsoft David".to_owned()),
        openai_tts_voice: "nova".to_owned(),
        openai_tts_model: "tts-1-hd".to_owned(),
        tts_rate: 1.0,
        external_ecdict_path: None,
        phonetics_onboarding_done: false,
        desired_retention: 0.9,
        day_rollover_hour: 4,
        listening_material_rate: 1.0,
        updated_at: 4_000,
    };
    storage.upsert_learner_profile(&profile).unwrap();

    let json = storage.export_all_json(5_000).unwrap();
    assert!(
        !json.contains("api_key"),
        "export must never contain secrets"
    );
    let decoded: DatabaseExport = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.schema_version, SCHEMA_VERSION);
    assert_eq!(decoded.exported_at_ms, 5_000);
    assert_eq!(decoded.learner_profile, Some(profile));
    assert_eq!(decoded.lexicon_entries.len(), initial_lex_count);
    assert_eq!(decoded.wordbooks.len(), 9);
    assert!(!decoded.wordbook_words.is_empty());
    assert_eq!(decoded.curriculum_units.len(), units.len());
    assert_eq!(decoded.unit_progress.len(), 1);
}

#[test]
fn profile_word_states_wordbooks_and_ensure_word_card_crud() {
    let (_dir, storage) = setup_seeded();
    assert!(storage.get_learner_profile().unwrap().is_none());

    let profile = LearnerProfile {
        onboarding_completed: true,
        cefr_level: CefrLevel::B1,
        updated_at: 100,
        ..LearnerProfile::default()
    };
    storage.upsert_learner_profile(&profile).unwrap();
    assert_eq!(
        storage.get_learner_profile().unwrap().unwrap().cefr_level,
        CefrLevel::B1
    );

    // Exact + lemmatized lookup.
    assert!(storage.lookup_lexicon_exact("study").unwrap().is_some());
    assert!(storage.lookup_lexicon_exact("studies").unwrap().is_none());
    let from_inflected = storage
        .lookup_lexicon("Studies")
        .unwrap()
        .expect("lemmatized lookup should find study");
    assert_eq!(from_inflected.lemma, "study");
    assert!(
        storage
            .lookup_lexicon("nonexistentxyzword")
            .unwrap()
            .is_none()
    );

    // Exact-across-all-layers priority and silent-e candidate ordering.
    assert_eq!(
        storage.lookup_lexicon("nearest").unwrap().unwrap().lemma,
        "near"
    );
    assert_eq!(
        seeds::resolve_builtin_lemma("nearest").as_deref(),
        Some("near")
    );
    assert_eq!(
        storage.lookup_lexicon("better").unwrap().unwrap().lemma,
        "better"
    );
    assert_eq!(
        storage.lookup_lexicon("closed").unwrap().unwrap().lemma,
        "closed"
    );
    // "used" is an independent adjective entry in extended ECDICT ("使用过的, 二手的, 习惯的").
    assert_eq!(
        storage.lookup_lexicon("used").unwrap().unwrap().lemma,
        "used"
    );
    assert_eq!(
        storage.lookup_lexicon("uses").unwrap().unwrap().lemma,
        "use"
    );
    assert_eq!(
        storage.lookup_lexicon("hated").unwrap().unwrap().lemma,
        "hate"
    );
    assert_eq!(
        seeds::resolve_builtin_lemma("forest").as_deref(),
        Some("forest")
    );
    assert_eq!(
        seeds::resolve_builtin_lemma("thing").as_deref(),
        Some("thing")
    );
    assert_eq!(seeds::resolve_builtin_lemma("his").as_deref(), Some("his"));

    // Word state upsert, familiarity update, filter, and batch map.
    storage
        .upsert_word_state(&UserWordState {
            lemma: "anchor".to_owned(),
            surface_sample: Some("anchored".to_owned()),
            state: WordFamiliarity::Learning,
            seen_count: 1,
            lookup_count: 1,
            updated_at: 200,
        })
        .unwrap();
    let updated = storage
        .set_word_familiarity("anchor", None, WordFamiliarity::Known, true, true, 300)
        .unwrap();
    assert_eq!(updated.state, WordFamiliarity::Known);
    assert_eq!(updated.seen_count, 2);
    assert_eq!(updated.lookup_count, 2);
    assert_eq!(updated.surface_sample.as_deref(), Some("anchored"));

    assert_eq!(
        storage
            .list_word_states(Some(WordFamiliarity::Known))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        storage
            .list_word_states(Some(WordFamiliarity::Learning))
            .unwrap()
            .len(),
        0
    );
    let map = storage
        .word_states_map(&["anchor".to_owned(), "missing".to_owned()])
        .unwrap();
    assert_eq!(map.len(), 1);
    assert_eq!(map["anchor"].state, WordFamiliarity::Known);

    // Wordbooks listing, enrollment, daily new words, and progress.
    let wbs = storage.list_wordbooks().unwrap();
    assert_eq!(wbs.len(), 9);
    let wb = storage
        .get_wordbook_by_slug("a1-survival")
        .unwrap()
        .unwrap();
    storage.enroll_wordbook(&wb.slug, 400).unwrap();
    assert_eq!(
        storage
            .get_learner_profile()
            .unwrap()
            .unwrap()
            .active_wordbook_id
            .as_deref(),
        Some("a1-survival")
    );
    assert!(matches!(
        storage.enroll_wordbook("missing-book", 400),
        Err(StorageError::NotFound { .. })
    ));

    let before = storage.wordbook_progress(&wb.id).unwrap();
    let batch = storage.wordbook_next_new_words(&wb.id, 3).unwrap();
    assert_eq!(batch.len(), 3);
    storage
        .set_word_familiarity(
            &batch[0].lemma,
            Some(&batch[0].lemma),
            WordFamiliarity::Known,
            true,
            false,
            500,
        )
        .unwrap();
    storage
        .set_word_familiarity(
            &batch[1].lemma,
            Some(&batch[1].lemma),
            WordFamiliarity::Learning,
            true,
            true,
            501,
        )
        .unwrap();
    let after = storage.wordbook_progress(&wb.id).unwrap();
    assert_eq!(after.known, before.known + 1);
    assert_eq!(after.learning, before.learning + 1);
    assert_eq!(after.remaining, before.remaining - 2);
    let next_batch = storage.wordbook_next_new_words(&wb.id, 3).unwrap();
    assert!(!next_batch.iter().any(|e| e.lemma == batch[0].lemma));
    assert!(!next_batch.iter().any(|e| e.lemma == batch[1].lemma));

    // Deduplicated FSRS word card creation.
    let (item1, card1, created1) = storage
        .ensure_word_card(
            "study",
            "学习；研究",
            Some("I study daily."),
            Some("a1"),
            600,
        )
        .unwrap();
    let (item2, card2, created2) = storage
        .ensure_word_card("STUDY", "学习", None, None, 700)
        .unwrap();
    assert!(created1);
    assert!(!created2);
    assert_eq!(item1.id, item2.id);
    assert_eq!(card1.id, card2.id);
}

#[test]
fn curriculum_units_progress_and_dialogue_persistence() {
    let (_dir, storage) = setup_seeded();
    let b1_units = storage
        .list_curriculum_units(Some(CefrLevel::B1), None)
        .unwrap();
    assert!(!b1_units.is_empty());
    assert!(b1_units.iter().all(|u| u.cefr == CefrLevel::B1));

    let career_units = storage.list_curriculum_units(None, Some("career")).unwrap();
    assert!(!career_units.is_empty());
    assert!(career_units.iter().all(|u| u.goal_tag == "career"));

    let custom_unit = CurriculumUnit {
        id: "ai-custom-standup".to_owned(),
        slug: "ai-custom-standup".to_owned(),
        title: "Daily Standup Blocker".to_owned(),
        cefr: CefrLevel::B2,
        goal_tag: "career".to_owned(),
        ord: 99,
        est_minutes: 10,
        origin: UnitOrigin::AiGenerated,
        summary: "Explain a backend latency blocker concisely.".to_owned(),
        payload: UnitPayload {
            lines: vec![],
            key_vocab: vec![],
            exercises: vec![],
            speaking_prompts: vec![],
        },
        created_at: 1000,
    };
    storage.insert_curriculum_unit(&custom_unit).unwrap();
    let loaded = storage
        .get_curriculum_unit("ai-custom-standup")
        .unwrap()
        .unwrap();
    assert_eq!(loaded.origin, UnitOrigin::AiGenerated);

    // best_score keeps max; completed_at is preserved on later updates.
    storage
        .upsert_unit_progress(&UnitProgress {
            unit_id: custom_unit.id.clone(),
            stage: UnitStage::Completed,
            best_score: Some(88),
            last_step_idx: 5,
            completed_at: Some(2_000),
            updated_at: 2_000,
        })
        .unwrap();
    storage
        .upsert_unit_progress(&UnitProgress {
            unit_id: custom_unit.id.clone(),
            stage: UnitStage::Completed,
            best_score: Some(74),
            last_step_idx: 5,
            completed_at: Some(3_000),
            updated_at: 3_000,
        })
        .unwrap();
    let list_prog = storage.list_unit_progress().unwrap();
    assert_eq!(list_prog.len(), 1);
    assert_eq!(list_prog[0].best_score, Some(88));
    assert_eq!(list_prog[0].completed_at, Some(2_000));
    assert_eq!(list_prog[0].updated_at, 3_000);

    // Dialogue sessions and turns.
    let session = DialogueSession {
        id: Uuid::new_v4(),
        scenario_id: "coffee-shop-order".to_owned(),
        scenario_title: "Ordering Coffee".to_owned(),
        cefr: CefrLevel::A2,
        mode: DialogueMode::AiRoleplay,
        created_at: 1_000,
        updated_at: 1_000,
    };
    storage.insert_dialogue_session(&session).unwrap();
    let turn0 = DialogueTurn {
        id: Uuid::new_v4(),
        session_id: session.id,
        turn_idx: 0,
        role: DialogueRole::Assistant,
        text: "Hi, what can I get for you today?".to_owned(),
        translation: Some("你好，今天想喝点什么？".to_owned()),
        natural_rewrite: None,
        issues_json: None,
        hints_json: None,
        audio_path: None,
        created_at: 1_100,
    };
    let turn1 = DialogueTurn {
        id: Uuid::new_v4(),
        session_id: session.id,
        turn_idx: 1,
        role: DialogueRole::User,
        text: "I want one oat latte please.".to_owned(),
        translation: None,
        natural_rewrite: Some("Could I get an oat latte, please?".to_owned()),
        issues_json: Some("[]".to_owned()),
        hints_json: Some("[\"hot or iced?\"]".to_owned()),
        audio_path: None,
        created_at: 1_500,
    };
    storage.insert_dialogue_turn(&turn1).unwrap();
    storage.insert_dialogue_turn(&turn0).unwrap();

    let turns = storage.dialogue_turns(session.id).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].turn_idx, 0);
    assert_eq!(turns[1].turn_idx, 1);
    let sessions = storage.list_dialogue_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].updated_at, 1_100);
}

#[test]
fn external_ecdict_attachment_validation_fallback_and_detach() {
    let (dir, mut storage) = setup_seeded();

    // Missing file rejected.
    assert!(matches!(
        storage.attach_external_ecdict(&dir.path().join("nope.sqlite")),
        Err(StorageError::InvalidExternalDict(_))
    ));
    assert!(!storage.has_external_ecdict());

    // Invalid schema rejected.
    let bad_path = dir.path().join("bad.sqlite");
    {
        let conn = Connection::open(&bad_path).unwrap();
        conn.execute("CREATE TABLE other (id INTEGER)", []).unwrap();
    }
    assert!(matches!(
        storage.attach_external_ecdict(&bad_path),
        Err(StorageError::InvalidExternalDict(_))
    ));
    assert!(!storage.has_external_ecdict());

    // Built-in extended ECDICT pack resolves advanced/exam words offline without external DB.
    for word in ["ubiquitous", "algorithm", "ephemeral"] {
        assert!(
            storage.lookup_lexicon(word).unwrap().is_some(),
            "expected {word} from built-in extended lexicon"
        );
    }

    // Valid mock stardict DB with an ultra-rare word outside the built-in pack.
    let dict_path = dir.path().join("ecdict.sqlite");
    {
        let conn = Connection::open(&dict_path).unwrap();
        conn.execute(
            "CREATE TABLE stardict (
                word TEXT PRIMARY KEY,
                phonetic TEXT,
                definition TEXT,
                translation TEXT,
                pos TEXT,
                frq INTEGER
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO stardict (word, phonetic, definition, translation, pos, frq)
             VALUES ('ultracrepidarian', 'ˌʌltrəˌkrepɪˈdeəriən', 'giving opinions beyond knowledge', 'n. 越俎代庖发表意见的人', 'n', 99000)",
            [],
        )
        .unwrap();
    }

    assert!(
        storage
            .lookup_lexicon("ultracrepidarian")
            .unwrap()
            .is_none()
    );
    storage.attach_external_ecdict(&dict_path).unwrap();
    assert!(storage.has_external_ecdict());
    assert_eq!(storage.external_ecdict_count(), Some(1));

    let entry = storage
        .lookup_lexicon("Ultracrepidarian")
        .unwrap()
        .expect("external stardict fallback should resolve rare word");
    assert_eq!(entry.lemma, "ultracrepidarian");
    assert_eq!(entry.phonetic.as_deref(), Some("ˌʌltrəˌkrepɪˈdeəriən"));
    assert_eq!(entry.zh_meaning, "n. 越俎代庖发表意见的人");
    assert_eq!(entry.freq_rank, Some(99000));

    // Re-attaching an invalid DB keeps the working attachment intact.
    assert!(storage.attach_external_ecdict(&bad_path).is_err());
    assert!(storage.has_external_ecdict());
    assert_eq!(storage.external_ecdict_count(), Some(1));

    // Detach cleanly falls back to bundled-only lookup.
    storage.detach_external_ecdict();
    assert!(!storage.has_external_ecdict());
    assert_eq!(storage.external_ecdict_count(), None);
    assert!(
        storage
            .lookup_lexicon("ultracrepidarian")
            .unwrap()
            .is_none()
    );
    assert!(storage.lookup_lexicon("study").unwrap().is_some());
}

#[test]
fn expanded_wordbooks_have_real_scale_and_resolve_extended_entries() {
    let (_dir, storage) = setup_seeded();

    let a1 = storage
        .get_wordbook_by_slug("a1-survival")
        .unwrap()
        .unwrap();
    let b2 = storage.get_wordbook_by_slug("b2-exam").unwrap().unwrap();
    assert!(
        a1.word_count >= 500,
        "a1-survival word_count={}",
        a1.word_count
    );
    assert!(
        b2.word_count >= 1_000,
        "b2-exam word_count={}",
        b2.word_count
    );

    // Loading more than the initial 60 core lemmas resolves entries from the 29k ECDICT pack.
    let batch = storage.wordbook_next_new_words(&a1.id, 120).unwrap();
    assert_eq!(batch.len(), 120);
    assert!(batch.iter().all(|w| !w.zh_meaning.trim().is_empty()));

    // Re-seeding remains strictly idempotent with 0 newly inserted links.
    let second = storage.seed_builtin_assets(9_000).unwrap();
    assert_eq!(second.wordbooks_inserted, 0);
    assert_eq!(second.wordbook_words_inserted, 0);
}

#[test]
fn builtin_units_have_rich_depth_and_in_place_upgrade_preserves_progress() {
    let (_dir, storage) = setup_seeded();
    let units = storage.list_curriculum_units(None, None).unwrap();
    assert_eq!(units.len(), 26);
    for u in &units {
        assert!(
            u.payload.lines.len() >= 6,
            "{} lines={}",
            u.slug,
            u.payload.lines.len()
        );
        assert!(
            u.payload.key_vocab.len() >= 5,
            "{} vocab={}",
            u.slug,
            u.payload.key_vocab.len()
        );
        assert!(
            u.payload.exercises.len() >= 4,
            "{} ex={}",
            u.slug,
            u.payload.exercises.len()
        );
        assert!(
            u.payload.speaking_prompts.len() >= 2,
            "{} speaking_prompts={}",
            u.slug,
            u.payload.speaking_prompts.len()
        );
    }

    // Simulate an older DB containing a stale builtin unit payload plus saved user progress.
    let target = units[0].clone();
    storage
        .upsert_unit_progress(&UnitProgress {
            unit_id: target.id.clone(),
            stage: UnitStage::Completed,
            best_score: Some(88),
            last_step_idx: 4,
            completed_at: Some(1234),
            updated_at: 1234,
        })
        .unwrap();
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("upgrade.db");
    let st2 = Storage::open(&db_path).unwrap();
    st2.migrate().unwrap();
    st2.seed_builtin_assets(1_000).unwrap();
    st2.upsert_unit_progress(&UnitProgress {
        unit_id: target.id.clone(),
        stage: UnitStage::Completed,
        best_score: Some(88),
        last_step_idx: 4,
        completed_at: Some(1234),
        updated_at: 1234,
    })
    .unwrap();
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute(
            "UPDATE curriculum_units SET payload_json = '{\"lines\":[],\"key_vocab\":[],\"exercises\":[],\"speaking_prompts\":[]}' WHERE id = ?1",
            [&target.id],
        )
        .unwrap();
    }
    let report = st2.seed_builtin_assets(2_000).unwrap();
    assert_eq!(report.units_inserted, 0);
    let upgraded = st2.get_curriculum_unit(&target.id).unwrap().unwrap();
    assert!(upgraded.payload.lines.len() >= 6);
    let prog = st2
        .get_unit_progress(&target.id)
        .unwrap()
        .expect("unit_progress must survive upgrade");
    assert_eq!(prog.stage, UnitStage::Completed);
    assert_eq!(prog.best_score, Some(88));
}

#[test]
fn backup_json_round_trip_restores_all_user_tables_into_fresh_db() {
    use english_core::{
        Card, CardType, DialogueMode, DialogueRole, DialogueSession, DialogueTurn, Item, ItemKind,
        Material, MaterialSourceType, Mistake, MistakeSource, Rating, Review, Segment,
        SpeakingSession, UnitOrigin, UnitPayload,
    };
    use uuid::Uuid;

    let (_src_dir, src) = setup_seeded();
    let builtin_units = src.list_curriculum_units(None, None).unwrap();
    let builtin_unit = builtin_units[0].clone();
    let builtin_lexicon_count = src.count_lexicon_entries().unwrap();

    // Profile
    let profile = LearnerProfile {
        cefr_level: CefrLevel::B1,
        daily_minutes: 35,
        daily_new_words: 22,
        onboarding_completed: true,
        updated_at: 5_000,
        ..LearnerProfile::default()
    };
    src.upsert_learner_profile(&profile).unwrap();

    // Material + Segment + Item + Card + Review + Mistake + SpeakingSession
    let mat_id = Uuid::new_v4();
    let seg_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    let review_id = Uuid::new_v4();
    let mistake_id = Uuid::new_v4();
    let speaking_id = Uuid::new_v4();
    src.insert_material(&Material {
        id: mat_id,
        title: "Roundtrip Article".to_owned(),
        source_type: MaterialSourceType::Article,
        source_uri: None,
        raw_text: Some("Good morning, this is a backup roundtrip test.".to_owned()),
        audio_path: None,
        duration_ms: None,
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    src.replace_segments(
        mat_id,
        &[Segment {
            id: seg_id,
            material_id: mat_id,
            idx: 0,
            start_ms: 0,
            end_ms: 2_000,
            text: "Good morning.".to_owned(),
            translation: Some("早上好。".to_owned()),
        }],
    )
    .unwrap();
    src.insert_item(&Item {
        id: item_id,
        kind: ItemKind::Sentence,
        text: "Good morning.".to_owned(),
        translation: Some("早上好。".to_owned()),
        note: Some("note".to_owned()),
        source_material_id: Some(mat_id),
        source_segment_id: Some(seg_id),
        tags: Some("backup".to_owned()),
        created_at: 1_100,
    })
    .unwrap();
    src.insert_card(&Card {
        id: card_id,
        item_id,
        card_type: CardType::Sentence,
        front: "早上好。".to_owned(),
        back: "Good morning.".to_owned(),
        due: 9_000,
        stability: 2.5,
        difficulty: 4.0,
        reps: 1,
        lapses: 0,
        last_review: Some(1_200),
        created_at: 1_100,
    })
    .unwrap();
    src.insert_review(&Review {
        id: review_id,
        card_id,
        rating: Rating::Good,
        reviewed_at: 1_200,
        elapsed_ms: Some(1_500),
    })
    .unwrap();
    src.insert_mistake(&Mistake {
        id: mistake_id,
        original: "I go yesterday".to_owned(),
        corrected: "I went yesterday".to_owned(),
        error_type: Some("tense".to_owned()),
        source: Some(MistakeSource::Speaking),
        material_id: Some(mat_id),
        created_at: 1_300,
        resolved: false,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 1_300,
    })
    .unwrap();
    src.insert_speaking_session(&SpeakingSession {
        id: speaking_id,
        item_id,
        audio_path: "fixtures/test.wav".to_owned(),
        transcript: Some("Good morning.".to_owned()),
        feedback_json: Some("{}".to_owned()),
        created_at: 1_400,
    })
    .unwrap();

    // Word state + AI unit + progress on both builtin & AI units
    src.upsert_word_state(&UserWordState {
        lemma: "coffee".to_owned(),
        surface_sample: Some("coffees".to_owned()),
        state: WordFamiliarity::Known,
        seen_count: 5,
        lookup_count: 2,
        updated_at: 2_000,
    })
    .unwrap();
    let ai_unit = CurriculumUnit {
        id: "ai-backup-unit".to_owned(),
        slug: "ai-backup-unit".to_owned(),
        title: "AI 备份测试课".to_owned(),
        cefr: CefrLevel::B1,
        goal_tag: "daily".to_owned(),
        ord: 99,
        est_minutes: 10,
        origin: UnitOrigin::AiGenerated,
        summary: "backup test".to_owned(),
        payload: UnitPayload {
            lines: Vec::new(),
            key_vocab: Vec::new(),
            exercises: Vec::new(),
            speaking_prompts: Vec::new(),
        },
        created_at: 2_100,
    };
    src.insert_curriculum_unit(&ai_unit).unwrap();
    src.upsert_unit_progress(&UnitProgress {
        unit_id: builtin_unit.id.clone(),
        stage: UnitStage::Completed,
        best_score: Some(92),
        last_step_idx: 5,
        completed_at: Some(2_200),
        updated_at: 2_200,
    })
    .unwrap();
    src.upsert_unit_progress(&UnitProgress {
        unit_id: ai_unit.id.clone(),
        stage: UnitStage::InProgress,
        best_score: Some(70),
        last_step_idx: 2,
        completed_at: None,
        updated_at: 2_300,
    })
    .unwrap();

    // Dialogue session & turn
    let dlg_id = Uuid::new_v4();
    let turn_id = Uuid::new_v4();
    src.insert_dialogue_session(&DialogueSession {
        id: dlg_id,
        scenario_id: "cafe".to_owned(),
        scenario_title: "Cafe".to_owned(),
        cefr: CefrLevel::A1,
        mode: DialogueMode::OfflineShadow,
        created_at: 3_000,
        updated_at: 3_100,
    })
    .unwrap();
    src.insert_dialogue_turn(&DialogueTurn {
        id: turn_id,
        session_id: dlg_id,
        turn_idx: 0,
        role: DialogueRole::User,
        text: "A latte please.".to_owned(),
        translation: Some("请给我一杯拿铁。".to_owned()),
        natural_rewrite: None,
        issues_json: None,
        hints_json: None,
        audio_path: None,
        created_at: 3_050,
    })
    .unwrap();

    let json = src.export_all_json(9_999).unwrap();

    // Restore into a fresh seeded DB
    let (_dst_dir, dst) = setup_seeded();
    let report = dst.import_backup_json(&json).unwrap();
    assert!(report.profile_restored);
    assert_eq!(report.materials, 1);
    assert_eq!(report.segments, 1);
    assert_eq!(report.items, 1);
    assert_eq!(report.cards, 1);
    assert_eq!(report.reviews, 1);
    assert_eq!(report.mistakes, 1);
    assert_eq!(report.speaking_sessions, 1);
    assert_eq!(report.word_states, 1);
    assert_eq!(report.ai_units, 1);
    assert_eq!(report.unit_progress, 2);
    assert_eq!(report.dialogue_sessions, 1);
    assert_eq!(report.dialogue_turns, 1);

    assert_eq!(dst.count_lexicon_entries().unwrap(), builtin_lexicon_count);
    assert_eq!(dst.list_curriculum_units(None, None).unwrap().len(), 27);
    assert_eq!(
        dst.get_learner_profile().unwrap().unwrap().cefr_level,
        CefrLevel::B1
    );
    assert_eq!(
        dst.get_unit_progress(&builtin_unit.id)
            .unwrap()
            .unwrap()
            .best_score,
        Some(92)
    );
    assert_eq!(
        dst.get_unit_progress(&ai_unit.id)
            .unwrap()
            .unwrap()
            .best_score,
        Some(70)
    );
    assert_eq!(dst.dialogue_turns(dlg_id).unwrap().len(), 1);
    assert_eq!(dst.list_all_reviews().unwrap().len(), 1);

    // Idempotent second import must not wipe child rows via cascade deletes
    let report2 = dst.import_backup_json(&json).unwrap();
    assert_eq!(report2.cards, 1);
    assert_eq!(
        dst.get_unit_progress(&builtin_unit.id)
            .unwrap()
            .unwrap()
            .best_score,
        Some(92)
    );
    assert_eq!(
        dst.get_unit_progress(&ai_unit.id)
            .unwrap()
            .unwrap()
            .best_score,
        Some(70)
    );
    assert_eq!(dst.dialogue_turns(dlg_id).unwrap().len(), 1);
    assert_eq!(dst.list_all_reviews().unwrap().len(), 1);
}

#[test]
fn backup_json_import_rejects_invalid_and_future_schema_atomically() {
    let (_dir, storage) = setup_seeded();
    let profile = LearnerProfile {
        cefr_level: CefrLevel::B2,
        updated_at: 1_000,
        ..LearnerProfile::default()
    };
    storage.upsert_learner_profile(&profile).unwrap();

    assert!(storage.import_backup_json("{not valid json").is_err());

    let future = r#"{"schema_version":999,"exported_at_ms":1,"materials":[],"segments":[],"items":[],"cards":[],"reviews":[],"mistakes":[],"speaking_sessions":[]}"#;
    assert!(matches!(
        storage.import_backup_json(future),
        Err(StorageError::InvalidBackup(_))
    ));

    assert_eq!(
        storage.get_learner_profile().unwrap().unwrap().cefr_level,
        CefrLevel::B2
    );
}

#[test]
fn export_user_data_excludes_builtin_assets_and_local_paths_and_restores_cleanly() {
    use english_core::{
        Card, CardType, Item, ItemKind, Material, MaterialSourceType, UnitOrigin, UnitPayload,
    };
    use english_storage::{BackupScope, DatabaseExport};
    use uuid::Uuid;

    let (_src_dir, src) = setup_seeded();
    let builtin_lex_count = src.count_lexicon_entries().unwrap();
    let builtin_unit_count = src.list_curriculum_units(None, None).unwrap().len();
    assert!(builtin_lex_count > 300);
    assert_eq!(builtin_unit_count, 26);

    let profile = LearnerProfile {
        cefr_level: CefrLevel::B1,
        external_ecdict_path: Some("C:/Users/private/ecdict.sqlite".to_owned()),
        onboarding_completed: true,
        updated_at: 5_000,
        ..LearnerProfile::default()
    };
    src.upsert_learner_profile(&profile).unwrap();

    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    src.insert_material(&Material {
        id: mat_id,
        title: "Personal Note".to_owned(),
        source_type: MaterialSourceType::Article,
        source_uri: None,
        raw_text: Some("My own English sentence.".to_owned()),
        audio_path: None,
        duration_ms: None,
        created_at: 1_000,
        updated_at: 1_000,
    })
    .unwrap();
    src.insert_item(&Item {
        id: item_id,
        kind: ItemKind::Word,
        text: "clarity".to_owned(),
        translation: Some("清晰".to_owned()),
        note: None,
        source_material_id: Some(mat_id),
        source_segment_id: None,
        tags: None,
        created_at: 1_000,
    })
    .unwrap();
    src.insert_card(&Card {
        id: card_id,
        item_id,
        card_type: CardType::Word,
        front: "clarity".to_owned(),
        back: "清晰".to_owned(),
        due: 9_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 1,
        lapses: 0,
        last_review: Some(1_100),
        created_at: 1_000,
    })
    .unwrap();
    src.upsert_word_state(&UserWordState {
        lemma: "clarity".to_owned(),
        surface_sample: Some("clarity".to_owned()),
        state: WordFamiliarity::Learning,
        seen_count: 2,
        lookup_count: 1,
        updated_at: 1_200,
    })
    .unwrap();
    src.insert_curriculum_unit(&CurriculumUnit {
        id: "ai-personal-unit".to_owned(),
        slug: "ai-personal-unit".to_owned(),
        title: "Personal AI Lesson".to_owned(),
        cefr: CefrLevel::B1,
        goal_tag: "work".to_owned(),
        ord: 20,
        est_minutes: 10,
        origin: UnitOrigin::AiGenerated,
        summary: "custom".to_owned(),
        payload: UnitPayload {
            lines: Vec::new(),
            key_vocab: Vec::new(),
            exercises: Vec::new(),
            speaking_prompts: Vec::new(),
        },
        created_at: 1_300,
    })
    .unwrap();

    let json = src.export_user_data_json(2_000).unwrap();
    assert!(!json.contains("C:/Users/private/ecdict.sqlite"));
    let parsed: DatabaseExport = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.backup_scope, BackupScope::UserData);
    assert!(parsed.lexicon_entries.is_empty());
    assert!(parsed.wordbooks.is_empty());
    assert!(parsed.wordbook_words.is_empty());
    assert_eq!(parsed.curriculum_units.len(), 1);
    assert_eq!(parsed.curriculum_units[0].origin, UnitOrigin::AiGenerated);
    assert_eq!(parsed.cards.len(), 1);
    assert_eq!(parsed.user_word_states.len(), 1);

    // Restoring into another machine's DB preserves its own local external_ecdict_path & builtins.
    let (_dst_dir, dst) = setup_seeded();
    let dst_profile = LearnerProfile {
        external_ecdict_path: Some("/local/machine/ecdict.sqlite".to_owned()),
        updated_at: 1_000,
        ..LearnerProfile::default()
    };
    dst.upsert_learner_profile(&dst_profile).unwrap();

    let report = dst.import_backup_json(&json).unwrap();
    assert_eq!(report.cards, 1);
    assert_eq!(report.word_states, 1);
    assert_eq!(report.ai_units, 1);
    assert_eq!(dst.count_lexicon_entries().unwrap(), builtin_lex_count);
    assert_eq!(
        dst.list_curriculum_units(None, None).unwrap().len(),
        builtin_unit_count + 1
    );
    let merged_profile = dst.get_learner_profile().unwrap().unwrap();
    assert_eq!(merged_profile.cefr_level, CefrLevel::B1);
    assert_eq!(
        merged_profile.external_ecdict_path.as_deref(),
        Some("/local/machine/ecdict.sqlite")
    );
}
