#![forbid(unsafe_code)]

pub mod analysis;
pub mod hybrid;
pub mod phoneme_audio;
pub mod tts;
pub mod tts_queue;

use std::path::{Path, PathBuf};
use std::time::Duration;

pub use rune::{AudioInputDevice, RecorderState};
use rune::{
    FakeMicrophone, Player, PlayerState, RecordFormat, Recorder, Speech, SpeechOptions, Waker,
};
use thiserror::Error;

pub use analysis::{
    AudioAnalysis, ContourComparison, DecodedAudio, MAX_PITCH_CONTOUR_POINTS, PitchPoint,
    WAVEFORM_BIN_COUNT, analyze_audio_file, analyze_samples, compare_contours,
    decimate_pitch_contour, decode_audio_mono,
};
pub use hybrid::{HybridAudioPlayer, PhonemePlaybackOutcome, PlaybackBackend};
pub use phoneme_audio::{ExtractionReport, PHONEME_AUDIO_ZIP, PhonemeAudioStore};
pub use tts::{TtsBoundaryUpdate, TtsEngine};
pub use tts_queue::{
    LocalTtsClient, LocalTtsFailure, LocalTtsService, LocalTtsServiceConfig, SpeakOrigin,
    TtsCommand, TtsEnvelope, TtsWorkerEvent,
};

pub const MIN_PLAYBACK_RATE: f64 = 0.5;
pub const MAX_PLAYBACK_RATE: f64 = 1.5;
/// Default safety cap on a single microphone recording (5 minutes, ~26 MB WAV).
/// Prevents runaway disk writes and oversized acoustic analysis if the user forgets to stop.
pub const DEFAULT_MAX_RECORDING_DURATION: Duration = Duration::from_secs(5 * 60);

pub type Result<T> = std::result::Result<T, AudioError>;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio file not found: {0}")]
    FileNotFound(PathBuf),

    #[error("not currently recording")]
    NotRecording,

    #[error("recording already in progress")]
    AlreadyRecording,

    #[error("recorder error: {0}")]
    RecorderFailed(String),

    #[error("platform speech synthesis is unavailable")]
    SpeechUnavailable,

    #[error("no English voice is installed on this system")]
    NoEnglishVoice,

    #[error("speech synthesis failed: {0}")]
    SpeechFailed(String),

    #[error("unsupported audio analysis format: {0}")]
    AnalysisUnsupported(String),

    #[error("audio analysis failed: {0}")]
    AnalysisFailed(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Lists active OS audio input (microphone) devices, sorted with the system default first.
pub fn list_input_devices() -> Vec<AudioInputDevice> {
    rune::list_audio_input_devices()
}

/// Heuristic detector for virtual / loopback / remote-desktop microphones that often feed
/// silence or synthetic test loops when accidentally left as the Windows default capture device.
pub fn is_likely_virtual_microphone(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "virtual",
        "虚拟",
        "todesk",
        "sunlogin",
        "向日葵",
        "vb-cable",
        "voicemeeter",
        "cable output",
        "stereo mix",
        "立体声混音",
        "blackhole",
        "soundflower",
    ];
    PATTERNS
        .iter()
        .any(|p| lower.contains(p) || name.contains(p))
}

/// Lightweight playback and recording controller wrapping Rune's `Player` and `Recorder`.
pub struct AudioController {
    player: Option<Player>,
    recorder: Option<Recorder>,
    waker: Option<Waker>,
    current_path: Option<PathBuf>,
    input_device_id: Option<String>,
    max_recording_duration: Option<Duration>,
    rate: f64,
    segment_bounds: Option<(u64, u64)>,
    loop_segment: bool,
    finished_fired: bool,
    on_finished: Option<Box<dyn Fn() + 'static>>,
}

impl Default for AudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioController {
    pub fn new() -> Self {
        Self {
            player: None,
            recorder: None,
            waker: None,
            current_path: None,
            input_device_id: None,
            max_recording_duration: Some(DEFAULT_MAX_RECORDING_DURATION),
            rate: 1.0,
            segment_bounds: None,
            loop_segment: false,
            finished_fired: false,
            on_finished: None,
        }
    }

    pub fn set_input_device(&mut self, device_id: Option<String>) {
        self.input_device_id = device_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
    }

    pub fn input_device(&self) -> Option<&str> {
        self.input_device_id.as_deref()
    }

    /// Configures the per-recording safety duration cap (defaults to
    /// `DEFAULT_MAX_RECORDING_DURATION`, 5 minutes). `Some(Duration::ZERO)` is ignored and
    /// treated as `None` (uncapped).
    pub fn set_max_recording_duration(&mut self, duration: Option<Duration>) {
        self.max_recording_duration = duration.filter(|d| !d.is_zero());
    }

    pub fn max_recording_duration(&self) -> Option<Duration> {
        self.max_recording_duration
    }

    pub fn set_waker(&mut self, waker: Waker) {
        if let Some(p) = &self.player {
            p.set_waker(waker.clone());
        }
        if let Some(r) = &self.recorder {
            r.set_waker(waker.clone());
        }
        self.waker = Some(waker);
    }

    pub fn load_audio(&mut self, path: &Path) -> Result<()> {
        if !path.is_file() {
            return Err(AudioError::FileNotFound(path.to_path_buf()));
        }
        let player = Player::audio(path.to_path_buf());
        player.set_rate(self.rate as f32);
        if let Some(w) = &self.waker {
            player.set_waker(w.clone());
        }
        self.player = Some(player);
        self.current_path = Some(path.to_path_buf());
        self.segment_bounds = None;
        self.loop_segment = false;
        self.finished_fired = false;
        Ok(())
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.current_path.as_deref()
    }

    /// Stops playback and drops the underlying `Player` so OS file handles (important on Windows)
    /// are released immediately before deleting or replacing the backing file.
    pub fn unload_audio(&mut self) {
        if let Some(p) = self.player.take() {
            p.pause();
            drop(p);
        }
        self.current_path = None;
        self.segment_bounds = None;
        self.loop_segment = false;
        self.finished_fired = false;
    }

    /// Unloads the current player iff its loaded path matches `target`.
    pub fn unload_if_matches(&mut self, target: &Path) -> bool {
        let Some(cur) = self.current_path.as_deref() else {
            return false;
        };
        let same = cur == target
            || match (cur.canonicalize(), target.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
        if same {
            self.unload_audio();
            true
        } else {
            false
        }
    }

    /// Unloads the current player iff its loaded path resides inside `dir`.
    pub fn unload_if_under(&mut self, dir: &Path) -> bool {
        let Some(cur) = self.current_path.as_deref() else {
            return false;
        };
        let under = cur.starts_with(dir)
            || match (cur.canonicalize(), dir.canonicalize()) {
                (Ok(a), Ok(b)) => a.starts_with(&b),
                _ => false,
            };
        if under {
            self.unload_audio();
            true
        } else {
            false
        }
    }

    /// Consumes a failed `Player` (`PlayerState::Failed`), dropping the handle immediately and
    /// returning `(failed_path, error_message)` so callers can self-heal corrupt cache files.
    pub fn take_player_failure(&mut self) -> Option<(PathBuf, String)> {
        let err_msg = match self.player.as_ref().map(Player::state) {
            Some(PlayerState::Failed(msg)) => msg,
            _ => return None,
        };
        let path = self.current_path.clone();
        self.unload_audio();
        path.map(|p| (p, err_msg))
    }

    pub fn play(&mut self) {
        if let Some(p) = &self.player {
            self.finished_fired = false;
            p.play();
        }
    }

    pub fn play_segment(&mut self, start_ms: u64, end_ms: u64, looping: bool) {
        let (lo, hi) = if start_ms <= end_ms {
            (start_ms, end_ms)
        } else {
            (end_ms, start_ms)
        };
        self.segment_bounds = Some((lo, hi));
        self.loop_segment = looping;
        self.finished_fired = false;
        if let Some(p) = &self.player {
            p.seek(lo as f64 / 1000.0);
            p.play();
        }
    }

    pub fn set_loop_segment(&mut self, looping: bool) {
        self.loop_segment = looping;
    }

    pub fn loop_segment(&self) -> bool {
        self.loop_segment
    }

    pub fn clear_segment_bounds(&mut self) {
        self.segment_bounds = None;
        self.loop_segment = false;
    }

    pub fn segment_bounds(&self) -> Option<(u64, u64)> {
        self.segment_bounds
    }

    pub fn pause(&mut self) {
        if let Some(p) = &self.player {
            p.pause();
        }
    }

    pub fn seek(&mut self, ms: u64) {
        if let Some(p) = &self.player {
            self.finished_fired = false;
            p.seek(ms as f64 / 1000.0);
        }
    }

    /// Sets playback rate within `[0.5, 1.5]`; ignores non-finite or non-positive values.
    pub fn set_rate(&mut self, rate: f64) {
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        let clamped = rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
        self.rate = clamped;
        if let Some(p) = &self.player {
            p.set_rate(clamped as f32);
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn position_ms(&self) -> u64 {
        self.player
            .as_ref()
            .map(|p| (p.time().max(0.0) * 1000.0).round() as u64)
            .unwrap_or(0)
    }

    pub fn duration_ms(&self) -> u64 {
        self.player
            .as_ref()
            .and_then(Player::duration)
            .map(|d| (d.max(0.0) * 1000.0).round() as u64)
            .unwrap_or(0)
    }

    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(Player::is_playing)
    }

    pub fn player_state(&self) -> Option<PlayerState> {
        self.player.as_ref().map(Player::state)
    }

    pub fn set_on_finished(&mut self, cb: impl Fn() + 'static) {
        self.on_finished = Some(Box::new(cb));
    }

    /// Polls playback state to enforce `[start_ms, end_ms]` auto-pause/loop and fire
    /// `on_finished` once upon reaching segment end or `PlayerState::Ended`.
    /// Returns `true` if a state transition occurred.
    pub fn tick(&mut self) -> bool {
        let Some(p) = &self.player else {
            return false;
        };

        let mut changed = false;
        let pos_ms = (p.time().max(0.0) * 1000.0).round() as u64;
        let state = p.state();
        let playing = p.is_playing();

        if let Some((start_ms, end_ms)) = self.segment_bounds
            && playing
            && pos_ms >= end_ms
        {
            if self.loop_segment {
                p.seek(start_ms as f64 / 1000.0);
                p.play();
                self.finished_fired = false;
                return true;
            }
            p.pause();
            changed = true;
            if !self.finished_fired {
                self.finished_fired = true;
                if let Some(cb) = &self.on_finished {
                    cb();
                }
            }
            return changed;
        }

        if state == PlayerState::Ended && !self.finished_fired {
            self.finished_fired = true;
            if let Some(cb) = &self.on_finished {
                cb();
            }
            return true;
        }

        changed
    }

    pub fn start_recording(&mut self, out_path: &Path) -> Result<()> {
        self.start_recording_inner(out_path, None)
    }

    pub fn start_recording_with_fake(
        &mut self,
        out_path: &Path,
        mic: FakeMicrophone,
    ) -> Result<()> {
        self.start_recording_inner(out_path, Some(mic))
    }

    fn start_recording_inner(
        &mut self,
        out_path: &Path,
        fake: Option<FakeMicrophone>,
    ) -> Result<()> {
        if self.is_recording() {
            return Err(AudioError::AlreadyRecording);
        }
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut recorder = Recorder::to_file(out_path).format(RecordFormat::Wav);
        if let Some(max_dur) = self.max_recording_duration {
            recorder = recorder.max_duration(max_dur);
        }
        if let Some(mic) = fake {
            recorder = recorder.fake(mic);
        } else if let Some(dev_id) = self.input_device_id.as_deref() {
            recorder = recorder.device_id(dev_id);
        }
        if let Some(w) = &self.waker {
            recorder.set_waker(w.clone());
        }
        recorder.start();
        if let RecorderState::Failed(msg) = recorder.state() {
            return Err(AudioError::RecorderFailed(msg));
        }
        self.recorder = Some(recorder);
        Ok(())
    }

    pub fn stop_recording(&mut self) -> Result<PathBuf> {
        let Some(rec) = self.recorder.take() else {
            return Err(AudioError::NotRecording);
        };
        if rec.state() == RecorderState::Stopped {
            if let Some(saved) = rec.recording()
                && !saved.path.as_os_str().is_empty()
            {
                return Ok(saved.path);
            }
            let fallback = rec.path();
            if !fallback.as_os_str().is_empty() && fallback.is_file() {
                return Ok(fallback);
            }
            return Err(AudioError::RecorderFailed(
                "录音已自动停止，但未获取到录音文件".to_owned(),
            ));
        }
        let recording = rec.stop().map_err(|msg| {
            if msg.contains("stopped before recording started") {
                AudioError::RecorderFailed("麦克风刚启动即停止，未录到音频，请重试".to_owned())
            } else {
                AudioError::RecorderFailed(msg)
            }
        })?;
        Ok(recording.path)
    }

    pub fn cancel_recording(&mut self) {
        if let Some(rec) = self.recorder.take() {
            rec.cancel();
        }
    }

    pub fn recorder_state(&self) -> Option<RecorderState> {
        self.recorder.as_ref().map(Recorder::state)
    }

    pub fn is_recorder_starting(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(|r| r.state() == RecorderState::Starting)
    }

    /// Consumes a failed recorder handle and returns its error message, if any.
    pub fn take_recorder_failure(&mut self) -> Option<String> {
        let failed_msg = match self.recorder.as_ref().map(Recorder::state) {
            Some(RecorderState::Failed(msg)) => msg,
            _ => return None,
        };
        self.recorder = None;
        Some(failed_msg)
    }

    /// Consumes a recorder that auto-stopped cleanly on `max_duration` (`RecorderState::Stopped`),
    /// returning the finalized recording path.
    pub fn take_recorder_auto_stopped(&mut self) -> Option<PathBuf> {
        if self.recorder.as_ref().map(Recorder::state) != Some(RecorderState::Stopped) {
            return None;
        }
        let rec = self.recorder.take()?;
        if let Some(saved) = rec.recording()
            && !saved.path.as_os_str().is_empty()
        {
            return Some(saved.path);
        }
        let fallback = rec.path();
        if !fallback.as_os_str().is_empty() {
            Some(fallback)
        } else {
            None
        }
    }

    /// Consumes an interrupted recorder handle, finalizes what was captured, and returns the
    /// interruption reason alongside the saved file result.
    pub fn take_recorder_interrupted(&mut self) -> Option<(String, Result<PathBuf>)> {
        let reason = match self.recorder.as_ref().map(Recorder::state) {
            Some(RecorderState::Interrupted(msg)) => msg,
            _ => return None,
        };
        let rec = self.recorder.take()?;
        let saved = rec
            .stop()
            .map(|r| r.path)
            .map_err(AudioError::RecorderFailed);
        Some((reason, saved))
    }

    /// Returns `true` while opening the microphone (`Starting`) or actively capturing (`Recording`).
    /// Rune's desktop WASAPI/AVAudioRecorder/Linux backends enter `Starting` asynchronously before
    /// `Recording`; treating `Starting` as inactive would abort the UI state prematurely.
    pub fn is_recording(&self) -> bool {
        self.recorder.as_ref().is_some_and(|r| {
            matches!(
                r.state(),
                RecorderState::Starting | RecorderState::Recording
            )
        })
    }

    pub fn recording_elapsed_ms(&self) -> u64 {
        self.recorder
            .as_ref()
            .map(|r| (r.elapsed().max(0.0) * 1000.0).round() as u64)
            .unwrap_or(0)
    }

    /// Returns the smoothed microphone RMS meter level in `[0.0, 1.0]`, or `0.0` when idle.
    pub fn recording_level(&self) -> f32 {
        self.recorder
            .as_ref()
            .filter(|r| r.state() == RecorderState::Recording)
            .map(|r| r.level().meter().clamp(0.0, 1.0))
            .unwrap_or(0.0)
    }
}

/// Thin wrapper around Rune's platform TTS (`rune::Speech`) for user-triggered speaking demos.
#[derive(Clone, Default)]
pub struct DemoSpeaker {
    speech: Speech,
}

impl DemoSpeaker {
    pub fn new() -> Self {
        Self {
            speech: Speech::new(),
        }
    }

    pub fn is_available(&self) -> bool {
        self.speech.is_available()
    }

    pub fn speak_demo(&self, text: &str) -> Result<()> {
        if !self.speech.is_available() {
            return Err(AudioError::SpeechUnavailable);
        }
        self.speech.speak(text, &SpeechOptions::default());
        Ok(())
    }

    pub fn stop(&self) {
        self.speech.stop();
    }
}
