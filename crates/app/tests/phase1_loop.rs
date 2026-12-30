use super::common;

use std::path::PathBuf;
use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{CardType, ItemKind, Rating};
use rune::TextEdit;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn seed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("assets")
        .join("seed")
}

async fn spawn_word_explain_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "content": "{\"word\":\"commuter\",\"phonetic\":\"/kəˈmjuːtər/\",\"meanings\":[\"通勤者\"],\"examples\":[\"commuter train\"],\"collocations\":[\"daily commuter\"]}"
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
fn phase1_reading_vocab_edit_before_save_and_review_loop() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mock_rt = tokio::runtime::Runtime::new().unwrap();
    let base_url = mock_rt.block_on(spawn_word_explain_server());
    let ai_cfg = AiConfig {
        base_url,
        api_key: "sk-mock".to_owned(),
        timeout_secs: 5,
        ..AiConfig::default()
    };

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, ai_cfg, host);
    state.practice.speaking_seed_attempted = true;

    // 1. Import ~300-word seed article.
    let article_path = seed_dir().join("sample_article.txt");
    let article_text = std::fs::read_to_string(&article_path).unwrap();
    let word_count = article_text.split_whitespace().count();
    assert!((250..=350).contains(&word_count), "word_count={word_count}");

    state.import_text_file(&article_path);
    common::wait_until(&mut state, "imported text material in state", |s| {
        s.practice.materials.len() == 1
    });
    assert_eq!(state.practice.materials.len(), 1);
    let mat_id = state.practice.materials[0].id;
    state.practice.active_material_id = Some(mat_id);

    // 2. AI explain word — MUST NOT auto-create a card before explicit edit-before-save.
    state.set_reader_selection(
        "commuter".to_owned(),
        "Clara takes the commuter train across the old iron bridge.".to_owned(),
    );
    state.request_ai_for_selection();
    common::wait_until(&mut state, "AI word explanation ready", |s| {
        matches!(s.lexicon.ai_status, AsyncStatus::Ready(_))
            && s.lexicon.draft_back_edit.text.contains("通勤者")
    });
    assert_eq!(state.storage.lock().unwrap().list_cards().unwrap().len(), 0);
    assert_eq!(state.lexicon.draft_card_type, CardType::Word);

    // Edit-before-save creates item #1 + card #1.
    state.lexicon.draft_translation_edit = TextEdit::new("通勤者（已编辑）");
    state.save_draft_as_item_and_card();
    common::wait_until(&mut state, "first draft item and card saved", |s| {
        s.lexicon.items.len() == 1 && s.lexicon.cards.len() == 1
    });
    assert_eq!(state.lexicon.cards.len(), 1);
    assert_eq!(state.lexicon.cards[0].card_type, CardType::Word);

    // Collect 4 more items & cards (2 words + 2 sentences -> 5 total).
    for (text, front, back, expected_type) in [
        ("deliberate", "deliberate", "刻意的", CardType::Word),
        ("anchors", "anchors", "锚点", CardType::Word),
        (
            "Short, deliberate habits outperform sporadic bursts of effort.",
            "简短而刻意的习惯胜过偶尔的突击。",
            "Short, deliberate habits outperform sporadic bursts of effort.",
            CardType::Sentence,
        ),
        (
            "Missing an article reveals subtle gaps between recognition and recall.",
            "漏掉冠词会暴露识别与回忆之间的细微差距。",
            "Missing an article reveals subtle gaps between recognition and recall.",
            CardType::Sentence,
        ),
    ] {
        state.set_reader_selection(text.to_owned(), text.to_owned());
        state.prepare_draft_from_selection();
        assert_eq!(state.lexicon.draft_card_type, expected_type);
        state.lexicon.draft_front_edit = TextEdit::new(front);
        state.lexicon.draft_back_edit = TextEdit::new(back);
        let expected_count = state.lexicon.items.len() + 1;
        state.save_draft_as_item_and_card();
        common::wait_until(
            &mut state,
            &format!("draft item and card #{expected_count} saved"),
            move |s| {
                s.lexicon.items.len() == expected_count && s.lexicon.cards.len() == expected_count
            },
        );
    }

    assert_eq!(state.lexicon.items.len(), 5);
    assert_eq!(state.lexicon.cards.len(), 5);

    // 3. Vocabulary filtering + annotation edit + manual card creation check.
    state.lexicon.vocab_kind_filter = Some(ItemKind::Sentence);
    assert_eq!(state.filtered_vocab_items().len(), 2);
    state.lexicon.vocab_kind_filter = None;
    let first_item_id = state.lexicon.items[0].id;
    state.select_vocab_item(first_item_id);
    state.lexicon.vocab_note_edit = TextEdit::new("manual note");
    state.save_selected_vocab_annotation();
    common::wait_until(&mut state, "vocab annotation persisted to sqlite", |s| {
        s.storage
            .lock()
            .unwrap()
            .list_items(None, None)
            .unwrap()
            .into_iter()
            .find(|i| i.id == first_item_id)
            .is_some_and(|i| i.note.as_deref() == Some("manual note"))
    });
    let persisted = state
        .storage
        .lock()
        .unwrap()
        .list_items(None, None)
        .unwrap()
        .into_iter()
        .find(|i| i.id == first_item_id)
        .unwrap();
    assert_eq!(persisted.note.as_deref(), Some("manual note"));

    // 4. Complete full review round across all 5 cards.
    state.start_review_queue();
    assert_eq!(state.review.recall.queue.len(), 5);
    for expected_done in 1..=5usize {
        state.review.recall.answer_shown = true;
        state.rate_current_card(Rating::Good);
        common::wait_until(
            &mut state,
            &format!("review card rated {expected_done}/5"),
            move |s| {
                s.review.recall.done == expected_done
                    && s.review.recall.queue.len() == 5 - expected_done
            },
        );
    }
    assert!(state.review.recall.current.is_none());
    assert_eq!(state.review.recall.done, 5);

    let st = state.storage.lock().unwrap();
    let updated_cards = st.list_cards().unwrap();
    let reviews = st.list_all_reviews().unwrap();
    assert_eq!(reviews.len(), 5);
    assert!(updated_cards.iter().all(|c| c.reps == 1));
    assert!(updated_cards.iter().all(|c| c.last_review.is_some()));
    drop(st);

    // 5. Manual card creation from Vocabulary Library right panel increments card count.
    state.select_vocab_item(first_item_id);
    state.lexicon.vocab_manual_card_type = CardType::Sentence;
    state.create_card_for_selected_vocab();
    common::wait_until(&mut state, "manual card count updated for item", |s| {
        s.lexicon.card_counts_by_item.get(&first_item_id).copied() == Some(2)
    });
    assert_eq!(
        state
            .lexicon
            .card_counts_by_item
            .get(&first_item_id)
            .copied(),
        Some(2)
    );

    // Render smoke test across Phase 1 routes including offline reader lookup card.
    state.set_reader_selection(
        "coffee".to_owned(),
        "I drink coffee every morning.".to_owned(),
    );
    state.lookup_selected_text_offline();
    common::wait_until(&mut state, "offline lookup popover for coffee ready", |s| {
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .and_then(|p| p.entry.as_ref())
            .is_some_and(|e| e.lemma == "coffee")
    });
    assert!(
        state
            .lexicon
            .reader_lookup_popover
            .as_ref()
            .and_then(|p| p.entry.as_ref())
            .is_some_and(|e| e.lemma == "coffee"),
        "expected offline lookup result for coffee"
    );

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    for route in [
        NavRoute::Practice(english_app::PracticeTab::MyMaterials),
        NavRoute::Library,
        NavRoute::ReviewQueue,
    ] {
        state.route = route;
        let _ = build_shell(&state, &ui);
    }
}
