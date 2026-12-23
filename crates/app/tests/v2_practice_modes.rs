use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::{AppState, LibraryTab, NavRoute, PracticeTab};
use english_audio::TtsEngine;
use english_core::{CardType, CefrLevel, Mistake, MistakeSource, WordFamiliarity};
use rune::{FakeSpeech, Speech, SpeechVoice};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

fn wait_until(state: &mut AppState, label: &str, mut pred: impl FnMut(&AppState) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        state.drain_events();
        if pred(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    state.drain_events();
    assert!(pred(state), "timed out waiting for condition: {label}");
}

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
    state.speaking_seed_attempted = true;

    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-us", "Aria", "en-US").is_default(true)]);
    state.set_tts_engine(TtsEngine::with_speech(Speech::fake(&fake)));

    state.refresh_all();
    wait_for_events(&mut state, 1);

    // 1. Wordbook: switch wordbook, mark known, add word to review (deduplicated).
    state.select_wordbook("a1-survival".to_owned());
    wait_for_events(&mut state, 1);
    let batch = state.active_wordbook_batch.clone();
    assert!(!batch.is_empty());

    let w0 = batch[0].lemma.clone();
    state.mark_word_familiarity(w0.clone(), Some(w0.clone()), WordFamiliarity::Known, false);
    wait_for_events(&mut state, 2); // WordStateUpdated + WordbookBatchLoaded
    assert_eq!(state.word_states[&w0].state, WordFamiliarity::Known);

    let w1 = batch[1].clone();
    state.add_word_to_review(
        w1.lemma.clone(),
        w1.zh_meaning.clone(),
        w1.example_en.clone(),
        Some("wordbook".to_owned()),
    );
    let w1_lemma = w1.lemma.clone();
    wait_until(&mut state, "first word card inserted", |st| {
        st.storage
            .lock()
            .unwrap()
            .list_cards()
            .unwrap()
            .iter()
            .any(|c| c.card_type == CardType::Word && c.front == w1_lemma)
    });
    state.add_word_to_review(
        w1.lemma.clone(),
        w1.zh_meaning.clone(),
        w1.example_en.clone(),
        Some("wordbook".to_owned()),
    );
    wait_for_events(&mut state, 2);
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
    wait_until(&mut state, "lookup popover ready", |st| {
        st.reader_lookup_popover
            .as_ref()
            .and_then(|p| p.entry.as_ref())
            .map(|e| e.lemma == "study")
            .unwrap_or(false)
    });
    let pop = state.reader_lookup_popover.as_ref().unwrap();
    assert_eq!(pop.entry.as_ref().unwrap().lemma, "study");
    state.mark_word_familiarity("study".to_owned(), Some("studies".to_owned()), WordFamiliarity::Learning, true);
    wait_until(&mut state, "study marked Learning", |st| {
        st.word_states
            .get("study")
            .map(|s| s.state == WordFamiliarity::Learning)
            .unwrap_or(false)
    });
    assert_eq!(state.word_states["study"].state, WordFamiliarity::Learning);

    // 3. Graded Listening: TTS fallback plays via FakeSpeech & dictation error creates listening card.
    state.open_practice(PracticeTab::Listening);
    let unit = state
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::B2)
        .cloned()
        .unwrap();
    state.speak_english_line(&unit.payload.lines[0].text, 3);
    assert_eq!(state.tts_state.active_line_idx, Some(3));
    assert!(!fake.spoken().is_empty());

    state.speak_english("word");
    assert_eq!(state.tts_state.active_line_idx, None);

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
    wait_until(&mut state, "listening dictation card created", |st| {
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
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_mistake(&m1).unwrap();
        st.insert_mistake(&m2).unwrap();
    }
    state.refresh_all();
    wait_for_events(&mut state, 1);

    state.open_library(LibraryTab::Mistakes);
    state.resolve_mistake(m1.id);
    wait_until(&mut state, "mistake m1 resolved", |st| {
        st.mistakes.iter().filter(|m| !m.resolved).count() == 1
    });
    assert_eq!(state.mistakes.iter().filter(|m| !m.resolved).count(), 1);

    state.launch_mistake_review_queue();
    wait_until(&mut state, "mistake review queue ready", |st| {
        st.route == NavRoute::ReviewQueue && !st.review_queue.is_empty()
    });
    assert_eq!(state.route, NavRoute::ReviewQueue);
    assert_eq!(state.review_queue.len(), 1);
    assert_eq!(state.review_queue[0].back, "have a discussion");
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
    off_state.speaking_seed_attempted = true;
    off_state.refresh_all();
    wait_for_events(&mut off_state, 1);

    let sc_id = off_state.roleplay_scenarios[0].id.clone();
    off_state.start_roleplay_scenario(sc_id.clone());
    wait_for_events(&mut off_state, 1);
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
    ai_state.speaking_seed_attempted = true;
    ai_state.refresh_all();
    wait_for_events(&mut ai_state, 1);

    ai_state.start_roleplay_scenario(sc_id);
    wait_for_events(&mut ai_state, 1);
    ai_state.send_roleplay_turn("I want latte".to_owned());
    wait_for_events(&mut ai_state, 1); // RoleplayReplyReady
    assert_eq!(ai_state.roleplay.turns.len(), 3); // starter + user + assistant

    let reply = match &ai_state.roleplay.reply_status {
        english_app::events::AsyncStatus::Ready(r) => r.clone(),
        other => panic!("expected Ready reply, got {other:?}"),
    };
    assert_eq!(reply.issues.len(), 1);
    ai_state.save_roleplay_issue_to_mistake(reply.issues[0].clone(), true);
    wait_for_events(&mut ai_state, 2); // MistakesSaved + SnapshotLoaded

    assert_eq!(ai_state.mistakes.len(), 1);
    assert!(
        ai_state
            .cards
            .iter()
            .any(|c| c.card_type == CardType::Speaking)
    );
}
