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
    s.speaking_seed_attempted = true;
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
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::A1 && !u.payload.speaking_prompts.is_empty())
        .or_else(|| state.curriculum_units.first())
        .expect("seeded curriculum unit exists")
        .clone();
    state.start_guided_session(&unit.id);
    assert_eq!(state.route, NavRoute::GuidedSession);
    let gs = state.guided.as_ref().expect("guided session active");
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
    let (warmup_seq, _warmup_flag) = state.guided.as_mut().unwrap().recall.voice_slot.begin();
    let warmup_epoch = state.guided.as_ref().unwrap().recall.session_epoch;
    state.guided.as_mut().unwrap().recall.voice_status =
        AsyncStatus::Loading("正在识别你的英文发音...".to_owned());

    let (speaking_seq, _speaking_flag) = state.asr_guided.begin();
    state.asr_guided.cancel();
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
        let gs = state.guided.as_ref().unwrap();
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
    let (speaking_seq2, _speaking_flag2) = state.asr_guided.begin();
    state.guided.as_mut().unwrap().speaking_asr_status =
        AsyncStatus::Loading("正在转写你的开口回答...".to_owned());

    state
        .event_tx
        .send(AppEvent::RecallVoiceTranscribeFailed {
            host: RecallHost::GuidedWarmup,
            session_epoch: warmup_epoch,
            seq: warmup_seq,
            card_id: c1.id,
            message: "warmup whisper failed".to_owned(),
            retryable: true,
        })
        .unwrap();
    state.drain_events();

    {
        let gs = state.guided.as_ref().unwrap();
        assert!(
            state.asr_guided.is_active(speaking_seq2),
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

    let (old_seq, _f) = state.guided.as_mut().unwrap().recall.voice_slot.begin();
    state.guided.as_mut().unwrap().recall.voice_slot.cancel();
    state.guided.as_mut().unwrap().recall.voice_audio_path = Some(active_wav.clone());
    state.guided.as_mut().unwrap().recall.voice_status =
        AsyncStatus::Loading("正在识别你的英文发音...".to_owned());

    state
        .event_tx
        .send(AppEvent::RecallVoiceTranscribed {
            host: RecallHost::GuidedWarmup,
            session_epoch: warmup_epoch,
            seq: old_seq,
            card_id: c1.id,
            audio_path: stale_wav.clone(),
            transcript: "bridge".to_owned(),
        })
        .unwrap();
    state.drain_events();

    assert_eq!(
        state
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
        state.guided.as_ref().unwrap().recall.is_recording,
        "warmup recall.is_recording must be true while warmup is recording"
    );
    assert!(
        state.guided.as_ref().unwrap().recall.recording_elapsed_ms > 0,
        "warmup recall.recording_elapsed_ms must advance during poll"
    );
    assert!(
        !state.speaking_is_recording,
        "warmup recording must NOT set AppState.speaking_is_recording"
    );
    assert_eq!(
        state.speaking_recording_elapsed_ms, 0,
        "warmup recording must NOT leak elapsed_ms into speaking_recording_elapsed_ms"
    );

    let stopped = state.guided_warmup_stop_recording().unwrap();
    assert_eq!(stopped, warmup_wav);
    assert_eq!(state.recording_owner, None);
    assert!(!state.guided.as_ref().unwrap().recall.is_recording);
    assert_eq!(
        state.guided.as_ref().unwrap().recall.recording_elapsed_ms,
        0
    );

    // 2. Advance to GuidedStep::UnitSpeaking and verify no warmup recording flag/elapsed leaked.
    while state.guided.as_ref().and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitSpeaking)
    {
        state.guided_next_step();
    }
    assert!(!state.speaking_is_recording);
    assert_eq!(state.speaking_recording_elapsed_ms, 0);
    assert!(!state.guided.as_ref().unwrap().recall.is_recording);
    assert_eq!(
        state.guided.as_ref().unwrap().recall.recording_elapsed_ms,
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
    assert!(state.speaking_is_recording);
    assert!(state.speaking_recording_elapsed_ms > 0);
    assert!(
        !state.guided.as_ref().unwrap().recall.is_recording,
        "guided speaking recording must NOT leak into warmup recall.is_recording"
    );
    assert_eq!(
        state.guided.as_ref().unwrap().recall.recording_elapsed_ms,
        0,
        "guided speaking recording must NOT leak into warmup recall.recording_elapsed_ms"
    );

    let stopped_speaking = state.guided_speaking_stop_recording().unwrap();
    assert_eq!(stopped_speaking, speaking_wav);
    assert_eq!(state.recording_owner, None);
    assert!(!state.speaking_is_recording);
    assert_eq!(state.speaking_recording_elapsed_ms, 0);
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
    state.guided.as_mut().unwrap().recall.input_edit = TextEdit::new("voyag");
    state.guided_warmup_submit_typing();
    {
        let gs = state.guided.as_ref().unwrap();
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
        let gs = state.guided.as_ref().unwrap();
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
            s.guided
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
        let gs = state.guided.as_ref().unwrap();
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
        s.guided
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
    assert_eq!(state.guided.as_ref().unwrap().recall.done, 1);
    assert_eq!(state.guided.as_ref().unwrap().recall.queue[0].id, c2.id);

    // Post-warmup progression guard: if the last card advances optimistically to UnitListenRead
    // and the learner manually advances further BEFORE a late failure arrives, do NOT yank them
    // back to WarmupReview.
    state.guided_rate_warmup_card_with_persist(Rating::Good, |_| {
        std::thread::sleep(Duration::from_millis(60));
        Err("late last-card persist failure".to_owned())
    });
    assert_eq!(
        state.guided.as_ref().unwrap().session.current_step(),
        Some(&GuidedStep::UnitListenRead)
    );
    state.guided_next_step();
    let step_after_user_advance = state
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
            s.guided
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

    assert!(state.mistakes.is_empty());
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
        s.guided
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

    let gs = state.guided.as_ref().unwrap();
    assert_eq!(gs.recall.done, 0);
    assert_eq!(gs.recall.queue.len(), 2);
    assert_eq!(gs.recall.queue[0].id, c2.id);
    assert_eq!(gs.recall.queue[1].id, c1.id);
    assert!(
        state.mistakes.is_empty(),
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
        state.review_queue.len() > 8,
        "standalone review queue must not be capped at 8 cards"
    );
    state.review_session_done = 3;
    let standalone_ids: Vec<Uuid> = state.review_queue.iter().map(|c| c.id).collect();

    // 2. Starting guided session caps warm-up at 8 cards and never clobbers standalone queue/done.
    let unit_id = state.curriculum_units[0].id.clone();
    state.start_guided_session(&unit_id);
    let gs = state.guided.as_ref().expect("guided session active");
    assert_eq!(gs.recall.queue.len(), 8);
    assert_eq!(
        state.review_queue.iter().map(|c| c.id).collect::<Vec<_>>(),
        standalone_ids,
        "starting guided warm-up must not overwrite standalone review queue"
    );
    assert_eq!(
        state.review_session_done, 3,
        "starting guided warm-up must not reset standalone review_session_done"
    );
}
