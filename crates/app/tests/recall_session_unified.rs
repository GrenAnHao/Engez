use super::common;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::AiConfig;
use english_app::events::{AppEvent, AsyncStatus, ErrorScope};
use english_app::paths::AppPaths;
use english_app::review::RecallHost;
use english_app::state::RecordingOwner;
use english_app::views::active_recall::render_active_recall_body;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, GuidedStep, Item, ItemKind, LearnerProfile, Rating,
    WarmupEvalOutcome, WarmupModePreference,
};
use rune::{El, FakeMicrophone, TextEdit};
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    {
        let st = s.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            updated_at: Utc::now().timestamp_millis(),
            ..LearnerProfile::default()
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut s);
    s
}

fn seed_word_card(state: &AppState, word: &str, meaning: &str, reps: i32, due_ms: i64) -> Card {
    let item = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::Word,
        text: word.to_owned(),
        translation: Some(meaning.to_owned()),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 1_000,
    };
    let card = Card {
        id: Uuid::new_v4(),
        item_id: item.id,
        card_type: CardType::Word,
        front: word.to_owned(),
        back: meaning.to_owned(),
        due: due_ms,
        stability: if reps > 0 { 2.0 } else { 0.0 },
        difficulty: if reps > 0 { 5.0 } else { 0.0 },
        reps,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    };
    let st = state.storage.lock().unwrap();
    st.insert_item(&item).unwrap();
    st.insert_card(&card).unwrap();
    card
}

fn enter_guided_warmup(state: &mut AppState, cards: &[Card]) -> CurriculumUnit {
    common::refresh_and_wait(state);
    state.plan.due_cards = cards.to_vec();
    state.plan.new_cards.clear();
    let unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::A1 && !u.payload.speaking_prompts.is_empty())
        .or_else(|| state.curriculum.curriculum_units.first())
        .expect("seeded curriculum unit exists")
        .clone();
    state.start_guided_session(&unit.id);
    assert_eq!(state.route, NavRoute::GuidedSession);
    let gs = state
        .curriculum
        .guided
        .as_ref()
        .expect("guided session active");
    assert_eq!(gs.session.current_step(), Some(&GuidedStep::WarmupReview));
    unit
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

#[test]
fn guided_warmup_asr_slot_isolated_from_guided_speaking() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let c1 = seed_word_card(&state, "bridge", "桥梁", 1, now_ms - 5_000);
    let c2 = seed_word_card(&state, "harbor", "港口", 1, now_ms - 4_000);
    enter_guided_warmup(&mut state, &[c1.clone(), c2.clone()]);
    state.guided_set_warmup_mode(WarmupModePreference::Voice);

    // 1. Warmup starts ASR on its own `recall.voice_slot`; guided speaking cancelling `asr_guided`
    //    or receiving `ErrorScope::Guided` cancel/error must NOT disturb warmup's ASR slot/status.
    let (warmup_seq, _warmup_flag) = state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_slot
        .begin();
    let warmup_epoch = state
        .curriculum
        .guided
        .as_ref()
        .unwrap()
        .recall
        .session_epoch;
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_status = AsyncStatus::Loading("正在识别你的英文发音...".to_owned());

    let (speaking_seq, _speaking_flag) = state.curriculum.asr_guided.begin();
    state.curriculum.asr_guided.cancel();
    state
        .event_tx
        .send(AppEvent::AsrCancelled {
            scope: ErrorScope::Guided,
            seq: speaking_seq,
        })
        .unwrap();
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Guided,
            message: "guided speaking error".to_owned(),
            retryable: true,
        })
        .unwrap();
    state.drain_events();

    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert!(
            gs.recall.voice_slot.is_active(warmup_seq),
            "guided speaking ASR cancel must not cancel warmup recall.voice_slot"
        );
        assert!(
            gs.recall.voice_status.is_loading(),
            "guided speaking cancel/error must not overwrite warmup recall.voice_status"
        );
    }

    // 2. Conversely, guided speaking starts ASR on `asr_guided`; warmup cancelling/failing
    //    `recall.voice_slot` must NOT disturb `asr_guided` or `speaking_asr_status`.
    let (speaking_seq2, _speaking_flag2) = state.curriculum.asr_guided.begin();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .speaking_asr_status = AsyncStatus::Loading("正在转写你的开口回答...".to_owned());

    state
        .event_tx
        .send(AppEvent::Review(
            english_app::review::ReviewEvent::RecallVoiceTranscribeFailed {
                host: RecallHost::GuidedWarmup,
                session_epoch: warmup_epoch,
                seq: warmup_seq,
                card_id: c1.id,
                message: "warmup whisper failed".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state.drain_events();

    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert!(
            state.curriculum.asr_guided.is_active(speaking_seq2),
            "warmup ASR failure must not cancel guided speaking asr_guided slot"
        );
        assert!(
            gs.speaking_asr_status.is_loading(),
            "warmup ASR failure must not overwrite guided speaking_asr_status"
        );
        assert!(matches!(
            gs.recall.voice_status,
            AsyncStatus::Error { ref message, retryable: true } if message == "warmup whisper failed"
        ));
    }

    // 3. Stale `RecallVoiceTranscribed` (cancelled seq or stale epoch) must be ignored and its WAV
    //    reclaimed without touching the active warmup WAV.
    state.paths.ensure_dirs().unwrap();
    let stale_wav = state
        .paths
        .audio_dir
        .join(format!("{}.wav", Uuid::new_v4()));
    let active_wav = state
        .paths
        .audio_dir
        .join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&stale_wav, b"RIFF-stale-recall").unwrap();
    std::fs::write(&active_wav, b"RIFF-active-recall").unwrap();

    let (old_seq, _f) = state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_slot
        .begin();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_slot
        .cancel();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_audio_path = Some(active_wav.clone());
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_status = AsyncStatus::Loading("正在识别你的英文发音...".to_owned());

    state
        .event_tx
        .send(AppEvent::Review(
            english_app::review::ReviewEvent::RecallVoiceTranscribed {
                host: RecallHost::GuidedWarmup,
                session_epoch: warmup_epoch,
                seq: old_seq,
                card_id: c1.id,
                audio_path: stale_wav.clone(),
                transcript: "bridge".to_owned(),
            },
        ))
        .unwrap();
    state.drain_events();

    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .voice_audio_path
            .as_ref(),
        Some(&active_wav),
        "stale RecallVoiceTranscribed must not replace active warmup recording path"
    );
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .voice_status
            .is_loading(),
        "stale RecallVoiceTranscribed must not overwrite active voice_status"
    );
    common::wait_until(&mut state, "stale warmup wav reclaimed", |_| {
        !stale_wav.exists()
    });
    std::thread::sleep(Duration::from_millis(60));
    assert!(
        active_wav.is_file(),
        "active warmup WAV must remain intact after stale WAV reclamation"
    );
}

#[test]
fn warmup_recording_flags_do_not_leak_into_guided_speaking() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let c1 = seed_word_card(&state, "lantern", "灯笼", 1, now_ms - 5_000);
    enter_guided_warmup(&mut state, std::slice::from_ref(&c1));
    state.guided_set_warmup_mode(WarmupModePreference::Voice);

    // 1. Start warmup recording and poll audio frames: only `gs.recall` recording fields update;
    //    `speaking_is_recording` and `speaking_recording_elapsed_ms` must stay false / 0.
    let warmup_wav = state
        .guided_warmup_start_recording_with_fake(FakeMicrophone::sine(440.0, 0.5))
        .unwrap();
    let mut tx = rune::Tx::default();
    for step in 1..=6 {
        let t = step as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
        let _ = state.poll(t, &mut tx);
    }

    assert_eq!(
        state.recording_owner,
        Some(RecordingOwner::Recall(RecallHost::GuidedWarmup))
    );
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_recording,
        "warmup recall.is_recording must be true while warmup is recording"
    );
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .recording_elapsed_ms
            > 0,
        "warmup recall.recording_elapsed_ms must advance during poll"
    );
    assert!(
        !state.practice.speaking_is_recording,
        "warmup recording must NOT set AppState.speaking_is_recording"
    );
    assert_eq!(
        state.practice.speaking_recording_elapsed_ms, 0,
        "warmup recording must NOT leak elapsed_ms into speaking_recording_elapsed_ms"
    );

    let stopped = state.guided_warmup_stop_recording().unwrap();
    assert_eq!(stopped, warmup_wav);
    assert_eq!(state.recording_owner, None);
    assert!(
        !state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_recording
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .recording_elapsed_ms,
        0
    );

    // 2. Advance to GuidedStep::UnitSpeaking and verify no warmup recording flag/elapsed leaked.
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitSpeaking)
    {
        state.guided_next_step();
    }
    assert!(!state.practice.speaking_is_recording);
    assert_eq!(state.practice.speaking_recording_elapsed_ms, 0);
    assert!(
        !state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_recording
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .recording_elapsed_ms,
        0
    );

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);

    // 3. Reverse direction: start guided speaking recording and verify `gs.recall` recording flags
    //    stay false / 0 while `speaking_is_recording` / `speaking_recording_elapsed_ms` update.
    let speaking_wav = state
        .guided_speaking_start_recording_with_fake(FakeMicrophone::sine(330.0, 0.5))
        .unwrap();
    for step in 7..=12 {
        let t = step as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
        let _ = state.poll(t, &mut tx);
    }

    assert_eq!(state.recording_owner, Some(RecordingOwner::GuidedSpeaking));
    assert!(state.practice.speaking_is_recording);
    assert!(state.practice.speaking_recording_elapsed_ms > 0);
    assert!(
        !state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .is_recording,
        "guided speaking recording must NOT leak into warmup recall.is_recording"
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .recording_elapsed_ms,
        0,
        "guided speaking recording must NOT leak into warmup recall.recording_elapsed_ms"
    );

    let stopped_speaking = state.guided_speaking_stop_recording().unwrap();
    assert_eq!(stopped_speaking, speaking_wav);
    assert_eq!(state.recording_owner, None);
    assert!(!state.practice.speaking_is_recording);
    assert_eq!(state.practice.speaking_recording_elapsed_ms, 0);
}

#[test]
fn guided_warmup_persist_failure_rolls_back_queue_and_answer_snapshot() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let c1 = seed_word_card(&state, "voyage", "航行", 1, now_ms - 5_000);
    let c2 = seed_word_card(&state, "compass", "指南针", 1, now_ms - 4_000);
    enter_guided_warmup(&mut state, &[c1.clone(), c2.clone()]);

    // Build non-trivial prompt state (Typing mode + hint + wrong answer) before rating.
    state.guided_set_warmup_mode(WarmupModePreference::Typing);
    state.guided_warmup_request_hint();
    state.curriculum.guided.as_mut().unwrap().recall.input_edit = TextEdit::new("voyag");
    state.guided_warmup_submit_typing();
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert!(gs.recall.answer_shown);
        assert_eq!(gs.recall.hint_level, 1);
        assert!(matches!(
            gs.recall.attempt,
            Some(WarmupEvalOutcome::Incorrect { .. })
        ));
    }

    // Inject persistence failure via `guided_rate_warmup_card_with_persist`.
    state.guided_rate_warmup_card_with_persist(Rating::Good, |_| {
        Err("injected warmup persist failure".to_owned())
    });

    // Optimistic advance moved to c2 immediately.
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert_eq!(gs.recall.queue.len(), 1);
        assert_eq!(gs.recall.queue[0].id, c2.id);
        assert_eq!(gs.recall.done, 1);
        assert!(gs.recall.is_card_rating_pending(c1.id));
    }

    // Wait for RatingSettled(Err) rollback.
    common::wait_until(
        &mut state,
        "injected warmup failure rolls back queue and prompt snapshot",
        |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
                && s.messages
                    .items
                    .iter()
                    .any(|m| m.content.contains("injected warmup persist failure"))
        },
    );

    // Queue order, done count, and PromptSnapshot are restored intact.
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        let ids: Vec<Uuid> = gs.recall.queue.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![c1.id, c2.id]);
        assert_eq!(gs.recall.done, 0);
        assert!(gs.recall.answer_shown);
        assert_eq!(gs.recall.hint_level, 1);
        assert_eq!(gs.recall.input_edit.text, "voyag");
        assert!(matches!(
            gs.recall.attempt,
            Some(WarmupEvalOutcome::Incorrect { .. })
        ));
        assert!(gs.recall.can_rate_current());
    }
    assert!(matches!(
        state.last_error,
        Some((ErrorScope::Guided, ref msg, true)) if msg.contains("injected warmup persist failure")
    ));

    // Rating buttons in active_recall view are re-enabled for retry.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let tree = render_active_recall_body(&state, &ui, RecallHost::GuidedWarmup);
    for key in [
        "guided-rate-again",
        "guided-rate-hard",
        "guided-rate-good",
        "guided-rate-easy",
    ] {
        let btn = find_el_by_key(&tree, key).expect("guided rating button present");
        assert!(
            !el_is_disabled(btn),
            "guided button {key} must be enabled after rollback"
        );
    }

    // Retry succeeds against real SQLite and advances to c2.
    state.guided_rate_warmup_card(Rating::Good);
    common::wait_until(&mut state, "warmup retry persists c1", |s| {
        s.curriculum
            .guided
            .as_ref()
            .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
            && s.storage
                .lock()
                .unwrap()
                .list_all_reviews()
                .unwrap()
                .iter()
                .any(|r| r.card_id == c1.id)
    });
    assert_eq!(state.curriculum.guided.as_ref().unwrap().recall.done, 1);
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().recall.queue[0].id,
        c2.id
    );

    // Post-warmup progression guard: if the last card advances optimistically to UnitListenRead
    // and the learner manually advances further BEFORE a late failure arrives, do NOT yank them
    // back to WarmupReview.
    state.guided_rate_warmup_card_with_persist(Rating::Good, |_| {
        std::thread::sleep(Duration::from_millis(60));
        Err("late last-card persist failure".to_owned())
    });
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .session
            .current_step(),
        Some(&GuidedStep::UnitListenRead)
    );
    state.guided_next_step();
    let step_after_user_advance = state
        .curriculum
        .guided
        .as_ref()
        .unwrap()
        .session
        .current_step()
        .cloned();
    assert_ne!(step_after_user_advance, Some(GuidedStep::WarmupReview));

    common::wait_until(
        &mut state,
        "late last-card failure settles without yanking step",
        |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(c2.id))
                && s.messages
                    .items
                    .iter()
                    .any(|m| m.content.contains("late last-card persist failure"))
        },
    );
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .session
            .current_step()
            .cloned(),
        step_after_user_advance,
        "late failure after user progressed past warm-up must not yank learner back to WarmupReview"
    );
}

#[test]
fn guided_warmup_again_policy_does_not_capture_mistake_by_default() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let c1 = seed_word_card(&state, "meadow", "草地", 1, now_ms - 5_000);
    let c2 = seed_word_card(&state, "orchard", "果园", 1, now_ms - 4_000);
    enter_guided_warmup(&mut state, &[c1.clone(), c2.clone()]);

    assert!(state.mistakes.items.is_empty());
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .list_mistakes()
            .unwrap()
            .is_empty()
    );

    state.guided_rate_warmup_card(Rating::Again);
    common::wait_until(&mut state, "warmup Again settles", |s| {
        s.curriculum
            .guided
            .as_ref()
            .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1.id))
            && s.storage
                .lock()
                .unwrap()
                .list_all_reviews()
                .unwrap()
                .iter()
                .any(|r| r.card_id == c1.id)
    });

    let gs = state.curriculum.guided.as_ref().unwrap();
    assert_eq!(gs.recall.done, 0);
    assert_eq!(gs.recall.queue.len(), 2);
    assert_eq!(gs.recall.queue[0].id, c2.id);
    assert_eq!(gs.recall.queue[1].id, c1.id);
    assert!(
        state.mistakes.items.is_empty(),
        "guided warmup Again policy must not auto-capture mistakes into memory"
    );
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .list_mistakes()
            .unwrap()
            .is_empty(),
        "guided warmup Again policy must not persist mistakes into SQLite"
    );
}

#[test]
fn guided_warmup_eight_card_cap_and_standalone_queue_independence() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let mut due_cards = Vec::new();
    for i in 0..12 {
        due_cards.push(seed_word_card(
            &state,
            &format!("dueword{i}"),
            &format!("到期词{i}"),
            1,
            now_ms - 10_000 + i as i64,
        ));
    }
    let mut new_cards = Vec::new();
    for i in 0..10 {
        new_cards.push(seed_word_card(
            &state,
            &format!("newword{i}"),
            &format!("新词{i}"),
            0,
            now_ms + 10_000 + i as i64,
        ));
    }
    common::refresh_and_wait(&mut state);
    state.plan.due_cards = due_cards;
    state.plan.new_cards = new_cards;

    // 1. Standalone review loads full daily plan without the 8-card warm-up cap.
    state.start_review_queue();
    assert!(
        state.review.recall.queue.len() > 8,
        "standalone review queue must not be capped at 8 cards"
    );
    state.review.recall.done = 3;
    let standalone_ids: Vec<Uuid> = state.review.recall.queue.iter().map(|c| c.id).collect();

    // 2. Starting guided session caps warm-up at 8 cards and never clobbers standalone queue/done.
    let unit_id = state.curriculum.curriculum_units[0].id.clone();
    state.start_guided_session(&unit_id);
    let gs = state
        .curriculum
        .guided
        .as_ref()
        .expect("guided session active");
    assert_eq!(gs.recall.queue.len(), 8);
    assert_eq!(
        state
            .review
            .recall
            .queue
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        standalone_ids,
        "starting guided warm-up must not overwrite standalone review queue"
    );
    assert_eq!(
        state.review.recall.done, 3,
        "starting guided warm-up must not reset standalone review.recall.done"
    );
}

fn db_review_count(state: &AppState, card_id: Uuid) -> usize {
    state
        .storage
        .lock()
        .unwrap()
        .list_all_reviews()
        .unwrap()
        .into_iter()
        .filter(|r| r.card_id == card_id)
        .count()
}

fn db_card_by_id(state: &AppState, card_id: Uuid) -> Card {
    state
        .storage
        .lock()
        .unwrap()
        .list_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.id == card_id)
        .expect("seeded card exists in sqlite")
}

#[test]
fn standalone_double_click_and_keypress_rate_only_persists_one_review() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let card = seed_word_card(&state, "dedupreview", "去重词", 1, now_ms - 5_000);
    common::refresh_and_wait(&mut state);
    state.set_standalone_review_queue(vec![card.clone()]);
    state.navigate(NavRoute::ReviewQueue);
    state.review.recall.answer_shown = true;

    let mut tx = rune::Tx::default();
    // Synchronous rapid double-click + keyboard '3' + Enter before any event drains.
    state.rate_current_card(Rating::Good);
    state.rate_current_card(Rating::Good);
    assert!(state.handle_global_key(
        &rune::KeyEvent {
            key: rune::Key::Text("3".to_owned()),
            mods: rune::Mods::NONE,
        },
        &mut tx,
    ));
    assert!(state.handle_global_key(
        &rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::NONE,
        },
        &mut tx,
    ));

    assert!(state.review.recall.is_card_rating_pending(card.id));
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(card.id),
        "AfterPersistAck keeps current card locked while persist is in flight"
    );

    // Unified RecallViewState disables all four rating buttons while pending.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let tree = render_active_recall_body(&state, &ui, RecallHost::StandaloneReview);
    for key in ["rate-again", "rate-hard", "rate-good", "rate-easy"] {
        let btn = find_el_by_key(&tree, key).unwrap_or_else(|| panic!("missing button {key}"));
        assert!(el_is_disabled(btn), "{key} must be disabled while pending");
    }

    common::wait_until(&mut state, "standalone rating settles once", |s| {
        !s.review.recall.is_card_rating_pending(card.id) && s.review.recall.current.is_none()
    });
    std::thread::sleep(Duration::from_millis(80));
    state.drain_events();

    assert_eq!(db_review_count(&state, card.id), 1);
    assert_eq!(state.review.recall.done, 1);
    assert!(state.review.recall.queue.is_empty());
}

#[test]
fn standalone_persist_failure_keeps_current_card_and_allows_retry() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    let c1 = seed_word_card(&state, "persistalpha", "持久化甲", 1, now_ms - 5_000);
    let c2 = seed_word_card(&state, "persistbeta", "持久化乙", 1, now_ms - 4_000);
    common::refresh_and_wait(&mut state);
    state.set_standalone_review_queue(vec![c1.clone(), c2.clone()]);
    state.navigate(NavRoute::ReviewQueue);

    state.review_set_mode(WarmupModePreference::Typing);
    state.review.recall.input_edit = TextEdit::new("persistalpha");
    state.review_submit_typing();
    assert!(state.review.recall.answer_shown);
    assert!(matches!(
        state.review.recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));

    state.rate_current_card_with_persist(Rating::Good, |_| {
        Err("injected standalone persist failure".to_owned())
    });
    assert!(state.review.recall.is_card_rating_pending(c1.id));

    common::wait_until(&mut state, "standalone failure unlocks retry", |s| {
        !s.review.recall.is_card_rating_pending(c1.id)
            && s.messages
                .items
                .iter()
                .any(|m| m.content.contains("评分保存失败，本题未提交"))
    });

    assert_eq!(state.review.recall.done, 0);
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(c1.id)
    );
    assert_eq!(
        state
            .review
            .recall
            .queue
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        vec![c1.id, c2.id]
    );
    assert!(state.review.recall.answer_shown);
    assert_eq!(state.review.recall.input_edit.text, "persistalpha");
    assert!(matches!(
        state.review.recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    assert!(matches!(
        state.last_error,
        Some((ErrorScope::Review, _, true))
    ));
    assert_eq!(db_review_count(&state, c1.id), 0);

    // Retry with real persistence must commit and advance to c2.
    state.rate_current_card(Rating::Good);
    common::wait_until(&mut state, "standalone retry succeeds", |s| {
        !s.review.recall.is_card_rating_pending(c1.id)
            && s.review.recall.done == 1
            && s.review.recall.current.as_ref().map(|c| c.id) == Some(c2.id)
    });
    assert_eq!(db_review_count(&state, c1.id), 1);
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
}

#[test]
fn warmup_and_standalone_fsrs_sequences_and_desired_retention_match() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = Utc::now().timestamp_millis();

    // Configure non-default desired_retention = 0.80 so we prove both paths honor profile setting.
    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            desired_retention: 0.80,
            updated_at: now_ms + 10_000,
            ..LearnerProfile::default()
        })
        .unwrap();
    }

    let make_twin = |word: &str| {
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Word,
            text: word.to_owned(),
            translation: Some(format!("释义-{word}")),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 5 * 86_400_000,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Word,
            front: word.to_owned(),
            back: format!("释义-{word}"),
            due: now_ms - 86_400_000,
            stability: 3.0,
            difficulty: 5.0,
            reps: 2,
            lapses: 0,
            last_review: Some(now_ms - 3 * 86_400_000),
            created_at: now_ms - 5 * 86_400_000,
        };
        let st = state.storage.lock().unwrap();
        st.insert_item(&item).unwrap();
        st.insert_card(&card).unwrap();
        card
    };

    let standalone_id = make_twin("fsrsstandalone").id;
    let warmup_id = make_twin("fsrswarmup").id;
    let filler = seed_word_card(&state, "fsrsfiller", "占位词", 1, now_ms - 1_000);
    common::refresh_and_wait(&mut state);
    assert!((state.profile.effective_desired_retention() - 0.80).abs() < f64::EPSILON);

    let unit_id = state.curriculum.curriculum_units[0].id.clone();
    state.start_guided_session(&unit_id);

    let seq = [Rating::Again, Rating::Hard, Rating::Good, Rating::Easy];
    for (idx, rating) in seq.into_iter().enumerate() {
        let expected_reviews = idx + 1;
        let pre_standalone = db_card_by_id(&state, standalone_id);
        let pre_warmup = db_card_by_id(&state, warmup_id);

        // 1. Standalone review path
        state.set_standalone_review_queue(vec![pre_standalone.clone()]);
        state.rate_current_card(rating);
        common::wait_until(&mut state, "standalone FSRS step settled", |s| {
            !s.review.recall.is_card_rating_pending(standalone_id)
                && db_review_count(s, standalone_id) == expected_reviews
        });

        // 2. Guided warm-up path (with filler so queue never empties mid-sequence)
        {
            let ctx = english_app::review::RecallContext {
                items: &state.lexicon.items,
                cards: &state.lexicon.cards,
                builtin_lexicon: &state.lexicon.builtin_lexicon,
                curriculum_units: &state.curriculum.curriculum_units,
                current_unit_id: Some(unit_id.as_str()),
                desired_retention: state.profile.effective_desired_retention(),
                now_ms: Utc::now().timestamp_millis(),
            };
            let gs = state.curriculum.guided.as_mut().unwrap();
            let next_epoch = gs.recall.session_epoch + 1;
            let _ =
                gs.recall
                    .start_queue(vec![pre_warmup.clone(), filler.clone()], next_epoch, &ctx);
        }
        state.guided_rate_warmup_card(rating);
        common::wait_until(&mut state, "warmup FSRS step settled", |s| {
            s.curriculum
                .guided
                .as_ref()
                .is_some_and(|gs| !gs.recall.is_card_rating_pending(warmup_id))
                && db_review_count(s, warmup_id) == expected_reviews
        });

        let post_s = db_card_by_id(&state, standalone_id);
        let post_w = db_card_by_id(&state, warmup_id);
        assert_eq!(post_s.reps, post_w.reps, "step {idx} ({rating:?}) reps");
        assert_eq!(
            post_s.lapses, post_w.lapses,
            "step {idx} ({rating:?}) lapses"
        );
        assert!(
            (post_s.stability - post_w.stability).abs() < 1e-4,
            "step {idx} ({rating:?}) stability mismatch: {} vs {}",
            post_s.stability,
            post_w.stability
        );
        assert!(
            (post_s.difficulty - post_w.difficulty).abs() < 1e-4,
            "step {idx} ({rating:?}) difficulty mismatch: {} vs {}",
            post_s.difficulty,
            post_w.difficulty
        );
        let ivl_s = post_s.due - post_s.last_review.unwrap();
        let ivl_w = post_w.due - post_w.last_review.unwrap();
        assert_eq!(
            ivl_s, ivl_w,
            "step {idx} ({rating:?}) scheduled interval mismatch: {ivl_s} vs {ivl_w}"
        );

        // On Good/Easy, confirm the persisted interval matches desired_retention=0.80 (and differs from 0.90).
        if matches!(rating, Rating::Good | Rating::Easy) {
            let ref_80 =
                english_core::schedule(&pre_standalone, rating, post_s.last_review.unwrap(), 0.80)
                    .unwrap();
            let ref_90 =
                english_core::schedule(&pre_standalone, rating, post_s.last_review.unwrap(), 0.90)
                    .unwrap();
            assert_eq!(post_s.due, ref_80.next_due_ms);
            assert_eq!(
                post_w.due - post_w.last_review.unwrap(),
                ref_80.next_due_ms - ref_80.last_review
            );
            assert!(
                ref_80.next_due_ms > ref_90.next_due_ms,
                "0.80 retention should produce a longer interval than 0.90 default"
            );
        }
    }
}
