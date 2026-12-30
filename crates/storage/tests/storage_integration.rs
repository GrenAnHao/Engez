use std::collections::BTreeSet;

use english_core::{
    Card, CardType, Item, ItemKind, Material, MaterialSourceType, Mistake, MistakeSource, Rating,
    Review, Segment, SpeakingSession,
};
use english_storage::{DatabaseExport, SCHEMA_VERSION, Storage};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn open_temp_storage() -> (tempfile::TempDir, std::path::PathBuf, Storage) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("nested").join("english-studio.db");
    let storage = Storage::open(&db_path).unwrap();
    storage.migrate().unwrap();
    (dir, db_path, storage)
}

fn sample_material(ts: i64) -> Material {
    Material {
        id: Uuid::new_v4(),
        title: "Sample Podcast".to_owned(),
        source_type: MaterialSourceType::Audio,
        source_uri: Some("local://sample.mp3".to_owned()),
        raw_text: Some("Hello world.".to_owned()),
        audio_path: Some("fixtures/sample.mp3".to_owned()),
        duration_ms: Some(120_000),
        created_at: ts,
        updated_at: ts,
    }
}

fn sample_segment(material_id: Uuid, idx: i32) -> Segment {
    Segment {
        id: Uuid::new_v4(),
        material_id,
        idx,
        start_ms: i64::from(idx) * 3_000,
        end_ms: i64::from(idx + 1) * 3_000,
        text: format!("Sentence {idx}."),
        translation: Some(format!("句子 {idx}。")),
    }
}

fn sample_item(
    kind: ItemKind,
    text: &str,
    mat_id: Option<Uuid>,
    seg_id: Option<Uuid>,
    tags: Option<&str>,
    ts: i64,
) -> Item {
    Item {
        id: Uuid::new_v4(),
        kind,
        text: text.to_owned(),
        translation: Some("释义".to_owned()),
        note: Some("备注".to_owned()),
        source_material_id: mat_id,
        source_segment_id: seg_id,
        tags: tags.map(str::to_owned),
        created_at: ts,
    }
}

fn sample_card(item_id: Uuid, card_type: CardType, due: i64, reps: i32, created_at: i64) -> Card {
    Card {
        id: Uuid::new_v4(),
        item_id,
        card_type,
        front: "front".to_owned(),
        back: "back".to_owned(),
        due,
        stability: 0.0,
        difficulty: 0.0,
        reps,
        lapses: 0,
        last_review: None,
        created_at,
    }
}

#[test]
fn schema_has_v2_tables_index_and_idempotent_migrate() {
    let (_dir, db_path, storage) = open_temp_storage();
    // Repeated migrate must succeed without error.
    storage.migrate().unwrap();

    let raw = Connection::open(&db_path).unwrap();
    let mut stmt = raw
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    let tables: BTreeSet<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let expected: BTreeSet<String> = [
        // 7 v1 tables
        "materials",
        "segments",
        "items",
        "cards",
        "reviews",
        "mistakes",
        "speaking_sessions",
        // 9 additive v2 tables
        "learner_profile",
        "lexicon_entries",
        "user_word_states",
        "wordbooks",
        "wordbook_words",
        "curriculum_units",
        "unit_progress",
        "dialogue_sessions",
        "dialogue_turns",
        // 3 additive v3 phonetics tables
        "phoneme_progress",
        "phoneme_confusion_stats",
        "phonetics_diagnostics",
        // 1 additive v4 shadowing table
        "shadowing_attempts",
        // 1 additive v7 foreground active study time table
        "study_active_days",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(tables.len(), 21);
    assert_eq!(tables, expected);

    let has_idx: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_cards_due'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_idx, 1);
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn check_constraints_reject_invalid_enum_and_rating_values() {
    let (_dir, db_path, storage) = open_temp_storage();
    let mat = sample_material(1_000);
    storage.insert_material(&mat).unwrap();
    let item = sample_item(ItemKind::Word, "apple", Some(mat.id), None, None, 1_000);
    storage.insert_item(&item).unwrap();
    let card = sample_card(item.id, CardType::Word, 1_000, 0, 1_000);
    storage.insert_card(&card).unwrap();

    let raw = Connection::open(&db_path).unwrap();
    raw.execute_batch("PRAGMA foreign_keys = ON;").unwrap();

    assert!(
        raw.execute(
            "INSERT INTO materials (id, title, source_type, created_at, updated_at) VALUES (?1, 'x', 'podcast', 1, 1)",
            [Uuid::new_v4().to_string()],
        )
        .is_err()
    );
    assert!(
        raw.execute(
            "INSERT INTO items (id, kind, text, created_at) VALUES (?1, 'phrase', 'hi', 1)",
            [Uuid::new_v4().to_string()],
        )
        .is_err()
    );
    assert!(
        raw.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, created_at) VALUES (?1, ?2, 'grammar', 'f', 'b', 1, 1)",
            [Uuid::new_v4().to_string(), item.id.to_string()],
        )
        .is_err()
    );
    assert!(
        raw.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at) VALUES (?1, ?2, 0, 1)",
            [Uuid::new_v4().to_string(), card.id.to_string()],
        )
        .is_err()
    );
    assert!(
        raw.execute(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at) VALUES (?1, ?2, 5, 1)",
            [Uuid::new_v4().to_string(), card.id.to_string()],
        )
        .is_err()
    );
    assert!(
        raw.execute(
            "INSERT INTO mistakes (id, original, corrected, source, created_at) VALUES (?1, 'a', 'b', 'reading', 1)",
            [Uuid::new_v4().to_string()],
        )
        .is_err()
    );
}

#[test]
fn materials_segments_and_unique_rollback() {
    let (_dir, _db_path, storage) = open_temp_storage();
    let m1 = sample_material(1_000);
    let m2 = sample_material(2_000);
    storage.insert_material(&m1).unwrap();
    storage.insert_material(&m2).unwrap();

    assert_eq!(storage.get_material(m1.id).unwrap(), Some(m1.clone()));
    assert_eq!(storage.get_material(Uuid::new_v4()).unwrap(), None);
    let mats = storage.list_materials().unwrap();
    assert_eq!(mats.len(), 2);
    assert_eq!(mats[0].id, m2.id);

    let initial = vec![sample_segment(m1.id, 0), sample_segment(m1.id, 1)];
    storage.replace_segments(m1.id, &initial).unwrap();
    assert_eq!(storage.segments_by_material(m1.id).unwrap(), initial);

    // Duplicate idx must fail and roll back, keeping `initial` intact.
    let dup = vec![sample_segment(m1.id, 0), sample_segment(m1.id, 0)];
    assert!(storage.replace_segments(m1.id, &dup).is_err());
    assert_eq!(storage.segments_by_material(m1.id).unwrap(), initial);

    // Valid replacement overwrites previous rows atomically.
    let replaced = vec![sample_segment(m1.id, 0)];
    storage.replace_segments(m1.id, &replaced).unwrap();
    assert_eq!(storage.segments_by_material(m1.id).unwrap(), replaced);
}

#[test]
fn items_cards_schedule_and_reviews_crud_and_queries() {
    let (_dir, _db_path, storage) = open_temp_storage();
    let word = sample_item(
        ItemKind::Word,
        "ephemeral",
        None,
        None,
        Some("vocab,ielts"),
        100,
    );
    let sent = sample_item(
        ItemKind::Sentence,
        "Keep it simple.",
        None,
        None,
        Some("writing"),
        200,
    );
    storage.insert_item(&word).unwrap();
    storage.insert_item(&sent).unwrap();

    assert_eq!(
        storage
            .find_item_by_text(ItemKind::Word, "ephemeral")
            .unwrap(),
        Some(word.clone())
    );
    assert_eq!(
        storage
            .find_item_by_text(ItemKind::Sentence, "ephemeral")
            .unwrap(),
        None
    );

    assert_eq!(storage.list_items(None, None).unwrap().len(), 2);
    assert_eq!(
        storage.list_items(Some(ItemKind::Word), None).unwrap(),
        vec![word.clone()]
    );
    assert_eq!(
        storage.list_items(None, Some("IELTS")).unwrap(),
        vec![word.clone()]
    );

    storage
        .update_item_annotation(word.id, Some("短暂的"), Some("adj."))
        .unwrap();
    let updated_word = storage
        .find_item_by_text(ItemKind::Word, "ephemeral")
        .unwrap()
        .unwrap();
    assert_eq!(updated_word.translation.as_deref(), Some("短暂的"));
    assert_eq!(updated_word.note.as_deref(), Some("adj."));

    let c1 = sample_card(word.id, CardType::Word, 500, 1, 100);
    let c2 = sample_card(word.id, CardType::Word, 200, 0, 150);
    let c3 = sample_card(sent.id, CardType::Sentence, 1_500, 0, 50);
    storage.insert_card(&c1).unwrap();
    storage.insert_card(&c2).unwrap();
    storage.insert_card(&c3).unwrap();

    assert_eq!(storage.list_cards().unwrap().len(), 3);
    assert_eq!(storage.list_cards_by_item(word.id).unwrap().len(), 2);
    assert_eq!(storage.count_cards_by_item(word.id).unwrap(), 2);

    let due = storage.due_cards(1_000, 10).unwrap();
    assert_eq!(due.len(), 2);
    assert_eq!(due[0].id, c2.id);
    assert_eq!(due[1].id, c1.id);
    assert_eq!(storage.due_cards(1_000, 1).unwrap().len(), 1);

    let new_cards = storage.new_cards(10).unwrap();
    assert_eq!(new_cards.len(), 2);
    assert_eq!(new_cards[0].id, c3.id);
    assert_eq!(new_cards[1].id, c2.id);
    assert_eq!(storage.new_cards(1).unwrap().len(), 1);

    storage
        .update_card_schedule(c1.id, 9_000, 3.5, 4.2, 2)
        .unwrap();
    let after_basic = storage
        .list_cards_by_item(word.id)
        .unwrap()
        .into_iter()
        .find(|c| c.id == c1.id)
        .unwrap();
    assert_eq!(after_basic.due, 9_000);
    assert!((after_basic.stability - 3.5).abs() < 1e-9);
    assert!((after_basic.difficulty - 4.2).abs() < 1e-9);
    assert_eq!(after_basic.reps, 2);

    storage
        .update_card_schedule_full(c1.id, 12_000, 2.1, 6.0, 3, 1, 8_000)
        .unwrap();
    let after_full = storage
        .list_cards_by_item(word.id)
        .unwrap()
        .into_iter()
        .find(|c| c.id == c1.id)
        .unwrap();
    assert_eq!(after_full.due, 12_000);
    assert_eq!(after_full.lapses, 1);
    assert_eq!(after_full.last_review, Some(8_000));

    let r1 = Review {
        id: Uuid::new_v4(),
        card_id: c1.id,
        rating: Rating::Good,
        reviewed_at: 1_000,
        elapsed_ms: Some(2_400),
    };
    let r2 = Review {
        id: Uuid::new_v4(),
        card_id: c2.id,
        rating: Rating::Again,
        reviewed_at: 5_000,
        elapsed_ms: None,
    };
    storage.insert_review(&r1).unwrap();
    storage.insert_review(&r2).unwrap();
    assert_eq!(
        storage.list_all_reviews().unwrap(),
        vec![r1.clone(), r2.clone()]
    );
    assert_eq!(storage.list_reviews_since(3_000).unwrap(), vec![r2]);
}

#[test]
fn mistakes_speaking_sessions_and_cascade_deletes() {
    let (_dir, _db_path, storage) = open_temp_storage();
    let mat = sample_material(1_000);
    storage.insert_material(&mat).unwrap();
    let seg = sample_segment(mat.id, 0);
    storage
        .replace_segments(mat.id, std::slice::from_ref(&seg))
        .unwrap();

    let item = sample_item(
        ItemKind::SpeakingPrompt,
        "Tell me about your morning routine.",
        Some(mat.id),
        Some(seg.id),
        Some("speaking"),
        1_000,
    );
    storage.insert_item(&item).unwrap();
    let card = sample_card(item.id, CardType::Speaking, 1_000, 0, 1_000);
    storage.insert_card(&card).unwrap();
    let review = Review {
        id: Uuid::new_v4(),
        card_id: card.id,
        rating: Rating::Good,
        reviewed_at: 2_000,
        elapsed_ms: Some(3_000),
    };
    storage.insert_review(&review).unwrap();

    let session = SpeakingSession {
        id: Uuid::new_v4(),
        item_id: item.id,
        audio_path: "fixtures/speak.wav".to_owned(),
        transcript: Some("I wake up early.".to_owned()),
        feedback_json: Some("{\"issues\":[]}".to_owned()),
        created_at: 2_500,
    };
    storage.insert_speaking_session(&session).unwrap();
    assert_eq!(
        storage.list_speaking_sessions().unwrap(),
        vec![session.clone()]
    );
    assert_eq!(
        storage.list_speaking_sessions_since(2_000).unwrap(),
        vec![session.clone()]
    );
    assert!(
        storage
            .list_speaking_sessions_since(3_000)
            .unwrap()
            .is_empty()
    );

    let mistake = Mistake {
        id: Uuid::new_v4(),
        original: "I goed to work.".to_owned(),
        corrected: "I went to work.".to_owned(),
        error_type: Some("tense".to_owned()),
        source: Some(MistakeSource::Speaking),
        material_id: Some(mat.id),
        created_at: 2_600,
        resolved: false,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 2_600,
    };
    storage.insert_mistake(&mistake).unwrap();
    assert_eq!(
        storage.unresolved_mistakes().unwrap(),
        vec![mistake.clone()]
    );
    assert_eq!(storage.list_mistakes().unwrap().len(), 1);
    storage.resolve_mistake(mistake.id).unwrap();
    assert!(storage.unresolved_mistakes().unwrap().is_empty());
    assert!(storage.list_mistakes().unwrap()[0].resolved);

    // Export all 7 tables before cascade deletes.
    let json = storage.export_all_json(9_999).unwrap();
    let parsed: DatabaseExport = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.schema_version, SCHEMA_VERSION);
    assert_eq!(parsed.exported_at_ms, 9_999);
    assert_eq!(parsed.materials.len(), 1);
    assert_eq!(parsed.segments.len(), 1);
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(parsed.cards.len(), 1);
    assert_eq!(parsed.reviews.len(), 1);
    assert_eq!(parsed.mistakes.len(), 1);
    assert_eq!(parsed.speaking_sessions.len(), 1);

    // Deleting material cascades segments and sets item source references to NULL.
    storage.delete_material(mat.id).unwrap();
    assert!(storage.segments_by_material(mat.id).unwrap().is_empty());
    let surviving_item = storage
        .find_item_by_text(ItemKind::SpeakingPrompt, &item.text)
        .unwrap()
        .unwrap();
    assert_eq!(surviving_item.source_material_id, None);
    assert_eq!(surviving_item.source_segment_id, None);

    // Deleting item cascades cards, reviews, and speaking_sessions.
    storage.delete_item(item.id).unwrap();
    assert!(storage.list_cards().unwrap().is_empty());
    assert!(storage.list_all_reviews().unwrap().is_empty());
    assert!(storage.list_speaking_sessions().unwrap().is_empty());
}
