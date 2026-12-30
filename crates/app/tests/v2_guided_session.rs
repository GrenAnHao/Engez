use super::common;

use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::state_v2::shuffled_exercise_options;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{
    Card, CardType, CefrLevel, ExerciseKind, GuidedStep, Item, ItemKind, LearnerGoal,
    LearnerProfile, ListeningCardFront, Rating, UnitStage, WarmupDrillKind, WarmupEvalOutcome,
    WarmupModePreference, build_typing_hint,
};
use rune::FakeMicrophone;
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn guided_session_completes_day1_a1_and_b1_with_warmup_and_unlocks_next() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    common::refresh_and_wait(&mut state);

    // 1. Day-1 A1 learner with 0 due cards: WarmupReview is skipped gracefully.
    state.onboarding.selected_goals = vec![LearnerGoal::Daily];
    state.onboarding.selected_cefr = CefrLevel::A1;
    common::complete_onboarding_and_wait(&mut state);

    let first_a1 = state.recommended_unit().unwrap().clone();
    assert_eq!(first_a1.cefr, CefrLevel::A1);

    state.start_guided_session(&first_a1.id);
    assert_eq!(state.route, NavRoute::GuidedSession);
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert!(!gs.session.steps.contains(&GuidedStep::WarmupReview));
        assert_eq!(gs.session.current_step(), Some(&GuidedStep::UnitListenRead));
    }

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);

    // Step through the full A1 session and submit exercise answers.
    while let Some(step) = state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        .cloned()
    {
        if step == GuidedStep::Summary {
            break;
        }
        if step == GuidedStep::UnitDrill {
            let exs = state
                .curriculum
                .guided
                .as_ref()
                .unwrap()
                .unit
                .payload
                .exercises
                .clone();
            for ex in exs {
                let ans = match ex.kind {
                    ExerciseKind::MultipleChoice => ex.answer,
                    _ => ex.answer,
                };
                state.guided_check_exercise(&ex.id, ans);
            }
        }
        let _ = build_shell(&state, &ui);
        state.guided_next_step();
        state.drain_events();
    }

    let first_a1_id = first_a1.id.clone();
    common::wait_until(
        &mut state,
        "A1 unit Completed persisted in memory and SQLite",
        |s| {
            let mem_ok = s
                .curriculum
                .unit_progress
                .get(&first_a1_id)
                .is_some_and(|p| p.stage == UnitStage::Completed && p.best_score == Some(100));
            let db_ok = s
                .storage
                .lock()
                .unwrap()
                .list_unit_progress()
                .unwrap()
                .into_iter()
                .any(|p| {
                    p.unit_id == first_a1_id
                        && p.stage == UnitStage::Completed
                        && p.best_score == Some(100)
                });
            mem_ok && db_ok
        },
    );
    let prog = state.curriculum.unit_progress.get(&first_a1.id).unwrap();
    assert_eq!(prog.stage, UnitStage::Completed);
    assert_eq!(prog.best_score, Some(100));

    let next_a1 = state.recommended_unit().unwrap().clone();
    assert_ne!(next_a1.id, first_a1.id, "completing unit must unlock next");
    state.exit_guided_session();
    assert_eq!(state.route, NavRoute::Learn);

    // 2. B1 learner WITH a due card: WarmupReview is included and rates through FSRS.
    let now_ms = Utc::now().timestamp_millis();
    {
        let st = state.storage.lock().unwrap();
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Word,
            text: "anchor".to_owned(),
            translation: Some("锚点".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 10_000,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Word,
            front: "anchor".to_owned(),
            back: "锚点".to_owned(),
            due: now_ms - 1_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 10_000,
        };
        st.insert_item(&item).unwrap();
        st.insert_card(&card).unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::B1,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut state);
    assert_eq!(state.profile.cefr_level, CefrLevel::B1);

    let b1_unit = state.recommended_unit().unwrap().clone();
    assert_eq!(b1_unit.cefr, CefrLevel::B1);
    state.start_guided_session(&b1_unit.id);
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
    state.guided_rate_warmup_card(Rating::Good);
    common::wait_until(&mut state, "warmup rating review persisted", |s| {
        !s.reviews.is_empty()
            && !s
                .storage
                .lock()
                .unwrap()
                .list_all_reviews()
                .unwrap()
                .is_empty()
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
}

#[test]
fn guided_warmup_supports_choice_typing_and_voice_modes_with_fsrs() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    let now_ms = Utc::now().timestamp_millis();
    let word_item_id = Uuid::new_v4();
    let word_card_id = Uuid::new_v4();
    let sent_item_id = Uuid::new_v4();
    let sent_card_id = Uuid::new_v4();
    let listen_item_id = Uuid::new_v4();
    let listen_card_id = Uuid::new_v4();

    let listening_front = ListeningCardFront {
        material_id: Uuid::new_v4(),
        segment_id: None,
        audio_path: String::new(),
        start_ms: 0,
        end_ms: 0,
    }
    .to_json()
    .unwrap();

    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();

        st.insert_item(&Item {
            id: word_item_id,
            kind: ItemKind::Word,
            text: "yesterday".to_owned(),
            translation: Some("昨天".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 30_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: word_card_id,
            item_id: word_item_id,
            card_type: CardType::Word,
            front: "yesterday".to_owned(),
            back: "昨天".to_owned(),
            due: now_ms - 30_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 30_000,
        })
        .unwrap();

        st.insert_item(&Item {
            id: sent_item_id,
            kind: ItemKind::Sentence,
            text: "I would like a coffee.".to_owned(),
            translation: Some("我想要一杯咖啡。".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 20_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: sent_card_id,
            item_id: sent_item_id,
            card_type: CardType::Sentence,
            front: "我想要一杯咖啡。".to_owned(),
            back: "I would like a coffee.".to_owned(),
            due: now_ms - 20_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 20_000,
        })
        .unwrap();

        st.insert_item(&Item {
            id: listen_item_id,
            kind: ItemKind::ListeningClip,
            text: "Can I have the menu please?".to_owned(),
            translation: Some("请给我菜单好吗？".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 10_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: listen_card_id,
            item_id: listen_item_id,
            card_type: CardType::Listening,
            front: listening_front,
            back: "Can I have the menu please?".to_owned(),
            due: now_ms - 10_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 10_000,
        })
        .unwrap();
    }

    common::refresh_and_wait(&mut state);

    let unit = state.recommended_unit().unwrap().clone();
    state.start_guided_session(&unit.id);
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
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().recall.queue.len(),
        3
    );

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    // 1. Auto mode selects Choice for card 0 (Word).
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        let ch = gs.recall.challenge.as_ref().unwrap();
        assert_eq!(ch.drill_kind, WarmupDrillKind::Choice);
        let choice = ch.choice.as_ref().unwrap();
        assert_eq!(choice.options.len(), 4);
        let unique: std::collections::HashSet<_> = choice.options.iter().collect();
        assert_eq!(unique.len(), 4);
        assert_eq!(choice.options[choice.correct_index], "昨天");
    }
    let _ = build_shell(&state, &ui);

    // Wrong choice -> retry -> right choice.
    let (wrong_idx, correct_idx) = {
        let ch = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .challenge
            .as_ref()
            .unwrap();
        let choice = ch.choice.as_ref().unwrap();
        (
            (choice.correct_index + 1) % choice.options.len(),
            choice.correct_index,
        )
    };
    state.guided_warmup_choose_option(wrong_idx);
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Incorrect { .. })
    ));
    let _ = build_shell(&state, &ui);

    state.guided_warmup_retry_current();
    state.guided_warmup_choose_option(correct_idx);
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // 2. Typing mode: progressive hints, wrong diff, retry, correct spelling.
    state.guided_set_warmup_mode(WarmupModePreference::Typing);
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .challenge
            .as_ref()
            .unwrap()
            .drill_kind,
        WarmupDrillKind::Typing
    );
    let _ = build_shell(&state, &ui);

    state.guided_warmup_request_hint();
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().recall.hint_level,
        1
    );
    assert_eq!(
        build_typing_hint("yesterday", 1),
        "y________（共 9 个字母）"
    );
    state.guided_warmup_request_hint();
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().recall.hint_level,
        2
    );
    assert_eq!(build_typing_hint("yesterday", 2), "yest____y");

    state.curriculum.guided.as_mut().unwrap().recall.input_edit = rune::TextEdit::new("yesteray");
    state.guided_warmup_submit_typing();
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Incorrect { diff: Some(_), .. })
    ));
    let _ = build_shell(&state, &ui);

    state.guided_warmup_retry_current();
    state.curriculum.guided.as_mut().unwrap().recall.input_edit = rune::TextEdit::new("Yesterday");
    state.guided_warmup_submit_typing();
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // 3. Voice mode: offline FakeMicrophone recording + ASR transcript checks.
    state.guided_set_warmup_mode(WarmupModePreference::Voice);
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .challenge
            .as_ref()
            .unwrap()
            .drill_kind,
        WarmupDrillKind::Voice
    );
    let _ = build_shell(&state, &ui);

    let rec_path = state
        .guided_warmup_start_recording_with_fake(FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    for step in 1..=10 {
        let t = step as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    let stopped = state.guided_warmup_stop_recording().unwrap();
    assert_eq!(stopped, rec_path);
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::VoiceSelfCheck)
    ));
    let _ = build_shell(&state, &ui);

    // Simulate ASR transcript mismatch & match on the active card.
    state.apply_warmup_voice_transcript(word_card_id, rec_path.clone(), "tomorrow".to_owned());
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Incorrect { .. })
    ));
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.voice_status,
        AsyncStatus::Ready(ref t) if t == "tomorrow"
    ));
    state.apply_warmup_voice_transcript(word_card_id, rec_path, "Uh, yesterday.".to_owned());
    assert!(matches!(
        state.curriculum.guided.as_ref().unwrap().recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // Rate card 0 (Word) and verify FSRS review persisted with elapsed_ms.
    state.guided_rate_warmup_card(Rating::Good);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        state.drain_events();
        let reviews = state.storage.lock().unwrap().list_all_reviews().unwrap();
        if reviews.iter().any(|r| r.card_id == word_card_id) {
            let rev = reviews.iter().find(|r| r.card_id == word_card_id).unwrap();
            assert!(rev.elapsed_ms.is_some());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for FSRS review persistence"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // Advance past Sentence card (card 1) to Listening card (card 2).
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .queue
            .first()
            .unwrap()
            .id,
        sent_card_id
    );
    state.guided_rate_warmup_card(Rating::Easy);

    // 4. Listening card never leaks raw JSON in Choice or Typing mode.
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .queue
            .first()
            .unwrap()
            .id,
        listen_card_id
    );
    state.guided_set_warmup_mode(WarmupModePreference::Choice);
    {
        let ch = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .challenge
            .as_ref()
            .unwrap();
        assert!(!ch.meta.english_target.contains('{'));
        assert!(!ch.meta.meaning_zh.contains('{'));
        let choice = ch.choice.as_ref().unwrap();
        assert!(!choice.prompt_text.contains('{'));
        assert!(choice.options.iter().all(|o| !o.contains('{')));
    }
    let _ = build_shell(&state, &ui);

    state.guided_set_warmup_mode(WarmupModePreference::Typing);
    {
        let ch = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .challenge
            .as_ref()
            .unwrap();
        assert!(!ch.meta.english_target.contains('{'));
        assert!(!ch.meta.meaning_zh.contains('{'));
    }
    let _ = build_shell(&state, &ui);
}

#[test]
fn guided_drill_wavy_underlines_word_order_tiles_and_cloze_matching() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    let now_ms = Utc::now().timestamp_millis();
    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut state);

    // Start the first A1 unit ("a1-cafe-order"), which has MultipleChoice (0), Cloze (1), WordOrder (2).
    let cafe_unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.payload.exercises.iter().any(|e| e.id == "a1-c-3"))
        .unwrap()
        .clone();
    state.start_guided_session(&cafe_unit.id);

    // Jump to UnitDrill.
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitDrill)
    {
        state.guided_next_step();
    }

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    // 1. WordOrder exercise ("a1-c-3": "Thank you for your help.")
    let wo_idx = cafe_unit
        .payload
        .exercises
        .iter()
        .position(|e| e.id == "a1-c-3")
        .unwrap();
    let wo_ex = cafe_unit.payload.exercises[wo_idx].clone();
    state.guided_drill_switch_index(wo_idx);

    let shuffled = shuffled_exercise_options(&wo_ex);
    assert_eq!(shuffled.len(), wo_ex.options.len());
    assert_ne!(
        shuffled, wo_ex.options,
        "word order tiles should be shuffled"
    );

    // Typo on duplicate "you" underlines ONLY the second "you" (bytes 15..18).
    let bad_attempt = "thank you, for you help";
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .exercise_input_edit = rune::TextEdit::new(bad_attempt);
    state.guided_check_exercise("a1-c-3", bad_attempt.to_owned());
    {
        let res = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-3")
            .unwrap();
        assert!(!res.passed);
        let diff = res.diff.as_ref().unwrap();
        assert_eq!(diff.wrong_actual_ranges, vec![15..18]);
        assert_eq!(&bad_attempt[15..18], "you");
        assert_eq!(diff.missing_expected_ranges, vec![14..18]);
    }
    let _ = build_shell(&state, &ui);

    // Manual override marks passed while keeping diff info.
    state.guided_accept_exercise_override("a1-c-3");
    {
        let res = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-3")
            .unwrap();
        assert!(res.passed);
        assert!(res.accepted_override);
    }
    let _ = build_shell(&state, &ui);

    // Ignoring case, comma, and missing period passes cleanly.
    state.guided_check_exercise("a1-c-3", "thank you, for your help".to_owned());
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-3")
            .unwrap()
            .passed
    );

    // Picking, undoing, and clearing word tiles assembles cleanly.
    state.guided_drill_clear_word_tiles();
    state.guided_drill_pick_word_tile(0, shuffled[0].clone());
    state.guided_drill_pick_word_tile(1, shuffled[1].clone());
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_input_edit
            .text,
        format!("{} {}", shuffled[0], shuffled[1])
    );
    state.guided_drill_pop_word_tile();
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_input_edit
            .text,
        shuffled[0]
    );
    state.guided_drill_clear_word_tiles();
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_input_edit
            .text
            .is_empty()
    );
    let _ = build_shell(&state, &ui);

    // 2. Cloze exercise ("a1-c-2": "coffee" or full sentence "Hi, a small hot coffee, please.")
    let cloze_idx = cafe_unit
        .payload
        .exercises
        .iter()
        .position(|e| e.id == "a1-c-2")
        .unwrap();
    state.guided_drill_switch_index(cloze_idx);

    state.guided_check_exercise("a1-c-2", "coffee".to_owned());
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-2")
            .unwrap()
            .passed
    );

    state.guided_check_exercise("a1-c-2", "Hi, a small hot coffee, please.".to_owned());
    {
        let res = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-2")
            .unwrap();
        assert!(res.passed);
        assert_eq!(res.target_used, "Hi, a small hot coffee, please.");
    }

    let cloze_typo = "Hi, a small hot cofee, please.";
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .exercise_input_edit = rune::TextEdit::new(cloze_typo);
    state.guided_check_exercise("a1-c-2", cloze_typo.to_owned());
    {
        let res = state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-2")
            .unwrap();
        assert!(!res.passed);
        let diff = res.diff.as_ref().unwrap();
        assert_eq!(diff.wrong_actual_ranges.len(), 1);
        assert_eq!(&cloze_typo[diff.wrong_actual_ranges[0].clone()], "cofee");
    }
    let _ = build_shell(&state, &ui);

    state.guided_drill_select_cloze_option("a1-c-2", "coffee".to_owned());
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .exercise_results
            .get("a1-c-2")
            .unwrap()
            .passed
    );
    let _ = build_shell(&state, &ui);
}

#[test]
fn again_requeues_in_warmup_and_review_and_a2_drill_indices_score_properly() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    let now_ms = Utc::now().timestamp_millis();

    let c1_item = Uuid::new_v4();
    let c1_id = Uuid::new_v4();
    let c2_item = Uuid::new_v4();
    let c2_id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A2,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();
        // Use a word present in the 29k ECDICT lexicon but not the 510 core lexicon.
        for (iid, cid, word, meaning, offset) in [
            (c1_item, c1_id, "algorithm", "算法", 20_000),
            (c2_item, c2_id, "coffee", "咖啡", 10_000),
        ] {
            st.insert_item(&Item {
                id: iid,
                kind: ItemKind::Word,
                text: word.to_owned(),
                translation: Some(meaning.to_owned()),
                note: None,
                source_material_id: None,
                source_segment_id: None,
                tags: None,
                created_at: now_ms - offset,
            })
            .unwrap();
            st.insert_card(&Card {
                id: cid,
                item_id: iid,
                card_type: CardType::Word,
                front: word.to_owned(),
                back: meaning.to_owned(),
                due: now_ms - offset,
                stability: 0.0,
                difficulty: 0.0,
                reps: 0,
                lapses: 0,
                last_review: None,
                created_at: now_ms - offset,
            })
            .unwrap();
        }
    }
    common::refresh_and_wait(&mut state);

    // 1. A2 unit filters out Dictation via active_drill_indices() and enriches 29k phonetic.
    let a2_unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.slug == "a2-morning-habit")
        .unwrap()
        .clone();
    assert!(a2_unit.payload.exercises.len() >= 4);
    let expected_non_dictation = a2_unit
        .payload
        .exercises
        .iter()
        .filter(|e| e.kind != ExerciseKind::Dictation)
        .count();
    state.start_guided_session(&a2_unit.id);
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        let active = gs.active_drill_indices();
        assert_eq!(active.len(), expected_non_dictation);
        assert!(
            active.len() < a2_unit.payload.exercises.len(),
            "A2 should exclude dictation exercise"
        );
        assert!(
            active
                .iter()
                .all(|&i| a2_unit.payload.exercises[i].kind != ExerciseKind::Dictation)
        );
        let ch = gs.recall.challenge.as_ref().unwrap();
        assert_eq!(ch.meta.english_target, "algorithm");
        assert!(
            ch.meta.phonetic.is_some(),
            "expected extended 29k lexicon phonetic enrichment for 'algorithm'"
        );
    }

    // 2. Rating Again in warmup requeues c1 to the tail and does not increment recall.done.
    state.guided_rate_warmup_card(Rating::Again);
    {
        let gs = state.curriculum.guided.as_ref().unwrap();
        assert_eq!(gs.recall.done, 0);
        assert_eq!(gs.recall.queue.len(), 2);
        assert_eq!(gs.recall.queue[0].id, c2_id);
        assert_eq!(gs.recall.queue[1].id, c1_id);
        assert_eq!(gs.session.current_step(), Some(&GuidedStep::WarmupReview));
    }
    state.guided_rate_warmup_card(Rating::Good);
    // Wait for c1's in-flight Again persistence to settle before rating c1 again.
    common::wait_until(&mut state, "c1 Again rating settles", |s| {
        s.curriculum
            .guided
            .as_ref()
            .is_some_and(|gs| !gs.recall.is_card_rating_pending(c1_id))
    });
    state.guided_rate_warmup_card(Rating::Good);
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
    assert_eq!(state.curriculum.guided.as_ref().unwrap().recall.done, 2);

    // 3. Answer ONLY the 2 filtered drills and verify final_score == 100.
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitDrill)
    {
        state.guided_next_step();
    }
    let active_exs: Vec<_> = state
        .curriculum
        .guided
        .as_ref()
        .unwrap()
        .active_drill_indices()
        .into_iter()
        .map(|i| a2_unit.payload.exercises[i].clone())
        .collect();
    for ex in active_exs {
        state.guided_check_exercise(&ex.id, ex.answer);
    }
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::Summary)
    {
        state.guided_next_step();
    }
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().final_score,
        Some(100)
    );

    // 4. Standalone review queue Rating::Again requeues card to tail without bumping done count.
    let r1 = state
        .lexicon
        .cards
        .iter()
        .find(|c| c.id == c1_id)
        .unwrap()
        .clone();
    let r2 = state
        .lexicon
        .cards
        .iter()
        .find(|c| c.id == c2_id)
        .unwrap()
        .clone();
    state.set_standalone_review_queue(vec![r1, r2]);
    state.rate_current_card(Rating::Again);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while state.review.recall.queue.first().map(|c| c.id) != Some(c2_id)
        && std::time::Instant::now() < deadline
    {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(state.review.recall.done, 0);
    assert_eq!(state.review.recall.queue.len(), 2);
    assert_eq!(state.review.recall.queue[0].id, c2_id);
    assert_eq!(state.review.recall.queue[1].id, c1_id);
}

#[test]
fn standalone_review_active_recall_shortcuts_speaking_check_and_mastery_gate() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    let now_ms = Utc::now().timestamp_millis();

    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            cefr_level: CefrLevel::A1,
            onboarding_completed: true,
            updated_at: now_ms,
            ..LearnerProfile::default()
        })
        .unwrap();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: "algorithm".to_owned(),
            translation: Some("算法".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 5_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: card_id,
            item_id,
            card_type: CardType::Word,
            front: "algorithm".to_owned(),
            back: "算法".to_owned(),
            due: now_ms - 5_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms - 5_000,
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut state);

    // 1. Standalone Review Queue uses unified ActiveRecall engine (Choice -> Typing -> Voice).
    state.start_review_queue();
    assert_eq!(state.route, NavRoute::ReviewQueue);
    assert!(state.review.recall.challenge.is_some());
    assert!(
        state
            .review
            .recall
            .challenge
            .as_ref()
            .unwrap()
            .meta
            .phonetic
            .is_some()
    );

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);

    // Keyboard shortcut '1' picks option 0 in Choice mode; modifier chords are ignored.
    let mut tx = rune::Tx::default();
    let cmd_ev = rune::KeyEvent {
        key: rune::Key::Text("1".to_owned()),
        mods: rune::Mods::CTRL,
    };
    assert!(!state.handle_global_key(&cmd_ev, &mut tx));
    assert!(!state.review.recall.answer_shown);

    let pick_ev = rune::KeyEvent {
        key: rune::Key::Text("1".to_owned()),
        mods: rune::Mods::NONE,
    };
    assert!(state.handle_global_key(&pick_ev, &mut tx));
    assert!(state.review.recall.answer_shown);
    let _ = build_shell(&state, &ui);

    // Typing mode + progressive hint + submit.
    state.review_set_mode(WarmupModePreference::Typing);
    assert!(!state.review.recall.answer_shown);
    let hint_ev = rune::KeyEvent {
        key: rune::Key::Text("h".to_owned()),
        mods: rune::Mods::NONE,
    };
    assert!(state.handle_global_key(&hint_ev, &mut tx));
    assert_eq!(state.review.recall.hint_level, 1);
    state.review.recall.input_edit = rune::TextEdit::new("algorithm");
    state.review_submit_typing();
    assert!(matches!(
        state.review.recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));

    // Voice mode with FakeMicrophone + transcript check.
    state.review_set_mode(WarmupModePreference::Voice);
    let rec = state
        .review_voice_start_recording_with_fake(FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    for step in 1..=6 {
        let t = step as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    let stopped = state.review_voice_stop_recording().unwrap();
    assert_eq!(stopped, rec);
    assert!(matches!(
        state.review.recall.attempt,
        Some(WarmupEvalOutcome::VoiceSelfCheck)
    ));
    state.apply_review_voice_transcript(card_id, rec, "algorithm".to_owned());
    assert!(matches!(
        state.review.recall.attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // Rate card via FSRS and verify elapsed_ms persisted via incremental refresh.
    state.rate_current_card(Rating::Good);
    common::wait_until(&mut state, "review rating persisted", |s| {
        s.reviews.len() == 1 && s.storage.lock().unwrap().list_all_reviews().unwrap().len() == 1
    });
    let reviews = state.storage.lock().unwrap().list_all_reviews().unwrap();
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].elapsed_ms.is_some());

    // 2. Guided Step 5 offline speaking keyword check + <60% mastery gate.
    let cafe = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.slug == "a1-first-cafe")
        .unwrap()
        .clone();
    state.start_guided_session(&cafe.id);
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitSpeaking)
    {
        state.guided_next_step();
    }
    state.curriculum.guided.as_mut().unwrap().speaking_user_edit =
        rune::TextEdit::new("Hello, a small tea please, can I pay by card?");
    state.guided_speaking_check_text();
    let chk = state
        .curriculum
        .guided
        .as_ref()
        .unwrap()
        .speaking_check
        .as_ref()
        .unwrap();
    assert!(chk.passed);
    assert_eq!(chk.coverage_pct, 100);
    let _ = build_shell(&state, &ui);

    // Skip drills with 0 score -> mastery gate keeps unit InProgress (not Completed).
    state.guided_next_step();
    let cafe_id = cafe.id.clone();
    common::wait_until(&mut state, "cafe unit mastery gate persisted", |s| {
        let mem_ok = s
            .curriculum
            .unit_progress
            .get(&cafe_id)
            .is_some_and(|p| p.stage == UnitStage::InProgress && p.best_score == Some(0));
        let db_ok = s
            .storage
            .lock()
            .unwrap()
            .list_unit_progress()
            .unwrap()
            .into_iter()
            .any(|p| {
                p.unit_id == cafe_id && p.stage == UnitStage::InProgress && p.best_score == Some(0)
            });
        mem_ok && db_ok
    });
    assert_eq!(
        state.curriculum.guided.as_ref().unwrap().final_score,
        Some(0)
    );
    let prog = state.curriculum.unit_progress.get(&cafe.id).unwrap();
    assert_eq!(prog.stage, UnitStage::InProgress);
    assert_eq!(prog.best_score, Some(0));
    assert!(prog.completed_at.is_none());
    let _ = build_shell(&state, &ui);

    // Return to drill via mastery gate action.
    state.guided_return_to_drill();
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .session
            .current_step(),
        Some(&GuidedStep::UnitDrill)
    );
}

#[test]
fn batch_enroll_unit_key_vocab_deduplicates_and_renders_in_guided_and_reader() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    let unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.slug == "a1-first-cafe")
        .unwrap()
        .clone();
    let expected_count = unit.payload.key_vocab.len();
    assert!(expected_count >= 5);

    // First batch enroll creates all key_vocab cards.
    state.add_unit_key_vocab_to_review(&unit);
    common::wait_until(&mut state, "key vocab cards enrolled", |s| {
        s.lexicon.cards.len() == expected_count
    });
    assert_eq!(state.lexicon.cards.len(), expected_count);

    // Second batch enroll creates 0 duplicate cards.
    let expected_toast = format!("{expected_count} 个核心词组均已在复习队列中");
    state.add_unit_key_vocab_to_review(&unit);
    common::wait_until(&mut state, "duplicate batch enroll toast", |s| {
        s.messages.items.iter().any(|m| {
            m.key.as_deref() == Some("unit-vocab-batch") && m.content.contains(&expected_toast)
        })
    });
    assert_eq!(state.lexicon.cards.len(), expected_count);

    // Render smoke test for Guided Step 3 & Graded Reader batch buttons.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.start_guided_session(&unit.id);
    while state
        .curriculum
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        != Some(&GuidedStep::UnitVocab)
    {
        state.guided_next_step();
    }
    let _ = build_shell(&state, &ui);

    state.practice.graded_reader_unit_id = Some(unit.id);
    state.open_practice(english_app::PracticeTab::GradedReader);
    let _ = build_shell(&state, &ui);
}
