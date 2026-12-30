use std::path::Path;

use crate::{AudioController, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackBackend {
    CachedFile,
    LocalTts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhonemePlaybackOutcome {
    pub backend: PlaybackBackend,
    pub fell_back_to_word: bool,
}

/// UI-thread coordinator for cached/file audio playback and recording via [`AudioController`].
///
/// Offline speech synthesis runs exclusively on [`crate::LocalTtsService`]'s dedicated background
/// thread so file playback, recording, and UI rendering never block on OS speech services.
pub struct HybridAudioPlayer {
    audio: AudioController,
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
        Self::with_audio(AudioController::new())
    }

    pub fn with_audio(audio: AudioController) -> Self {
        Self {
            audio,
            last_backend: None,
            cached_active_line_idx: None,
        }
    }

    /// Loads and plays a cached audio file, associating playback with an optional display line
    /// index so only that row highlights while the file is playing.
    pub fn play_cached_file_with_line(
        &mut self,
        path: &Path,
        line_idx: Option<usize>,
    ) -> Result<()> {
        self.audio.load_audio(path)?;
        self.audio.play();
        self.cached_active_line_idx = line_idx;
        self.last_backend = Some(PlaybackBackend::CachedFile);
        Ok(())
    }

    /// Plays an isolated human phoneme audio file when available and readable.
    ///
    /// Returns `true` when the file started playing via [`AudioController`], or `false` when the
    /// file is missing/unreadable (after pausing any active file audio) so the caller can fall
    /// back to the background local TTS service.
    pub fn play_phoneme_clip_file(&mut self, clip_path: &Path) -> bool {
        if clip_path.is_file() {
            self.cached_active_line_idx = None;
            if self.audio.load_audio(clip_path).is_ok() {
                self.audio.play();
                self.last_backend = Some(PlaybackBackend::CachedFile);
                return true;
            }
        }
        self.audio.pause();
        self.cached_active_line_idx = None;
        false
    }

    /// Pauses any active file audio and records [`PlaybackBackend::LocalTts`] right before the
    /// caller dispatches a non-blocking local TTS utterance.
    pub fn pause_for_tts(&mut self) {
        self.audio.pause();
        self.cached_active_line_idx = None;
        self.last_backend = Some(PlaybackBackend::LocalTts);
    }

    pub fn cached_active_line_idx(&self) -> Option<usize> {
        self.cached_active_line_idx
    }

    pub fn stop_all(&mut self) {
        self.audio.pause();
        self.audio.clear_segment_bounds();
        self.cached_active_line_idx = None;
    }

    /// Stops file playback and drops the active `Player` handle so backing files can be deleted
    /// cleanly on platforms (such as Windows) that lock open file handles.
    pub fn stop_and_unload_all(&mut self) {
        self.audio.unload_audio();
        self.cached_active_line_idx = None;
    }

    /// Consumes an asynchronous `PlayerState::Failed` state on the audio player, returning the
    /// failed file path and error message.
    pub fn take_audio_player_failure(&mut self) -> Option<(std::path::PathBuf, String)> {
        let failed = self.audio.take_player_failure()?;
        self.cached_active_line_idx = None;
        Some(failed)
    }

    /// Sets playback rate for file/cached MP3 audio only. Local TTS rate is carried per command
    /// snapshot on [`crate::LocalTtsClient`].
    pub fn set_rate(&mut self, rate: f64) {
        self.audio.set_rate(rate);
    }

    pub fn rate(&self) -> f64 {
        self.audio.rate()
    }

    pub fn last_backend(&self) -> Option<PlaybackBackend> {
        self.last_backend
    }

    pub fn tick(&mut self) -> bool {
        let audio_changed = self.audio.tick();
        if !self.audio.is_playing() {
            self.cached_active_line_idx = None;
        }
        audio_changed
    }

    pub fn audio(&self) -> &AudioController {
        &self.audio
    }

    pub fn audio_mut(&mut self) -> &mut AudioController {
        &mut self.audio
    }
}
