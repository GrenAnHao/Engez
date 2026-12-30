use super::common;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::events::{AppEvent, MistakesSnapshot};
use english_app::paths::AppPaths;
use english_app::state_quick_dict::QuickDictResult;
use english_core::{
    Card, CardType, Item, ItemKind, Mistake, MistakeSource, UnitProgress, UnitStage, UserWordState,
    WordFamiliarity,
};
use rune::TextEdit;
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn sample_card(id: Uuid, item_id: Uuid, front: &str) -> Card {
    Card {
        id,
        item_id,
        card_type: CardType::Word,
        front: front.to_owned(),
        back: "back".to_owned(),
        due: 10_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    }
}

fn sample_item(id: Uuid, kind: ItemKind, text: &str, tags: Option<&str>) -> Item {
    Item {
        id,
        kind,
        text: text.to_owned(),
        translation: None,
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: tags.map(str::to_owned),
        created_at: 1_000,
    }
}

fn sample_mistake(original: &str, error_type: Option<&str>, resolved: bool) -> Mistake {
    Mistake {
        id: Uuid::new_v4(),
        original: original.to_owned(),
        corrected: format!("{original} (fixed)"),
        error_type: error_type.map(str::to_owned),
        source: Some(MistakeSource::Grammar),
        material_id: None,
        created_at: 2_000,
        resolved,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 2_000,
    }
}

#[test]
fn mistakes_refreshed_merges_only_mistake_fields_and_drops_stale_seq() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let item_id = Uuid::new_v4();
    let marker_item = sample_item(item_id, ItemKind::Word, "marker-item", None);
    let marker_card = sample_card(Uuid::new_v4(), item_id, "marker-card");
    let plan_card = sample_card(Uuid::new_v4(), item_id, "plan-card");

    state.lexicon.items = vec![marker_item.clone()];
    state.lexicon.cards = vec![marker_card.clone()];
    state.lexicon.card_counts_by_item = HashMap::from([(item_id, 7usize)]);
    state.review.recall.queue = vec![marker_card.clone()];
    state.review.recall.current = Some(marker_card.clone());
    state.plan.due_cards = vec![plan_card.clone()];
    state.plan.new_cards = vec![marker_card.clone()];
    state.stats.reviews_today = 42;
    state.stats.streak_days = 9;
    state.stats.reviews_this_week = 55;
    state.stats.unresolved_mistakes_by_error_type = BTreeMap::from([("old".to_owned(), 99usize)]);

    let saved_items = state.lexicon.items.clone();
    let saved_cards = state.lexicon.cards.clone();
    let saved_counts = state.lexicon.card_counts_by_item.clone();
    let saved_plan = state.plan.clone();
    let saved_queue = state.review.recall.queue.clone();
    let saved_current = state.review.recall.current.clone();

    let m1 = sample_mistake("he go", Some("grammar"), false);
    let m2 = sample_mistake("he don't", None, false);
    let m_resolved = sample_mistake("done", Some("grammar"), true);
    let fresh_counts = BTreeMap::from([
        ("grammar".to_owned(), 1usize),
        ("unspecified".to_owned(), 1),
    ]);

    let expected_mistakes = vec![m1.clone(), m2.clone(), m_resolved.clone()];
    state
        .event_tx
        .send(AppEvent::Mistakes(
            english_app::mistakes::MistakeEvent::Refreshed(Box::new(MistakesSnapshot {
                refresh_id: 100,
                mistakes: expected_mistakes.clone(),
                unresolved_mistakes_by_error_type: fresh_counts.clone(),
            })),
        ))
        .unwrap();
    state.drain_events();

    assert_eq!(state.mistakes.items, expected_mistakes);
    assert_eq!(state.mistakes.items.len(), 3);
    assert_eq!(state.stats.unresolved_mistakes_by_error_type, fresh_counts);
    assert_eq!(
        state.lexicon.items, saved_items,
        "items must not be overwritten"
    );
    assert_eq!(
        state.lexicon.cards, saved_cards,
        "cards must not be overwritten"
    );
    assert_eq!(state.lexicon.card_counts_by_item, saved_counts);
    assert_eq!(state.plan, saved_plan, "daily plan must not be overwritten");
    assert_eq!(
        state.review.recall.queue, saved_queue,
        "review queue must not be touched"
    );
    assert_eq!(state.review.recall.current, saved_current);
    assert_eq!(state.stats.reviews_today, 42);
    assert_eq!(state.stats.streak_days, 9);
    assert_eq!(state.stats.reviews_this_week, 55);

    // Stale lower refresh_id must be dropped entirely (including its mistake fields).
    let stale_mistake = sample_mistake("stale", Some("stale-tag"), false);
    state
        .event_tx
        .send(AppEvent::Mistakes(
            english_app::mistakes::MistakeEvent::Refreshed(Box::new(MistakesSnapshot {
                refresh_id: 50,
                mistakes: vec![stale_mistake],
                unresolved_mistakes_by_error_type: BTreeMap::from([(
                    "stale-tag".to_owned(),
                    1usize,
                )]),
            })),
        ))
        .unwrap();
    state.drain_events();

    assert_eq!(state.mistakes.items.len(), 3);
    assert!(state.mistakes.items.iter().all(|m| m.original != "stale"));
    assert_eq!(state.stats.unresolved_mistakes_by_error_type, fresh_counts);
}

#[test]
fn mistakes_saved_with_card_created_refreshes_cards_and_fresh_stats() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let item = sample_item(
        Uuid::new_v4(),
        ItemKind::SpeakingPrompt,
        "I went home",
        None,
    );
    let card = sample_card(Uuid::new_v4(), item.id, "I go home");
    let mistake = sample_mistake("I go home", Some("grammar"), false);

    {
        let st = state.storage.lock().unwrap();
        st.insert_item(&item).unwrap();
        st.insert_card(&card).unwrap();
        st.insert_mistake(&mistake).unwrap();
    }

    state
        .event_tx
        .send(AppEvent::Mistakes(
            english_app::mistakes::MistakeEvent::Saved {
                mistake_count: 1,
                card_created: true,
            },
        ))
        .unwrap();
    state.drain_events();

    common::wait_until(&mut state, "cards + mistakes + stats refreshed", |s| {
        s.lexicon.cards.iter().any(|c| c.id == card.id)
            && s.lexicon.items.iter().any(|i| i.id == item.id)
            && s.mistakes.items.iter().any(|m| m.id == mistake.id)
            && s.stats
                .unresolved_mistakes_by_error_type
                .get("grammar")
                .copied()
                == Some(1)
    });
}

#[test]
fn quick_dict_failed_and_close_reset_loading_and_ignore_stale_requests() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.open_quick_dict(None);

    state.lexicon.quick_dict.loading = true;
    let seq1 = state.lexicon.quick_dict.request_seq;
    state.loading_hint = Some("unrelated hint".to_owned());
    state.practice.shadowing.analysis_loading = true;

    state
        .event_tx
        .send(AppEvent::Lexicon(
            english_app::lexicon::LexiconEvent::QuickDictFailed {
                request_seq: seq1,
                message: "db locked".to_owned(),
            },
        ))
        .unwrap();
    state.drain_events();

    assert!(
        !state.lexicon.quick_dict.loading,
        "matching failure resets loading"
    );
    let last = state.messages.items.last().expect("error toast pushed");
    assert_eq!(last.kind, antd_rune::prelude::NoticeKind::Error);
    assert!(last.content.contains("快速查词失败"));
    assert!(last.content.contains("db locked"));
    assert_eq!(
        state.loading_hint.as_deref(),
        Some("unrelated hint"),
        "QuickDictFailed must not reuse AppEvent::Error side effects"
    );
    assert!(
        state.practice.shadowing.analysis_loading,
        "QuickDictFailed must not clear unrelated shadowing loading flag"
    );

    // Newer in-flight lookup must not be disturbed by a late failure of an older request.
    state.lexicon.quick_dict.request_seq = state.lexicon.quick_dict.request_seq.wrapping_add(1);
    state.lexicon.quick_dict.loading = true;
    let last_toast_id = state.messages.items.last().map(|m| m.id);
    state
        .event_tx
        .send(AppEvent::Lexicon(
            english_app::lexicon::LexiconEvent::QuickDictFailed {
                request_seq: seq1,
                message: "stale failure".to_owned(),
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(
        state.lexicon.quick_dict.loading,
        "stale failure must not clear newer lookup loading"
    );
    assert_eq!(
        state.messages.items.last().map(|m| m.id),
        last_toast_id,
        "stale failure must not push an error toast"
    );

    // Closing the drawer resets loading, bumps seq, and ignores late responses.
    let seq_before_close = state.lexicon.quick_dict.request_seq;
    state.close_quick_dict(None);
    assert!(!state.lexicon.quick_dict.open);
    assert!(!state.lexicon.quick_dict.loading, "close resets loading");
    assert_ne!(state.lexicon.quick_dict.request_seq, seq_before_close);

    state
        .event_tx
        .send(AppEvent::Lexicon(
            english_app::lexicon::LexiconEvent::QuickDictFailed {
                request_seq: seq_before_close,
                message: "late after close".to_owned(),
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(!state.lexicon.quick_dict.loading);
    assert_eq!(state.messages.items.last().map(|m| m.id), last_toast_id);

    let prior_result = state.lexicon.quick_dict.result.clone();
    state
        .event_tx
        .send(AppEvent::Lexicon(
            english_app::lexicon::LexiconEvent::QuickDictReady {
                request_seq: seq_before_close,
                result: Box::new(QuickDictResult {
                    query: "late-result".to_owned(),
                    entry: None,
                    matched_via_lemma: None,
                    word_state: None,
                    cmu: None,
                    intonation_guide: None,
                    phrases: Vec::new(),
                }),
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(
        state
            .lexicon
            .quick_dict
            .result
            .as_ref()
            .map(|r| r.query.as_str()),
        prior_result.as_ref().map(|r| r.query.as_str()),
        "late QuickDictReady from closed drawer must not overwrite state"
    );
}

#[test]
fn phonetics_audio_ready_failure_resets_started_flag_and_retry_succeeds() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    state.practice.phonetics.audio_extract_started = true;
    state.practice.phonetics.audio_ready = false;
    state
        .event_tx
        .send(AppEvent::Practice(
            english_app::practice::PracticeEvent::PhoneticsAudioReady {
                ready: false,
                notice: Some("模拟磁盘满".to_owned()),
            },
        ))
        .unwrap();
    state.drain_events();

    assert!(!state.practice.phonetics.audio_extract_started);
    assert!(!state.practice.phonetics.audio_ready);
    assert_eq!(
        state.practice.phonetics.audio_notice.as_deref(),
        Some("模拟磁盘满")
    );

    // Retry must pass the guard, extract real bundled clips, and mark audio_ready=true.
    state.ensure_phonetics_audio_extracted();
    assert!(
        state.practice.phonetics.audio_extract_started,
        "ensure_phonetics_audio_extracted was blocked by stale started flag"
    );
    common::wait_until(&mut state, "phonetics audio extracted after retry", |s| {
        s.practice.phonetics.audio_ready
            && s.practice.phonetics.audio_extract_started
            && s.practice.phonetics.audio_notice.is_none()
    });

    let mp3_count = std::fs::read_dir(&state.paths.phonetics_audio_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "mp3"))
        .count();
    assert_eq!(mp3_count, 48);

    // A subsequent failure resets the flag again; a success keeps it true.
    state
        .event_tx
        .send(AppEvent::Practice(
            english_app::practice::PracticeEvent::PhoneticsAudioReady {
                ready: false,
                notice: Some("second failure".to_owned()),
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(!state.practice.phonetics.audio_extract_started);
    assert!(!state.practice.phonetics.audio_ready);

    state.practice.phonetics.audio_extract_started = true;
    state
        .event_tx
        .send(AppEvent::Practice(
            english_app::practice::PracticeEvent::PhoneticsAudioReady {
                ready: true,
                notice: None,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(state.practice.phonetics.audio_extract_started);
    assert!(state.practice.phonetics.audio_ready);
}

fn word_state(lemma: &str, state: WordFamiliarity) -> UserWordState {
    UserWordState {
        lemma: lemma.to_owned(),
        surface_sample: None,
        state,
        seen_count: 1,
        lookup_count: 0,
        updated_at: 1,
    }
}

#[test]
fn perf4_estimated_vocab_and_recommended_unit_match_core_oracles() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    state.wordbook.word_states.clear();
    for (lemma, fam) in [
        ("a", WordFamiliarity::Known),
        ("b", WordFamiliarity::Known),
        ("c", WordFamiliarity::Known),
        ("d", WordFamiliarity::Learning),
        ("e", WordFamiliarity::Learning),
        ("f", WordFamiliarity::Learning),
        ("g", WordFamiliarity::Learning),
        ("h", WordFamiliarity::Learning),
        ("i", WordFamiliarity::Ignored),
        ("j", WordFamiliarity::Ignored),
        ("k", WordFamiliarity::New),
        ("l", WordFamiliarity::New),
    ] {
        state
            .wordbook
            .word_states
            .insert(lemma.to_owned(), word_state(lemma, fam));
    }
    let oracle_states: Vec<UserWordState> = state.wordbook.word_states.values().cloned().collect();

    // With placement baseline: 1500 + 3 known + (5 learning / 2) = 1505.
    state.profile.placement_vocab_est = Some(1500);
    assert_eq!(state.estimated_vocab(), 1505);
    assert_eq!(
        state.estimated_vocab(),
        english_core::estimate_vocab_size(&oracle_states, Some(1500))
    );

    // Without placement baseline: falls back to CEFR baseline, matching core formula.
    state.profile.placement_vocab_est = None;
    let cefr_baseline = state.profile.cefr_level.baseline_vocab_est();
    assert_eq!(
        state.estimated_vocab(),
        english_core::estimate_vocab_size(&oracle_states, Some(cefr_baseline))
    );

    // recommended_unit without progress matches core Vec-based oracle.
    assert!(!state.curriculum.curriculum_units.is_empty());
    state.curriculum.unit_progress.clear();
    let progress_vec: Vec<UnitProgress> = Vec::new();
    let expected_empty = english_core::select_next_recommended_unit(
        &state.curriculum.curriculum_units,
        &progress_vec,
        &state.profile,
    )
    .map(|u| u.id.clone());
    assert!(expected_empty.is_some());
    assert_eq!(
        state.recommended_unit().map(|u| u.id.as_str()),
        expected_empty.as_deref()
    );

    // Mix Completed and InProgress across units.
    for (idx, unit) in state.curriculum.curriculum_units.iter().enumerate() {
        let stage = match idx % 4 {
            0 => UnitStage::Completed,
            1 => UnitStage::InProgress,
            _ => UnitStage::NotStarted,
        };
        state.curriculum.unit_progress.insert(
            unit.id.clone(),
            UnitProgress {
                unit_id: unit.id.clone(),
                stage,
                best_score: None,
                last_step_idx: 0,
                completed_at: None,
                updated_at: 10,
            },
        );
    }
    // Extra unrelated progress row keyed by its unit_id.
    state.curriculum.unit_progress.insert(
        "nonexistent-unit".to_owned(),
        UnitProgress {
            unit_id: "nonexistent-unit".to_owned(),
            stage: UnitStage::Completed,
            best_score: Some(100),
            last_step_idx: 5,
            completed_at: Some(10),
            updated_at: 10,
        },
    );
    let progress_vec: Vec<UnitProgress> =
        state.curriculum.unit_progress.values().cloned().collect();
    let expected_mixed = english_core::select_next_recommended_unit(
        &state.curriculum.curriculum_units,
        &progress_vec,
        &state.profile,
    )
    .map(|u| u.id.clone());
    assert_eq!(
        state.recommended_unit().map(|u| u.id.as_str()),
        expected_mixed.as_deref()
    );

    // All completed falls back to first unit matching profile CEFR / first unit.
    for p in state.curriculum.unit_progress.values_mut() {
        p.stage = UnitStage::Completed;
    }
    let all_done_vec: Vec<UnitProgress> =
        state.curriculum.unit_progress.values().cloned().collect();
    let expected_done = english_core::select_next_recommended_unit(
        &state.curriculum.curriculum_units,
        &all_done_vec,
        &state.profile,
    )
    .map(|u| u.id.clone());
    assert_eq!(
        state.recommended_unit().map(|u| u.id.as_str()),
        expected_done.as_deref()
    );
}

#[test]
fn filtered_vocab_items_returns_refs_with_identical_filter_semantics() {
    let dir = tempdir().unwrap();
    let mut state = AppState::new_with_paths(
        AppPaths::from_root(dir.path().to_path_buf()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    let w = sample_item(Uuid::new_v4(), ItemKind::Word, "run", Some("verb"));
    let s = sample_item(
        Uuid::new_v4(),
        ItemKind::Sentence,
        "Run away.",
        Some("phrase"),
    );
    let untagged = sample_item(Uuid::new_v4(), ItemKind::Word, "cat", None);
    state.lexicon.items = vec![w.clone(), s.clone(), untagged.clone()];

    state.lexicon.vocab_kind_filter = None;
    state.lexicon.vocab_tag_edit = TextEdit::default();
    let all = state.filtered_vocab_items();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0], &w);

    state.lexicon.vocab_tag_edit = TextEdit::new("VERB");
    let tagged = state.filtered_vocab_items();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0], &w);

    state.lexicon.vocab_tag_edit = TextEdit::default();
    state.lexicon.vocab_kind_filter = Some(ItemKind::Word);
    let words = state.filtered_vocab_items();
    assert_eq!(words.len(), 2);
    assert_eq!(words[0], &w);
    assert_eq!(words[1], &untagged);
}
