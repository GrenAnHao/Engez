use super::common;

use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::state_phonetics::PhoneticsSubTab;
use english_app::state_shadowing::{ShadowingAsrStatus, ShadowingPhase, ShadowingTriggerMode};
use english_app::views::build_shell;
use english_app::views::shadowing_charts::{
    CANVAS_PITCH_POINT_BUDGET, decimate_pitch_for_plot, dual_waveform_canvas, pitch_contour_canvas,
};
use english_app::{AppState, LibraryTab, NavRoute, PracticeTab};
use english_audio::{AudioAnalysis, PitchPoint, analyze_audio_file};
use english_core::{
    CefrLevel, LexiconEntry, MistakeErrorTag, MistakeSource, Rating, RemediationDrillKind,
    ShadowingSourceKind,
};
use rune::{FakeMicrophone, Key, KeyEvent, Mods, Tx};
use tempfile::tempdir;
use uuid::Uuid;

fn new_test_state(dir: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(dir.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    state
}

fn write_wav_tone(path: &std::path::Path, sample_rate: u32, duration_secs: f32, f0: f32) {
    let n = (duration_secs * sample_rate as f32).round() as usize;
    let data_bytes = (n * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..n {
        let t = i as f32 / sample_rate as f32;
        let s = ((t * f0 * std::f32::consts::TAU).sin() * 0.4 * i16::MAX as f32) as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).unwrap();
}

#[test]
fn auto_capture_hooks_cause_tagging_and_remediation_work() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());

    // 1. Wordbook spelling error -> spelling_transposition
    state.wordbook.active_wordbook_batch = vec![LexiconEntry {
        lemma: "receive".to_owned(),
        phonetic: None,
        pos: Some("v.".to_owned()),
        zh_meaning: "收到".to_owned(),
        en_brief: None,
        cefr: Some(CefrLevel::A2),
        freq_rank: Some(500),
        example_en: None,
        example_zh: None,
        tag: None,
        exchange: None,
    }];
    state.wordbook_study.spelling_edit = rune::TextEdit::new("recieve");
    state.wordbook_submit_spelling();
    common::wait_until(&mut state, "spelling mistake captured", |s| {
        s.mistakes.items.iter().any(|m| {
            m.source == Some(MistakeSource::Spelling)
                && m.error_tag.as_deref() == Some(MistakeErrorTag::SPELLING_TRANSPOSITION)
                && m.corrected == "receive"
        })
    });

    // 2. Minimal-pair wrong choice -> pronunciation + canonical phoneme_pair_key
    state.start_minimal_pair_pack("cn-dental-fricative");
    let expected = state
        .practice
        .phonetics
        .session
        .as_ref()
        .unwrap()
        .current_question()
        .unwrap()
        .correct_choice;
    state.submit_minimal_pair_choice(1 - expected);
    common::wait_until(&mut state, "pronunciation mistake captured", |s| {
        s.mistakes
            .items
            .iter()
            .any(|m| m.source == Some(MistakeSource::Pronunciation) && m.phoneme_pair_key.is_some())
    });
    let pron_mistake = state
        .mistakes
        .items
        .iter()
        .find(|m| m.source == Some(MistakeSource::Pronunciation))
        .expect("expected pronunciation mistake")
        .clone();
    assert!(pron_mistake.phoneme_pair_key.is_some());

    // Clicking pronunciation link routes back to minimal-pair trainer.
    let pk = pron_mistake.phoneme_pair_key.unwrap();
    state.open_phonetics_from_mistake(&pk);
    assert_eq!(state.route, NavRoute::Practice(PracticeTab::Phonetics));
    assert_eq!(
        state.practice.phonetics.sub_tab,
        PhoneticsSubTab::MinimalPairs
    );

    // 3. Graded listening dictation failure + 1-click cause tagging
    let unit = state.curriculum.curriculum_units.first().cloned().unwrap();
    state.submit_graded_listening_attempt(&unit, 0, "wrong attempt".to_owned());
    common::wait_until(&mut state, "listening mistake captured", |s| {
        s.mistakes
            .ui
            .last_graded_listening_mistake_id
            .contains_key(&0)
    });
    let listen_mid = *state
        .mistakes
        .ui
        .last_graded_listening_mistake_id
        .get(&0)
        .expect("expected listening mistake id");
    state.tag_listening_mistake(listen_mid, MistakeErrorTag::LISTENING_LINKING);
    common::wait_until(&mut state, "listening mistake tagged", |s| {
        s.mistakes.items.iter().any(|m| {
            m.id == listen_mid && m.error_tag.as_deref() == Some(MistakeErrorTag::LISTENING_LINKING)
        })
    });

    // 4. Offline remediation builds without AI, rotates formats, and handles shortcuts
    state.route = NavRoute::Library;
    state.library_tab = LibraryTab::Mistakes;
    state.start_offline_mistake_remediation(Some(MistakeSource::Spelling), None);
    let first_kind = state
        .mistakes
        .ui
        .remediation
        .as_ref()
        .unwrap()
        .current()
        .unwrap()
        .drill_kind;
    assert_eq!(first_kind, RemediationDrillKind::Spelling);
    state.mistakes.ui.remediation_input_edit = rune::TextEdit::new("receive");
    state.submit_remediation_typing();
    common::wait_until(&mut state, "remediation typing persisted", |s| {
        s.mistakes
            .ui
            .remediation_last_feedback
            .as_ref()
            .is_some_and(|f| f.passed)
            && s.mistakes
                .items
                .iter()
                .any(|m| m.corrected == "receive" && m.correct_streak >= 1)
    });

    // Ctrl chord ignored; plain Enter advances
    let mut tx = Tx::default();
    let ctrl_enter = KeyEvent {
        key: Key::Enter,
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    assert!(!state.handle_global_key(&ctrl_enter, &mut tx));
    let plain_enter = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    assert!(state.handle_global_key(&plain_enter, &mut tx));
    assert!(
        state
            .mistakes
            .ui
            .remediation
            .as_ref()
            .unwrap()
            .is_finished()
    );

    // Render upgraded Library -> Mistakes tab + Listening cause-tag chips headlessly
    state.start_offline_mistake_remediation(None, None);
    let ui = UiCtx::new(
        state.theme(),
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);
    state.route = NavRoute::Practice(PracticeTab::Listening);
    state.practice.graded_listening.unit_id = Some(unit.id.clone());
    state.practice.graded_listening.active_line_idx = Some(0);
    let _ = build_shell(&state, &ui);

    // 5. Review Again auto-captures a mistake too (persist backing item+card for clean FK update).
    let item = english_core::Item {
        id: Uuid::new_v4(),
        kind: english_core::ItemKind::Word,
        text: "apple".to_owned(),
        translation: Some("苹果".to_owned()),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 0,
    };
    let card_id = Uuid::new_v4();
    let card = english_core::Card {
        id: card_id,
        item_id: item.id,
        card_type: english_core::CardType::Word,
        front: "apple".to_owned(),
        back: "苹果".to_owned(),
        due: 0,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 0,
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_item(&item).unwrap();
        st.insert_card(&card).unwrap();
    }
    state.review.recall.current = Some(card);
    state.refresh_review_challenge();
    state.rate_current_card(Rating::Again);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !state.mistakes.items.iter().any(|m| m.corrected == "apple")
        && std::time::Instant::now() < deadline
    {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(state.mistakes.items.iter().any(|m| m.corrected == "apple"));
}

#[test]
fn shadowing_state_machine_analysis_whisper_diff_and_charts() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());

    // Write a synthetic reference WAV so real curve comparison executes.
    let ref_wav = dir.path().join("ref_demo.wav");
    write_wav_tone(&ref_wav, 16_000, 0.6, 220.0);
    state.open_shadowing_with_target(
        ShadowingSourceKind::Listening,
        "I think this sheep is big?".to_owned(),
        Some("我觉得这只羊很大？".to_owned()),
        Some(ref_wav.clone()),
        None,
    );
    assert_eq!(state.route, NavRoute::Practice(PracticeTab::Phonetics));
    assert_eq!(state.practice.phonetics.sub_tab, PhoneticsSubTab::Shadowing);
    assert!(state.practice.shadowing.intonation_guide.is_some());

    // Record using FakeMicrophone + virtual clock, stop, and wait for real WAV analysis + DB save.
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();
    let wav_path = state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(220.0, 0.35))
        .unwrap();
    assert!(
        state.practice.shadowing.last_user_audio_path.is_none(),
        "last_user_audio_path must not be published before recording finishes"
    );
    for i in 1..=10 {
        let t = i as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    state.shadowing_stop_recording().unwrap();
    assert!(
        std::fs::metadata(&wav_path).map(|m| m.len()).unwrap_or(0) > 44,
        "expected non-empty recorded WAV at {wav_path:?}"
    );
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::OfflineSelfCheck
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while (state.practice.shadowing.user_analysis.is_none()
        || state.practice.shadowing.recent_attempts.is_empty())
        && state.last_error.is_none()
        && std::time::Instant::now() < deadline
    {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        state.practice.shadowing.user_analysis.is_some(),
        "analysis missing, last_error={:?}",
        state.last_error
    );
    assert!(state.practice.shadowing.ref_analysis.is_some());
    assert!(!state.practice.shadowing.recent_attempts.is_empty());

    // Simulate A/B alternating state machine transitions deterministically (no sleep).
    state.practice.shadowing.phase = ShadowingPhase::PlayingRefForAb;
    assert!(!state.tick_shadowing_at(1000, true, false, false));
    assert!(state.tick_shadowing_at(1100, false, false, false));
    assert!(matches!(
        state.practice.shadowing.phase,
        ShadowingPhase::AbGap { until_ms: 1450 }
    ));
    assert!(!state.tick_shadowing_at(1300, false, false, false));
    assert!(state.tick_shadowing_at(1450, false, false, false));
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::PlayingUserForAb
    );
    assert!(state.tick_shadowing_at(2000, false, false, false));
    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Idle);

    // Shadowing AfterRef delay transitions cleanly.
    state.practice.shadowing.shadow_mode_enabled = true;
    state.practice.shadowing.shadow_trigger_mode = ShadowingTriggerMode::AfterRef;
    state.practice.shadowing.phase = ShadowingPhase::WaitingRefEndForShadow;
    assert!(state.tick_shadowing_at(3000, false, false, false));
    assert!(matches!(
        state.practice.shadowing.phase,
        ShadowingPhase::WaitingShadowDelay {
            start_at_ms: 3500,
            mode: ShadowingTriggerMode::AfterRef
        }
    ));

    // Simulate Whisper transcript missing "think" and "sheep" -> weak phonemes surface /θ/ & /iː/.
    let aid = state.practice.shadowing.active_attempt_id.unwrap();
    state.apply_shadowing_transcript(aid, "I this is big".to_owned());
    match &state.practice.shadowing.asr_status {
        ShadowingAsrStatus::Ready {
            weak_phonemes,
            diff,
            ..
        } => {
            assert!(!diff.passed);
            assert!(weak_phonemes.iter().any(|h| h.phoneme_id == "th"));
            assert!(weak_phonemes.iter().any(|h| h.phoneme_id == "iy"));
        }
        other => panic!("expected Ready ASR status, got {other:?}"),
    }
    state.shadowing_save_missed_words_to_mistakes();
    common::wait_until(&mut state, "shadowing missed words captured", |s| {
        s.mistakes
            .items
            .iter()
            .filter(|m| m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD))
            .count()
            >= 2
    });

    // Headless render in both light & dark themes across reference-curve and CMUdict-guide modes.
    let ref_a = analyze_audio_file(&ref_wav, None).unwrap();
    let light = state.theme();
    let dark = ConfigProvider::new().dark(true).resolve();
    for theme in [light, dark] {
        let ui = UiCtx::new(
            theme,
            state.locale.clone(),
            state.store.clone(),
            Rc::clone(&state.host),
        );
        let _ = dual_waveform_canvas(
            Some(&ref_a),
            state.practice.shadowing.user_analysis.as_ref(),
            &ui,
        );
        let _ = pitch_contour_canvas(
            Some(&ref_a),
            state.practice.shadowing.user_analysis.as_ref(),
            state.practice.shadowing.intonation_guide.as_ref(),
            &ui,
        );
        let _ = pitch_contour_canvas(
            None,
            state.practice.shadowing.user_analysis.as_ref(),
            state.practice.shadowing.intonation_guide.as_ref(),
            &ui,
        );
        let _ = build_shell(&state, &ui);
    }

    // Shadowing keyboard shortcuts (Space, R ignored on modifier, B triggers A/B)
    let mut tx = Tx::default();
    let key_b = KeyEvent {
        key: Key::Text("b".to_owned()),
        mods: Mods::default(),
    };
    assert!(state.handle_global_key(&key_b, &mut tx));
    assert_eq!(
        state.practice.shadowing.phase,
        ShadowingPhase::PlayingRefForAb
    );

    let key_alt_b = KeyEvent {
        key: Key::Text("b".to_owned()),
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    };
    assert!(!state.handle_global_key(&key_alt_b, &mut tx));
}

#[test]
fn shadowing_overlap_keeps_ref_playing_handles_unplug_and_cancels_on_navigate() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let ref_wav = dir.path().join("ref_overlap.wav");
    write_wav_tone(&ref_wav, 16_000, 1.0, 220.0);

    state.open_shadowing_with_target(
        ShadowingSourceKind::Listening,
        "Are you awake?".to_owned(),
        Some("你醒着吗？".to_owned()),
        Some(ref_wav.clone()),
        None,
    );

    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    // 1. Overlap trigger preserves active reference playback when recording starts.
    {
        let mut h = state.hybrid_audio.lock().unwrap();
        h.audio_mut().load_audio(&ref_wav).unwrap();
        h.audio_mut().play();
    }
    rune::media::video::headless_frame(0.1);
    assert!(state.hybrid_audio.lock().unwrap().audio().is_playing());
    state.practice.shadowing.shadow_mode_enabled = true;
    state.practice.shadowing.shadow_trigger_mode = ShadowingTriggerMode::Overlap;
    state.practice.shadowing.phase = ShadowingPhase::WaitingShadowDelay {
        start_at_ms: 0,
        mode: ShadowingTriggerMode::Overlap,
    };
    state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(220.0, 0.3))
        .unwrap();
    assert!(
        state.hybrid_audio.lock().unwrap().audio().is_playing(),
        "overlap shadowing must keep reference audio playing"
    );
    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Recording);
    assert!(state.practice.shadowing.last_user_audio_path.is_none());

    // 2. Switching routes cancels active recording cleanly.
    state.navigate(NavRoute::Learn);
    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Idle);
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_recording());

    // 3. Mid-recording unplug triggers poll() interruption handling and analyzes partial audio.
    state.open_shadowing_with_target(
        ShadowingSourceKind::Listening,
        "Are you awake?".to_owned(),
        Some("你醒着吗？".to_owned()),
        Some(ref_wav),
        None,
    );
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();
    state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(220.0, 0.35).unplug_after(0.4))
        .unwrap();
    for i in 1..=6 {
        let t = i as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    let mut tx = Tx::default();
    state.poll(0.6, &mut tx);
    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Idle);
    assert!(state.practice.shadowing.last_user_audio_path.is_some());

    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while state.practice.shadowing.user_analysis.is_none()
        && state.last_error.is_none()
        && std::time::Instant::now() < deadline
    {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        state.practice.shadowing.user_analysis.is_some(),
        "expected interrupted partial WAV to be analyzed, last_error={:?}",
        state.last_error
    );
}

#[test]
fn input_device_config_persists_and_virtual_mic_suggests_physical() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let cfg = state.paths.config_path.clone();

    std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    std::fs::write(&cfg, "[ai]\nmodel = \"deepseek-chat\"\n").unwrap();

    english_app::paths::save_input_device_id(&cfg, Some("realtek-1")).unwrap();
    assert_eq!(
        english_app::paths::load_input_device_id(&cfg).as_deref(),
        Some("realtek-1")
    );
    let raw = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        raw.contains("deepseek-chat"),
        "must preserve [ai] section: {raw}"
    );

    english_app::paths::save_input_device_id(&cfg, None).unwrap();
    assert_eq!(english_app::paths::load_input_device_id(&cfg), None);
    let raw_after = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        raw_after.contains("deepseek-chat"),
        "must preserve [ai] after clearing audio key: {raw_after}"
    );

    state.settings.audio_input_devices = vec![
        english_audio::AudioInputDevice::new(
            "todesk-1",
            "麦克风 (ToDesk Virtual Audio)",
            true,
            1,
            44_100,
        ),
        english_audio::AudioInputDevice::new(
            "realtek-1",
            "麦克风阵列 (Realtek(R) Audio)",
            false,
            2,
            48_000,
        ),
    ];
    assert_eq!(state.effective_input_device().unwrap().id(), "todesk-1");
    assert_eq!(
        state.suggested_physical_input_device().unwrap().id(),
        "realtek-1"
    );

    state.select_audio_input_device(Some("realtek-1".to_owned()));
    assert_eq!(state.effective_input_device().unwrap().id(), "realtek-1");
    assert!(state.suggested_physical_input_device().is_none());

    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while english_app::paths::load_input_device_id(&cfg).as_deref() != Some("realtek-1")
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        english_app::paths::load_input_device_id(&cfg).as_deref(),
        Some("realtek-1")
    );
}

#[test]
fn recorder_max_duration_auto_stops_in_poll_and_decimates_large_pitch_contours() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    rune::media::recorder::headless_reset();
    rune::media::video::headless_reset();

    // Configure a short cap (400 ms) to verify end-to-end auto-stop routing through AppState::poll.
    state
        .hybrid_audio
        .lock()
        .unwrap()
        .audio_mut()
        .set_max_recording_duration(Some(Duration::from_millis(400)));

    state.open_shadowing_with_target(
        ShadowingSourceKind::Custom,
        "Hello world from shadowing.".to_owned(),
        None,
        None,
        None,
    );
    let rec_path = state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(220.0, 0.35))
        .unwrap();
    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Recording);

    // Advance virtual clock beyond the 400 ms cap and tick AppState::poll.
    let mut tx = Tx::default();
    let mut t = 0.0f64;
    for _ in 0..8 {
        t += 0.1;
        rune::media::recorder::headless_frame(t);
        rune::media::video::headless_frame(t);
        state.poll(t, &mut tx);
    }

    assert_eq!(state.practice.shadowing.phase, ShadowingPhase::Idle);
    assert!(!state.practice.speaking_is_recording);
    assert!(
        state
            .messages
            .items
            .iter()
            .any(|m| m.content.contains("时长上限")),
        "expected max-duration warning toast, got: {:?}",
        state
            .messages
            .items
            .iter()
            .map(|m| &m.content)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        state.practice.shadowing.last_user_audio_path.as_deref(),
        Some(rec_path.as_path())
    );
    common::wait_until(&mut state, "auto-stopped shadowing analysis ready", |s| {
        s.practice.shadowing.user_analysis.is_some()
    });

    // Synthetic 60,000-point contour (10 min at 10 ms hop) must decimate cleanly to <= budget
    // and render in both light and dark themes without blowing up vertex counts.
    let huge_contour: Vec<PitchPoint> = (0..60_000)
        .map(|i| PitchPoint {
            time_ratio: i as f32 / 59_999.0,
            hz: if (28_000..32_000).contains(&i) {
                None
            } else {
                Some(220.0)
            },
            semitone_rel: if (28_000..32_000).contains(&i) {
                None
            } else {
                Some(((i as f32 * 0.001).sin()) * 3.0)
            },
            confidence: 0.9,
        })
        .collect();
    let decimated = decimate_pitch_for_plot(&huge_contour, CANVAS_PITCH_POINT_BUDGET);
    assert_eq!(decimated.len(), CANVAS_PITCH_POINT_BUDGET);
    assert!(decimated.iter().any(|(_, st)| st.is_none()));
    assert!(decimated.iter().any(|(_, st)| st.is_some()));

    let huge_analysis = AudioAnalysis {
        duration_ms: 600_000,
        sample_rate: 16_000,
        waveform_bins: vec![0.5; 96],
        pitch_contour: huge_contour,
        median_f0_hz: Some(220.0),
        voiced_ratio: 0.93,
    };
    let light = state.theme();
    let dark = ConfigProvider::new().dark(true).resolve();
    for theme in [light, dark] {
        let ui = UiCtx::new(
            theme,
            state.locale.clone(),
            state.store.clone(),
            Rc::clone(&state.host),
        );
        let _ = pitch_contour_canvas(Some(&huge_analysis), Some(&huge_analysis), None, &ui);
    }
}
