use std::path::PathBuf;
use std::time::Duration;

use english_core::{
    Card, CardType, CefrLevel, DialogueMode, DialogueRole, DialogueSession, DialogueTurn, Item,
    ItemKind, Rating, Review, ReviewOutcome, ShadowingAttempt, ShadowingSourceKind,
    WordFamiliarity,
};
use english_storage::{Storage, StorageError};
use rusqlite::Connection;
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

fn open_storage() -> (TempDir, PathBuf, Storage) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    (dir, db_path, st)
}

fn make_item(text: &str, now_ms: i64) -> Item {
    Item {
        id: Uuid::new_v4(),
        kind: ItemKind::Word,
        text: text.to_owned(),
        translation: Some(format!("{text} meaning")),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: now_ms,
    }
}

fn make_card(item_id: Uuid, front: &str, now_ms: i64) -> Card {
    Card {
        id: Uuid::new_v4(),
        item_id,
        card_type: CardType::Word,
        front: front.to_owned(),
        back: format!("{front} meaning"),
        due: now_ms,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: now_ms,
    }
}

fn make_outcome(
    card_id: Uuid,
    next_due_ms: i64,
    reps: i32,
    lapses: i32,
    last_review: i64,
) -> ReviewOutcome {
    ReviewOutcome {
        card_id,
        rating: Rating::Good,
        next_due_ms,
        stability: 12.5,
        difficulty: 4.25,
        reps,
        lapses,
        last_review,
        interval_days: 2.5,
    }
}

fn make_review(id: Uuid, card_id: Uuid, reviewed_at: i64) -> Review {
    Review {
        id,
        card_id,
        rating: Rating::Good,
        reviewed_at,
        elapsed_ms: Some(1_500),
    }
}

fn find_card(st: &Storage, card_id: Uuid) -> Card {
    st.list_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.id == card_id)
        .expect("card should exist")
}

fn make_session(id: Uuid, now_ms: i64) -> DialogueSession {
    DialogueSession {
        id,
        scenario_id: "coffee-shop-order".to_owned(),
        scenario_title: "Ordering Coffee".to_owned(),
        cefr: CefrLevel::A2,
        mode: DialogueMode::AiRoleplay,
        created_at: now_ms,
        updated_at: now_ms,
    }
}

fn make_turn(session_id: Uuid, turn_idx: i32, text: &str, created_at: i64) -> DialogueTurn {
    DialogueTurn {
        id: Uuid::new_v4(),
        session_id,
        turn_idx,
        role: if turn_idx % 2 == 0 {
            DialogueRole::Assistant
        } else {
            DialogueRole::User
        },
        text: text.to_owned(),
        translation: None,
        natural_rewrite: None,
        issues_json: None,
        hints_json: None,
        audio_path: None,
        created_at,
    }
}

fn create_fail_cards_trigger(db_path: &std::path::Path) {
    let raw = Connection::open(db_path).unwrap();
    raw.busy_timeout(Duration::from_secs(5)).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER fail_cards_insert BEFORE INSERT ON cards
         BEGIN
             SELECT RAISE(FAIL, 'forced card insert failure');
         END;",
    )
    .unwrap();
}

fn drop_fail_cards_trigger(db_path: &std::path::Path) {
    let raw = Connection::open(db_path).unwrap();
    raw.busy_timeout(Duration::from_secs(5)).unwrap();
    raw.execute_batch("DROP TRIGGER fail_cards_insert;")
        .unwrap();
}

#[test]
fn record_card_review_tx_commits_schedule_and_review_together() {
    let (_dir, _db_path, st) = open_storage();
    let item = make_item("apple", 1_000);
    let card = make_card(item.id, "apple", 1_000);
    st.insert_item(&item).unwrap();
    st.insert_card(&card).unwrap();

    let outcome = make_outcome(card.id, 50_000, 3, 1, 10_000);
    let review = make_review(Uuid::new_v4(), card.id, 10_000);
    st.record_card_review_tx(&outcome, &review).unwrap();

    let updated = find_card(&st, card.id);
    assert_eq!(updated.due, 50_000);
    assert_eq!(updated.stability, 12.5);
    assert_eq!(updated.difficulty, 4.25);
    assert_eq!(updated.reps, 3);
    assert_eq!(updated.lapses, 1);
    assert_eq!(updated.last_review, Some(10_000));
    assert_eq!(st.list_all_reviews().unwrap(), vec![review]);

    // Original standalone methods keep working unchanged.
    st.update_card_schedule_full(card.id, 77_000, 3.0, 5.0, 9, 2, 20_000)
        .unwrap();
    let extra_review = make_review(Uuid::new_v4(), card.id, 20_000);
    st.insert_review(&extra_review).unwrap();
    let after = find_card(&st, card.id);
    assert_eq!(after.due, 77_000);
    assert_eq!(after.reps, 9);
    assert_eq!(after.lapses, 2);
    assert_eq!(after.last_review, Some(20_000));
    assert_eq!(st.list_all_reviews().unwrap().len(), 2);
}

#[test]
fn record_card_review_tx_rolls_back_schedule_when_review_insert_fails() {
    let (_dir, _db_path, st) = open_storage();
    let item = make_item("banana", 1_000);
    let card = make_card(item.id, "banana", 1_000);
    st.insert_item(&item).unwrap();
    st.insert_card(&card).unwrap();

    let first_outcome = make_outcome(card.id, 20_000, 1, 0, 10_000);
    let first_review = make_review(Uuid::new_v4(), card.id, 10_000);
    st.record_card_review_tx(&first_outcome, &first_review)
        .unwrap();
    let baseline_card = find_card(&st, card.id);
    assert_eq!(baseline_card.due, 20_000);
    assert_eq!(baseline_card.reps, 1);

    // Reuse the committed review PK: UPDATE cards succeeds inside tx, INSERT reviews fails.
    let second_outcome = ReviewOutcome {
        next_due_ms: 99_999,
        stability: 88.0,
        difficulty: 1.5,
        reps: 2,
        lapses: 4,
        last_review: 20_000,
        ..make_outcome(card.id, 99_999, 2, 4, 20_000)
    };
    let conflicting_review = make_review(first_review.id, card.id, 20_000);
    let err = st
        .record_card_review_tx(&second_outcome, &conflicting_review)
        .unwrap_err();
    assert!(matches!(err, StorageError::Sqlite(_)), "err={err:?}");

    assert_eq!(find_card(&st, card.id), baseline_card);
    assert_eq!(st.list_all_reviews().unwrap(), vec![first_review.clone()]);

    // Missing card returns NotFound and does not insert a review row.
    let missing_id = Uuid::new_v4();
    let missing_outcome = make_outcome(missing_id, 60_000, 1, 0, 30_000);
    let missing_review = make_review(Uuid::new_v4(), missing_id, 30_000);
    let missing_err = st
        .record_card_review_tx(&missing_outcome, &missing_review)
        .unwrap_err();
    assert!(
        matches!(missing_err, StorageError::NotFound { entity: "card", ref id } if id == &missing_id.to_string()),
        "err={missing_err:?}"
    );
    assert_eq!(st.list_all_reviews().unwrap(), vec![first_review.clone()]);

    // Mismatched card ids are rejected before writing anything.
    let other_item = make_item("cherry", 1_000);
    let other_card = make_card(other_item.id, "cherry", 1_000);
    st.insert_item(&other_item).unwrap();
    st.insert_card(&other_card).unwrap();
    let other_before = find_card(&st, other_card.id);
    let mismatched_review = make_review(Uuid::new_v4(), other_card.id, 40_000);
    let mismatch_outcome = make_outcome(card.id, 123_456, 7, 3, 40_000);
    assert!(
        st.record_card_review_tx(&mismatch_outcome, &mismatched_review)
            .is_err()
    );
    assert_eq!(find_card(&st, card.id), baseline_card);
    assert_eq!(find_card(&st, other_card.id), other_before);
    assert_eq!(st.list_all_reviews().unwrap(), vec![first_review]);
}

#[test]
fn record_card_review_tx_composes_inside_outer_with_transaction() {
    let (_dir, _db_path, st) = open_storage();
    let item = make_item("date", 1_000);
    let card = make_card(item.id, "date", 1_000);
    st.insert_item(&item).unwrap();
    st.insert_card(&card).unwrap();

    let baseline = find_card(&st, card.id);
    let batch: english_storage::Result<()> = st.with_transaction(|st| {
        let o1 = make_outcome(card.id, 20_000, 1, 0, 10_000);
        st.record_card_review_tx(&o1, &make_review(Uuid::new_v4(), card.id, 10_000))?;
        // Outer transaction already open: inner call must join it, not BEGIN again.
        let o2 = make_outcome(card.id, 30_000, 2, 0, 20_000);
        st.record_card_review_tx(&o2, &make_review(Uuid::new_v4(), card.id, 20_000))?;
        Err(StorageError::Cancelled)
    });
    assert!(matches!(batch, Err(StorageError::Cancelled)));
    assert_eq!(find_card(&st, card.id), baseline);
    assert!(st.list_all_reviews().unwrap().is_empty());

    let commit_batch: english_storage::Result<()> = st.with_transaction(|st| {
        st.with_transaction(|st| {
            let o1 = make_outcome(card.id, 20_000, 1, 0, 10_000);
            st.record_card_review_tx(&o1, &make_review(Uuid::new_v4(), card.id, 10_000))?;
            Ok(())
        })?;
        let o2 = make_outcome(card.id, 30_000, 2, 0, 20_000);
        st.record_card_review_tx(&o2, &make_review(Uuid::new_v4(), card.id, 20_000))?;
        Ok(())
    });
    commit_batch.unwrap();
    assert_eq!(find_card(&st, card.id).reps, 2);
    assert_eq!(st.list_all_reviews().unwrap().len(), 2);
}

#[test]
fn ensure_word_card_rolls_back_orphan_item_on_card_insert_failure() {
    let (_dir, db_path, st) = open_storage();

    create_fail_cards_trigger(&db_path);

    let err = st
        .ensure_word_card(
            "UniqueTestLemma",
            "独特释义",
            Some("example"),
            Some("tag"),
            5_000,
        )
        .unwrap_err();
    assert!(matches!(err, StorageError::Sqlite(_)), "err={err:?}");

    // Item insert must have been rolled back with the failed card insert: no orphan item.
    assert_eq!(
        st.find_item_by_text(ItemKind::Word, "uniquetestlemma")
            .unwrap(),
        None
    );
    assert!(
        st.list_items(Some(ItemKind::Word), None)
            .unwrap()
            .is_empty()
    );
    assert!(st.list_cards().unwrap().is_empty());

    drop_fail_cards_trigger(&db_path);

    let (item, card, created) = st
        .ensure_word_card(
            "UniqueTestLemma",
            "独特释义",
            Some("example"),
            Some("tag"),
            6_000,
        )
        .unwrap();
    assert!(created);
    assert_eq!(item.text, "uniquetestlemma");
    assert_eq!(item.note.as_deref(), Some("example"));
    assert_eq!(card.item_id, item.id);
    assert_eq!(card.card_type, CardType::Word);

    // Second call is idempotent and returns the existing item/card.
    let (item2, card2, created2) = st
        .ensure_word_card("uniquetestlemma", "changed meaning", None, None, 7_000)
        .unwrap();
    assert!(!created2);
    assert_eq!(item2.id, item.id);
    assert_eq!(card2.id, card.id);
    assert_eq!(st.list_items(Some(ItemKind::Word), None).unwrap().len(), 1);
    assert_eq!(st.list_cards().unwrap().len(), 1);
}

#[test]
fn ensure_word_card_existing_item_branch_rolls_back_failed_card_insert() {
    let (_dir, db_path, st) = open_storage();
    let item = make_item("existingonly", 1_000);
    st.insert_item(&item).unwrap();

    create_fail_cards_trigger(&db_path);
    assert!(
        st.ensure_word_card("existingonly", "meaning", None, None, 2_000)
            .is_err()
    );
    assert!(st.list_cards().unwrap().is_empty());
    assert!(
        st.find_item_by_text(ItemKind::Word, "existingonly")
            .unwrap()
            .is_some()
    );
    drop_fail_cards_trigger(&db_path);

    let (returned_item, card, created) = st
        .ensure_word_card("existingonly", "meaning", None, None, 3_000)
        .unwrap();
    assert!(created);
    assert_eq!(returned_item.id, item.id);
    assert_eq!(card.item_id, item.id);
}

#[test]
fn set_word_familiarity_persists_and_updates_counts() {
    let (_dir, _db_path, st) = open_storage();

    let s1 = st
        .set_word_familiarity(
            "  Apple ",
            Some("Apple"),
            WordFamiliarity::Learning,
            true,
            true,
            1_000,
        )
        .unwrap();
    assert_eq!(s1.lemma, "apple");
    assert_eq!(s1.surface_sample.as_deref(), Some("Apple"));
    assert_eq!(s1.state, WordFamiliarity::Learning);
    assert_eq!(s1.seen_count, 1);
    assert_eq!(s1.lookup_count, 1);
    assert_eq!(s1.updated_at, 1_000);
    assert_eq!(st.get_word_state("apple").unwrap(), Some(s1));

    let s2 = st
        .set_word_familiarity("APPLE", None, WordFamiliarity::Known, true, false, 2_000)
        .unwrap();
    assert_eq!(s2.surface_sample.as_deref(), Some("Apple"));
    assert_eq!(s2.state, WordFamiliarity::Known);
    assert_eq!(s2.seen_count, 2);
    assert_eq!(s2.lookup_count, 1);
    assert_eq!(s2.updated_at, 2_000);
    assert_eq!(st.get_word_state("apple").unwrap(), Some(s2.clone()));
    assert_eq!(st.list_word_states(None).unwrap(), vec![s2]);
}

#[test]
fn with_transaction_rolls_back_entire_batch_and_supports_nesting() {
    let (_dir, _db_path, st) = open_storage();

    st.set_word_familiarity(
        "delta",
        Some("delta"),
        WordFamiliarity::Learning,
        true,
        false,
        500,
    )
    .unwrap();
    st.ensure_word_card("delta", "D", None, None, 500).unwrap();
    let delta_state_before = st.get_word_state("delta").unwrap().unwrap();

    let res: english_storage::Result<()> = st.with_transaction(|st| {
        st.with_transaction(|st| {
            st.set_word_familiarity("alpha", None, WordFamiliarity::Known, true, true, 1_000)?;
            st.ensure_word_card("alpha", "A", None, None, 1_000)?;
            Ok(())
        })?;
        st.set_word_familiarity("delta", None, WordFamiliarity::Ignored, true, true, 1_001)?;
        st.ensure_word_card("beta", "B", None, None, 1_001)?;
        st.set_word_familiarity("beta", None, WordFamiliarity::Learning, true, true, 1_001)?;
        Err(StorageError::Cancelled)
    });
    assert!(matches!(res, Err(StorageError::Cancelled)));

    for lemma in ["alpha", "beta"] {
        assert_eq!(st.get_word_state(lemma).unwrap(), None, "lemma={lemma}");
        assert_eq!(
            st.find_item_by_text(ItemKind::Word, lemma).unwrap(),
            None,
            "lemma={lemma}"
        );
    }
    assert_eq!(
        st.get_word_state("delta").unwrap(),
        Some(delta_state_before),
        "pre-existing word state update must roll back too"
    );
    assert_eq!(st.list_word_states(None).unwrap().len(), 1);
    assert_eq!(st.list_items(Some(ItemKind::Word), None).unwrap().len(), 1);
    assert_eq!(st.list_cards().unwrap().len(), 1);

    // Inner error propagated with `?` through nested with_transaction also rolls back outer.
    let nested_err: english_storage::Result<()> = st.with_transaction(|st| {
        st.with_transaction(|st| {
            st.ensure_word_card("nested_fail", "NF", None, None, 2_000)?;
            Err(StorageError::Cancelled)
        })?;
        Ok(())
    });
    assert!(matches!(nested_err, Err(StorageError::Cancelled)));
    assert_eq!(
        st.find_item_by_text(ItemKind::Word, "nested_fail").unwrap(),
        None
    );

    // Nested Ok commits when outer commits.
    let nested_ok: english_storage::Result<()> = st.with_transaction(|st| {
        st.with_transaction(|st| {
            st.ensure_word_card("nested_ok", "OK", None, None, 3_000)?;
            Ok(())
        })?;
        Ok(())
    });
    nested_ok.unwrap();
    assert!(
        st.find_item_by_text(ItemKind::Word, "nested_ok")
            .unwrap()
            .is_some()
    );
}

#[test]
fn with_transaction_batch_50_words_commits_all_and_is_idempotent() {
    let (_dir, _db_path, st) = open_storage();
    let lemmas: Vec<String> = (0..50).map(|i| format!("word{i:03}")).collect();

    let run_batch = |st: &Storage| -> english_storage::Result<usize> {
        let mut created_count = 0;
        st.with_transaction(|st| {
            for (idx, w) in lemmas.iter().enumerate() {
                st.set_word_familiarity(
                    w,
                    Some(w.as_str()),
                    WordFamiliarity::Known,
                    false,
                    true,
                    10_000 + idx as i64,
                )?;
                let (_, _, created) =
                    st.ensure_word_card(w, "batch def", None, Some("batch"), 10_000)?;
                if created {
                    created_count += 1;
                }
            }
            Ok(())
        })?;
        Ok(created_count)
    };

    assert_eq!(run_batch(&st).unwrap(), 50);
    assert_eq!(st.list_word_states(None).unwrap().len(), 50);
    assert_eq!(st.list_items(Some(ItemKind::Word), None).unwrap().len(), 50);
    assert_eq!(st.list_cards().unwrap().len(), 50);

    assert_eq!(run_batch(&st).unwrap(), 0);
    assert_eq!(st.list_word_states(None).unwrap().len(), 50);
    assert_eq!(st.list_items(Some(ItemKind::Word), None).unwrap().len(), 50);
    assert_eq!(st.list_cards().unwrap().len(), 50);
    let w0 = st.get_word_state("word000").unwrap().unwrap();
    assert_eq!(w0.lookup_count, 2);
    assert_eq!(w0.seen_count, 0);
}

#[test]
fn update_shadowing_attempt_transcript_writes_clears_and_reports_missing() {
    let (_dir, _db_path, st) = open_storage();

    let attempt = ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Custom,
        target_text: "I have a pen.".to_owned(),
        ref_audio_path: None,
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: "audio/attempt-test.wav".to_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: 1_000,
    };
    st.insert_shadowing_attempt(&attempt).unwrap();

    st.update_shadowing_attempt_transcript(attempt.id, Some("I have a pen"), &["pen".to_owned()])
        .unwrap();

    let all = st.list_all_shadowing_attempts().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, attempt.id);
    assert_eq!(all[0].transcript.as_deref(), Some("I have a pen"));
    assert_eq!(all[0].missed_words, vec!["pen".to_owned()]);

    // Non-ASCII roundtrip and non-empty missed list.
    st.update_shadowing_attempt_transcript(
        attempt.id,
        Some("我有 一支笔 ✏️"),
        &["笔".to_owned(), "一支".to_owned()],
    )
    .unwrap();
    let unicode_read = st.list_all_shadowing_attempts().unwrap();
    assert_eq!(
        unicode_read[0].transcript.as_deref(),
        Some("我有 一支笔 ✏️")
    );
    assert_eq!(
        unicode_read[0].missed_words,
        vec!["笔".to_owned(), "一支".to_owned()]
    );

    // Clearing transcript to NULL and missed words to [].
    st.update_shadowing_attempt_transcript(attempt.id, None, &[])
        .unwrap();
    let cleared = st.list_all_shadowing_attempts().unwrap();
    assert_eq!(cleared[0].transcript, None);
    assert!(cleared[0].missed_words.is_empty());

    let missing_id = Uuid::new_v4();
    let err = st
        .update_shadowing_attempt_transcript(missing_id, Some("x"), &[])
        .unwrap_err();
    assert!(
        matches!(err, StorageError::NotFound { entity: "shadowing_attempt", ref id } if id == &missing_id.to_string()),
        "err={err:?}"
    );
}

#[test]
fn insert_dialogue_turns_tx_inserts_batch_and_rolls_back_on_conflict() {
    let (dir, _db_path, st) = open_storage();

    let session1 = make_session(Uuid::new_v4(), 1_000);
    st.insert_dialogue_session(&session1).unwrap();

    // Empty batch is a no-op and does not touch session updated_at.
    st.insert_dialogue_turns_tx(&[]).unwrap();
    assert!(st.dialogue_turns(session1.id).unwrap().is_empty());
    let s1_after_empty = st
        .list_dialogue_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id == session1.id)
        .unwrap();
    assert_eq!(s1_after_empty.updated_at, 1_000);

    let turn0 = make_turn(session1.id, 0, "Hi, what can I get for you?", 1_100);
    let mut turn1 = make_turn(session1.id, 1, "One oat latte please.", 1_500);
    let audio_abs = dir
        .path()
        .join("audio")
        .join("turn-1.wav")
        .to_string_lossy()
        .into_owned();
    turn1.audio_path = Some(audio_abs.clone());

    st.insert_dialogue_turns_tx(&[turn0.clone(), turn1.clone()])
        .unwrap();

    let stored = st.dialogue_turns(session1.id).unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].id, turn0.id);
    assert_eq!(stored[0].turn_idx, 0);
    assert_eq!(stored[1].id, turn1.id);
    assert_eq!(stored[1].turn_idx, 1);
    assert_eq!(stored[1].audio_path.as_deref(), Some(audio_abs.as_str()));
    let s1_after_insert = st
        .list_dialogue_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id == session1.id)
        .unwrap();
    assert_eq!(s1_after_insert.updated_at, 1_500);

    // Second turn collides on UNIQUE(session_id, turn_idx): neither turn nor updated_at sticks.
    let session2 = make_session(Uuid::new_v4(), 2_000);
    st.insert_dialogue_session(&session2).unwrap();
    let dup_a = make_turn(session2.id, 0, "first", 2_100);
    let mut dup_b = make_turn(session2.id, 0, "second", 2_200);
    dup_b.turn_idx = 0;
    assert!(st.insert_dialogue_turns_tx(&[dup_a, dup_b]).is_err());
    assert!(st.dialogue_turns(session2.id).unwrap().is_empty());
    let s2_after_fail = st
        .list_dialogue_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id == session2.id)
        .unwrap();
    assert_eq!(s2_after_fail.updated_at, 2_000);

    // Second turn collides on id PRIMARY KEY with an existing turn from session1.
    let new_turn = make_turn(session1.id, 2, "Also a tea please.", 1_700);
    let mut pk_conflict = make_turn(session1.id, 3, "duplicate pk", 1_800);
    pk_conflict.id = turn0.id;
    assert!(
        st.insert_dialogue_turns_tx(&[new_turn, pk_conflict])
            .is_err()
    );
    let still_two = st.dialogue_turns(session1.id).unwrap();
    assert_eq!(still_two.len(), 2);
    assert!(still_two.iter().all(|t| t.turn_idx != 2));
    let s1_after_fail = st
        .list_dialogue_sessions()
        .unwrap()
        .into_iter()
        .find(|s| s.id == session1.id)
        .unwrap();
    assert_eq!(s1_after_fail.updated_at, 1_500);

    // Original single-turn insert still works alongside batch inserts.
    let turn_after = make_turn(session1.id, 2, "And some water.", 1_900);
    st.insert_dialogue_turn(&turn_after).unwrap();
    assert_eq!(st.dialogue_turns(session1.id).unwrap().len(), 3);
}
