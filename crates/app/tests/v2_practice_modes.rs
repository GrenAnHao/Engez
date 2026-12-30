use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::state::SegmentPracticeStatus;
use english_app::state_v2::{
    graded_listening_choice_options, graded_listening_cloze_mask, resolve_graded_listening_target,
};
use english_app::views::build_shell;
use english_app::{AppState, LibraryTab, NavRoute, PracticeTab};
use english_audio::TtsEngine;
use english_core::{
    Card, CardType, CefrLevel, Item, ItemKind, ListeningCardFront, ListeningDrillKind, Mistake,
    MistakeSource, WordFamiliarity,
};
use rune::{FakeSpeech, Speech, SpeechVoice};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_roleplay_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "content": serde_json::json!({
                            "reply": "Sure! Would you like it hot or iced?",
                            "translation": "好的！您要热的还是冰的？",
                            "natural_rewrite": "Could I get an oat latte, please?",
                            "issues": [{
                                "original": "I want latte",
                                "corrected": "Could I get a latte, please?",
                                "error_type": "politeness",
                                "explanation": "More natural cafe phrasing with article 'a'."
                            }],
                            "next_turn_hints": ["Hot, please.", "Iced with light ice."]
                        }).to_string()
                    }
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });
    format!("http://{addr}")
}

#[test]
fn wordbook_graded_reader_listening_and_library_flows() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us", "Aria", "en-US").is_default(true),
    ]);
    state.set_tts_engine(TtsEngine::with_speech(Speech::fake(&fake)));

    common::refresh_and_wait(&mut state);

    // 1. Wordbook: switch wordbook, mark known, add word to review (deduplicated).
    state.select_wordbook("a1-survival".to_owned());
    common::wait_until(&mut state, "wordbook batch loaded for a1-survival", |s| {
        !s.wordbook.active_wordbook_batch.is_empty()
            && s.wordbook.active_wordbook_progress.is_some()
    });
    let batch = state.wordbook.active_wordbook_batch.clone();
    assert!(!batch.is_empty());

    let w0 = batch[0].lemma.clone();
    state.mark_word_familiarity(w0.clone(), Some(w0.clone()), WordFamiliarity::Known, false);
    common::wait_until(&mut state, "w0 marked Known in memory and sqlite", |s| {
        s.wordbook
            .word_states
            .get(&w0)
            .is_some_and(|ws| ws.state == WordFamiliarity::Known)
            && s.storage
                .lock()
                .unwrap()
                .get_word_state(&w0)
                .ok()
                .flatten()
                .is_some_and(|ws| ws.state == WordFamiliarity::Known)
    });
    assert_eq!(
        state.wordbook.word_states[&w0].state,
        WordFamiliarity::Known
    );

    let w1 = batch[1].clone();
    state.add_word_to_review(
        w1.lemma.clone(),
        w1.zh_meaning.clone(),
        w1.example_en.clone(),
        Some("wordbook".to_owned()),
    );
    let w1_lemma = w1.lemma.clone();
    common::wait_until(&mut state, "first word card inserted", |st| {
        st.storage
            .lock()
            .unwrap()
            .list_cards()
            .unwrap()
            .iter()
            .any(|c| c.card_type == CardType::Word && c.front == w1_lemma)
    });
    // The second call must run its background task to completion (detected via the
    // SQLite lookup_count bump, since add_word_to_review holds the storage lock across
    // set_word_familiarity + ensure_word_card) before asserting deduplication.
    let w1_lookup_before = state
        .storage
        .lock()
        .unwrap()
        .get_word_state(&w1_lemma)
        .unwrap()
        .map(|ws| ws.lookup_count)
        .unwrap_or(0);
    state.add_word_to_review(
        w1.lemma.clone(),
        w1.zh_meaning.clone(),
        w1.example_en.clone(),
        Some("wordbook".to_owned()),
    );
    common::wait_until(
        &mut state,
        "second add_word_to_review finished without duplicate card",
        |s| {
            let st = s.storage.lock().unwrap();
            let lookup_now = st
                .get_word_state(&w1_lemma)
                .ok()
                .flatten()
                .map(|ws| ws.lookup_count)
                .unwrap_or(0);
            lookup_now > w1_lookup_before
                && st
                    .list_cards()
                    .unwrap()
                    .into_iter()
                    .filter(|c| c.card_type == CardType::Word && c.front == w1_lemma)
                    .count()
                    == 1
        },
    );
    let matching_cards = state
        .storage
        .lock()
        .unwrap()
        .list_cards()
        .unwrap()
        .into_iter()
        .filter(|c| c.card_type == CardType::Word && c.front == w1.lemma)
        .count();
    assert_eq!(matching_cards, 1, "ensure_word_card must deduplicate");

    // 2. Graded Reader: clicking inflected token ("studies") resolves base lemma offline.
    state.open_practice(PracticeTab::GradedReader);
    state.lookup_word_token(
        "studies".to_owned(),
        "She studies English every morning.".to_owned(),
        0,
        1,
    );
    common::wait_until(&mut state, "lookup popover ready", |st| {
        st.lexicon
            .reader_lookup_popover
            .as_ref()
            .and_then(|p| p.entry.as_ref())
            .map(|e| e.lemma == "study")
            .unwrap_or(false)
    });
    let pop = state.lexicon.reader_lookup_popover.as_ref().unwrap();
    assert_eq!(pop.entry.as_ref().unwrap().lemma, "study");
    state.mark_word_familiarity(
        "study".to_owned(),
        Some("studies".to_owned()),
        WordFamiliarity::Learning,
        true,
    );
    common::wait_until(&mut state, "study marked Learning", |st| {
        st.wordbook
            .word_states
            .get("study")
            .map(|s| s.state == WordFamiliarity::Learning)
            .unwrap_or(false)
    });
    assert_eq!(
        state.wordbook.word_states["study"].state,
        WordFamiliarity::Learning
    );
    assert_eq!(
        state.word_familiarity_for_token("studies"),
        WordFamiliarity::Learning
    );

    // Marking base lemma updates inflected reading highlights without clicking the inflected token.
    state.mark_word_familiarity("near".to_owned(), None, WordFamiliarity::Known, true);
    common::wait_until(&mut state, "near marked Known", |st| {
        st.wordbook
            .word_states
            .get("near")
            .map(|s| s.state == WordFamiliarity::Known)
            .unwrap_or(false)
    });
    assert_eq!(
        state.word_familiarity_for_token("nearest"),
        WordFamiliarity::Known
    );

    // Guard against prefix/substring false positives ("for" must not color "forest").
    state.mark_word_familiarity("for".to_owned(), None, WordFamiliarity::Known, true);
    common::wait_until(&mut state, "for marked Known", |st| {
        st.wordbook
            .word_states
            .get("for")
            .map(|s| s.state == WordFamiliarity::Known)
            .unwrap_or(false)
    });
    assert_eq!(
        state.word_familiarity_for_token("forest"),
        WordFamiliarity::New
    );

    // 3. Graded Listening: TTS fallback plays via FakeSpeech & dictation error creates listening card.
    state.open_practice(PracticeTab::Listening);
    let unit = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::B2)
        .cloned()
        .unwrap();
    state.speak_english_line(&unit.payload.lines[0].text, 3);
    assert_eq!(state.settings.tts_state.active_line_idx, Some(3));
    common::wait_until(&mut state, "fake speech spoke line 3", |_| {
        !fake.spoken().is_empty()
    });

    state.speak_english("word");
    assert_eq!(state.settings.tts_state.active_line_idx, None);

    let before_listen = state
        .storage
        .lock()
        .unwrap()
        .list_cards()
        .unwrap()
        .into_iter()
        .filter(|c| c.card_type == CardType::Listening)
        .count();
    state.submit_graded_listening_attempt(&unit, 0, "wrong sentence".to_owned());
    common::wait_until(&mut state, "listening dictation card created", |st| {
        st.storage
            .lock()
            .unwrap()
            .list_cards()
            .unwrap()
            .into_iter()
            .filter(|c| c.card_type == CardType::Listening)
            .count()
            == before_listen + 1
    });
    let after_listen = state
        .storage
        .lock()
        .unwrap()
        .list_cards()
        .unwrap()
        .into_iter()
        .filter(|c| c.card_type == CardType::Listening)
        .count();
    assert_eq!(after_listen, before_listen + 1);

    // Confirm graded listening dictation failure auto-captured a listening mistake,
    // then resolve it so the library resolution test below isolates m1 and m2.
    common::wait_until(&mut state, "auto-captured listening mistake", |st| {
        st.mistakes
            .items
            .iter()
            .any(|m| !m.resolved && m.source == Some(MistakeSource::Listening))
    });
    {
        let st = state.storage.lock().unwrap();
        for existing in st.unresolved_mistakes().unwrap() {
            st.resolve_mistake(existing.id).unwrap();
        }
    }

    // 4. Unified Library: resolve mistake and launch targeted mistake drill queue.
    let m1 = Mistake {
        id: Uuid::new_v4(),
        original: "he go home".to_owned(),
        corrected: "he goes home".to_owned(),
        error_type: Some("grammar".to_owned()),
        source: Some(MistakeSource::Speaking),
        material_id: None,
        created_at: 100,
        resolved: false,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 100,
    };
    let m2 = Mistake {
        id: Uuid::new_v4(),
        original: "make a discuss".to_owned(),
        corrected: "have a discussion".to_owned(),
        error_type: Some("collocation".to_owned()),
        source: Some(MistakeSource::Speaking),
        material_id: None,
        created_at: 101,
        resolved: false,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 101,
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_mistake(&m1).unwrap();
        st.insert_mistake(&m2).unwrap();
    }
    state.refresh_all();
    common::wait_until(&mut state, "m1 and m2 loaded into state", |st| {
        st.mistakes
            .items
            .iter()
            .any(|m| m.id == m1.id && !m.resolved)
            && st
                .mistakes
                .items
                .iter()
                .any(|m| m.id == m2.id && !m.resolved)
            && st.mistakes.items.iter().filter(|m| !m.resolved).count() == 2
    });

    state.open_library(LibraryTab::Mistakes);
    state.resolve_mistake(m1.id);
    common::wait_until(&mut state, "mistake m1 resolved", |st| {
        st.mistakes
            .items
            .iter()
            .any(|m| m.id == m1.id && m.resolved)
            && st
                .mistakes
                .items
                .iter()
                .any(|m| m.id == m2.id && !m.resolved)
            && st.mistakes.items.iter().filter(|m| !m.resolved).count() == 1
    });
    assert_eq!(
        state.mistakes.items.iter().filter(|m| !m.resolved).count(),
        1
    );

    state.launch_mistake_review_queue();
    common::wait_until(&mut state, "mistake review queue ready", |st| {
        st.route == NavRoute::ReviewQueue && !st.review.recall.queue.is_empty()
    });
    assert_eq!(state.route, NavRoute::ReviewQueue);
    assert_eq!(state.review.recall.queue.len(), 1);
    assert_eq!(state.review.recall.queue[0].back, "have a discussion");
}

#[test]
fn roleplay_supports_mocked_ai_multiturn_and_offline_no_key_mode() {
    // No-key offline mode.
    let dir_off = tempdir().unwrap();
    let mut off_state = AppState::new_with_paths(
        AppPaths::from_root(dir_off.path().to_path_buf()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    off_state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut off_state);

    let sc_id = off_state.roleplay.scenarios[0].id.clone();
    off_state.start_roleplay_scenario(sc_id.clone());
    let off_session_id = off_state.roleplay.session.as_ref().unwrap().id;
    common::wait_until(&mut off_state, "offline roleplay session started", |s| {
        s.roleplay
            .session
            .as_ref()
            .is_some_and(|sess| sess.id == off_session_id)
            && s.roleplay
                .dialogue_sessions
                .iter()
                .any(|d| d.id == off_session_id)
    });
    off_state.send_roleplay_turn("Hello!".to_owned());
    assert!(matches!(
        off_state.roleplay.reply_status,
        english_app::events::AsyncStatus::Error { .. }
    ));

    // Mocked AI multi-turn mode.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base_url = rt.block_on(spawn_roleplay_server());
    let dir_ai = tempdir().unwrap();
    let mut ai_state = AppState::new_with_paths(
        AppPaths::from_root(dir_ai.path().to_path_buf()),
        AiConfig {
            base_url,
            api_key: "sk-mock".to_owned(),
            timeout_secs: 5,
            ..AiConfig::default()
        },
        Rc::new(antd_rune::NoopHost),
    );
    ai_state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut ai_state);

    ai_state.start_roleplay_scenario(sc_id);
    let ai_session_id = ai_state.roleplay.session.as_ref().unwrap().id;
    common::wait_until(&mut ai_state, "mock roleplay session started", |s| {
        s.roleplay
            .session
            .as_ref()
            .is_some_and(|sess| sess.id == ai_session_id)
            && s.roleplay
                .dialogue_sessions
                .iter()
                .any(|d| d.id == ai_session_id)
            && s.roleplay.turns.len() == 1
    });
    ai_state.send_roleplay_turn("I want latte".to_owned());
    common::wait_until(&mut ai_state, "roleplay AI reply ready with 3 turns", |s| {
        s.roleplay.turns.len() == 3
            && matches!(
                s.roleplay.reply_status,
                english_app::events::AsyncStatus::Ready(_)
            )
    });
    assert_eq!(ai_state.roleplay.turns.len(), 3); // starter + user + assistant

    let reply = match &ai_state.roleplay.reply_status {
        english_app::events::AsyncStatus::Ready(r) => r.clone(),
        other => panic!("expected Ready reply, got {other:?}"),
    };
    assert_eq!(reply.issues.len(), 1);
    ai_state.save_roleplay_issue_to_mistake(reply.issues[0].clone(), true);
    common::wait_until(
        &mut ai_state,
        "roleplay mistake saved and speaking card created",
        |s| {
            s.mistakes.items.len() == 1
                && s.lexicon
                    .cards
                    .iter()
                    .any(|c| c.card_type == CardType::Speaking)
        },
    );

    assert_eq!(ai_state.mistakes.items.len(), 1);
    assert!(
        ai_state
            .lexicon
            .cards
            .iter()
            .any(|c| c.card_type == CardType::Speaking)
    );
}

#[test]
fn graded_listening_choice_shuffle_cloze_dual_match_tts_fallback_and_auto_meaning() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;

    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us", "Aria", "en-US").is_default(true),
    ]);
    state.set_tts_engine(TtsEngine::with_speech(Speech::fake(&fake)));

    common::refresh_and_wait(&mut state);

    let unit = state.curriculum.curriculum_units[0].clone();

    // 1. Listening choice options return up to 4 unique items and shuffle across lines.
    let mut non_zero_hits = 0usize;
    for idx in 0..unit.payload.lines.len() {
        let opts = graded_listening_choice_options(&unit, idx, &state.curriculum.curriculum_units);
        assert_eq!(opts.len(), 4, "expected 4 distinct choices for line {idx}");
        let uniq: std::collections::HashSet<_> = opts.iter().collect();
        assert_eq!(uniq.len(), 4);
        let correct = &unit.payload.lines[idx].translation;
        let pos = opts.iter().position(|o| o == correct).unwrap();
        if pos != 0 {
            non_zero_hits += 1;
        }
    }
    assert!(
        non_zero_hits > 0,
        "correct answer must not stay fixed at index 0"
    );

    // 2. Cloze accepts either missing word OR full sentence, flags typo, supports override.
    let line_text = unit.payload.lines[1].text.clone();
    let (masked, missing) = graded_listening_cloze_mask(&line_text);
    assert!(masked.contains("_____") && !missing.is_empty());
    assert_eq!(
        resolve_graded_listening_target(ListeningDrillKind::Cloze, &line_text, &missing),
        missing
    );
    assert_eq!(
        resolve_graded_listening_target(ListeningDrillKind::Cloze, &line_text, &line_text),
        line_text
    );

    state.practice.graded_listening.unit_id = Some(unit.id.clone());
    state.practice.graded_listening.drill_mode = ListeningDrillKind::Cloze;
    state.practice.graded_listening.active_line_idx = Some(1);
    state.submit_graded_listening_attempt(&unit, 1, missing.clone());
    assert!(matches!(
        state.practice.graded_listening.line_status.get(&1),
        Some(SegmentPracticeStatus::Passed)
    ));
    state.submit_graded_listening_attempt(&unit, 1, line_text.clone());
    assert!(matches!(
        state.practice.graded_listening.line_status.get(&1),
        Some(SegmentPracticeStatus::Passed)
    ));
    state.submit_graded_listening_attempt(&unit, 1, "zzz".to_owned());
    assert!(matches!(
        state.practice.graded_listening.line_status.get(&1),
        Some(SegmentPracticeStatus::Failed(_))
    ));
    state.accept_graded_listening_override(1);
    assert!(matches!(
        state.practice.graded_listening.line_status.get(&1),
        Some(SegmentPracticeStatus::Passed)
    ));

    // Render graded listening across Choice, Cloze, and Dictation cleanly.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Practice(PracticeTab::Listening);
    for mode in [
        ListeningDrillKind::Choice,
        ListeningDrillKind::Cloze,
        ListeningDrillKind::ShortDictation,
    ] {
        state.practice.graded_listening.drill_mode = mode;
        let _ = build_shell(&state, &ui);
    }

    // 3. Review queue Listening card with empty audio_path falls back to TTS.
    let listen_item = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::ListeningClip,
        text: "Please speak slowly.".to_owned(),
        translation: Some("请说慢一点。".to_owned()),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 100,
    };
    let listen_card = Card {
        id: Uuid::new_v4(),
        item_id: listen_item.id,
        card_type: CardType::Listening,
        front: ListeningCardFront {
            material_id: Uuid::nil(),
            segment_id: None,
            audio_path: String::new(),
            start_ms: 0,
            end_ms: 0,
        }
        .to_json()
        .unwrap(),
        back: "Please speak slowly.".to_owned(),
        due: 0,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 100,
    };
    state.set_standalone_review_queue(vec![listen_card]);
    state.play_review_listening_card().unwrap();
    common::wait_until(
        &mut state,
        "fake speech spoke listening card fallback",
        |_| {
            fake.spoken()
                .iter()
                .any(|s| s.text.contains("Please speak slowly"))
        },
    );
    state.route = NavRoute::ReviewQueue;
    let _ = build_shell(&state, &ui);

    // 4. add_word_to_review with empty meaning auto-fills Chinese meaning from 29k lexicon.
    state.add_word_to_review(
        "algorithm".to_owned(),
        String::new(),
        None,
        Some("library".to_owned()),
    );
    common::wait_until(&mut state, "algorithm card created", |st| {
        st.storage
            .lock()
            .unwrap()
            .list_cards()
            .unwrap()
            .iter()
            .any(|c| c.card_type == CardType::Word && c.front == "algorithm")
    });
    let card = state
        .storage
        .lock()
        .unwrap()
        .list_cards()
        .unwrap()
        .into_iter()
        .find(|c| c.card_type == CardType::Word && c.front == "algorithm")
        .unwrap();
    assert_ne!(card.back, "待补充释义", "expected real ECDICT meaning");
    assert!(card.back.contains("算法"), "got back={:?}", card.back);
}

#[test]
fn wordbook_quiz_first_choice_spelling_browse_and_shortcuts() {
    use english_app::wordbook_study::WordbookQuizMode;

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    state.select_wordbook("a1-survival".to_owned());
    common::wait_until(&mut state, "wordbook batch and progress loaded", |s| {
        s.wordbook
            .active_wordbook_progress
            .as_ref()
            .is_some_and(|p| p.total >= 500)
            && !s.wordbook.active_wordbook_batch.is_empty()
    });
    assert!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .unwrap()
            .total
            >= 500
    );
    assert_eq!(state.wordbook_study.mode, WordbookQuizMode::Choice);
    assert!(!state.wordbook_study.revealed);
    assert_eq!(state.wordbook_study.options.len(), 4);

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Practice(PracticeTab::Wordbook);
    let _ = build_shell(&state, &ui);

    // Wrong option marks passed=Some(false) and reveals meaning.
    let wrong_idx = (state.wordbook_study.correct_idx + 1) % 4;
    state.wordbook_choose_option(wrong_idx);
    assert!(state.wordbook_study.revealed);
    assert_eq!(state.wordbook_study.passed, Some(false));
    let _ = build_shell(&state, &ui);

    // Spelling mode verifies exact lemma match.
    let target = state.wordbook.active_wordbook_batch[0].lemma.clone();
    state.wordbook_set_mode(WordbookQuizMode::Spelling);
    assert!(!state.wordbook_study.revealed);
    state.wordbook_study.spelling_edit = rune::TextEdit::new(&target);
    state.wordbook_submit_spelling();
    assert!(state.wordbook_study.revealed);
    assert_eq!(state.wordbook_study.passed, Some(true));
    let _ = build_shell(&state, &ui);

    // Browse mode reveals immediately.
    state.wordbook_set_mode(WordbookQuizMode::Browse);
    assert!(state.wordbook_study.revealed);
    let _ = build_shell(&state, &ui);

    // Keyboard shortcut Enter in Choice mode reveals answer cleanly.
    state.wordbook_set_mode(WordbookQuizMode::Choice);
    let mut tx = rune::Tx::default();
    let enter_ev = rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::NONE,
    };
    assert!(state.handle_global_key(&enter_ev, &mut tx));
    assert!(state.wordbook_study.revealed);
}

#[test]
fn reader_popover_detects_phrase_collocations_and_guided_speaking_switches_prompts() {
    use english_app::state_v2::WordLookupState;
    use english_core::GuidedStep;

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    // 1. Reader popover detects unit & built-in collocation "pay by card".
    let cafe = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.slug == "a1-first-cafe")
        .unwrap()
        .clone();
    state.practice.graded_reader_unit_id = Some(cafe.id.clone());
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "card".to_owned(),
        context: "No, thank you. Can I pay by card?".to_owned(),
        line_idx: 3,
        tok_idx: 6,
        entry: None,
        state: None,
    });
    let hits = english_core::detect_phrases_at_token(
        "No, thank you. Can I pay by card?",
        "card",
        &cafe.payload.key_vocab,
    );
    assert!(
        hits.iter()
            .any(|p| p.phrase == "pay by card" && p.from_unit)
    );

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Practice(PracticeTab::GradedReader);
    let _ = build_shell(&state, &ui);

    // 2. Guided speaking switches between prompt 0 and prompt 1 cleanly.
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
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .unit
            .payload
            .speaking_prompts
            .len()
            >= 2
    );
    state.curriculum.guided.as_mut().unwrap().speaking_user_edit =
        rune::TextEdit::new("draft answer");
    state.guided_switch_speaking_prompt(1);
    let gs = state.curriculum.guided.as_ref().unwrap();
    assert_eq!(gs.speaking_idx, 1);
    assert!(gs.speaking_user_edit.text.is_empty());
    let _ = build_shell(&state, &ui);
}
