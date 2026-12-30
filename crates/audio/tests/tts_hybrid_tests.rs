use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use english_audio::{
    AudioController, AudioError, HybridAudioPlayer, LocalTtsService, LocalTtsServiceConfig,
    PlaybackBackend, SpeakOrigin, TtsEngine, TtsWorkerEvent,
};
use rune::{FakeSpeech, Speech, SpeechVoice, SpeechVoiceQuality};
use tempfile::tempdir;

fn write_test_wav(path: &Path, duration_secs: f32, sample_rate: u32) {
    let num_samples = (duration_secs * sample_rate as f32).round() as u32;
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
    buf.resize((44 + data_bytes) as usize, 0);
    std::fs::write(path, buf).unwrap();
}

fn wait_for<F: Fn() -> bool>(desc: &str, pred: F) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(pred(), "timed out waiting for: {desc}");
}

#[test]
fn voice_discovery_auto_select_and_missing_voice_errors() {
    let fake = FakeSpeech::new();
    let mut engine = TtsEngine::with_speech(Speech::fake(&fake));

    // Empty catalog cannot auto-select an English voice.
    assert!(matches!(
        engine.auto_select_english_voice(),
        Err(AudioError::NoEnglishVoice)
    ));

    // Catalog with only non-English voice rejects speak().
    fake.set_voices(vec![SpeechVoice::new("zh-1", "Huihui", "zh-CN")]);
    assert!(engine.english_voices().is_empty());
    assert!(matches!(
        engine.speak("Hello world"),
        Err(AudioError::NoEnglishVoice)
    ));

    // Adds English voices: prefers Enhanced en-US over Standard en-GB.
    fake.set_voices(vec![
        SpeechVoice::new("zh-1", "Huihui", "zh-CN"),
        SpeechVoice::new("en-gb-std", "Hazel", "en-GB").quality(SpeechVoiceQuality::Standard),
        SpeechVoice::new("en-us-enh", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    assert_eq!(engine.english_voices().len(), 2);
    let picked = engine.auto_select_english_voice().unwrap();
    assert_eq!(picked.id, "en-us-enh");
    assert_eq!(engine.voice(), Some("en-us-enh"));

    // Unavailable backend returns SpeechUnavailable.
    fake.set_available(false);
    assert!(matches!(
        engine.speak("Hello"),
        Err(AudioError::SpeechUnavailable)
    ));
}

#[test]
fn rate_clamping_queue_advancement_and_boundary_events() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-1", "David", "en-US").is_default(true),
    ]);
    let mut engine = TtsEngine::with_speech(Speech::fake(&fake));

    engine.set_rate(0.2);
    assert!((engine.rate() - 0.5).abs() < 1e-9);
    engine.set_rate(2.4);
    assert!((engine.rate() - 1.5).abs() < 1e-9);
    engine.set_rate(f64::NAN);
    assert!((engine.rate() - 1.5).abs() < 1e-9);
    engine.set_rate(0.85);
    assert!((engine.rate() - 0.85).abs() < 1e-9);

    let lines = vec![
        "Good morning.".to_owned(),
        "Could I get a latte?".to_owned(),
    ];
    let ids = engine.enqueue_lines(&lines).unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(engine.active_line_idx(), Some(0));
    assert_eq!(engine.queued_count(), 1);

    let first_word = fake.step_word().expect("word boundary on line 0");
    let snap = engine.poll_boundary();
    assert_eq!(snap.active_line_idx, Some(0));
    assert_eq!(snap.active_word, Some(first_word));

    assert!(fake.emit_sentence(0..13));
    let snap = engine.poll_boundary();
    assert_eq!(snap.active_sentence, Some(0..13));

    // Finish line 0 -> queue advances to line 1.
    assert!(fake.finish_active());
    let snap = engine.poll_boundary();
    assert_eq!(snap.active_line_idx, Some(1));
    assert_eq!(engine.queued_count(), 0);

    // Spoken options carry clamped rate & selected English voice.
    let spoken = fake.spoken();
    assert_eq!(spoken.len(), 2);
    assert!((spoken[0].options.rate_value() - 0.85).abs() < 1e-5);
    assert_eq!(spoken[0].options.voice_id(), Some("en-us-1"));

    // Finish line 1 -> idle.
    assert!(fake.finish_active());
    let snap = engine.poll_boundary();
    assert_eq!(snap.active_line_idx, None);
    assert!(snap.active_word.is_none());
}

#[test]
fn hybrid_player_coordinates_cached_file_and_background_local_tts() {
    let dir = tempdir().unwrap();
    let cached_wav = dir.path().join("cached.wav");
    write_test_wav(&cached_wav, 1.0, 16_000);

    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let events: Arc<Mutex<Vec<TtsWorkerEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let fake_worker = fake.clone();
    let tts_svc = LocalTtsService::spawn(
        LocalTtsServiceConfig::default(),
        Box::new(move || TtsEngine::with_speech(Speech::fake(&fake_worker))),
        Arc::new(move |ev| {
            events_sink.lock().unwrap().push(ev);
        }),
    );
    let client = tts_svc.client();
    let mut hybrid = HybridAudioPlayer::with_audio(AudioController::new());

    // No autoplay on construction.
    assert!(hybrid.last_backend().is_none());
    assert!(!hybrid.audio().is_playing());
    assert!(fake.spoken().is_empty());

    hybrid.set_rate(0.75);
    assert!((hybrid.audio().rate() - 0.75).abs() < 1e-9);

    // Local TTS fallback pauses file audio and dispatches non-blockingly to worker.
    hybrid.pause_for_tts();
    let seq = client.speak("Welcome back.", None, 0.75, None, SpeakOrigin::Single);
    assert_eq!(hybrid.last_backend(), Some(PlaybackBackend::LocalTts));
    wait_for("welcome back spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq: s,
                    result: Ok(()),
                    ..
                } if *s == seq
            )
        })
    });
    assert_eq!(fake.spoken().len(), 1);
    assert_eq!(fake.spoken()[0].text, "Welcome back.");

    // Cache hit stops background TTS and switches to AudioController.
    let stops_before = fake.stop_count();
    let stop_seq = client.stop();
    hybrid
        .play_cached_file_with_line(&cached_wav, None)
        .unwrap();
    assert_eq!(hybrid.last_backend(), Some(PlaybackBackend::CachedFile));
    assert_eq!(hybrid.audio().current_path(), Some(cached_wav.as_path()));
    assert!(hybrid.audio().is_playing());
    wait_for("background TTS stopped", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::PlaybackState {
                    seq: s,
                    is_active: false,
                    ..
                } if *s == stop_seq
            )
        })
    });
    assert!(fake.stop_count() > stops_before);

    hybrid.stop_all();
    assert!(!hybrid.audio().is_playing());
    assert!(tts_svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn speak_with_line_tracks_exact_index_and_plain_speak_leaves_none() {
    let dir = tempdir().unwrap();
    let cached_wav = dir.path().join("cached_line.wav");
    write_test_wav(&cached_wav, 1.0, 16_000);

    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let mut engine = TtsEngine::with_speech(Speech::fake(&fake));

    engine.speak("hello").unwrap();
    assert_eq!(engine.active_line_idx(), None);
    let _ = fake.step_word();
    assert_eq!(engine.poll_boundary().active_line_idx, None);

    engine.speak_with_line("row four", Some(3)).unwrap();
    assert_eq!(engine.active_line_idx(), Some(3));
    let _ = fake.step_word();
    assert_eq!(engine.poll_boundary().active_line_idx, Some(3));
    assert!(fake.finish_active());
    assert_eq!(engine.poll_boundary().active_line_idx, None);

    let mut hybrid = HybridAudioPlayer::with_audio(AudioController::new());
    hybrid
        .play_cached_file_with_line(&cached_wav, Some(2))
        .unwrap();
    let _ = hybrid.tick();
    assert_eq!(hybrid.cached_active_line_idx(), Some(2));
    hybrid.stop_all();
    let _ = hybrid.tick();
    assert_eq!(hybrid.cached_active_line_idx(), None);
}

#[test]
fn phoneme_clip_file_check_and_background_word_pair_sequence() {
    let dir = tempdir().unwrap();
    let clip_wav = dir.path().join("th.wav");
    write_test_wav(&clip_wav, 0.5, 16_000);
    let missing_clip = dir.path().join("missing.mp3");

    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let events: Arc<Mutex<Vec<TtsWorkerEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let fake_worker = fake.clone();
    let tts_svc = LocalTtsService::spawn(
        LocalTtsServiceConfig::default(),
        Box::new(move || TtsEngine::with_speech(Speech::fake(&fake_worker))),
        Arc::new(move |ev| {
            events_sink.lock().unwrap().push(ev);
        }),
    );
    let client = tts_svc.client();
    let mut hybrid = HybridAudioPlayer::with_audio(AudioController::new());

    // Existing clip plays via AudioController without TTS fallback.
    assert!(hybrid.play_phoneme_clip_file(&clip_wav));
    assert_eq!(hybrid.last_backend(), Some(PlaybackBackend::CachedFile));
    assert!(fake.spoken().is_empty());

    // Missing clip returns false so caller dispatches fallback word to background TTS.
    assert!(!hybrid.play_phoneme_clip_file(&missing_clip));
    hybrid.pause_for_tts();
    let fb_seq = client.speak("think", None, 1.0, None, SpeakOrigin::Drill);
    wait_for("fallback word spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == fb_seq
            )
        })
    });
    assert_eq!(fake.spoken().len(), 1);
    assert_eq!(fake.spoken()[0].text, "think");

    // Same/Different sequence enqueues two utterances back-to-back in FIFO order.
    let pair_seq = client.enqueue_lines(
        vec!["ship".to_owned(), "sheep".to_owned()],
        0.85,
        None,
        SpeakOrigin::Drill,
    );
    wait_for("word pair enqueued", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == pair_seq
            )
        })
    });
    assert!(fake.finish_active());
    let spoken = fake.spoken();
    assert_eq!(spoken.len(), 3);
    assert_eq!(spoken[1].text, "ship");
    assert_eq!(spoken[2].text, "sheep");
    assert!(tts_svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}
