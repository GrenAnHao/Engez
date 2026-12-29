use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use std::time::Duration;

use english_audio::{
    AudioController, AudioError, DEFAULT_MAX_RECORDING_DURATION, RecorderState, decode_audio_mono,
    is_likely_virtual_microphone,
};
use rune::{FakeMicrophone, MicPermission};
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
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // Mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes()); // Block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..num_samples {
        let t = i as f32 / sample_rate as f32;
        let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 0.25 * i16::MAX as f32) as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, buf).unwrap();
}

struct VirtualClock(f64);
impl VirtualClock {
    fn new() -> Self {
        rune::media::video::headless_reset();
        rune::media::recorder::headless_reset();
        Self(0.0)
    }

    fn step(&mut self, dt: f64) {
        self.0 += dt;
        rune::media::video::headless_frame(self.0);
        rune::media::recorder::headless_frame(self.0);
    }
}

#[test]
fn validates_missing_file_idle_stop_and_rate_clamping() {
    let dir = tempdir().unwrap();
    let mut ctrl = AudioController::new();

    assert!(matches!(
        ctrl.load_audio(&dir.path().join("missing.mp3"))
            .unwrap_err(),
        AudioError::FileNotFound(_)
    ));
    assert!(matches!(
        ctrl.stop_recording().unwrap_err(),
        AudioError::NotRecording
    ));

    ctrl.set_rate(0.5);
    assert!((ctrl.rate() - 0.5).abs() < 1e-9);
    ctrl.set_rate(1.5);
    assert!((ctrl.rate() - 1.5).abs() < 1e-9);
    ctrl.set_rate(3.0);
    assert!((ctrl.rate() - 1.5).abs() < 1e-9);
    ctrl.set_rate(0.1);
    assert!((ctrl.rate() - 0.5).abs() < 1e-9);
    ctrl.set_rate(f64::NAN);
    assert!((ctrl.rate() - 0.5).abs() < 1e-9);
    ctrl.set_rate(-1.0);
    assert!((ctrl.rate() - 0.5).abs() < 1e-9);
}

#[test]
fn playback_reaches_end_and_segment_bounds_pause_or_loop() {
    let dir = tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    write_test_wav(&wav, 2.0, 16_000);

    let mut clock = VirtualClock::new();
    let mut ctrl = AudioController::new();
    let finished = Arc::new(AtomicUsize::new(0));
    let finished_cb = Arc::clone(&finished);
    ctrl.set_on_finished(move || {
        finished_cb.fetch_add(1, Ordering::SeqCst);
    });

    ctrl.load_audio(&wav).unwrap();
    ctrl.play();
    clock.step(0.1);
    assert!(
        ctrl.duration_ms() >= 1_900,
        "duration_ms={}",
        ctrl.duration_ms()
    );
    assert!(ctrl.is_playing());

    // Advance past end of 2s clip and verify finish callback fires once.
    clock.step(2.5);
    assert!(ctrl.tick());
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    assert!(!ctrl.tick());
    assert_eq!(finished.load(Ordering::SeqCst), 1);

    // Segment auto-pause: [400ms, 1000ms] with loop disabled.
    ctrl.play_segment(400, 1_000, false);
    clock.step(0.3);
    assert!(ctrl.is_playing());
    clock.step(0.5);
    assert!(ctrl.tick());
    assert!(!ctrl.is_playing());
    assert_eq!(finished.load(Ordering::SeqCst), 2);

    // Segment loop: [400ms, 1000ms] with loop enabled seeks back and stays playing.
    ctrl.play_segment(400, 1_000, true);
    clock.step(0.8);
    assert!(ctrl.tick());
    assert!(ctrl.is_playing());
    assert!(ctrl.position_ms() < 600, "pos={}", ctrl.position_ms());
    assert_eq!(finished.load(Ordering::SeqCst), 2);
}

#[test]
fn records_five_second_wav_with_non_zero_size() {
    let dir = tempdir().unwrap();
    let out = dir.path().join("audio").join("five_secs.wav");
    let mut clock = VirtualClock::new();
    let mut ctrl = AudioController::new();

    ctrl.start_recording_with_fake(&out, FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    assert!(ctrl.is_recording());
    for _ in 0..50 {
        clock.step(0.1);
    }
    let active_level = ctrl.recording_level();
    assert!(
        (0.0..=1.0).contains(&active_level),
        "expected meter in [0, 1], got {active_level}"
    );
    assert!(
        ctrl.recording_elapsed_ms() >= 4_900,
        "elapsed_ms={}",
        ctrl.recording_elapsed_ms()
    );

    let saved = ctrl.stop_recording().unwrap();
    assert_eq!(ctrl.recording_level(), 0.0);
    assert_eq!(saved, out);
    let meta = std::fs::metadata(&saved).unwrap();
    assert!(meta.len() > 0, "expected non-empty wav file");
}

#[test]
fn recorder_reports_state_cancel_denied_and_interrupted() {
    let dir = tempdir().unwrap();
    let mut clock = VirtualClock::new();
    let mut ctrl = AudioController::new();

    assert_eq!(ctrl.recorder_state(), None);
    assert!(!ctrl.is_recording());

    // Denied microphone permission fails immediately without leaving a dangling recorder.
    let denied_out = dir.path().join("denied.wav");
    let err = ctrl
        .start_recording_with_fake(
            &denied_out,
            FakeMicrophone::silence().permission(MicPermission::Denied),
        )
        .unwrap_err();
    assert!(matches!(err, AudioError::RecorderFailed(_)), "got {err:?}");
    assert_eq!(ctrl.recorder_state(), None);
    assert!(!ctrl.is_recording());

    // Cancel clears active recorder state cleanly.
    let cancel_out = dir.path().join("cancel.wav");
    ctrl.start_recording_with_fake(&cancel_out, FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    clock.step(0.2);
    assert_eq!(ctrl.recorder_state(), Some(RecorderState::Recording));
    assert!(ctrl.is_recording());
    ctrl.cancel_recording();
    assert_eq!(ctrl.recorder_state(), None);
    assert!(!ctrl.is_recording());

    // Mid-recording unplug surfaces Interrupted with a finalized partial WAV.
    let unplug_out = dir.path().join("unplug.wav");
    ctrl.start_recording_with_fake(
        &unplug_out,
        FakeMicrophone::sine(220.0, 0.35).unplug_after(0.4),
    )
    .unwrap();
    for _ in 0..6 {
        clock.step(0.1);
    }
    assert!(
        matches!(ctrl.recorder_state(), Some(RecorderState::Interrupted(_))),
        "state={:?}",
        ctrl.recorder_state()
    );
    let (reason, saved_res) = ctrl
        .take_recorder_interrupted()
        .expect("expected interrupted outcome");
    assert!(!reason.is_empty());
    let saved = saved_res.expect("expected finalized partial wav");
    assert_eq!(saved, unplug_out);
    assert!(std::fs::metadata(&saved).unwrap().len() > 44);
    assert_eq!(ctrl.recorder_state(), None);

    // Input device normalization & virtual microphone heuristic.
    assert_eq!(ctrl.input_device(), None);
    ctrl.set_input_device(Some("  mic-123  ".to_owned()));
    assert_eq!(ctrl.input_device(), Some("mic-123"));
    ctrl.set_input_device(Some("   ".to_owned()));
    assert_eq!(ctrl.input_device(), None);

    assert!(is_likely_virtual_microphone(
        "麦克风 (ToDesk Virtual Audio)"
    ));
    assert!(is_likely_virtual_microphone(
        "麦克风阵列 (网易虚拟音频设备)"
    ));
    assert!(is_likely_virtual_microphone("VB-Cable Output"));
    assert!(!is_likely_virtual_microphone(
        "麦克风阵列 (Realtek(R) Audio)"
    ));
    assert!(!is_likely_virtual_microphone("Blue Yeti USB Microphone"));
}

#[test]
fn recorder_auto_stops_at_max_duration_and_finalizes_bounded_wav() {
    let dir = tempdir().unwrap();
    let mut clock = VirtualClock::new();
    let mut ctrl = AudioController::new();
    assert_eq!(
        ctrl.max_recording_duration(),
        Some(DEFAULT_MAX_RECORDING_DURATION)
    );
    ctrl.set_max_recording_duration(Some(Duration::ZERO));
    assert_eq!(ctrl.max_recording_duration(), None);

    // Cap to 600 ms and step well past it (1.2 s) to verify clean auto-stop.
    ctrl.set_max_recording_duration(Some(Duration::from_millis(600)));
    let out = dir.path().join("capped.wav");
    ctrl.start_recording_with_fake(&out, FakeMicrophone::sine(440.0, 0.35))
        .unwrap();
    for _ in 0..12 {
        clock.step(0.1);
    }

    assert_eq!(ctrl.recorder_state(), Some(RecorderState::Stopped));
    assert!(!ctrl.is_recording());
    let saved = ctrl
        .take_recorder_auto_stopped()
        .expect("expected auto-stopped recording path");
    assert_eq!(saved, out);
    assert_eq!(ctrl.recorder_state(), None);
    let decoded = decode_audio_mono(&saved, None).unwrap();
    assert!(
        (550..=650).contains(&decoded.duration_ms),
        "auto-stopped WAV should be capped near 600ms, got {}ms",
        decoded.duration_ms
    );

    // Race case: caller invokes stop_recording() after auto-stop already finalized the file.
    let out_race = dir.path().join("capped_race.wav");
    ctrl.start_recording_with_fake(&out_race, FakeMicrophone::sine(330.0, 0.3))
        .unwrap();
    for _ in 0..10 {
        clock.step(0.1);
    }
    assert_eq!(ctrl.recorder_state(), Some(RecorderState::Stopped));
    let saved_race = ctrl
        .stop_recording()
        .expect("stop_recording after auto-stop must return the finalized file");
    assert_eq!(saved_race, out_race);
    assert!(std::fs::metadata(&saved_race).unwrap().len() > 44);
}
