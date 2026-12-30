use super::common;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::AiConfig;
use english_app::events::{AppEvent, CardsAndStatsSnapshot, MistakesSnapshot};
use english_app::paths::AppPaths;
use english_app::{AppState, NavRoute};
use english_core::{
    Card, CardType, CefrLevel, Item, ItemKind, LearnerProfile, MistakeSource, Rating,
    WarmupModePreference,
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
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::ProfileSaved {
                profile: Box::new(stale_profile),
                toast: Some("旧保存提示".to_owned()),
                refresh: false,
            },
        ))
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
    state.lexicon.cards = vec![ghost_card.clone()];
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

    assert!(state.lexicon.cards.iter().all(|c| c.id != ghost_id));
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
        state.lexicon.cards.iter().all(|c| c.id != ghost_id),
        "stale lower-sequence snapshot ignored"
    );
    assert!(
        state.review.recall.queue.iter().all(|c| c.id != ghost_id),
        "deleted card cannot resurrect in review_queue"
    );
}

#[test]
fn mistakes_refreshed_never_overwrites_newer_cards_plan_or_recall_draft() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let item_id = Uuid::new_v4();
    let card_new = card(Uuid::new_v4(), item_id);

    // Apply a newer CardsAndStatsRefreshed (#200) establishing cards, plan, and review stats.
    let mut plan = state.plan.clone();
    plan.due_cards = vec![card_new.clone()];
    let mut stats = state.stats.clone();
    stats.reviews_today = 15;
    stats.streak_days = 6;
    state
        .event_tx
        .send(AppEvent::CardsAndStatsRefreshed(Box::new(
            CardsAndStatsSnapshot {
                refresh_id: 200,
                items: Vec::new(),
                cards: vec![card_new.clone()],
                card_counts_by_item: HashMap::from([(item_id, 1usize)]),
                reviews: Vec::new(),
                speaking_sessions: Vec::new(),
                plan: plan.clone(),
                stats,
            },
        )))
        .unwrap();
    state.drain_events();

    // Enter active standalone recall and start typing a draft + request a hint.
    state.set_standalone_review_queue(vec![card_new.clone()]);
    state.navigate(NavRoute::ReviewQueue);
    state.review_set_mode(WarmupModePreference::Typing);
    state.review.recall.input_edit = TextEdit::new("draft in progress");
    state.review_request_hint();
    assert_eq!(state.review.recall.hint_level, 1);

    let m_new = english_app::state_mistakes::new_mistake(
        "he go".to_owned(),
        "he goes".to_owned(),
        Some("grammar".to_owned()),
        MistakeSource::Grammar,
        None,
        Some("grammar.agreement".to_owned()),
        None,
        None,
        2_000,
    );
    let counts_new = BTreeMap::from([("grammar".to_owned(), 1usize)]);
    state
        .event_tx
        .send(AppEvent::Mistakes(
            english_app::mistakes::MistakeEvent::Refreshed(Box::new(MistakesSnapshot {
                refresh_id: 201,
                mistakes: vec![m_new.clone()],
                unresolved_mistakes_by_error_type: counts_new.clone(),
            })),
        ))
        .unwrap();
    // Follow immediately with a stale lower-refresh_id MistakesRefreshed (#50).
    let m_stale = english_app::state_mistakes::new_mistake(
        "stale err".to_owned(),
        "fixed".to_owned(),
        Some("spelling".to_owned()),
        MistakeSource::Spelling,
        None,
        None,
        None,
        None,
        1_000,
    );
    state
        .event_tx
        .send(AppEvent::Mistakes(
            english_app::mistakes::MistakeEvent::Refreshed(Box::new(MistakesSnapshot {
                refresh_id: 50,
                mistakes: vec![m_stale],
                unresolved_mistakes_by_error_type: BTreeMap::from([(
                    "spelling".to_owned(),
                    9usize,
                )]),
            })),
        ))
        .unwrap();
    state.drain_events();

    // Mistakes updated from #201 (ignoring stale #50).
    assert_eq!(state.mistakes.items, vec![m_new]);
    assert_eq!(state.stats.unresolved_mistakes_by_error_type, counts_new);

    // Cards, plan, review stats, standalone queue, and active recall draft untouched.
    assert_eq!(state.lexicon.cards, vec![card_new.clone()]);
    assert_eq!(state.plan.due_cards, vec![card_new.clone()]);
    assert_eq!(state.stats.reviews_today, 15);
    assert_eq!(state.stats.streak_days, 6);
    assert_eq!(state.review.recall.queue, vec![card_new.clone()]);
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(card_new.id)
    );
    assert_eq!(state.review.recall.input_edit.text, "draft in progress");
    assert_eq!(state.review.recall.hint_level, 1);
}

#[test]
fn deleted_card_not_resurrected_by_stale_snapshot_or_optimistic_rollback() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    // Seed onboarding + two real cards in SQLite so guided warm-up has [c1, c2].
    let mk_word = |word: &str, due_offset: i64| {
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Word,
            text: word.to_owned(),
            translation: Some(format!("释义-{word}")),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 10_000,
        };
        let c = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Word,
            front: word.to_owned(),
            back: format!("释义-{word}"),
            due: now_ms + due_offset,
            stability: 2.0,
            difficulty: 5.0,
            reps: 1,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 10_000,
        };
        (item, c)
    };
    let (item1, c1) = mk_word("ephemeralalpha", -5_000);
    let (item2, c2) = mk_word("survivorbeta", -4_000);
    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();
        st.insert_item(&item1).unwrap();
        st.insert_card(&c1).unwrap();
        st.insert_item(&item2).unwrap();
        st.insert_card(&c2).unwrap();
    }
    common::refresh_and_wait(&mut state);

    // Put both cards in standalone review and in guided warm-up.
    state.set_standalone_review_queue(vec![c1.clone(), c2.clone()]);
    let unit_id = state.curriculum.curriculum_units[0].id.clone();
    state.start_guided_session(&unit_id);
    {
        let gs = state
            .curriculum
            .guided
            .as_mut()
            .expect("guided session active");
        let epoch = gs.recall.session_epoch + 1;
        let ctx = english_app::review::RecallContext {
            items: &state.lexicon.items,
            cards: &state.lexicon.cards,
            builtin_lexicon: &state.lexicon.builtin_lexicon,
            curriculum_units: &state.curriculum.curriculum_units,
            current_unit_id: Some(unit_id.as_str()),
            desired_retention: state.profile.effective_desired_retention(),
            now_ms,
        };
        let _ = gs
            .recall
            .start_queue(vec![c1.clone(), c2.clone()], epoch, &ctx);
    }

    // Start optimistic warm-up rating on c1 gated by a channel so it stays in flight while c1 is deleted.
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    state.guided_rate_warmup_card_with_persist(Rating::Good, move |_| {
        let _ = gate_rx.recv();
        Err("simulated failure after card deletion".to_owned())
    });
    {
        let gs = state.curriculum.guided.as_mut().unwrap();
        assert_eq!(gs.recall.done, 1);
        assert!(gs.recall.is_card_rating_pending(c1.id));
        assert_eq!(gs.recall.target_card().map(|c| c.id), Some(c2.id));
        // User starts typing an answer for c2 while c1's persistence is still in flight.
        gs.recall.input_edit = TextEdit::new("survivorbeta");
    }

    // Newer CardsAndStatsRefreshed (#300) arrives without c1 (c1 deleted).
    let mut plan_only_c2 = state.plan.clone();
    plan_only_c2.due_cards = vec![c2.clone()];
    plan_only_c2.new_cards.clear();
    state
        .event_tx
        .send(AppEvent::CardsAndStatsRefreshed(Box::new(
            CardsAndStatsSnapshot {
                refresh_id: 300,
                items: vec![item2.clone()],
                cards: vec![c2.clone()],
                card_counts_by_item: HashMap::from([(item2.id, 1usize)]),
                reviews: Vec::new(),
                speaking_sessions: Vec::new(),
                plan: plan_only_c2.clone(),
                stats: state.stats.clone(),
            },
        )))
        .unwrap();
    state.drain_events();

    // Standalone review immediately pruned c1 to c2.
    assert_eq!(
        state
            .review
            .recall
            .queue
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        vec![c2.id]
    );
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(c2.id)
    );

    // Release the failing persistence for deleted c1: rollback must NOT resurrect c1 and must preserve c2's draft!
    gate_tx.send(()).unwrap();
    common::wait_until(
        &mut state,
        "optimistic failure settled for deleted c1",
        |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
        },
    );

    let gs = state.curriculum.guided.as_ref().unwrap();
    assert_eq!(
        gs.recall.done, 0,
        "failed optimistic rating must undo its own done increment"
    );
    assert_eq!(
        gs.recall.queue.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![c2.id],
        "deleted card c1 must never be resurrected by optimistic rollback"
    );
    assert_eq!(gs.recall.target_card().map(|c| c.id), Some(c2.id));
    assert_eq!(
        gs.recall.input_edit.text, "survivorbeta",
        "in-progress draft on surviving card c2 must not be wiped when deleted c1 fails"
    );

    // Stale lower-refresh_id CardsAndStatsRefreshed (#10) carrying deleted c1 must also be dropped.
    let mut stale_plan = state.plan.clone();
    stale_plan.due_cards = vec![c1.clone(), c2.clone()];
    state
        .event_tx
        .send(AppEvent::CardsAndStatsRefreshed(Box::new(
            CardsAndStatsSnapshot {
                refresh_id: 10,
                items: vec![item1, item2],
                cards: vec![c1, c2.clone()],
                card_counts_by_item: HashMap::new(),
                reviews: Vec::new(),
                speaking_sessions: Vec::new(),
                plan: stale_plan,
                stats: state.stats.clone(),
            },
        )))
        .unwrap();
    state.drain_events();

    assert_eq!(
        state.lexicon.cards.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![c2.id]
    );
    assert_eq!(
        state
            .review
            .recall
            .queue
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        vec![c2.id]
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .queue
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        vec![c2.id]
    );
}

#[test]
fn domain_consolidation_guards_state_v2_review_engine_apply_event_and_app_event() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. Version-bucketed `state_v2.rs` must contain zero `impl AppState` blocks (only compat re-exports).
    let state_v2 = std::fs::read_to_string(manifest_dir.join("src/state_v2.rs")).unwrap();
    assert!(
        !state_v2.contains("impl AppState"),
        "src/state_v2.rs must not contain impl AppState blocks after ARCH-1 domain consolidation"
    );

    // 2. Legacy `review_engine.rs` has been removed and folded into `src/review/standalone.rs`.
    assert!(
        !manifest_dir.join("src/review_engine.rs").exists(),
        "src/review_engine.rs should be removed (migrated to src/review/standalone.rs)"
    );
    assert!(manifest_dir.join("src/review/standalone.rs").is_file());

    // 3. `AppState::apply_event` stays a concise top-level router (< 150 lines).
    let state_rs = std::fs::read_to_string(manifest_dir.join("src/state.rs")).unwrap();
    let apply_start = state_rs
        .lines()
        .position(|l| l.trim_start().starts_with("fn apply_event("))
        .expect("fn apply_event must exist in src/state.rs");
    let mut brace_depth = 0usize;
    let mut seen_open = false;
    let mut apply_lines = 0usize;
    for line in state_rs.lines().skip(apply_start) {
        apply_lines += 1;
        for ch in line.chars() {
            if ch == '{' {
                brace_depth += 1;
                seen_open = true;
            } else if ch == '}' {
                brace_depth = brace_depth.saturating_sub(1);
            }
        }
        if seen_open && brace_depth == 0 {
            break;
        }
    }
    assert!(
        apply_lines < 150,
        "AppState::apply_event must remain < 150 lines, got {apply_lines}"
    );

    // 4. Top-level `AppEvent` converges to 9 domain sub-events + shell/lifecycle variants (<= 20).
    let events_rs = std::fs::read_to_string(manifest_dir.join("src/events.rs")).unwrap();
    let mut enum_lines = Vec::new();
    let mut in_enum = false;
    let mut enum_depth = 0usize;
    for line in events_rs.lines() {
        if !in_enum {
            if line.trim_start().starts_with("pub enum AppEvent {") {
                in_enum = true;
            } else {
                continue;
            }
        }
        enum_lines.push(line);
        for ch in line.chars() {
            if ch == '{' {
                enum_depth += 1;
            } else if ch == '}' {
                enum_depth = enum_depth.saturating_sub(1);
            }
        }
        if enum_depth == 0 {
            break;
        }
    }
    assert!(
        in_enum && enum_depth == 0,
        "pub enum AppEvent block must exist and close cleanly in src/events.rs"
    );
    let enum_block = enum_lines.join("\n");
    for domain_variant in [
        "Review(ReviewEvent)",
        "Curriculum(CurriculumEvent)",
        "Mistakes(MistakeEvent)",
        "Wordbook(WordbookEvent)",
        "Lexicon(LexiconEvent)",
        "Roleplay(RoleplayEvent)",
        "Practice(PracticeEvent)",
        "Backup(BackupEvent)",
        "Settings(SettingsEvent)",
    ] {
        assert!(
            enum_block.contains(domain_variant),
            "AppEvent missing domain sub-event wrapper: {domain_variant}"
        );
    }
    let top_level_variants = enum_block
        .lines()
        .skip(1)
        .filter(|line| {
            let trimmed = line.trim();
            line.starts_with("    ")
                && !line.starts_with("        ")
                && !trimmed.is_empty()
                && !trimmed.starts_with("//")
                && !trimmed.starts_with('}')
        })
        .count();
    assert!(
        top_level_variants <= 20,
        "AppEvent must stay converged to 9 domain + shell variants, got {top_level_variants}"
    );
}

#[test]
fn toggle_review_speaking_and_practice_stop_error_reclaim_abandoned_recording() {
    use english_app::state::RecordingOwner;

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.paths.ensure_dirs().unwrap();

    // 1. ReviewSpeaking: stop_recording() fails because recorder is not active -> pre-written
    //    `last_recording_path` MUST be taken and reclaimed from disk.
    let review_wav = state.paths.next_recording_path();
    std::fs::write(&review_wav, b"RIFF-review").unwrap();
    assert!(review_wav.exists());
    state.recording_owner = Some(RecordingOwner::ReviewSpeaking);
    state.review.recall.is_recording = true;
    state.review.recall.recording_elapsed_ms = 1_200;
    state.review.recall.last_recording_path = Some(review_wav.clone());

    state.toggle_review_speaking_recording();
    assert!(!state.review.recall.is_recording);
    assert_eq!(state.review.recall.recording_elapsed_ms, 0);
    assert!(state.recording_owner.is_none());
    assert!(
        state.review.recall.last_recording_path.is_none(),
        "failed stop_recording must clear pre-written review last_recording_path"
    );
    common::wait_until(
        &mut state,
        "abandoned review speaking WAV reclaimed on stop error",
        |_| !review_wav.exists(),
    );

    // 2. SpeakingPractice: stop_speaking_recording() error resets state and reclaims path.
    let speaking_wav = state.paths.next_recording_path();
    std::fs::write(&speaking_wav, b"RIFF-speaking").unwrap();
    assert!(speaking_wav.exists());
    state.recording_owner = Some(RecordingOwner::SpeakingPractice);
    state.practice.speaking_is_recording = true;
    state.practice.speaking_recording_elapsed_ms = 800;
    state.practice.speaking_last_audio_path = Some(speaking_wav.clone());

    assert!(state.stop_speaking_recording().is_err());
    assert!(!state.practice.speaking_is_recording);
    assert_eq!(state.practice.speaking_recording_elapsed_ms, 0);
    assert!(state.recording_owner.is_none());
    assert!(
        state.practice.speaking_last_audio_path.is_none(),
        "failed stop_speaking_recording must clear pre-written speaking_last_audio_path"
    );
    common::wait_until(
        &mut state,
        "abandoned speaking practice WAV reclaimed on stop error",
        |_| !speaking_wav.exists(),
    );
}

#[test]
fn guided_speaking_failed_and_feedback_ignore_stale_seq_prompt_switch_and_unit_switch() {
    use english_ai::SpeakingFeedback;
    use english_app::curriculum::CurriculumEvent;
    use english_app::events::{AsyncStatus, ErrorScope};

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    assert!(
        state.curriculum.curriculum_units.len() >= 2,
        "seeded curriculum must have at least 2 units"
    );
    // Ensure first unit has at least 2 speaking prompts so prompt switching is exercised.
    if state.curriculum.curriculum_units[0]
        .payload
        .speaking_prompts
        .len()
        < 2
    {
        let dup = state.curriculum.curriculum_units[0]
            .payload
            .speaking_prompts[0]
            .clone();
        state.curriculum.curriculum_units[0]
            .payload
            .speaking_prompts
            .push(dup);
    }
    let unit_a_id = state.curriculum.curriculum_units[0].id.clone();
    let unit_b_id = state.curriculum.curriculum_units[1].id.clone();

    state.start_guided_session(&unit_a_id);
    state.last_error = None;

    // 1. Stale ASR failure after switching speaking prompt must be ignored completely.
    let (asr_seq1, _flag1) = state.curriculum.asr_guided.begin();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .speaking_asr_status = AsyncStatus::Loading("转写中".to_owned());
    state.guided_switch_speaking_prompt(1);
    assert!(matches!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .speaking_asr_status,
        AsyncStatus::Idle
    ));

    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id: unit_a_id.clone(),
                is_asr: true,
                request_seq: asr_seq1,
                message: "stale prompt ASR error".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(
        matches!(
            state
                .curriculum
                .guided
                .as_ref()
                .unwrap()
                .speaking_asr_status,
            AsyncStatus::Idle
        ),
        "stale ASR failure after prompt switch must not overwrite Idle status"
    );
    assert!(
        state.last_error.is_none(),
        "stale ASR failure must not set last_error"
    );

    // 2. Active ASR failure on matching unit & seq updates status and last_error.
    let (asr_seq2, _flag2) = state.curriculum.asr_guided.begin();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .speaking_asr_status = AsyncStatus::Loading("转写中 2".to_owned());
    // Wrong unit_id must still be ignored.
    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id: unit_b_id.clone(),
                is_asr: true,
                request_seq: asr_seq2,
                message: "wrong unit error".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .speaking_asr_status
            .is_loading()
    );
    assert!(state.last_error.is_none());

    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id: unit_a_id.clone(),
                is_asr: true,
                request_seq: asr_seq2,
                message: "active ASR failure".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().speaking_asr_status,
        AsyncStatus::Error { ref message, .. } if message == "active ASR failure"
    ));
    assert_eq!(
        state.last_error.as_ref().map(|(scope, _, _)| *scope),
        Some(ErrorScope::Guided)
    );

    // 3. Stale AI failure and feedback after switching unit must be ignored.
    let ai_seq1 = state.curriculum.guided_speaking_ai_guard.begin();
    state.curriculum.guided.as_mut().unwrap().speaking_ai_status =
        AsyncStatus::Loading("AI 点评中".to_owned());
    state.start_guided_session(&unit_b_id);
    state.last_error = None;

    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id: unit_a_id.clone(),
                is_asr: false,
                request_seq: ai_seq1,
                message: "stale unit AI error".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFeedbackReady {
                unit_id: unit_a_id,
                request_seq: ai_seq1,
                feedback: Box::new(SpeakingFeedback {
                    transcript: "stale".to_owned(),
                    issues: Vec::new(),
                    overall_comment: "stale".to_owned(),
                }),
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(
        matches!(
            state.curriculum.guided.as_ref().unwrap().speaking_ai_status,
            AsyncStatus::Idle
        ),
        "stale AI failure/feedback after unit switch must not overwrite new unit state"
    );
    assert!(state.last_error.is_none());

    // 4. Current AI failure on unit_b updates speaking_ai_status and last_error.
    let ai_seq2 = state.curriculum.guided_speaking_ai_guard.begin();
    state.curriculum.guided.as_mut().unwrap().speaking_ai_status =
        AsyncStatus::Loading("AI 点评中 2".to_owned());
    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id: unit_b_id,
                is_asr: false,
                request_seq: ai_seq2,
                message: "active AI failure".to_owned(),
                retryable: false,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().speaking_ai_status,
        AsyncStatus::Error { ref message, retryable: false } if message == "active AI failure"
    ));
    assert_eq!(
        state.last_error.as_ref().map(|(scope, _, _)| *scope),
        Some(ErrorScope::Guided)
    );
}
