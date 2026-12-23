use std::path::Path;

use crate::{AudioController, Result, TtsBoundaryUpdate, TtsEngine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackBackend {
    CachedFile,
    LocalTts,
}

/// Coordinates cached neural audio files (via [`AudioController`]) with offline [`TtsEngine`]
/// fallback. Never auto-plays on construction or load.
pub struct HybridAudioPlayer {
    audio: AudioController,
    tts: TtsEngine,
    last_backend: Option<PlaybackBackend>,
    cached_active_line_idx: Option<usize>,
}

impl Default for HybridAudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridAudioPlayer {
    pub fn new() -> Self {
        Self::with_components(AudioController::new(), TtsEngine::new())
    }

    pub fn with_components(audio: AudioController, tts: TtsEngine) -> Self {
        Self {
            audio,
            tts,
            last_backend: None,
            cached_active_line_idx: None,
        }
    }

    /// Plays `cache_path` when it exists as a file; otherwise falls back immediately to offline
    /// [`TtsEngine`]. Playback is always caller-initiated.
    pub fn play_text_or_cache(
        &mut self,
        text: &str,
        cache_path: Option<&Path>,
    ) -> Result<PlaybackBackend> {
        self.play_text_or_cache_with_line(text, cache_path, None)
    }

    /// Same as [`Self::play_text_or_cache`], optionally associating playback with a display row
    /// index so only that row highlights while playing.
    pub fn play_text_or_cache_with_line(
        &mut self,
        text: &str,
        cache_path: Option<&Path>,
        line_idx: Option<usize>,
    ) -> Result<PlaybackBackend> {
        if let Some(path) = cache_path
            && path.is_file()
        {
            self.tts.stop();
            self.audio.load_audio(path)?;
            self.audio.play();
            self.cached_active_line_idx = line_idx;
            self.last_backend = Some(PlaybackBackend::CachedFile);
            return Ok(PlaybackBackend::CachedFile);
        }

        self.audio.pause();
        self.cached_active_line_idx = None;
        self.tts.speak_with_line(text, line_idx)?;
        self.last_backend = Some(PlaybackBackend::LocalTts);
        Ok(PlaybackBackend::LocalTts)
    }

    pub fn stop_all(&mut self) {
        self.audio.pause();
        self.audio.clear_segment_bounds();
        self.cached_active_line_idx = None;
        self.tts.stop();
    }

    pub fn set_rate(&mut self, rate: f64) {
        self.audio.set_rate(rate);
        self.tts.set_rate(rate);
    }

    pub fn rate(&self) -> f64 {
        self.audio.rate()
    }

    pub fn last_backend(&self) -> Option<PlaybackBackend> {
        self.last_backend
    }

    pub fn tick(&mut self) -> (bool, TtsBoundaryUpdate) {
        let audio_changed = self.audio.tick();
        if !self.audio.is_playing() {
            self.cached_active_line_idx = None;
        }
        let mut tts_update = self.tts.poll_boundary();
        if tts_update.active_line_idx.is_none() && self.audio.is_playing() {
            tts_update.active_line_idx = self.cached_active_line_idx;
        }
        (audio_changed, tts_update)
    }

    pub fn audio(&self) -> &AudioController {
        &self.audio
    }

    pub fn audio_mut(&mut self) -> &mut AudioController {
        &mut self.audio
    }

    pub fn tts(&self) -> &TtsEngine {
        &self.tts
    }

    pub fn tts_mut(&mut self) -> &mut TtsEngine {
        &mut self.tts
    }
}
