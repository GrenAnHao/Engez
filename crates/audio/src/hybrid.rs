use std::path::Path;

use crate::{AudioController, Result, TtsBoundaryUpdate, TtsEngine};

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

    /// Plays an isolated human phoneme audio file when available and readable; otherwise falls
    /// back gracefully to speaking `fallback_word` via local TTS.
    pub fn play_phoneme_clip(
        &mut self,
        clip_path: &Path,
        fallback_word: &str,
    ) -> Result<PhonemePlaybackOutcome> {
        if clip_path.is_file() {
            self.tts.stop();
            self.cached_active_line_idx = None;
            if self.audio.load_audio(clip_path).is_ok() {
                self.audio.play();
                self.last_backend = Some(PlaybackBackend::CachedFile);
                return Ok(PhonemePlaybackOutcome {
                    backend: PlaybackBackend::CachedFile,
                    fell_back_to_word: false,
                });
            }
        }
        self.audio.pause();
        self.cached_active_line_idx = None;
        self.tts.speak(fallback_word)?;
        self.last_backend = Some(PlaybackBackend::LocalTts);
        Ok(PhonemePlaybackOutcome {
            backend: PlaybackBackend::LocalTts,
            fell_back_to_word: true,
        })
    }

    /// Speaks two words back-to-back via the TTS queue for Same/Different minimal-pair drills.
    pub fn play_word_pair_sequence(&mut self, word_a: &str, word_b: &str) -> Result<()> {
        self.audio.pause();
        self.cached_active_line_idx = None;
        self.tts
            .enqueue_lines(&[word_a.to_owned(), word_b.to_owned()])?;
        self.last_backend = Some(PlaybackBackend::LocalTts);
        Ok(())
    }

    pub fn stop_all(&mut self) {
        self.audio.pause();
        self.audio.clear_segment_bounds();
        self.cached_active_line_idx = None;
        self.tts.stop();
    }

    /// Stops playback/TTS and drops the active `Player` handle so backing files can be deleted
    /// cleanly on platforms (such as Windows) that lock open file handles.
    pub fn stop_and_unload_all(&mut self) {
        self.audio.unload_audio();
        self.cached_active_line_idx = None;
        self.tts.stop();
    }

    /// Consumes an asynchronous `PlayerState::Failed` state on the audio player, returning the
    /// failed file path and error message.
    pub fn take_audio_player_failure(&mut self) -> Option<(std::path::PathBuf, String)> {
        let failed = self.audio.take_player_failure()?;
        self.cached_active_line_idx = None;
        Some(failed)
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
