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

fn wait_for_events(state: &mut AppState, expected_min: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = 0;
    while seen < expected_min && std::time::Instant::now() < deadline {
        seen += state.drain_events();
        if seen < expected_min {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert!(
        seen >= expected_min,
        "expected >= {expected_min} events, got {seen}"
    );
}

#[test]
fn guided_session_completes_day1_a1_and_b1_with_warmup_and_unlocks_next() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.speaking_seed_attempted = true;

    state.refresh_all();
    wait_for_events(&mut state, 1);

    // 1. Day-1 A1 learner with 0 due cards: WarmupReview is skipped gracefully.
    state.onboarding.selected_goals = vec![LearnerGoal::Daily];
    state.onboarding.selected_cefr = CefrLevel::A1;
    state.complete_onboarding();
    wait_for_events(&mut state, 2);

    let first_a1 = state.recommended_unit().unwrap().clone();
    assert_eq!(first_a1.cefr, CefrLevel::A1);

    state.start_guided_session(&first_a1.id);
    assert_eq!(state.route, NavRoute::GuidedSession);
    {
        let gs = state.guided.as_ref().unwrap();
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
        .guided
        .as_ref()
        .and_then(|g| g.session.current_step())
        .cloned()
    {
        if step == GuidedStep::Summary {
            break;
        }
        if step == GuidedStep::UnitDrill {
            let exs = state.guided.as_ref().unwrap().unit.payload.exercises.clone();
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
        wait_for_events(&mut state, 1); // UnitProgressSaved
    }

    let prog = state.unit_progress.get(&first_a1.id).unwrap();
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
    state.refresh_all();
    wait_for_events(&mut state, 1);

    let b1_unit = state.recommended_unit().unwrap().clone();
    assert_eq!(b1_unit.cefr, CefrLevel::B1);
    state.start_guided_session(&b1_unit.id);
    assert_eq!(
        state.guided.as_ref().unwrap().session.current_step(),
        Some(&GuidedStep::WarmupReview)
    );
    state.guided_rate_warmup_card(Rating::Good);
    wait_for_events(&mut state, 2); // UnitProgressSaved + CardRated
    assert_eq!(
        state.guided.as_ref().unwrap().session.current_step(),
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
    state.speaking_seed_attempted = true;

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

    state.refresh_all();
    wait_for_events(&mut state, 1);

    let unit = state.recommended_unit().unwrap().clone();
    state.start_guided_session(&unit.id);
    assert_eq!(
        state.guided.as_ref().unwrap().session.current_step(),
        Some(&GuidedStep::WarmupReview)
    );
    assert_eq!(state.guided.as_ref().unwrap().warmup_queue.len(), 3);

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    // 1. Auto mode selects Choice for card 0 (Word).
    {
        let gs = state.guided.as_ref().unwrap();
        let ch = gs.warmup_challenge.as_ref().unwrap();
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
            .guided
            .as_ref()
            .unwrap()
            .warmup_challenge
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
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::Incorrect { .. })
    ));
    let _ = build_shell(&state, &ui);

    state.guided_warmup_retry_current();
    state.guided_warmup_choose_option(correct_idx);
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // 2. Typing mode: progressive hints, wrong diff, retry, correct spelling.
    state.guided_set_warmup_mode(WarmupModePreference::Typing);
    assert_eq!(
        state
            .guided
            .as_ref()
            .unwrap()
            .warmup_challenge
            .as_ref()
            .unwrap()
            .drill_kind,
        WarmupDrillKind::Typing
    );
    let _ = build_shell(&state, &ui);

    state.guided_warmup_request_hint();
    assert_eq!(state.guided.as_ref().unwrap().warmup_hint_level, 1);
    assert_eq!(
        build_typing_hint("yesterday", 1),
        "y________（共 9 个字母）"
    );
    state.guided_warmup_request_hint();
    assert_eq!(state.guided.as_ref().unwrap().warmup_hint_level, 2);
    assert_eq!(build_typing_hint("yesterday", 2), "yest____y");

    state.guided.as_mut().unwrap().warmup_input_edit = rune::TextEdit::new("yesteray");
    state.guided_warmup_submit_typing();
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::Incorrect { diff: Some(_), .. })
    ));
    let _ = build_shell(&state, &ui);

    state.guided_warmup_retry_current();
    state.guided.as_mut().unwrap().warmup_input_edit = rune::TextEdit::new("Yesterday");
    state.guided_warmup_submit_typing();
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::Correct { .. })
    ));
    let _ = build_shell(&state, &ui);

    // 3. Voice mode: offline FakeMicrophone recording + ASR transcript checks.
    state.guided_set_warmup_mode(WarmupModePreference::Voice);
    assert_eq!(
        state
            .guided
            .as_ref()
            .unwrap()
            .warmup_challenge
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
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::VoiceSelfCheck)
    ));
    let _ = build_shell(&state, &ui);

    // Simulate ASR transcript mismatch & match on the active card.
    state.apply_warmup_voice_transcript(word_card_id, rec_path.clone(), "tomorrow".to_owned());
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_attempt,
        Some(WarmupEvalOutcome::Incorrect { .. })
    ));
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_voice_status,
        AsyncStatus::Ready(ref t) if t == "tomorrow"
    ));
    state.apply_warmup_voice_transcript(word_card_id, rec_path, "Uh, yesterday.".to_owned());
    assert!(matches!(
        state.guided.as_ref().unwrap().warmup_attempt,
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
        state.guided.as_ref().unwrap().warmup_queue.first().unwrap().id,
        sent_card_id
    );
    state.guided_rate_warmup_card(Rating::Easy);

    // 4. Listening card never leaks raw JSON in Choice or Typing mode.
    assert_eq!(
        state.guided.as_ref().unwrap().warmup_queue.first().unwrap().id,
        listen_card_id
    );
    state.guided_set_warmup_mode(WarmupModePreference::Choice);
    {
        let ch = state
            .guided
            .as_ref()
            .unwrap()
            .warmup_challenge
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
            .guided
            .as_ref()
            .unwrap()
            .warmup_challenge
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
    state.speaking_seed_attempted = true;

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
    state.refresh_all();
    wait_for_events(&mut state, 1);

    // Start the first A1 unit ("a1-cafe-order"), which has MultipleChoice (0), Cloze (1), WordOrder (2).
    let cafe_unit = state
        .curriculum_units
        .iter()
        .find(|u| u.payload.exercises.iter().any(|e| e.id == "a1-c-3"))
        .unwrap()
        .clone();
    state.start_guided_session(&cafe_unit.id);

    // Jump to UnitDrill.
    while state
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
    assert_ne!(shuffled, wo_ex.options, "word order tiles should be shuffled");

    // Typo on duplicate "you" underlines ONLY the second "you" (bytes 15..18).
    let bad_attempt = "thank you, for you help";
    state.guided.as_mut().unwrap().exercise_input_edit = rune::TextEdit::new(bad_attempt);
    state.guided_check_exercise("a1-c-3", bad_attempt.to_owned());
    {
        let res = state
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
        state.guided.as_ref().unwrap().exercise_input_edit.text,
        format!("{} {}", shuffled[0], shuffled[1])
    );
    state.guided_drill_pop_word_tile();
    assert_eq!(
        state.guided.as_ref().unwrap().exercise_input_edit.text,
        shuffled[0]
    );
    state.guided_drill_clear_word_tiles();
    assert!(
        state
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
    state.guided.as_mut().unwrap().exercise_input_edit = rune::TextEdit::new(cloze_typo);
    state.guided_check_exercise("a1-c-2", cloze_typo.to_owned());
    {
        let res = state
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
