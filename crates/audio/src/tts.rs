use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use rune::{Speech, SpeechEvent, SpeechOptions, SpeechVoice, SpeechVoiceQuality, UtteranceId};

use crate::{AudioError, MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE, Result};

/// Word/sentence boundary and lifecycle snapshot polled from [`TtsEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TtsBoundaryUpdate {
    pub active_line_idx: Option<usize>,
    pub active_word: Option<Range<usize>>,
    pub active_sentence: Option<Range<usize>>,
    pub events: Vec<SpeechEvent>,
    pub failed_message: Option<String>,
}

/// Offline TTS controller wrapping `rune::Speech` with English voice discovery,
/// `[0.5, 1.5]` rate clamping, multi-line queue tracking, and boundary polling.
pub struct TtsEngine {
    speech: Speech,
    selected_voice: Option<String>,
    rate: f64,
    line_map: HashMap<UtteranceId, usize>,
    active_line_idx: Option<usize>,
    active_word: Option<Range<usize>>,
    active_sentence: Option<Range<usize>>,
}

impl Default for TtsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TtsEngine {
    pub fn new() -> Self {
        Self::with_speech(Speech::new())
    }

    pub fn with_speech(speech: Speech) -> Self {
        Self {
            speech,
            selected_voice: None,
            rate: 1.0,
            line_map: HashMap::new(),
            active_line_idx: None,
            active_sentence: None,
            active_word: None,
        }
    }

    pub fn is_available(&self) -> bool {
        self.speech.is_available()
    }

    pub fn voices(&self) -> Arc<[SpeechVoice]> {
        self.speech.voices()
    }

    pub fn refresh_voices(&self) {
        self.speech.refresh_voices();
    }

    pub fn english_voices(&self) -> Vec<SpeechVoice> {
        english_voices_from(&self.speech.voices())
    }

    /// Picks the best available English voice (Premium/Enhanced > default > en-US > first en*).
    pub fn preferred_english_voice(&self) -> Option<SpeechVoice> {
        preferred_english_voice_from(&self.english_voices())
    }

    pub fn auto_select_english_voice(&mut self) -> Result<SpeechVoice> {
        let voice = self
            .preferred_english_voice()
            .ok_or(AudioError::NoEnglishVoice)?;
        self.selected_voice = Some(voice.id.clone());
        Ok(voice)
    }

    pub fn set_voice(&mut self, voice_id: Option<String>) {
        self.selected_voice = voice_id.filter(|s| !s.trim().is_empty());
    }

    pub fn voice(&self) -> Option<&str> {
        self.selected_voice.as_deref()
    }

    /// Sets speaking rate clamped to `[0.5, 1.5]`; ignores non-finite or non-positive values.
    pub fn set_rate(&mut self, rate: f64) {
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        self.rate = rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    fn build_options(&self) -> Result<SpeechOptions> {
        if !self.speech.is_available() {
            return Err(AudioError::SpeechUnavailable);
        }
        let mut opts = SpeechOptions::new()
            .language("en-US")
            .rate(self.rate as f32);

        if let Some(ref id) = self.selected_voice {
            opts = opts.voice(id.clone());
        } else {
            let all = self.speech.voices();
            let english = english_voices_from(&all);
            if let Some(best) = preferred_english_voice_from(&english) {
                opts = opts.voice(best.id);
            } else if !all.is_empty() {
                return Err(AudioError::NoEnglishVoice);
            }
        }
        Ok(opts)
    }

    /// Applies an atomic `(rate, voice)` snapshot and builds [`SpeechOptions`], optionally reusing
    /// worker-cached availability and preferred English voice ID to avoid redundant blocking
    /// speech-service probes.
    pub fn prepare_speech_options(
        &mut self,
        rate: f64,
        voice: Option<String>,
        cached_available: bool,
        cached_preferred_english_voice_id: Option<&str>,
    ) -> Result<SpeechOptions> {
        self.set_rate(rate);
        self.set_voice(voice);
        if !cached_available && !self.speech.is_available() {
            return Err(AudioError::SpeechUnavailable);
        }
        let mut opts = SpeechOptions::new()
            .language("en-US")
            .rate(self.rate as f32);

        if let Some(ref id) = self.selected_voice {
            opts = opts.voice(id.clone());
        } else if let Some(pref) =
            cached_preferred_english_voice_id.filter(|s| !s.trim().is_empty())
        {
            opts = opts.voice(pref.to_owned());
        } else {
            let all = self.speech.voices();
            let english = english_voices_from(&all);
            if let Some(best) = preferred_english_voice_from(&english) {
                opts = opts.voice(best.id);
            } else if !all.is_empty() {
                return Err(AudioError::NoEnglishVoice);
            }
        }
        Ok(opts)
    }

    /// Dispatches a single utterance using pre-built [`SpeechOptions`], resetting previous line
    /// and boundary tracking.
    pub fn speak_prepared(
        &mut self,
        text: &str,
        line_idx: Option<usize>,
        opts: &SpeechOptions,
    ) -> UtteranceId {
        self.line_map.clear();
        self.active_word = None;
        self.active_sentence = None;
        self.active_line_idx = None;
        let id = self.speech.speak(text, opts);
        if let Some(idx) = line_idx {
            self.line_map.insert(id, idx);
            self.active_line_idx = Some(idx);
        }
        id
    }

    /// Stops any active utterance and enqueues non-empty lines sequentially using pre-built
    /// [`SpeechOptions`].
    pub fn enqueue_lines_prepared(
        &mut self,
        lines: &[String],
        opts: &SpeechOptions,
    ) -> Vec<UtteranceId> {
        self.speech.stop();
        self.line_map.clear();
        self.active_word = None;
        self.active_sentence = None;
        self.active_line_idx = None;

        let mut ids = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let id = self.speech.enqueue(trimmed, opts);
            self.line_map.insert(id, idx);
            if self.active_line_idx.is_none() {
                self.active_line_idx = Some(idx);
            }
            ids.push(id);
        }
        ids
    }

    pub fn speak(&mut self, text: &str) -> Result<UtteranceId> {
        self.speak_with_line(text, None)
    }

    pub fn speak_with_line(&mut self, text: &str, line_idx: Option<usize>) -> Result<UtteranceId> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AudioError::SpeechFailed("empty utterance text".to_owned()));
        }
        let opts = self.build_options()?;
        Ok(self.speak_prepared(trimmed, line_idx, &opts))
    }

    pub fn enqueue_lines(&mut self, lines: &[String]) -> Result<Vec<UtteranceId>> {
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        let opts = self.build_options()?;
        Ok(self.enqueue_lines_prepared(lines, &opts))
    }

    pub fn pause(&self) {
        self.speech.pause();
    }

    pub fn resume(&self) {
        self.speech.resume();
    }

    pub fn stop(&mut self) {
        self.speech.stop();
        self.line_map.clear();
        self.active_line_idx = None;
        self.active_word = None;
        self.active_sentence = None;
    }

    pub fn is_speaking(&self) -> bool {
        self.speech.is_speaking()
    }

    pub fn is_active(&self) -> bool {
        self.speech.is_active()
    }

    pub fn queued_count(&self) -> usize {
        self.speech.queued_count()
    }

    pub fn active_line_idx(&self) -> Option<usize> {
        self.active_line_idx
    }

    pub fn poll_boundary(&mut self) -> TtsBoundaryUpdate {
        let events = self.speech.take_events();
        let mut failed_message = None;

        for ev in &events {
            match ev {
                SpeechEvent::Started { id } => {
                    if let Some(&idx) = self.line_map.get(id) {
                        self.active_line_idx = Some(idx);
                    }
                    self.active_word = None;
                    self.active_sentence = None;
                }
                SpeechEvent::Word { id, byte_range } => {
                    if let Some(&idx) = self.line_map.get(id) {
                        self.active_line_idx = Some(idx);
                    }
                    self.active_word = Some(byte_range.clone());
                }
                SpeechEvent::Sentence { id, byte_range } => {
                    if let Some(&idx) = self.line_map.get(id) {
                        self.active_line_idx = Some(idx);
                    }
                    self.active_sentence = Some(byte_range.clone());
                }
                SpeechEvent::Finished { id } | SpeechEvent::Cancelled { id } => {
                    self.line_map.remove(id);
                    if self.speech.active_utterance().is_none() {
                        self.active_line_idx = None;
                        self.active_word = None;
                        self.active_sentence = None;
                    }
                }
                SpeechEvent::Failed { id, error } => {
                    self.line_map.remove(id);
                    failed_message = Some(error.to_string());
                    if self.speech.active_utterance().is_none() {
                        self.active_line_idx = None;
                        self.active_word = None;
                        self.active_sentence = None;
                    }
                }
                _ => {}
            }
        }

        if let Some(active_id) = self.speech.active_utterance()
            && let Some(&idx) = self.line_map.get(&active_id)
        {
            self.active_line_idx = Some(idx);
        }

        TtsBoundaryUpdate {
            active_line_idx: self.active_line_idx,
            active_word: self.active_word.clone(),
            active_sentence: self.active_sentence.clone(),
            events,
            failed_message,
        }
    }
}

pub(crate) fn english_voices_from(voices: &[SpeechVoice]) -> Vec<SpeechVoice> {
    voices
        .iter()
        .filter(|v| is_english_lang(&v.language))
        .cloned()
        .collect()
}

pub(crate) fn preferred_english_voice_from(english: &[SpeechVoice]) -> Option<SpeechVoice> {
    if english.is_empty() {
        return None;
    }
    let mut sorted = english.to_vec();
    sorted.sort_by_key(|v| {
        let quality_rank = match v.quality {
            SpeechVoiceQuality::Premium => 0,
            SpeechVoiceQuality::Enhanced => 1,
            _ => 2,
        };
        let default_rank = i32::from(!v.is_default);
        let us_rank = i32::from(!v.language.eq_ignore_ascii_case("en-us"));
        (quality_rank, default_rank, us_rank, v.name.clone())
    });
    sorted.into_iter().next()
}

fn is_english_lang(tag: &str) -> bool {
    let lower = tag.trim().to_ascii_lowercase();
    lower == "en" || lower.starts_with("en-") || lower.starts_with("en_")
}
