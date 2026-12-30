use super::common;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::views::active_recall::{RecallHost, render_active_recall_body};
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, GuidedStep, Item, ItemKind, Rating,
    UnitKeyExpression, UserWordState, WordFamiliarity,
};
use rune::El;
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn make_item(id: Uuid, kind: ItemKind, text: &str, meaning: &str) -> Item {
    Item {
        id,
        kind,
        text: text.to_owned(),
        translation: Some(meaning.to_owned()),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 1_000,
    }
}

fn make_card(id: Uuid, item_id: Uuid, front: &str, back: &str, reps: i32) -> Card {
    Card {
        id,
        item_id,
        card_type: CardType::Word,
        front: front.to_owned(),
        back: back.to_owned(),
        due: 1,
        stability: if reps > 0 { 2.0 } else { 0.0 },
        difficulty: if reps > 0 { 5.0 } else { 0.0 },
        reps,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    }
}

/// Inserts an item+card pair in SQLite and returns the card.
fn seed_card_in_db(state: &AppState, word: &str, reps: i32) -> Card {
    let item = make_item(
        Uuid::new_v4(),
        ItemKind::Word,
        word,
        &format!("释义-{word}"),
    );
    let card = make_card(Uuid::new_v4(), item.id, word, &format!("释义-{word}"), reps);
    let st = state.storage.lock().unwrap();
    st.insert_item(&item).unwrap();
    st.insert_card(&card).unwrap();
    card
}

/// Loads seeded data and sets up a standalone review session with the given cards.
fn enter_review_with_cards(state: &mut AppState, cards: &[Card]) {
    common::refresh_and_wait(state);
    state.set_standalone_review_queue(cards.to_vec());
    state.navigate(NavRoute::ReviewQueue);
}

fn review_count_for(state: &AppState, card_id: Uuid) -> usize {
    let st = state.storage.lock().unwrap();
    st.list_all_reviews()
        .unwrap()
        .into_iter()
        .filter(|r| r.card_id == card_id)
        .count()
}

fn db_card(state: &AppState, card_id: Uuid) -> Card {
    let st = state.storage.lock().unwrap();
    st.list_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.id == card_id)
        .expect("card exists in sqlite")
}

fn exec_db_sql(state: &AppState, sql: &str) {
    let db_path = state.paths.db_path.clone();
    exec_sql_on_path(&db_path, sql);
}

fn exec_sql_on_path(db_path: &Path, sql: &str) {
    let conn =
        rusqlite::Connection::open(db_path).expect("open second sqlite connection for trigger");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("set busy timeout");
    conn.execute_batch(sql).expect("execute trigger DDL");
}

fn has_toast_containing(state: &AppState, needle: &str) -> bool {
    state
        .messages
        .items
        .iter()
        .any(|m| m.content.contains(needle))
}

fn find_el_by_key<'a>(el: &'a El, key: &str) -> Option<&'a El> {
    if el.key_ref() == Some(key) {
        return Some(el);
    }
    for child in &el.children {
        if let Some(found) = find_el_by_key(child, key) {
            return Some(found);
        }
    }
    None
}

fn el_is_disabled(el: &El) -> bool {
    el.cold.get().is_some_and(|c| c.a11y.disabled)
}

fn warmup_queue_ids(state: &AppState) -> Vec<Uuid> {
    state
        .curriculum
        .guided
        .as_ref()
        .map(|gs| gs.recall.queue.iter().map(|c| c.id).collect())
        .unwrap_or_default()
}

fn enter_guided_warmup(state: &mut AppState, cards: &[Card]) -> CurriculumUnit {
    common::refresh_and_wait(state);
    state.plan.due_cards = cards.to_vec();
    state.plan.new_cards.clear();
    let unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::A1)
        .or_else(|| state.curriculum.curriculum_units.first())
        .expect("seeded curriculum unit exists")
        .clone();
    state.start_guided_session(&unit.id);
    let gs = state
        .curriculum
        .guided
        .as_ref()
        .expect("guided session started");
    assert_eq!(state.route, NavRoute::GuidedSession);
    assert_eq!(gs.session.current_step(), Some(&GuidedStep::WarmupReview));
    assert_eq!(gs.recall.queue.len(), cards.len());
    unit
}

#[test]
fn standalone_rating_double_click_good_and_again_only_persist_once() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Good x3 rapid synchronous calls: only the first passes the pending guard.
    let good_card = seed_card_in_db(&state, "gooddoubleclick", 1);
    let initial_reps = db_card(&state, good_card.id).reps;
    enter_review_with_cards(&mut state, std::slice::from_ref(&good_card));

    state.rate_current_card(Rating::Good);
    assert!(state.review.recall.is_card_rating_pending(good_card.id));
    state.rate_current_card(Rating::Good);
    state.rate_current_card(Rating::Good);
    assert!(state.review.recall.is_card_rating_pending(good_card.id));
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(good_card.id),
        "review queue must not advance before DB commit event"
    );

    common::wait_until(
        &mut state,
        "Good rating persisted and pending cleared",
        |s| {
            !s.review.recall.is_card_rating_pending(good_card.id)
                && review_count_for(s, good_card.id) == 1
                && s.review.recall.current.is_none()
        },
    );
    std::thread::sleep(Duration::from_millis(80));
    state.drain_events();
    assert_eq!(review_count_for(&state, good_card.id), 1);
    assert_eq!(
        db_card(&state, good_card.id).reps,
        initial_reps + 1,
        "FSRS reps must advance exactly once despite triple click"
    );

    // Again x3 rapid synchronous calls: 1 review row and 1 mistake capture only.
    let again_card = seed_card_in_db(&state, "againdoubleclick", 1);
    let mistakes_sum_before: u32 = {
        let st = state.storage.lock().unwrap();
        st.list_mistakes()
            .unwrap()
            .into_iter()
            .map(|m| m.occurrence_count)
            .sum()
    };
    enter_review_with_cards(&mut state, std::slice::from_ref(&again_card));

    state.rate_current_card(Rating::Again);
    state.rate_current_card(Rating::Again);
    state.rate_current_card(Rating::Again);
    assert!(state.review.recall.is_card_rating_pending(again_card.id));

    common::wait_until(
        &mut state,
        "Again rating persisted and pending cleared",
        |s| {
            let mistakes_sum: u32 = {
                let st = s.storage.lock().unwrap();
                st.list_mistakes()
                    .unwrap()
                    .into_iter()
                    .map(|m| m.occurrence_count)
                    .sum()
            };
            !s.review.recall.is_card_rating_pending(again_card.id)
                && review_count_for(s, again_card.id) == 1
                && mistakes_sum - mistakes_sum_before == 1
        },
    );
    std::thread::sleep(Duration::from_millis(100));
    state.drain_events();

    assert_eq!(review_count_for(&state, again_card.id), 1);
    let mistakes_sum_after: u32 = {
        let st = state.storage.lock().unwrap();
        st.list_mistakes()
            .unwrap()
            .into_iter()
            .map(|m| m.occurrence_count)
            .sum()
    };
    assert_eq!(
        mistakes_sum_after - mistakes_sum_before,
        1,
        "Again double-click must capture mistake only once"
    );
}

#[test]
fn standalone_rating_second_step_failure_rolls_back_schedule_and_allows_retry() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let card = seed_card_in_db(&state, "txrollbackword", 2);
    enter_review_with_cards(&mut state, std::slice::from_ref(&card));
    let before = db_card(&state, card.id);

    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_review_insert BEFORE INSERT ON reviews
         BEGIN SELECT RAISE(FAIL, 'forced review insert failure'); END;",
    );

    state.rate_current_card(Rating::Good);
    assert!(state.review.recall.is_card_rating_pending(card.id));

    common::wait_until(
        &mut state,
        "RatingSettled Err clears pending and shows retry toast",
        |s| {
            !s.review.recall.is_card_rating_pending(card.id)
                && has_toast_containing(s, "评分保存失败，本题未提交")
        },
    );

    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(card.id),
        "failed rating must keep current card for retry"
    );
    assert_eq!(state.review.recall.queue.len(), 1);
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .is_none_or(|gs| gs.recall.pending_ratings.is_empty())
    );

    let after_failed = db_card(&state, card.id);
    assert_eq!(after_failed.reps, before.reps, "reps must be rolled back");
    assert_eq!(after_failed.due, before.due, "due must be rolled back");
    assert_eq!(after_failed.stability, before.stability);
    assert_eq!(after_failed.last_review, before.last_review);
    assert_eq!(review_count_for(&state, card.id), 0);

    // Remove failure trigger on a separate connection, then retry must succeed.
    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_review_insert;",
    );

    state.rate_current_card(Rating::Good);
    assert!(state.review.recall.is_card_rating_pending(card.id));
    common::wait_until(&mut state, "retry after drop succeeds", |s| {
        !s.review.recall.is_card_rating_pending(card.id)
            && review_count_for(s, card.id) == 1
            && s.review.recall.current.is_none()
    });
    assert!(db_card(&state, card.id).reps > before.reps);
}

#[test]
fn rating_buttons_disabled_binding_and_keyboard_shortcut_guard() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let card = seed_card_in_db(&state, "buttonpendingword", 1);
    enter_review_with_cards(&mut state, std::slice::from_ref(&card));
    state.review.recall.answer_shown = true;

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    // Non-pending: buttons enabled in active_recall and full shell renders.
    let tree = render_active_recall_body(&state, &ui, RecallHost::StandaloneReview);
    for key in ["rate-again", "rate-hard", "rate-good", "rate-easy"] {
        let btn = find_el_by_key(&tree, key).unwrap_or_else(|| panic!("missing button {key}"));
        assert!(!el_is_disabled(btn), "{key} should be enabled when idle");
    }
    let _ = build_shell(&state, &ui);

    // Pending in-flight card: all four rating buttons must be disabled.
    {
        let ctx = english_app::review::RecallContext {
            items: &state.lexicon.items,
            cards: &state.lexicon.cards,
            builtin_lexicon: &state.lexicon.builtin_lexicon,
            curriculum_units: &state.curriculum.curriculum_units,
            current_unit_id: None,
            desired_retention: state.profile.effective_desired_retention(),
            now_ms: chrono::Utc::now().timestamp_millis(),
        };
        let _ = state.review.recall.request_rate(Rating::Good, &ctx);
    }
    assert!(state.review.recall.is_current_rating_pending());
    let tree = render_active_recall_body(&state, &ui, RecallHost::StandaloneReview);
    for key in ["rate-again", "rate-hard", "rate-good", "rate-easy"] {
        let btn = find_el_by_key(&tree, key).unwrap_or_else(|| panic!("missing button {key}"));
        assert!(
            el_is_disabled(btn),
            "{key} must have .disabled(true) while rating is pending"
        );
    }
    let _ = build_shell(&state, &ui);
    state.review.recall.pending_ratings.remove(&card.id);

    // Keyboard shortcut '3' (Good) three times: internal guard blocks repeats.
    state.review.recall.answer_shown = true;
    let mut tx = rune::Tx::default();
    for _ in 0..3 {
        let ev = rune::KeyEvent {
            key: rune::Key::Text("3".to_owned()),
            mods: rune::Mods::NONE,
        };
        assert!(state.handle_global_key(&ev, &mut tx));
    }
    assert!(state.review.recall.is_card_rating_pending(card.id));
    common::wait_until(&mut state, "keyboard rating persisted once", |s| {
        !s.review.recall.is_card_rating_pending(card.id)
            && review_count_for(s, card.id) == 1
            && s.review.recall.current.is_none()
    });
}

#[test]
fn guided_warmup_failure_restores_queue_order_and_allows_retry() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let c1 = seed_card_in_db(&state, "warmupfirst", 1);
    let c2 = seed_card_in_db(&state, "warmupsecond", 1);
    enter_guided_warmup(&mut state, &[c1.clone(), c2.clone()]);

    let initial_ids = warmup_queue_ids(&state);
    let initial_done = state.curriculum.guided.as_ref().unwrap().recall.done;
    let initial_step_idx = state
        .curriculum
        .guided
        .as_ref()
        .unwrap()
        .session
        .current_step_idx;

    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_warmup_review BEFORE INSERT ON reviews
         BEGIN SELECT RAISE(FAIL, 'forced warmup review failure'); END;",
    );

    // Again rotates card to tail optimistically; on failure exact original order must return.
    state.guided_rate_warmup_card(Rating::Again);
    let optimistic_ids = warmup_queue_ids(&state);
    assert_ne!(
        optimistic_ids, initial_ids,
        "warmup queue must advance/requeue optimistically before DB write"
    );
    assert_eq!(optimistic_ids[0], c2.id);
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_card_rating_pending(c1.id)
    );

    common::wait_until(
        &mut state,
        "warmup rating failure rolls back and clears pending",
        |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
                && has_toast_containing(s, "热身评分保存失败，已恢复本题")
        },
    );

    assert_eq!(warmup_queue_ids(&state), initial_ids);
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().recall.done,
        initial_done
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .session
            .current_step_idx,
        initial_step_idx
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .session
            .current_step(),
        Some(&GuidedStep::WarmupReview)
    );
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .pending_ratings
            .is_empty()
    );
    assert_eq!(review_count_for(&state, c1.id), 0);
    assert_eq!(db_card(&state, c1.id).reps, 1);

    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_warmup_review;",
    );

    state.guided_rate_warmup_card(Rating::Again);
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_card_rating_pending(c1.id)
    );
    common::wait_until(&mut state, "warmup retry succeeds", |s| {
        s.curriculum
            .guided
            .as_ref()
            .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
            && review_count_for(s, c1.id) == 1
    });
    assert_eq!(warmup_queue_ids(&state)[0], c2.id);
    assert_eq!(db_card(&state, c1.id).reps, 2);
}

#[test]
fn guided_warmup_again_double_click_on_single_card_persists_once() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let only = seed_card_in_db(&state, "warmupagaindouble", 1);
    enter_guided_warmup(&mut state, std::slice::from_ref(&only));

    // On a single-card queue, Again keeps the same card at the head optimistically;
    // without the pending guard each click would re-rate it and push FSRS again.
    state.guided_rate_warmup_card(Rating::Again);
    state.guided_rate_warmup_card(Rating::Again);
    state.guided_rate_warmup_card(Rating::Again);
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .pending_ratings
            .len(),
        1
    );

    common::wait_until(&mut state, "warmup Again persists once", |s| {
        s.curriculum
            .guided
            .as_ref()
            .is_some_and(|gs| !gs.recall.is_card_rating_pending(only.id))
            && review_count_for(s, only.id) == 1
    });
    std::thread::sleep(Duration::from_millis(80));
    state.drain_events();

    assert_eq!(review_count_for(&state, only.id), 1);
    assert_eq!(db_card(&state, only.id).reps, 2);
    assert_eq!(warmup_queue_ids(&state).len(), 1);
}

#[test]
fn guided_warmup_last_card_failure_restores_step_and_queue() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let only = seed_card_in_db(&state, "warmuponly", 1);
    enter_guided_warmup(&mut state, std::slice::from_ref(&only));

    let initial_ids = warmup_queue_ids(&state);
    let before = db_card(&state, only.id);

    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_last_warmup BEFORE INSERT ON reviews
         BEGIN SELECT RAISE(FAIL, 'forced last warmup failure'); END;",
    );

    // Last non-Again card triggers advance_after -> guided_next_step() optimistically.
    state.guided_rate_warmup_card(Rating::Good);
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert!(
            gs.recall.queue.is_empty(),
            "single card warmup queue empties optimistically"
        );
        assert_eq!(
            gs.session.current_step(),
            Some(&GuidedStep::UnitListenRead),
            "session advances past WarmupReview optimistically"
        );
    }

    common::wait_until(
        &mut state,
        "last warmup card failure rolls back step and queue",
        |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(only.id))
                && has_toast_containing(s, "热身评分保存失败，已恢复本题")
        },
    );

    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert_eq!(warmup_queue_ids(&state), initial_ids);
        assert_eq!(gs.recall.done, 0);
        assert_eq!(gs.session.current_step_idx, 0);
        assert_eq!(gs.session.current_step(), Some(&GuidedStep::WarmupReview));
        assert!(
            gs.recall.challenge.is_some(),
            "warmup challenge refreshed after rollback"
        );
    }
    assert_eq!(review_count_for(&state, only.id), 0);
    assert_eq!(db_card(&state, only.id).reps, before.reps);

    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_last_warmup;",
    );

    state.guided_rate_warmup_card(Rating::Good);
    common::wait_until(&mut state, "last warmup retry succeeds and advances", |s| {
        s.curriculum.guided.as_ref().is_some_and(|gs| {
            !gs.recall.is_card_rating_pending(only.id)
                && gs.session.current_step() == Some(&GuidedStep::UnitListenRead)
        }) && review_count_for(s, only.id) == 1
    });
}

#[test]
fn word_familiarity_write_failure_rolls_back_optimistic_update() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Case 1: pre-existing word state in DB and memory.
    let initial_ws = UserWordState {
        lemma: "familiarollback".to_owned(),
        surface_sample: Some("Familiarollback".to_owned()),
        state: WordFamiliarity::Learning,
        seen_count: 3,
        lookup_count: 1,
        updated_at: 1_500,
    };
    {
        let st = state.storage.lock().unwrap();
        st.upsert_word_state(&initial_ws).unwrap();
    }
    common::refresh_and_wait(&mut state);
    assert_eq!(
        state.wordbook.word_states.get("familiarollback"),
        Some(&initial_ws),
        "initial word state loaded into memory"
    );

    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_ws_insert BEFORE INSERT ON user_word_states
         BEGIN SELECT RAISE(FAIL, 'forced word state upsert failure'); END;
         CREATE TRIGGER v19_fail_ws_update BEFORE UPDATE ON user_word_states
         BEGIN SELECT RAISE(FAIL, 'forced word state upsert failure'); END;",
    );

    state.mark_word_familiarity(
        "Familiarollback".to_owned(),
        Some("Familiarollback".to_owned()),
        WordFamiliarity::Known,
        false,
    );
    assert_eq!(
        state
            .wordbook
            .word_states
            .get("familiarollback")
            .map(|s| s.state),
        Some(WordFamiliarity::Known),
        "familiarity changes optimistically in memory before async write"
    );

    common::wait_until(
        &mut state,
        "failed word state write restores previous snapshot",
        |s| {
            s.wordbook.word_states.get("familiarollback") == Some(&initial_ws)
                && has_toast_containing(s, "词态保存失败")
        },
    );

    assert_eq!(
        state
            .storage
            .lock()
            .unwrap()
            .get_word_state("familiarollback")
            .unwrap(),
        Some(initial_ws.clone()),
        "DB row untouched after failed write"
    );

    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_ws_insert; DROP TRIGGER IF EXISTS v19_fail_ws_update;",
    );

    state.mark_word_familiarity(
        "familiarollback".to_owned(),
        Some("Familiarollback".to_owned()),
        WordFamiliarity::Known,
        false,
    );
    common::wait_until(&mut state, "word state retry succeeds", |s| {
        s.wordbook
            .word_states
            .get("familiarollback")
            .is_some_and(|ws| ws.state == WordFamiliarity::Known)
            && s.storage
                .lock()
                .unwrap()
                .get_word_state("familiarollback")
                .unwrap()
                .is_some_and(|ws| ws.state == WordFamiliarity::Known)
    });

    // Case 2: previously absent lemma is removed from map on rollback.
    state.wordbook.word_states.remove("brandnewlemma");
    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_ws_insert2 BEFORE INSERT ON user_word_states
         BEGIN SELECT RAISE(FAIL, 'forced word state insert failure'); END;",
    );
    state.mark_word_familiarity(
        "brandnewlemma".to_owned(),
        None,
        WordFamiliarity::Learning,
        false,
    );
    assert!(state.wordbook.word_states.contains_key("brandnewlemma"));
    common::wait_until(&mut state, "absent lemma removed on write failure", |s| {
        !s.wordbook.word_states.contains_key("brandnewlemma")
            && has_toast_containing(s, "词态保存失败")
    });
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .get_word_state("brandnewlemma")
            .unwrap()
            .is_none()
    );
    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_ws_insert2;",
    );
}

#[test]
fn add_word_to_review_and_batch_enroll_are_atomic() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // 1) Single add_word_to_review: cards INSERT fails -> user_word_states & items roll back.
    exec_db_sql(
        &state,
        "CREATE TRIGGER v19_fail_card_insert BEFORE INSERT ON cards
         BEGIN SELECT RAISE(FAIL, 'forced card insert failure'); END;",
    );

    state.add_word_to_review(
        "atomiclemma1".to_owned(),
        "原子释义一".to_owned(),
        None,
        None,
    );
    common::wait_until(&mut state, "single add failure reported", |s| {
        s.last_error
            .as_ref()
            .is_some_and(|(_, m, _)| m.contains("forced card insert failure"))
    });
    {
        let st = state.storage.lock().unwrap();
        assert!(
            st.get_word_state("atomiclemma1").unwrap().is_none(),
            "word familiarity write must roll back with card failure"
        );
        assert!(
            st.find_item_by_text(ItemKind::Word, "atomiclemma1")
                .unwrap()
                .is_none(),
            "item insert must roll back inside the same transaction"
        );
        assert!(
            st.list_cards()
                .unwrap()
                .iter()
                .all(|c| c.front != "atomiclemma1")
        );
    }

    // 2) Batch add: word 2 fails on card insert; word 1's writes must also roll back.
    let mut batch_unit = state.curriculum.curriculum_units[0].clone();
    batch_unit.payload.key_vocab = vec![
        UnitKeyExpression {
            lemma: "batchatom1".to_owned(),
            phrase: "batchatom1".to_owned(),
            meaning: "批处理词一".to_owned(),
            note: None,
        },
        UnitKeyExpression {
            lemma: "batchatom2".to_owned(),
            phrase: "batchatom2".to_owned(),
            meaning: "批处理词二".to_owned(),
            note: None,
        },
    ];
    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_card_insert;
         CREATE TRIGGER v19_fail_card_second BEFORE INSERT ON cards
         WHEN NEW.front = 'batchatom2'
         BEGIN SELECT RAISE(FAIL, 'forced second card failure'); END;",
    );

    state.last_error = None;
    state.add_unit_key_vocab_to_review(&batch_unit);
    common::wait_until(&mut state, "batch add failure reported", |s| {
        s.last_error
            .as_ref()
            .is_some_and(|(_, m, _)| m.contains("forced second card failure"))
    });
    {
        let st = state.storage.lock().unwrap();
        for lemma in ["batchatom1", "batchatom2"] {
            assert!(
                st.get_word_state(lemma).unwrap().is_none(),
                "word state for {lemma} must be rolled back on batch failure"
            );
            assert!(
                st.find_item_by_text(ItemKind::Word, lemma)
                    .unwrap()
                    .is_none(),
                "item for {lemma} must be rolled back on batch failure"
            );
        }
        let cards = st.list_cards().unwrap();
        assert!(
            cards
                .iter()
                .all(|c| c.front != "batchatom1" && c.front != "batchatom2")
        );
    }

    // 3) After dropping triggers, both single and batch paths commit fully.
    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v19_fail_card_second;",
    );

    state.add_word_to_review(
        "atomiclemma1".to_owned(),
        "原子释义一".to_owned(),
        None,
        None,
    );
    common::wait_until(&mut state, "single add succeeds after rollback", |s| {
        let st = s.storage.lock().unwrap();
        st.get_word_state("atomiclemma1")
            .unwrap()
            .is_some_and(|ws| ws.state == WordFamiliarity::Learning)
            && st
                .list_cards()
                .unwrap()
                .iter()
                .any(|c| c.front == "atomiclemma1")
    });

    state.add_unit_key_vocab_to_review(&batch_unit);
    common::wait_until(&mut state, "batch add commits all words", |s| {
        let st = s.storage.lock().unwrap();
        ["batchatom1", "batchatom2"].iter().all(|lemma| {
            st.get_word_state(lemma)
                .unwrap()
                .is_some_and(|ws| ws.state == WordFamiliarity::Learning)
                && st.list_cards().unwrap().iter().any(|c| c.front == *lemma)
        })
    });
}
