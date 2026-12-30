use super::common;

use std::collections::HashMap;
use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::events::{AppEvent, CardsAndStatsSnapshot};
use english_app::paths::AppPaths;
use english_core::{Card, CardType};
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn card(id: Uuid, item_id: Uuid) -> Card {
    Card {
        id,
        item_id,
        card_type: CardType::Word,
        front: "f".to_owned(),
        back: "b".to_owned(),
        due: 10_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    }
}

#[test]
fn stale_profile_saved_and_stale_snapshots_cannot_roll_back_newer_in_memory_state() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Baseline older profile snapshot (model default tts-1).
    let stale_profile = state.profile.clone();
    let base_seq = state.profile_updated_seq_ms;

    // Dispatch a newer preference save (bumps profile_updated_seq_ms monotonically and optimistically updates memory).
    state.set_openai_tts_model_preference("tts-1-hd".to_owned());
    assert!(
        state.profile_updated_seq_ms > base_seq,
        "monotonic sequence advanced on dispatch"
    );
    assert_eq!(state.profile.openai_tts_model, "tts-1-hd");

    // Inject a LATE-arriving ProfileSaved from an older save (smaller updated_at, model = tts-1).
    state
        .event_tx
        .send(AppEvent::ProfileSaved {
            profile: stale_profile,
            toast: Some("旧保存提示".to_owned()),
            refresh: false,
        })
        .unwrap();
    state.drain_events();
    assert_eq!(
        state.profile.openai_tts_model, "tts-1-hd",
        "stale ProfileSaved must NOT roll back newer profile model"
    );

    // Review queue invariant under CardsAndStatsRefreshed and stale sequence rejection.
    let ghost_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let ghost_card = card(ghost_id, item_id);
    state.cards = vec![ghost_card.clone()];
    state.set_standalone_review_queue(vec![ghost_card.clone()]);

    // Apply newer refresh #100 whose card list no longer includes ghost card (deleted on server).
    let clean_snap = CardsAndStatsSnapshot {
        refresh_id: 100,
        items: Vec::new(),
        cards: Vec::new(),
        card_counts_by_item: HashMap::new(),
        reviews: Vec::new(),
        speaking_sessions: Vec::new(),
        plan: state.plan.clone(),
        stats: state.stats.clone(),
    };
    state
        .event_tx
        .send(AppEvent::CardsAndStatsRefreshed(Box::new(clean_snap)))
        .unwrap();
    state.drain_events();

    assert!(state.cards.iter().all(|c| c.id != ghost_id));
    assert!(
        state.review.recall.queue.iter().all(|c| c.id != ghost_id),
        "deleted ghost card pruned from review_queue"
    );
    assert!(
        state
            .review
            .recall
            .current
            .as_ref()
            .map(|c| c.id != ghost_id)
            .unwrap_or(true),
        "current_review no longer points to deleted card"
    );

    // Now inject an OLDER out-of-order CardsAndStatsRefreshed carrying the deleted card again -> must be dropped entirely.
    let older_stale = CardsAndStatsSnapshot {
        refresh_id: 1,
        items: Vec::new(),
        cards: vec![ghost_card.clone()],
        card_counts_by_item: HashMap::new(),
        reviews: Vec::new(),
        speaking_sessions: Vec::new(),
        plan: state.plan.clone(),
        stats: state.stats.clone(),
    };
    state
        .event_tx
        .send(AppEvent::CardsAndStatsRefreshed(Box::new(older_stale)))
        .unwrap();
    state.drain_events();
    assert!(
        state.cards.iter().all(|c| c.id != ghost_id),
        "stale lower-sequence snapshot ignored"
    );
    assert!(
        state.review.recall.queue.iter().all(|c| c.id != ghost_id),
        "deleted card cannot resurrect in review_queue"
    );
}
