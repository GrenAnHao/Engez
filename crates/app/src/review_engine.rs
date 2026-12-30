use std::path::PathBuf;

use english_core::{Card, WarmupModePreference};
use rune::FakeMicrophone;
use uuid::Uuid;

use crate::events::ErrorScope;
pub use crate::review::enrich_warmup_challenge_lexicon;
use crate::review::{RecallContext, RecallHost, RecallSession};
use crate::state::{AppState, RecordingOwner, now_utc_ms};

impl AppState {
    /// Returns a read-only view of the standalone review [`RecallSession`].
    pub fn standalone_recall(&self) -> &RecallSession {
        &self.review.recall
    }

    /// Returns a mutable reference to the standalone review [`RecallSession`].
    pub fn standalone_recall_mut(&mut self) -> &mut RecallSession {
        &mut self.review.recall
    }

    /// Loads an explicit card list into the standalone review session with a fresh `session_epoch`.
    pub fn set_standalone_review_queue(&mut self, cards: Vec<Card>) {
        let epoch = self.next_recall_epoch();
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.start_queue(cards, epoch, &ctx)
        };
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn refresh_review_challenge(&mut self) {
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.refresh_challenge(&ctx)
        };
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_set_mode(&mut self, pref: WarmupModePreference) {
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.set_mode(pref, &ctx)
        };
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_play_audio(&mut self) {
        let effects = self.review.recall.play_audio_effects();
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_choose_option(&mut self, option_idx: usize) {
        self.review.recall.choose_option(option_idx);
    }

    pub fn review_submit_typing(&mut self) {
        let effects = self.review.recall.submit_typing();
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_request_hint(&mut self) {
        self.review.recall.request_hint();
    }

    pub fn review_reveal_answer(&mut self) {
        let effects = self.review.recall.reveal_answer();
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_retry_current(&mut self) {
        let effects = self.review.recall.retry();
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub(crate) fn stop_review_recording_if_active(&mut self) {
        if self.review.recall.is_recording
            || matches!(
                self.recording_owner,
                Some(
                    RecordingOwner::Recall(RecallHost::StandaloneReview)
                        | RecordingOwner::ReviewSpeaking
                )
            )
        {
            let abandoned = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            if matches!(
                self.recording_owner,
                Some(
                    RecordingOwner::Recall(RecallHost::StandaloneReview)
                        | RecordingOwner::ReviewSpeaking
                )
            ) {
                self.recording_owner = None;
            }
            self.review.recall.is_recording = false;
            self.review.recall.recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub fn review_voice_toggle_recording(&mut self) {
        let res = if self.review.recall.is_recording {
            self.review_voice_stop_recording()
        } else {
            self.review_voice_start_recording_inner(None)
        };
        if let Err(e) = res {
            self.last_error = Some((ErrorScope::Review, e.clone(), false));
            self.messages.error(e);
        }
    }

    pub fn review_voice_start_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.review_voice_start_recording_inner(Some(mic))
    }

    fn review_voice_start_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        if self.review.recall.target_card().is_none() {
            return Err("当前没有待复习卡片".to_owned());
        }
        self.paths.ensure_dirs().map_err(|e| e.to_string())?;
        let out = self.paths.next_recording_path();
        {
            let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
            let audio = hybrid.audio_mut();
            let res = match fake {
                Some(mic) => audio.start_recording_with_fake(&out, mic),
                None => audio.start_recording(&out),
            };
            res.map_err(|e| e.to_string())?;
        }
        self.recording_owner = Some(RecordingOwner::Recall(RecallHost::StandaloneReview));
        self.recording_level = 0.0;
        let effects = self.review.recall.begin_voice_recording(out.clone());
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
        Ok(out)
    }

    pub fn review_voice_stop_recording(&mut self) -> Result<PathBuf, String> {
        let stop_res = self
            .hybrid_audio
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut hybrid| {
                hybrid
                    .audio_mut()
                    .stop_recording()
                    .map_err(|e| e.to_string())
            });
        if self.recording_owner == Some(RecordingOwner::Recall(RecallHost::StandaloneReview)) {
            self.recording_owner = None;
        }
        self.review.recall.is_recording = false;
        self.review.recall.recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        let path = match stop_res {
            Ok(path) => path,
            Err(e) => {
                if let Some(p) = self.review.recall.voice_audio_path.take() {
                    self.detach_and_reclaim_abandoned_recording(p);
                }
                return Err(e);
            }
        };
        self.finish_review_voice_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_review_voice_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let asr_ok = self.ai.has_asr_backend();
        let effects = self
            .review
            .recall
            .apply_voice_recording_stopped(path, asr_ok, auto_stopped);
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub fn review_voice_replay_recording(&mut self) {
        if let Some(effect) = self.review.recall.replay_recording_effect() {
            self.execute_recall_effects(RecallHost::StandaloneReview, vec![effect]);
        }
    }

    pub fn review_voice_use_self_check(&mut self) {
        self.review.recall.use_voice_self_check();
    }

    pub fn apply_review_voice_transcript(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        let effects = self
            .review
            .recall
            .apply_voice_transcript_direct(card_id, audio_path, transcript);
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }
}
