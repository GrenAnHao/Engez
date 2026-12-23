#![forbid(unsafe_code)]

pub mod hybrid;
pub mod tts;

use std::path::{Path, PathBuf};

use rune::{
    FakeMicrophone, Player, PlayerState, RecordFormat, Recorder, Speech, SpeechOptions, Waker,
};
use thiserror::Error;

pub use hybrid::{HybridAudioPlayer, PlaybackBackend};
pub use tts::{TtsBoundaryUpdate, TtsEngine};

pub const MIN_PLAYBACK_RATE: f64 = 0.5;
pub const MAX_PLAYBACK_RATE: f64 = 1.5;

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

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Lightweight playback and recording controller wrapping Rune's `Player` and `Recorder`.
pub struct AudioController {
    player: Option<Player>,
    recorder: Option<Recorder>,
    waker: Option<Waker>,
    current_path: Option<PathBuf>,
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
            rate: 1.0,
            segment_bounds: None,
            loop_segment: false,
            finished_fired: false,
            on_finished: None,
        }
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

    pub fn start_recording_with_fake(&mut self, out_path: &Path, mic: FakeMicrophone) -> Result<()> {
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
        if let Some(mic) = fake {
            recorder = recorder.fake(mic);
        }
        if let Some(w) = &self.waker {
            recorder.set_waker(w.clone());
        }
        recorder.start();
        self.recorder = Some(recorder);
        Ok(())
    }

    pub fn stop_recording(&mut self) -> Result<PathBuf> {
        let Some(rec) = self.recorder.take() else {
            return Err(AudioError::NotRecording);
        };
        let recording = rec.stop().map_err(AudioError::RecorderFailed)?;
        Ok(recording.path)
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.as_ref().is_some_and(Recorder::is_recording)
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
            .filter(|r| r.is_recording())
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
