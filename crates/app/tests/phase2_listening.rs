use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{CardType, ListeningCardFront};
use tempfile::tempdir;

fn seed_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("assets")
        .join("seed")
}

fn write_silent_wav(path: &Path, duration_secs: u32, sample_rate: u32) {
    let num_samples = duration_secs * sample_rate;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut buf = Vec::with_capacity((44 + data_bytes) as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    std::fs::write(path, buf).unwrap();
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

#[test]
fn phase2_listening_import_dictation_and_review_card_playback() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let app_dir = tempdir().unwrap();
    let src_dir = tempdir().unwrap();
    let wav_src = src_dir.path().join("commute_2min.wav");
    // Valid 2-minute PCM WAV fixture (8 kHz mono 16-bit).
    write_silent_wav(&wav_src, 120, 8_000);
    let srt_src = seed_dir().join("sample_listening.srt");

    let paths = AppPaths::from_root(app_dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.speaking_seed_attempted = true;

    // 1. Import 2-minute audio + SRT.
    state.import_audio_and_subtitles("Commute Practice".to_owned(), wav_src, srt_src);
    wait_for_events(&mut state, 2); // ListeningImported + SnapshotLoaded
    assert_eq!(state.listening_segments.len(), 12);

    let mat = state.materials.first().unwrap().clone();
    let copied_audio = PathBuf::from(mat.audio_path.as_deref().unwrap());
    assert!(copied_audio.starts_with(&state.paths.audio_dir));
    assert!(copied_audio.is_file());

    // Selecting a material must NOT autoplay.
    state.select_listening_material(mat.id);
    assert!(!state.listening_is_playing);
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_playing());

    // Rate slider updates AudioController cleanly.
    state.set_listening_material_rate(0.75);
    assert!((state.hybrid_audio.lock().unwrap().audio().rate() - 0.75).abs() < 1e-6);

    // 2. Dictate 10 sentences (8 exact, 2 intentionally wrong).
    let segs = state.listening_segments.clone();
    let mut expected_failed = 0usize;
    for (idx, seg) in segs.iter().take(10).enumerate() {
        let attempt = if idx == 2 || idx == 7 {
            "completely wrong dictation".to_owned()
        } else {
            seg.text.clone()
        };
        state.submit_listening_dictation(seg.id, attempt);
        if idx == 2 || idx == 7 {
            expected_failed += 1;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                state.drain_events();
                let count = state
                    .cards
                    .iter()
                    .filter(|c| c.card_type == CardType::Listening)
                    .count();
                if count >= expected_failed {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }

    // Verify >= 2 listening cards created with valid ListeningCardFront JSON.
    let listen_cards: Vec<_> = state
        .cards
        .iter()
        .filter(|c| c.card_type == CardType::Listening)
        .cloned()
        .collect();
    assert_eq!(listen_cards.len(), 2);
    for c in &listen_cards {
        let front = ListeningCardFront::from_json(&c.front).unwrap();
        assert_eq!(front.material_id, mat.id);
        assert!(Path::new(&front.audio_path).starts_with(&state.paths.audio_dir));
        assert!(front.end_ms > front.start_ms);
    }

    // 3. Open Review Queue and trigger listening card playback.
    state.start_review_queue();
    assert_eq!(state.review_queue.len(), 2);
    assert_eq!(
        state.current_review.as_ref().unwrap().card_type,
        CardType::Listening
    );
    state.play_review_listening_card().unwrap();
    assert!(state.hybrid_audio.lock().unwrap().audio().is_playing());
    assert!(
        state
            .hybrid_audio
            .lock()
            .unwrap()
            .audio()
            .segment_bounds()
            .is_some()
    );

    // Render smoke check for listening & review views.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Practice(english_app::PracticeTab::MyMaterials);
    state.my_materials_tab = english_app::state::MyMaterialsTab::Listening;
    let first_failed_seg = segs[2].id;
    state.listening_dictating_segment_id = Some(first_failed_seg);
    state.listening_dictation_edit = rune::TextEdit::new("completely wrong dictation");
    assert_eq!(
        state
            .listening_dictation_last_attempt
            .get(&first_failed_seg)
            .map(String::as_str),
        Some("completely wrong dictation")
    );
    let _ = build_shell(&state, &ui);

    state.override_listening_dictation_passed(first_failed_seg);
    assert!(matches!(
        state.listening_segment_status.get(&first_failed_seg),
        Some(english_app::state::SegmentPracticeStatus::Passed)
    ));
    let _ = build_shell(&state, &ui);

    state.route = NavRoute::ReviewQueue;
    let _ = build_shell(&state, &ui);
}
