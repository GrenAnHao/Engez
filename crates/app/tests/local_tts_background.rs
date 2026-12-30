use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::{AiConfig, AiConfigSources};
use english_app::events::AppEvent;
use english_app::paths::AppPaths;
use english_app::state_shadowing::{ShadowingPhase, ShadowingTriggerMode};
use english_app::views::build_shell;
use english_app::{AppState, GrowthTab, NavRoute};
use english_audio::{LocalTtsFailure, SpeakOrigin, TtsEngine, TtsWorkerEvent};
use english_core::TtsMode;
use rune::{FakeSpeech, Speech, SpeechVoice, SpeechVoiceQuality, Tx};
use tempfile::tempdir;

fn new_state_with_fake(root: &std::path::Path, fake: &FakeSpeech) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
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
        s.settings.tts_state.local_tts_voices_ready
            && s.settings.tts_state.local_tts_available == Some(true)
            && s.settings.tts_state.local_tts_voices.len() == 1
    });

    state.speak_english_line("Good morning everyone.", 2);
    // Optimistic line highlight appears immediately on UI thread.
    assert_eq!(state.settings.tts_state.active_line_idx, Some(2));

    common::wait_until(&mut state, "background worker dispatched utterance", |s| {
        !fake.spoken().is_empty() && s.settings.tts_state.local_tts_is_active
    });
    assert_eq!(fake.spoken()[0].text, "Good morning everyone.");

    let word_range = fake.step_word().expect("word boundary step");
    common::wait_until(&mut state, "word boundary reflected in AppState", |s| {
        s.settings.tts_state.active_word == Some(word_range.clone())
            && s.settings.tts_state.active_line_idx == Some(2)
    });

    assert!(fake.finish_active());
    common::wait_until(&mut state, "highlight cleared after finish", |s| {
        !s.settings.tts_state.local_tts_is_active
            && s.settings.tts_state.active_line_idx.is_none()
            && s.settings.tts_state.active_word.is_none()
    });
}

#[test]
fn rapid_clicks_and_stop_use_sequence_watermark_without_late_overwrite() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "catalog ready", |s| {
        s.settings.tts_state.local_tts_voices_ready
    });

    state.speak_english_line("Sentence one.", 0);
    state.speak_english_line("Sentence two.", 1);
    state.stop_all_audio();

    assert_eq!(state.settings.tts_state.active_line_idx, None);
    assert!(!state.settings.tts_state.local_tts_is_active);
    assert!(!state.settings.tts_fallback_allowed);

    // Late online fallback after stop_all_audio must NOT start local playback.
    let spoken_after_stop = fake.spoken().len();
    state
        .event_tx
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::TtsFallbackLocal {
                text: "Late fallback after stop".to_owned(),
                reason: "在线请求超时".to_owned(),
                line_idx: Some(5),
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(state.settings.tts_state.active_line_idx, None);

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
    assert_eq!(state.settings.tts_state.active_line_idx, None);
    assert!(!state.settings.tts_state.local_tts_is_active);
    assert_eq!(
        state.settings.tts_state.notice.as_deref(),
        Some("在线请求超时")
    );

    // New speak intent after stop succeeds and updates highlights normally.
    state.speak_english_line("Fresh sentence.", 4);
    common::wait_until(&mut state, "fresh sentence spoken", |s| {
        fake.spoken().iter().any(|u| u.text == "Fresh sentence.")
            && s.settings.tts_state.active_line_idx == Some(4)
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
    state.settings.tts_state.local_tts_voices_ready = false;
    state.settings.tts_state.local_tts_voices.clear();
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let ui = UiCtx::new(
        state.theme(),
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _el_loading = build_shell(&state, &ui);
    assert!(!state.settings.tts_state.local_tts_voices_ready);
    assert!(
        state.settings.tts_state.notice.is_none(),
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
    assert!(state.settings.tts_state.local_tts_voices_ready);
    assert_eq!(state.settings.tts_state.local_tts_voices.len(), 2);
    let _el_ready = build_shell(&state, &ui);
}

#[test]
fn phonetics_drill_rate_and_tts_rate_are_isolated_in_fake_speech() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Aria", "en-US")]);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "catalog ready", |s| {
        s.settings.tts_state.local_tts_voices_ready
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
    assert!((state.practice.listening_material_rate - 1.0).abs() < 1e-6);
}

#[test]
fn online_fallback_combines_local_unavailability_notice_asynchronously() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_available(false);
    let mut state = new_state_with_fake(dir.path(), &fake);

    common::wait_until(&mut state, "unavailable catalog detected", |s| {
        s.settings.tts_state.local_tts_voices_ready
            && s.settings.tts_state.local_tts_available == Some(false)
    });
    assert!(
        state.settings.tts_state.notice.is_none(),
        "background availability probe must not pop an unsolicited notice banner"
    );

    let online_reason = "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned();
    state.settings.tts_fallback_allowed = true;
    state
        .event_tx
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::TtsFallbackLocal {
                text: "Fallback test sentence.".to_owned(),
                reason: online_reason.clone(),
                line_idx: Some(1),
            },
        ))
        .unwrap();
    state.drain_events();

    // Immediately displays online fallback reason and activates 10m cooldown.
    assert!(state.settings.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert!(
        state
            .settings
            .tts_state
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("（404）")),
        "expected immediate online reason, got {:?}",
        state.settings.tts_state.notice
    );

    // Asynchronously upgrades notice once worker reports local TTS is also unavailable.
    common::wait_until(
        &mut state,
        "combined online+local unavailable notice",
        |s| {
            s.settings
                .tts_state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("（404）") && n.contains("本地语音引擎当前也不可用"))
        },
    );
    assert!(state.settings.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert_eq!(state.settings.tts_state.active_line_idx, None);
}

#[test]
fn shadowing_ab_compare_and_after_ref_wait_for_local_tts_completion_across_poll() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-aria", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    let mut state = new_state_with_fake(dir.path(), &fake);
    common::wait_until(&mut state, "catalog ready", |s| {
        s.settings.tts_state.local_tts_voices_ready
            && s.settings.tts_state.local_tts_available == Some(true)
    });

    // Prepare shadowing target + dummy user recording path for A/B compare in local TTS mode.
    let fake_rec = dir.path().join("user_rec.wav");
    std::fs::write(&fake_rec, b"RIFF0000WAVE").unwrap();
    state.profile.tts_mode = TtsMode::Local;
    state.practice.shadowing.target_text = "Practice makes progress every single day.".to_owned();
    state.practice.shadowing.ref_audio_path = None;
    state.practice.shadowing.last_user_audio_path = Some(fake_rec);

    // 1. A/B compare: immediately after dispatch (before worker thread replies), poll() must keep
    // ShadowingPhase::PlayingRefForAb instead of prematurely jumping to AbGap.
    state.shadowing_start_ab_compare();
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::PlayingRefForAb
    );
    assert!(
        state.settings.tts_state.local_tts_is_active,
        "speak_local_with_origin must optimistically mark local_tts_is_active = true"
    );
    let mut tx = Tx::default();
    state.poll(0.1, &mut tx);
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::PlayingRefForAb,
        "poll() before worker reply must not abort A/B reference playback"
    );

    // Once worker actually starts FakeSpeech, polling must still wait until utterance finishes.
    common::wait_until(&mut state, "A/B ref spoken", |_| {
        fake.spoken()
            .iter()
            .any(|u| u.text == "Practice makes progress every single day.")
    });
    state.poll(0.2, &mut tx);
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::PlayingRefForAb
    );

    // Completing FakeSpeech transitions to AbGap on next poll().
    assert!(fake.finish_active());
    common::wait_until(&mut state, "A/B ref finished", |s| {
        !s.settings.tts_state.local_tts_is_active
    });
    state.poll(0.3, &mut tx);
    assert!(
        matches!(state.practice.shadowing.phase, ShadowingPhase::AbGap { .. }),
        "expected AbGap after reference finishes, got {:?}",
        state.practice.shadowing.phase
    );

    // 2. AfterRef shadowing mode: immediately after shadowing_play_reference(), poll() must stay
    // in WaitingRefEndForShadow until local TTS completes.
    state.practice.shadowing.phase = ShadowingPhase::Idle;
    state.practice.shadowing.shadow_mode_enabled = true;
    state.practice.shadowing.shadow_trigger_mode = ShadowingTriggerMode::AfterRef;
    state.shadowing_play_reference();
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::WaitingRefEndForShadow
    );
    assert!(state.settings.tts_state.local_tts_is_active);
    state.poll(0.4, &mut tx);
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::WaitingRefEndForShadow,
        "poll() before worker reply must not prematurely jump to WaitingShadowDelay"
    );

    common::wait_until(&mut state, "AfterRef utterance dispatched", |s| {
        fake.spoken().len() >= 2 && s.settings.tts_state.local_tts_is_active
    });
    state.poll(0.5, &mut tx);
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::WaitingRefEndForShadow
    );

    assert!(fake.finish_active());
    common::wait_until(&mut state, "AfterRef utterance finished", |s| {
        !s.settings.tts_state.local_tts_is_active
    });
    state.poll(0.6, &mut tx);
    assert!(
        matches!(
            state.practice.shadowing.phase,
            ShadowingPhase::WaitingShadowDelay {
                mode: ShadowingTriggerMode::AfterRef,
                ..
            }
        ),
        "expected WaitingShadowDelay(AfterRef) after ref completes, got {:?}",
        state.practice.shadowing.phase
    );
}

#[test]
fn ai_config_saved_suppresses_stale_notice_without_blocking_active_playback_cleanup() {
    let dir = tempdir().unwrap();
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-aria", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    let mut state = new_state_with_fake(dir.path(), &fake);
    common::wait_until(&mut state, "catalog ready", |s| {
        s.settings.tts_state.local_tts_voices_ready
            && s.settings.tts_state.local_tts_available == Some(true)
    });

    // Start preview utterance on Settings page.
    state.speak_local_now("Preview voice sample.", 1.0, Some(2));
    common::wait_until(&mut state, "preview voice active", |s| {
        !fake.spoken().is_empty() && s.settings.tts_state.local_tts_is_active
    });
    assert_eq!(state.settings.tts_state.active_line_idx, Some(2));

    // User saves AI config while preview utterance is still playing.
    state.settings.tts_state.notice = Some("旧在线提示".to_owned());
    state
        .event_tx
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::AiConfigSaved {
                config: Box::new(AiConfig::default()),
                sources: Box::new(AiConfigSources::default()),
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(state.settings.tts_state.notice, None);

    // When the active preview finishes, its PlaybackState { is_active: false } MUST still apply.
    assert!(fake.finish_active());
    common::wait_until(&mut state, "active preview cleanup applied", |s| {
        !s.settings.tts_state.local_tts_is_active && s.settings.tts_state.active_line_idx.is_none()
    });
    assert_eq!(state.settings.tts_state.active_word, None);
    assert_eq!(state.settings.tts_state.active_sentence, None);
}
