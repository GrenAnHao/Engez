use std::path::PathBuf;
use std::sync::Arc;

use english_core::{
    CardType, WarmupChallenge, WarmupEvalOutcome, WarmupModePreference, build_warmup_challenge,
    check_warmup_choice, check_warmup_typing, check_warmup_voice, compare_dictation,
};
use rune::{FakeMicrophone, TextEdit};
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::state::{AppState, now_utc_ms};

/// Reusable state for the 4-mode active-recall engine (`Auto` / `Choice` / `Typing` / `Voice`).
#[derive(Debug, Clone)]
pub struct ActiveRecallState {
    pub mode_pref: WarmupModePreference,
    pub challenge: Option<WarmupChallenge>,
    pub input_edit: TextEdit,
    pub selected_choice: Option<usize>,
    pub hint_level: u8,
    pub attempt: Option<WarmupEvalOutcome>,
    pub voice_audio_path: Option<PathBuf>,
    pub voice_status: AsyncStatus<String>,
    pub card_started_at_ms: i64,
}

impl Default for ActiveRecallState {
    fn default() -> Self {
        Self {
            mode_pref: WarmupModePreference::Auto,
            challenge: None,
            input_edit: TextEdit::default(),
            selected_choice: None,
            hint_level: 0,
            attempt: None,
            voice_audio_path: None,
            voice_status: AsyncStatus::Idle,
            card_started_at_ms: 0,
        }
    }
}

/// Fills missing phonetic symbol and part-of-speech from the bundled 29k ECDICT lexicon.
pub fn enrich_warmup_challenge_lexicon(challenge: &mut WarmupChallenge) {
    if (challenge.meta.phonetic.is_none() || challenge.meta.pos.is_none())
        && !challenge.meta.english_target.trim().is_empty()
        && let Some(ext) =
            english_storage::seeds::lookup_extended_lexicon(&challenge.meta.english_target)
    {
        if challenge.meta.phonetic.is_none() {
            challenge.meta.phonetic = ext.phonetic;
        }
        if challenge.meta.pos.is_none() {
            challenge.meta.pos = ext.pos;
        }
    }
}

impl AppState {
    pub fn refresh_review_challenge(&mut self) {
        self.review_recall.input_edit = TextEdit::default();
        self.review_recall.selected_choice = None;
        self.review_recall.hint_level = 0;
        self.review_recall.attempt = None;
        let old_voice_path = self.review_recall.voice_audio_path.take();
        self.asr_review.cancel();
        self.review_recall.voice_status = AsyncStatus::Idle;
        self.review_recall.card_started_at_ms = now_utc_ms();
        if let Some(old) = old_voice_path {
            self.reclaim_unreferenced_owned_recordings([old]);
        }

        let Some(card) = self.current_review.as_ref() else {
            self.review_recall.challenge = None;
            return;
        };
        let item = self.items.iter().find(|it| it.id == card.item_id);
        let mut distractor_lines = Vec::new();
        for u in &self.curriculum_units {
            for l in &u.payload.lines {
                distractor_lines.push(l.text.clone());
                if distractor_lines.len() >= 12 {
                    break;
                }
            }
            if distractor_lines.len() >= 12 {
                break;
            }
        }
        let mut challenge = build_warmup_challenge(
            card,
            item,
            &self.cards,
            &self.builtin_lexicon,
            &distractor_lines,
            self.review_recall.mode_pref,
            self.review_session_done,
        );
        enrich_warmup_challenge_lexicon(&mut challenge);
        self.review_recall.challenge = Some(challenge);
    }

    pub fn review_set_mode(&mut self, pref: WarmupModePreference) {
        self.stop_review_recording_if_active();
        if self.review_recall.mode_pref == pref {
            return;
        }
        self.review_recall.mode_pref = pref;
        self.review_answer_shown = false;
        self.review_dictation_diff = None;
        self.refresh_review_challenge();
    }

    pub fn review_play_audio(&mut self) {
        let Some(card) = self.current_review.as_ref() else {
            return;
        };
        if card.card_type == CardType::Listening {
            if let Err(e) = self.play_review_listening_card() {
                self.last_error = Some((ErrorScope::Review, e.clone(), false));
                self.messages.error(e);
            }
            return;
        }
        let target = self
            .review_recall
            .challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
            .unwrap_or_else(|| card.back.clone());
        if !target.trim().is_empty() {
            self.speak_english(&target);
        }
    }

    pub fn review_choose_option(&mut self, option_idx: usize) {
        let Some(choice) = self
            .review_recall
            .challenge
            .as_ref()
            .and_then(|c| c.choice.as_ref())
        else {
            return;
        };
        let outcome = check_warmup_choice(choice, option_idx);
        self.review_recall.selected_choice = Some(option_idx);
        self.review_recall.attempt = Some(outcome);
        self.review_answer_shown = true;
    }

    pub fn review_submit_typing(&mut self) {
        let Some(expected) = self
            .review_recall
            .challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
        else {
            return;
        };
        let attempt = self.review_recall.input_edit.text.clone();
        if attempt.trim().is_empty() {
            self.messages.warning("请先输入你的答案后再核对");
            return;
        }
        let outcome = check_warmup_typing(&expected, &attempt);
        let diff = compare_dictation(&expected, &attempt);
        self.review_dictation_edit = self.review_recall.input_edit.clone();
        self.review_dictation_diff = Some(diff);
        self.review_recall.attempt = Some(outcome);
        self.review_answer_shown = true;
    }

    pub fn review_request_hint(&mut self) {
        self.review_recall.hint_level = self.review_recall.hint_level.saturating_add(1).min(2);
    }

    pub fn review_reveal_answer(&mut self) {
        self.stop_review_recording_if_active();
        self.review_recall.attempt = Some(WarmupEvalOutcome::GaveUp);
        self.review_answer_shown = true;
    }

    pub fn review_retry_current(&mut self) {
        self.asr_review.cancel();
        self.stop_review_recording_if_active();
        self.review_recall.attempt = None;
        self.review_recall.selected_choice = None;
        self.review_recall.input_edit = TextEdit::default();
        self.review_recall.voice_status = AsyncStatus::Idle;
        self.review_dictation_diff = None;
        self.review_answer_shown = false;
    }

    pub(crate) fn stop_review_recording_if_active(&mut self) {
        if self.review_is_recording
            || matches!(
                self.recording_owner,
                Some(
                    crate::state::RecordingOwner::Recall(
                        crate::review::RecallHost::StandaloneReview
                    ) | crate::state::RecordingOwner::ReviewSpeaking
                )
            )
        {
            let abandoned = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            self.recording_owner = None;
            self.review_is_recording = false;
            self.review_recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub fn review_voice_toggle_recording(&mut self) {
        let res = if self.review_is_recording {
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
        if self.current_review.is_none() {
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
        self.recording_owner = Some(crate::state::RecordingOwner::Recall(
            crate::review::RecallHost::StandaloneReview,
        ));
        self.review_is_recording = true;
        self.review_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        self.asr_review.cancel();
        let old_last = self.review_last_recording_path.replace(out.clone());
        let old_voice = self.review_recall.voice_audio_path.replace(out.clone());
        self.reclaim_unreferenced_owned_recordings(old_last.into_iter().chain(old_voice));
        self.review_recall.voice_status = AsyncStatus::Idle;
        self.review_recall.attempt = None;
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
        self.recording_owner = None;
        self.review_is_recording = false;
        self.review_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        let path = stop_res?;
        self.finish_review_voice_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_review_voice_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let card_id = self.current_review.as_ref().map(|c| c.id);
        let asr_ok = self.ai.has_asr_backend();
        self.review_last_recording_path = Some(path.clone());
        self.review_recall.voice_audio_path = Some(path.clone());

        if asr_ok && let Some(card_id) = card_id {
            self.review_recall.voice_status =
                AsyncStatus::Loading("正在识别你的英文发音...".to_owned());
            let ai = Arc::clone(&self.ai);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            let path_for_task = path.clone();
            let (asr_seq, asr_flag) = self.asr_review.begin();
            self.runtime.spawn(async move {
                match ai
                    .transcribe_with_cancel(&path_for_task, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(transcript) if !asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::ReviewVoiceTranscribed {
                            card_id,
                            audio_path: path_for_task,
                            transcript,
                            asr_seq,
                        });
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        let _ = tx.send(AppEvent::AsrCancelled {
                            scope: ErrorScope::Review,
                            seq: asr_seq,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Review,
                            message: err.to_string(),
                            retryable: err.is_retryable(),
                        });
                    }
                }
                if let Some(w) = waker {
                    w();
                }
            });
        } else {
            self.asr_review.cancel();
            self.review_recall.voice_status = AsyncStatus::Idle;
            self.review_recall.attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
            self.review_answer_shown = true;
            if !auto_stopped {
                self.messages
                    .info("已完成本地录音，可回放自查并与示范发音对比");
            }
        }
    }

    pub fn review_voice_replay_recording(&mut self) {
        let Some(path) = self
            .review_recall
            .voice_audio_path
            .clone()
            .or_else(|| self.review_last_recording_path.clone())
        else {
            return;
        };
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if let Err(e) = audio.load_audio(&path) {
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(1.0);
            audio.play();
            self.listening_is_playing = true;
        }
    }

    pub fn review_voice_use_self_check(&mut self) {
        self.review_recall.voice_status = AsyncStatus::Idle;
        self.review_recall.attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
        self.review_answer_shown = true;
    }

    pub fn apply_review_voice_transcript(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        if self.current_review.as_ref().map(|c| c.id) != Some(card_id) {
            self.reclaim_unreferenced_owned_recordings([audio_path]);
            return;
        }
        let expected = self
            .review_recall
            .challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
            .unwrap_or_default();
        let outcome = check_warmup_voice(&expected, &transcript);
        let old_voice = self.review_recall.voice_audio_path.replace(audio_path);
        self.reclaim_unreferenced_owned_recordings(old_voice);
        self.review_recall.voice_status = AsyncStatus::Ready(transcript);
        self.review_recall.attempt = Some(outcome);
        self.review_answer_shown = true;
    }
}
