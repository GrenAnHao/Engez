use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AppEvent;
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, GrowthTab, NavRoute};
use english_audio::{LocalTtsFailure, SpeakOrigin, TtsEngine, TtsWorkerEvent};
use english_core::TtsMode;
use rune::{FakeSpeech, Speech, SpeechVoice, SpeechVoiceQuality};
use tempfile::tempdir;

fn new_state_with_fake(root: &std::path::Path, fake: &FakeSpeech) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.speaking_seed_attempted = true;
    state.set_tts_engine(TtsEngine::with_speech(Speech::fake(fake)));
    common::refresh_and_wait(&mut state);
    state
}

#[test]
fn app_state_speaks_via_background_without_blocking_and_updates_boundary_highlight() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-aria", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "voice catalog populated", |s| {
        s.tts_state.local_tts_voices_ready
            && s.tts_state.local_tts_available == Some(true)
            && s.tts_state.local_tts_voices.len() == 1
    });

    state.speak_english_line("Good morning everyone.", 2);
    // Optimistic line highlight appears immediately on UI thread.
    assert_eq!(state.tts_state.active_line_idx, Some(2));

    common::wait_until(&mut state, "background worker dispatched utterance", |s| {
        !fake.spoken().is_empty() && s.tts_state.local_tts_is_active
    });
    assert_eq!(fake.spoken()[0].text, "Good morning everyone.");

    let word_range = fake.step_word().expect("word boundary step");
    common::wait_until(&mut state, "word boundary reflected in AppState", |s| {
        s.tts_state.active_word == Some(word_range.clone())
            && s.tts_state.active_line_idx == Some(2)
    });

    assert!(fake.finish_active());
    common::wait_until(&mut state, "highlight cleared after finish", |s| {
        !s.tts_state.local_tts_is_active
            && s.tts_state.active_line_idx.is_none()
            && s.tts_state.active_word.is_none()
    });
}

#[test]
fn rapid_clicks_and_stop_use_sequence_watermark_without_late_overwrite() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "catalog ready", |s| {
        s.tts_state.local_tts_voices_ready
    });

    state.speak_english_line("Sentence one.", 0);
    state.speak_english_line("Sentence two.", 1);
    state.stop_all_audio();

    assert_eq!(state.tts_state.active_line_idx, None);
    assert!(!state.tts_state.local_tts_is_active);
    assert!(!state.tts_fallback_allowed);

    // Late online fallback after stop_all_audio must NOT start local playback.
    let spoken_after_stop = fake.spoken().len();
    state
        .event_tx
        .send(AppEvent::TtsFallbackLocal {
            text: "Late fallback after stop".to_owned(),
            reason: "在线请求超时".to_owned(),
            line_idx: Some(5),
        })
        .unwrap();
    state.drain_events();
    assert_eq!(state.tts_state.active_line_idx, None);

    // Inject stale worker events with seq = 1 (older than stop's intent_seq): must be ignored.
    state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackState {
        seq: 1,
        active_line_idx: Some(1),
        active_word: Some(0..8),
        active_sentence: None,
        is_active: true,
    });
    state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
        seq: 1,
        origin: SpeakOrigin::Single,
        result: Err(LocalTtsFailure::SpeechUnavailable),
    });
    assert_eq!(state.tts_state.active_line_idx, None);
    assert!(!state.tts_state.local_tts_is_active);
    assert_eq!(state.tts_state.notice.as_deref(), Some("在线请求超时"));

    // New speak intent after stop succeeds and updates highlights normally.
    state.speak_english_line("Fresh sentence.", 4);
    common::wait_until(&mut state, "fresh sentence spoken", |s| {
        fake.spoken().iter().any(|u| u.text == "Fresh sentence.")
            && s.tts_state.active_line_idx == Some(4)
    });
    assert!(fake.spoken().len() > spoken_after_stop);
    assert!(
        !fake
            .spoken()
            .iter()
            .any(|u| u.text == "Late fallback after stop")
    );
}

#[test]
fn settings_voice_dropdown_reads_cache_and_shows_loading_before_first_catalog() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-1", "Aria", "en-US"),
        SpeechVoice::new("en-gb-1", "Libby", "en-GB"),
    ]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    // Force pre-catalog state and verify Settings renders cleanly with loading placeholder.
    state.profile.tts_mode = TtsMode::Local;
    state.tts_state.local_tts_voices_ready = false;
    state.tts_state.local_tts_voices.clear();
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let ui = UiCtx::new(
        state.theme(),
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _el_loading = build_shell(&state, &ui);
    assert!(!state.tts_state.local_tts_voices_ready);
    assert!(
        state.tts_state.notice.is_none(),
        "background catalog probe must not emit error notice banner"
    );

    // Applying CatalogUpdated flips voices_ready and populates the dropdown options.
    state.apply_local_tts_worker_event(TtsWorkerEvent::CatalogUpdated {
        available: true,
        english_voices: vec![
            SpeechVoice::new("en-us-1", "Aria", "en-US"),
            SpeechVoice::new("en-gb-1", "Libby", "en-GB"),
        ],
    });
    assert!(state.tts_state.local_tts_voices_ready);
    assert_eq!(state.tts_state.local_tts_voices.len(), 2);
    let _el_ready = build_shell(&state, &ui);
}

#[test]
fn phonetics_drill_rate_and_tts_rate_are_isolated_in_fake_speech() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Aria", "en-US")]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "catalog ready", |s| {
        s.tts_state.local_tts_voices_ready
    });

    state.set_tts_rate(1.2);
    state.set_listening_material_rate(1.0);
    state.set_phonetics_rate(0.75);
    state.start_minimal_pair_pack("cn-dental-fricative");
    state.play_current_minimal_pair_prompt();

    common::wait_until(
        &mut state,
        "phonetics drill utterance spoken at 0.75x",
        |_| {
            fake.spoken()
                .iter()
                .any(|u| (u.options.rate_value() - 0.75).abs() < 1e-4)
        },
    );

    state.speak_english("Regular lesson text.");
    common::wait_until(
        &mut state,
        "regular lesson utterance spoken at 1.2x",
        |_| {
            fake.spoken().iter().any(|u| {
                u.text == "Regular lesson text." && (u.options.rate_value() - 1.2).abs() < 1e-4
            })
        },
    );

    assert!((state.profile.tts_rate - 1.2).abs() < 1e-6);
    assert!((state.listening_material_rate - 1.0).abs() < 1e-6);
}

#[test]
fn online_fallback_combines_local_unavailability_notice_asynchronously() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_available(false);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "unavailable catalog detected", |s| {
        s.tts_state.local_tts_voices_ready && s.tts_state.local_tts_available == Some(false)
    });
    assert!(
        state.tts_state.notice.is_none(),
        "background availability probe must not pop an unsolicited notice banner"
    );

    let online_reason = "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned();
    state.tts_fallback_allowed = true;
    state
        .event_tx
        .send(AppEvent::TtsFallbackLocal {
            text: "Fallback test sentence.".to_owned(),
            reason: online_reason.clone(),
            line_idx: Some(1),
        })
        .unwrap();
    state.drain_events();

    // Immediately displays online fallback reason and activates 10m cooldown.
    assert!(state.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert!(
        state
            .tts_state
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("（404）")),
        "expected immediate online reason, got {:?}",
        state.tts_state.notice
    );

    // Asynchronously upgrades notice once worker reports local TTS is also unavailable.
    common::wait_until(
        &mut state,
        "combined online+local unavailable notice",
        |s| {
            s.tts_state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("（404）") && n.contains("本地语音引擎当前也不可用"))
        },
    );
    assert!(state.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert_eq!(state.tts_state.active_line_idx, None);
}
