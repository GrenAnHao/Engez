use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::{AppPaths, wav_duration_ms};
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::CardType;
use rune::FakeMicrophone;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut expected_total: Option<usize> = None;
    loop {
        match socket.read(&mut tmp).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if expected_total.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    let content_len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + content_len);
                }
                if let Some(total) = expected_total
                    && buf.len() >= total
                {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

async fn spawn_speaking_mock_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let req = read_http_request(&mut socket).await;
            if req.trim().is_empty() {
                continue;
            }
            let first_line = req.lines().next().unwrap_or("");
            let body = if first_line.contains("/audio/transcriptions") {
                serde_json::json!({
                    "text": "Yesterday I go to office and make a big discuss."
                })
                .to_string()
            } else {
                assert!(
                    req.contains("phoneme")
                        || req.contains("音素")
                        || req.contains("expression")
                        || req.contains("grammar"),
                    "unexpected chat request body: {req}"
                );
                serde_json::json!({
                    "choices": [{
                        "message": {
                            "content": serde_json::json!({
                                "transcript": "Yesterday I go to office and make a big discuss.",
                                "issues": [
                                    {
                                        "original": "I go to office",
                                        "corrected": "I went to the office",
                                        "error_type": "grammar",
                                        "explanation": "Use past tense 'went' for 'yesterday' and add 'the'."
                                    },
                                    {
                                        "original": "make a big discuss",
                                        "corrected": "have a long discussion",
                                        "error_type": "collocation",
                                        "explanation": "Use 'have a discussion' instead of 'make a discuss'."
                                    }
                                ],
                                "overall_comment": "Clear idea; tighten tense and collocation."
                            }).to_string()
                        }
                    }]
                })
                .to_string()
            };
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
fn phase3_speaking_recording_transcribe_correct_mistakes_and_resolve() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mock_rt = tokio::runtime::Runtime::new().unwrap();
    let base_url = mock_rt.block_on(spawn_speaking_mock_server());
    let ai_cfg = AiConfig {
        base_url,
        api_key: "sk-mock-speaking".to_owned(),
        timeout_secs: 5,
        ..AiConfig::default()
    };

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, ai_cfg, host);

    // 1. Seed speaking prompts and verify default prompt selection with zero autoplay.
    state.seed_speaking_prompts();
    common::wait_until(
        &mut state,
        "speaking prompts seeded and target selected",
        |s| {
            !s.practice.speaking_target_text.is_empty()
                && s.practice.speaking_selected_item_id.is_some()
        },
    );
    assert!(!state.practice.speaking_target_text.is_empty());
    assert!(state.practice.speaking_selected_item_id.is_some());
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_playing());

    // 2. Record 5 seconds via FakeMicrophone into <app_data_dir>/audio/<uuid>.wav.
    let expected_out = state
        .start_speaking_recording_with_fake(FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    assert!(expected_out.starts_with(&state.paths.audio_dir));
    for step in 1..=50 {
        let t = step as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    let wav_path = state.stop_speaking_recording().unwrap();
    assert_eq!(wav_path, expected_out);
    assert!(std::fs::metadata(&wav_path).unwrap().len() > 0);
    let dur_ms = wav_duration_ms(&wav_path).unwrap();
    assert!(dur_ms >= 4_500, "dur_ms={dur_ms}");

    // 3. Auto pipeline: transcribe -> correct_speaking -> insert speaking_session.
    common::wait_until(
        &mut state,
        "speaking transcript, feedback and session ready",
        |s| {
            s.practice.speaking_transcript.as_deref()
                == Some("Yesterday I go to office and make a big discuss.")
                && matches!(&s.practice.speaking_status, AsyncStatus::Ready(fb) if fb.issues.len() == 2)
                && s.practice.speaking_sessions.len() == 1
        },
    );
    assert_eq!(
        state.practice.speaking_transcript.as_deref(),
        Some("Yesterday I go to office and make a big discuss.")
    );
    assert_eq!(state.practice.speaking_sessions.len(), 1);
    let issue_count = match &state.practice.speaking_status {
        AsyncStatus::Ready(fb) => {
            let serialized = serde_json::to_string(fb).unwrap();
            assert!(!serialized.to_ascii_lowercase().contains("phoneme"));
            fb.issues.len()
        }
        other => panic!("expected ready speaking feedback, got {other:?}"),
    };
    assert_eq!(issue_count, 2);

    // 4. Save issues to mistakes + optionally create a speaking review card.
    state.practice.speaking_create_card_with_mistakes = true;
    state.save_speaking_issues_to_mistakes();
    common::wait_until(&mut state, "speaking mistakes and review card saved", |s| {
        s.mistakes.items.len() == 2
            && s.lexicon
                .cards
                .iter()
                .filter(|c| c.card_type == CardType::Speaking)
                .count()
                == 1
            && s.stats
                .unresolved_mistakes_by_error_type
                .get("grammar")
                .copied()
                == Some(1)
            && s.stats
                .unresolved_mistakes_by_error_type
                .get("collocation")
                .copied()
                == Some(1)
            && s.stats.speaking_duration_ms_today >= 4_500
    });
    assert_eq!(state.mistakes.items.len(), 2);
    assert_eq!(
        state
            .lexicon
            .cards
            .iter()
            .filter(|c| c.card_type == CardType::Speaking)
            .count(),
        1
    );
    assert_eq!(
        state
            .stats
            .unresolved_mistakes_by_error_type
            .get("grammar")
            .copied(),
        Some(1)
    );
    assert_eq!(
        state
            .stats
            .unresolved_mistakes_by_error_type
            .get("collocation")
            .copied(),
        Some(1)
    );
    assert!(
        state.stats.speaking_duration_ms_today >= 4_500,
        "speaking_duration_ms_today={}",
        state.stats.speaking_duration_ms_today
    );

    // 5. Resolve one mistake and confirm unresolved count decreases.
    let first_mistake_id = state.mistakes.items[0].id;
    state.resolve_mistake(first_mistake_id);
    common::wait_until(
        &mut state,
        "mistake resolved and unresolved count updated",
        |s| {
            s.mistakes
                .items
                .iter()
                .any(|m| m.id == first_mistake_id && m.resolved)
                && s.mistakes.items.iter().filter(|m| !m.resolved).count() == 1
        },
    );
    let unresolved_count = state.mistakes.items.iter().filter(|m| !m.resolved).count();
    assert_eq!(unresolved_count, 1);

    // 6. Render smoke check across Speaking, ReviewQueue (speaking card), Stats, and Mistakes tab.
    state.start_review_queue();
    assert_eq!(
        state.review.recall.current.as_ref().unwrap().card_type,
        CardType::Speaking
    );
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    for route in [
        NavRoute::Practice(english_app::PracticeTab::Speaking),
        NavRoute::ReviewQueue,
        NavRoute::GrowthSettings,
    ] {
        state.route = route;
        let _ = build_shell(&state, &ui);
    }
}
