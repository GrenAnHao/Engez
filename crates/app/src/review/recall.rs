use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use english_core::{
    Card, CardType, CurriculumUnit, DictationDiff, Item, LexiconEntry, ListeningCardFront, Mistake,
    MistakeErrorTag, MistakeSource, Rating, Review, ReviewOutcome, WarmupChallenge,
    WarmupEvalOutcome, WarmupModePreference, build_warmup_challenge, check_warmup_choice,
    check_warmup_typing, check_warmup_voice, classify_spelling_error, compare_dictation, schedule,
};
use rune::TextEdit;
use uuid::Uuid;

use super::enrich_warmup_challenge_lexicon;
use crate::events::{AsyncStatus, ErrorScope};
use crate::state::TranscribeSlot;
use crate::state_mistakes::new_mistake;

/// Identifies which recall host owns a [`RecallSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecallHost {
    GuidedWarmup,
    StandaloneReview,
}

/// Controls whether a rating advances the session queue immediately (rolling back on DB error)
/// or waits for database persistence acknowledgement before advancing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatingAdvanceTiming {
    /// Advance/requeue immediately on submit; restore pre-rating snapshot on persistence error.
    Optimistic,
    /// Keep current card locked (anti-duplicate) until persistence ack arrives, then advance.
    AfterPersistAck,
}

/// Controls how challenge choice distractors are gathered from curriculum units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistractorPolicy {
    /// Collect up to the first 12 lines across `curriculum_units` in order (standalone review).
    StandaloneFirstTwelveCurriculumLines,
    /// Collect all lines of the active unit without truncating; only if `< 4`, backfill from
    /// other curriculum units until reaching at least 12 lines (guided warm-up).
    CurrentUnitLinesThenFillOthers,
}

/// Explicit policy separating standalone review vs guided warm-up product differences while
/// keeping FSRS scheduling, interaction rules, duplicate-rating guards, and rollback unified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallPolicy {
    pub host: RecallHost,
    pub queue_cap: Option<usize>,
    pub sync_current_from_queue_head: bool,
    pub capture_mistake_on_again: bool,
    pub write_unit_progress_on_finish: bool,
    pub advance_timing: RatingAdvanceTiming,
    pub again_toast: &'static str,
    pub empty_queue_fallback_to_due_or_new: bool,
    pub warmup_cap_for_builder: usize,
    pub challenge_distractors: DistractorPolicy,
    pub error_scope: ErrorScope,
    pub replay_falls_back_to_last_recording: bool,
    pub compute_typing_dictation_diff: bool,
}

impl RecallPolicy {
    /// Migration-compatible default policy for standalone review (and mistake-focused review).
    pub const fn standalone_default() -> Self {
        Self {
            host: RecallHost::StandaloneReview,
            queue_cap: None,
            sync_current_from_queue_head: false,
            capture_mistake_on_again: true,
            write_unit_progress_on_finish: false,
            advance_timing: RatingAdvanceTiming::AfterPersistAck,
            again_toast: "已放回本轮队尾，稍后再巩固一次",
            empty_queue_fallback_to_due_or_new: true,
            warmup_cap_for_builder: 8,
            challenge_distractors: DistractorPolicy::StandaloneFirstTwelveCurriculumLines,
            error_scope: ErrorScope::Review,
            replay_falls_back_to_last_recording: true,
            compute_typing_dictation_diff: true,
        }
    }

    /// Migration-compatible default policy for guided-session warm-up review.
    pub const fn guided_warmup_default() -> Self {
        Self {
            host: RecallHost::GuidedWarmup,
            queue_cap: Some(8),
            sync_current_from_queue_head: true,
            capture_mistake_on_again: false,
            write_unit_progress_on_finish: true,
            advance_timing: RatingAdvanceTiming::Optimistic,
            again_toast: "已放回热身队尾，稍后再巩固一次",
            empty_queue_fallback_to_due_or_new: false,
            warmup_cap_for_builder: 8,
            challenge_distractors: DistractorPolicy::CurrentUnitLinesThenFillOthers,
            error_scope: ErrorScope::Guided,
            replay_falls_back_to_last_recording: false,
            compute_typing_dictation_diff: true,
        }
    }
}

/// Snapshot of the active prompt's interactive fields captured prior to an optimistic rating,
/// enabling lossless restoration if database persistence fails.
#[derive(Debug, Clone)]
pub struct PromptSnapshot {
    pub challenge: Option<WarmupChallenge>,
    pub input_edit: TextEdit,
    pub selected_choice: Option<usize>,
    pub hint_level: u8,
    pub attempt: Option<WarmupEvalOutcome>,
    pub answer_shown: bool,
    pub dictation_edit: TextEdit,
    pub dictation_diff: Option<DictationDiff>,
    pub voice_audio_path: Option<PathBuf>,
    pub last_recording_path: Option<PathBuf>,
    pub voice_status: AsyncStatus<String>,
    pub card_started_at_ms: i64,
}

/// In-flight rating attempt tracked per card to block duplicate clicks/keys and support rollback.
#[derive(Debug, Clone)]
pub struct PendingRating {
    pub attempt_id: u64,
    pub session_epoch: u64,
    pub host: RecallHost,
    pub prev_card: Card,
    pub prev_queue_index: usize,
    pub prev_done: usize,
    pub prev_current: Option<Card>,
    pub snapshot: PromptSnapshot,
    pub updated_card: Card,
    pub is_again: bool,
    pub applied_optimistically: bool,
    pub triggered_step_advance: bool,
    /// Recording paths detached during optimistic queue advance and held until persistence
    /// settles (`Ok` or non-restoring `Err`) or the session resets, so rollback never restores a
    /// path whose file was already reclaimed.
    pub deferred_reclaim_paths: Vec<PathBuf>,
}

/// Asynchronous SQLite persistence payload emitted by [`RecallSession::request_rate`].
#[derive(Debug, Clone)]
pub struct RatingPersistJob {
    pub card: Card,
    pub outcome: ReviewOutcome,
    pub review: Review,
    pub updated_card_for_requeue: Option<Card>,
    pub session_epoch: u64,
    pub host: RecallHost,
    pub attempt_id: u64,
    pub applied_optimistically: bool,
    pub capture_mistake: Option<Mistake>,
}

/// Pure side-effect intents returned by [`RecallSession`] transitions and executed by `AppState`.
#[derive(Debug, Clone)]
pub enum RecallEffect {
    SpeakTarget {
        text: String,
    },
    PlayListeningCard {
        card: Card,
    },
    PlaySegmentOrSpeak {
        front: ListeningCardFront,
        fallback_text: String,
    },
    StopRecording,
    ReplayRecording {
        path: PathBuf,
    },
    ReclaimRecordings(Vec<PathBuf>),
    StartVoiceTranscribe {
        host: RecallHost,
        session_epoch: u64,
        card_id: Uuid,
        path: PathBuf,
        seq: u64,
        cancel: Arc<AtomicBool>,
    },
    PersistRating(Box<RatingPersistJob>),
    AdvanceGuidedStep,
    RollbackGuidedStep,
    RefreshCardsAndStats,
    ToastInfo(String),
    ToastWarning(String),
    ToastError {
        scope: ErrorScope,
        message: String,
        retryable: bool,
    },
}

/// Read-only shared context passed into pure [`RecallSession`] transitions.
pub struct RecallContext<'a> {
    pub items: &'a [Item],
    pub cards: &'a [Card],
    pub builtin_lexicon: &'a [LexiconEntry],
    pub curriculum_units: &'a [CurriculumUnit],
    pub current_unit_id: Option<&'a str>,
    pub desired_retention: f64,
    pub now_ms: i64,
}

/// Shared pure active-recall session state machine used by both standalone review and guided
/// warm-up. Owns queue/prompt/recording/voice-ASR slot/pending-rating state and never performs
/// blocking IO directly.
#[derive(Debug)]
pub struct RecallSession {
    pub policy: RecallPolicy,
    pub session_epoch: u64,
    pub queue: Vec<Card>,
    pub current: Option<Card>,
    pub mode_pref: WarmupModePreference,
    pub challenge: Option<WarmupChallenge>,
    pub input_edit: TextEdit,
    pub selected_choice: Option<usize>,
    pub hint_level: u8,
    pub attempt: Option<WarmupEvalOutcome>,
    pub answer_shown: bool,
    pub dictation_edit: TextEdit,
    pub dictation_diff: Option<DictationDiff>,
    pub voice_audio_path: Option<PathBuf>,
    pub voice_status: AsyncStatus<String>,
    pub card_started_at_ms: i64,
    pub done: usize,
    pub is_recording: bool,
    pub recording_elapsed_ms: u64,
    pub last_recording_path: Option<PathBuf>,
    pub voice_slot: TranscribeSlot,
    pub pending_ratings: HashMap<Uuid, PendingRating>,
    pub next_attempt_id: u64,
    /// Tracks whether this session has already emitted `AdvanceGuidedStep` on emptying the warm-up
    /// queue, so a late optimistic rollback of ANY earlier card in a multi-card warm-up emits
    /// `RollbackGuidedStep` once (and never twice) while the learner has not progressed further.
    pub guided_step_advanced: bool,
    /// Set by the guided host once the learner interacts with a post-warmup step after an
    /// optimistic step advance; prevents late rollback from yanking them away from active work.
    pub guided_post_warmup_progressed: bool,
}

impl Clone for RecallSession {
    fn clone(&self) -> Self {
        Self {
            policy: self.policy.clone(),
            session_epoch: self.session_epoch,
            queue: self.queue.clone(),
            current: self.current.clone(),
            mode_pref: self.mode_pref,
            challenge: self.challenge.clone(),
            input_edit: self.input_edit.clone(),
            selected_choice: self.selected_choice,
            hint_level: self.hint_level,
            attempt: self.attempt.clone(),
            answer_shown: self.answer_shown,
            dictation_edit: self.dictation_edit.clone(),
            dictation_diff: self.dictation_diff.clone(),
            voice_audio_path: self.voice_audio_path.clone(),
            voice_status: self.voice_status.clone(),
            card_started_at_ms: self.card_started_at_ms,
            done: self.done,
            is_recording: self.is_recording,
            recording_elapsed_ms: self.recording_elapsed_ms,
            last_recording_path: self.last_recording_path.clone(),
            voice_slot: TranscribeSlot {
                seq: self.voice_slot.seq,
                cancel: Arc::clone(&self.voice_slot.cancel),
            },
            pending_ratings: self.pending_ratings.clone(),
            next_attempt_id: self.next_attempt_id,
            guided_step_advanced: self.guided_step_advanced,
            guided_post_warmup_progressed: self.guided_post_warmup_progressed,
        }
    }
}

impl RecallSession {
    pub fn new(policy: RecallPolicy) -> Self {
        Self {
            policy,
            session_epoch: 0,
            queue: Vec::new(),
            current: None,
            mode_pref: WarmupModePreference::Auto,
            challenge: None,
            input_edit: TextEdit::default(),
            selected_choice: None,
            hint_level: 0,
            attempt: None,
            answer_shown: false,
            dictation_edit: TextEdit::default(),
            dictation_diff: None,
            voice_audio_path: None,
            voice_status: AsyncStatus::Idle,
            card_started_at_ms: 0,
            done: 0,
            is_recording: false,
            recording_elapsed_ms: 0,
            last_recording_path: None,
            voice_slot: TranscribeSlot::default(),
            pending_ratings: HashMap::new(),
            next_attempt_id: 0,
            guided_step_advanced: false,
            guided_post_warmup_progressed: false,
        }
    }

    /// Returns the active card targeted by interactions and rating.
    pub fn target_card(&self) -> Option<&Card> {
        if self.policy.sync_current_from_queue_head {
            self.queue.first()
        } else {
            self.current.as_ref()
        }
    }

    pub fn is_card_rating_pending(&self, card_id: Uuid) -> bool {
        self.pending_ratings.contains_key(&card_id)
    }

    pub fn is_current_rating_pending(&self) -> bool {
        self.target_card()
            .is_some_and(|c| self.pending_ratings.contains_key(&c.id))
    }

    pub fn can_rate_current(&self) -> bool {
        self.target_card()
            .is_some_and(|c| !self.pending_ratings.contains_key(&c.id))
    }

    pub fn mark_guided_post_warmup_progressed(&mut self) {
        self.guided_post_warmup_progressed = true;
    }

    /// Starts or resets a recall queue with a freshly allocated `session_epoch`.
    pub fn start_queue(
        &mut self,
        queue: Vec<Card>,
        session_epoch: u64,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        self.voice_slot.cancel();
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        let mut reclaimed = Vec::new();
        if let Some(old) = self.last_recording_path.take() {
            reclaimed.push(old);
        }
        if let Some(old) = self.voice_audio_path.take() {
            reclaimed.push(old);
        }
        for (_, pending) in self.pending_ratings.drain() {
            reclaimed.extend(pending.deferred_reclaim_paths);
            if let Some(old) = pending.snapshot.voice_audio_path {
                reclaimed.push(old);
            }
            if let Some(old) = pending.snapshot.last_recording_path {
                reclaimed.push(old);
            }
        }

        self.session_epoch = session_epoch;
        self.done = 0;
        self.answer_shown = false;
        self.dictation_edit = TextEdit::default();
        self.dictation_diff = None;
        self.guided_step_advanced = false;
        self.guided_post_warmup_progressed = false;
        self.queue = queue;
        self.current = self.queue.first().cloned();

        reclaimed.extend(self.refresh_challenge_collecting_paths(ctx));
        effects.extend(self.reclaim_effects(reclaimed));
        effects
    }

    /// Explicitly sets the current card (supporting standalone review flows and tests that set a
    /// target card directly without rebuilding a full queue).
    pub fn set_current_card(
        &mut self,
        card: Option<Card>,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        self.current = card.clone();
        if self.policy.sync_current_from_queue_head {
            match card {
                Some(c) => {
                    self.queue.retain(|q| q.id != c.id);
                    self.queue.insert(0, c);
                }
                None => self.queue.clear(),
            }
        }
        self.answer_shown = false;
        self.dictation_diff = None;
        let mut reclaimed: Vec<PathBuf> = self.last_recording_path.take().into_iter().collect();
        reclaimed.extend(self.refresh_challenge_collecting_paths(ctx));
        effects.extend(self.reclaim_effects(reclaimed));
        effects
    }

    /// Collects challenge distractor lines according to `self.policy.challenge_distractors`.
    pub fn build_distractor_lines(&self, ctx: &RecallContext<'_>) -> Vec<String> {
        match self.policy.challenge_distractors {
            DistractorPolicy::StandaloneFirstTwelveCurriculumLines => {
                let mut distractor_lines = Vec::new();
                for u in ctx.curriculum_units {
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
                distractor_lines
            }
            DistractorPolicy::CurrentUnitLinesThenFillOthers => {
                // Preserve exact guided warm-up behavior: collect ALL lines of the current unit
                // without truncating at 12, and only backfill from other units if `< 4`.
                let mut unit_lines: Vec<String> = ctx
                    .current_unit_id
                    .and_then(|uid| ctx.curriculum_units.iter().find(|u| u.id == uid))
                    .map(|u| u.payload.lines.iter().map(|l| l.text.clone()).collect())
                    .unwrap_or_default();
                if unit_lines.len() < 4 {
                    for u in ctx.curriculum_units {
                        if Some(u.id.as_str()) != ctx.current_unit_id {
                            for l in &u.payload.lines {
                                unit_lines.push(l.text.clone());
                            }
                        }
                        if unit_lines.len() >= 12 {
                            break;
                        }
                    }
                }
                unit_lines
            }
        }
    }

    /// Resets per-card interaction fields and rebuilds the active challenge for `target_card()`.
    pub fn refresh_challenge(&mut self, ctx: &RecallContext<'_>) -> Vec<RecallEffect> {
        let candidates = self.refresh_challenge_collecting_paths(ctx);
        self.reclaim_effects(candidates)
    }

    fn refresh_challenge_collecting_paths(&mut self, ctx: &RecallContext<'_>) -> Vec<PathBuf> {
        self.input_edit = TextEdit::default();
        self.selected_choice = None;
        self.hint_level = 0;
        self.attempt = None;
        self.answer_shown = false;
        self.dictation_diff = None;
        let old_voice = self.voice_audio_path.take();
        self.voice_slot.cancel();
        self.voice_status = AsyncStatus::Idle;
        self.card_started_at_ms = ctx.now_ms;

        if self.policy.sync_current_from_queue_head {
            self.current = self.queue.first().cloned();
        }
        let Some(card) = self.target_card().cloned() else {
            self.challenge = None;
            return old_voice.into_iter().collect();
        };

        let item = ctx.items.iter().find(|it| it.id == card.item_id);
        let distractor_lines = self.build_distractor_lines(ctx);
        let mut challenge = build_warmup_challenge(
            &card,
            item,
            ctx.cards,
            ctx.builtin_lexicon,
            &distractor_lines,
            self.mode_pref,
            self.done,
        );
        enrich_warmup_challenge_lexicon(&mut challenge);
        self.challenge = Some(challenge);
        old_voice.into_iter().collect()
    }

    /// Switches recall drill mode preference, stopping active recording and rebuilding challenge
    /// when the mode actually changes.
    pub fn set_mode(
        &mut self,
        pref: WarmupModePreference,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        if self.mode_pref == pref {
            return effects;
        }
        self.mode_pref = pref;
        self.answer_shown = false;
        self.dictation_diff = None;
        effects.extend(self.refresh_challenge(ctx));
        effects
    }

    /// Produces the audio playback intent for the current card according to host policy.
    pub fn play_audio_effects(&self) -> Vec<RecallEffect> {
        match self.policy.host {
            RecallHost::StandaloneReview => {
                let Some(card) = self.target_card() else {
                    return Vec::new();
                };
                if card.card_type == CardType::Listening {
                    return vec![RecallEffect::PlayListeningCard { card: card.clone() }];
                }
                let target = self
                    .challenge
                    .as_ref()
                    .map(|c| c.meta.english_target.clone())
                    .unwrap_or_else(|| card.back.clone());
                if target.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![RecallEffect::SpeakTarget { text: target }]
                }
            }
            RecallHost::GuidedWarmup => {
                let Some(ch) = self.challenge.as_ref() else {
                    return Vec::new();
                };
                if let Some(front) = ch.meta.listening_front.clone()
                    && !front.audio_path.trim().is_empty()
                {
                    return vec![RecallEffect::PlaySegmentOrSpeak {
                        front,
                        fallback_text: ch.meta.english_target.clone(),
                    }];
                }
                if ch.meta.english_target.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![RecallEffect::SpeakTarget {
                        text: ch.meta.english_target.clone(),
                    }]
                }
            }
        }
    }

    /// Evaluates a multiple-choice option selection. Ignores repeat clicks once an attempt already
    /// exists and ignores out-of-bounds indices in both hosts.
    pub fn choose_option(&mut self, option_idx: usize) {
        if self.attempt.is_some() {
            return;
        }
        let Some(choice) = self.challenge.as_ref().and_then(|c| c.choice.as_ref()) else {
            return;
        };
        if option_idx >= choice.options.len() {
            return;
        }
        let outcome = check_warmup_choice(choice, option_idx);
        self.selected_choice = Some(option_idx);
        self.attempt = Some(outcome);
        self.answer_shown = true;
    }

    /// Evaluates the current typing answer. Empty/whitespace input emits a warning toast without
    /// revealing the answer.
    pub fn submit_typing(&mut self) -> Vec<RecallEffect> {
        let Some(expected) = self
            .challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
        else {
            return Vec::new();
        };
        let attempt = self.input_edit.text.clone();
        if attempt.trim().is_empty() {
            return vec![RecallEffect::ToastWarning(
                "请先输入你的答案后再核对".to_owned(),
            )];
        }
        let outcome = check_warmup_typing(&expected, &attempt);
        if self.policy.compute_typing_dictation_diff {
            let diff = compare_dictation(&expected, &attempt);
            self.dictation_edit = self.input_edit.clone();
            self.dictation_diff = Some(diff);
        }
        self.attempt = Some(outcome);
        self.answer_shown = true;
        Vec::new()
    }

    /// Increments the progressive typing hint level, clamped at `2`.
    pub fn request_hint(&mut self) {
        self.hint_level = self.hint_level.saturating_add(1).min(2);
    }

    /// Reveals the answer (`WarmupEvalOutcome::GaveUp`), cancels any in-flight voice ASR, and
    /// stops active voice recording.
    pub fn reveal_answer(&mut self) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        self.voice_slot.cancel();
        self.voice_status = AsyncStatus::Idle;
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        self.attempt = Some(WarmupEvalOutcome::GaveUp);
        self.answer_shown = true;
        effects
    }

    /// Resets attempt state for retrying the current card while preserving `hint_level` and
    /// `voice_audio_path`.
    pub fn retry(&mut self) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        self.voice_slot.cancel();
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        self.attempt = None;
        self.selected_choice = None;
        self.input_edit = TextEdit::default();
        self.voice_status = AsyncStatus::Idle;
        self.dictation_diff = None;
        self.answer_shown = false;
        effects
    }

    /// Transitions session state when voice recording starts successfully.
    pub fn begin_voice_recording(&mut self, output_path: PathBuf) -> Vec<RecallEffect> {
        self.voice_slot.cancel();
        self.is_recording = true;
        self.recording_elapsed_ms = 0;
        self.voice_status = AsyncStatus::Idle;
        self.attempt = None;
        let mut candidates = Vec::new();
        if let Some(old) = self.voice_audio_path.replace(output_path.clone()) {
            candidates.push(old);
        }
        if self.policy.replay_falls_back_to_last_recording
            && let Some(old_last) = self.last_recording_path.replace(output_path)
        {
            candidates.push(old_last);
        }
        self.reclaim_effects(candidates)
    }

    /// Transitions session state when voice recording finishes (manually or auto-stopped),
    /// emitting either a transcription task intent or falling back to local self-check.
    pub fn apply_voice_recording_stopped(
        &mut self,
        path: PathBuf,
        asr_available: bool,
        auto_stopped: bool,
    ) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        self.is_recording = false;
        self.recording_elapsed_ms = 0;
        let mut candidates = Vec::new();
        if let Some(old) = self.voice_audio_path.replace(path.clone()) {
            candidates.push(old);
        }
        if self.policy.replay_falls_back_to_last_recording
            && let Some(old_last) = self.last_recording_path.replace(path.clone())
        {
            candidates.push(old_last);
        }
        effects.extend(self.reclaim_effects(candidates));
        if asr_available && let Some(card_id) = self.target_card().map(|c| c.id) {
            let (seq, cancel) = self.voice_slot.begin();
            self.voice_status = AsyncStatus::Loading("正在识别你的英文发音...".to_owned());
            effects.push(RecallEffect::StartVoiceTranscribe {
                host: self.policy.host,
                session_epoch: self.session_epoch,
                card_id,
                path,
                seq,
                cancel,
            });
        } else {
            self.voice_slot.cancel();
            self.voice_status = AsyncStatus::Idle;
            self.attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
            self.answer_shown = true;
            if !auto_stopped {
                effects.push(RecallEffect::ToastInfo(
                    "已完成本地录音，可回放自查并与示范发音对比".to_owned(),
                ));
            }
        }
        effects
    }

    /// Returns the recording replay intent, obeying `replay_falls_back_to_last_recording`.
    pub fn replay_recording_effect(&self) -> Option<RecallEffect> {
        let path = self.voice_audio_path.clone().or_else(|| {
            self.policy
                .replay_falls_back_to_last_recording
                .then(|| self.last_recording_path.clone())
                .flatten()
        })?;
        Some(RecallEffect::ReplayRecording { path })
    }

    /// Switches current voice prompt to self-check mode and reveals the answer.
    pub fn use_voice_self_check(&mut self) {
        self.voice_slot.cancel();
        self.voice_status = AsyncStatus::Idle;
        self.attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
        self.answer_shown = true;
    }

    /// Applies an asynchronous ASR transcript only when all four guards hold:
    /// `session_epoch` matches, `voice_slot` is active for `seq`, target card matches `card_id`,
    /// and `voice_status.is_loading()`.
    pub fn apply_voice_transcript(
        &mut self,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) -> Vec<RecallEffect> {
        if session_epoch != self.session_epoch
            || !self.voice_slot.is_active(seq)
            || self.target_card().map(|c| c.id) != Some(card_id)
            || !self.voice_status.is_loading()
        {
            return self.reclaim_effects(vec![audio_path]);
        }
        self.apply_voice_transcript_inner(audio_path, transcript)
    }

    /// Direct transcript application helper (for legacy `apply_warmup_voice_transcript` /
    /// `WarmupVoiceTranscribed` compatibility callers that simulate transcript arrival without
    /// first entering `AsyncStatus::Loading`).
    pub fn apply_voice_transcript_direct(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) -> Vec<RecallEffect> {
        if self.target_card().map(|c| c.id) != Some(card_id) {
            return self.reclaim_effects(vec![audio_path]);
        }
        self.apply_voice_transcript_inner(audio_path, transcript)
    }

    fn apply_voice_transcript_inner(
        &mut self,
        audio_path: PathBuf,
        transcript: String,
    ) -> Vec<RecallEffect> {
        let expected = self
            .challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
            .unwrap_or_default();
        let outcome = check_warmup_voice(&expected, &transcript);
        let mut candidates = Vec::new();
        if let Some(old) = self.voice_audio_path.replace(audio_path.clone()) {
            candidates.push(old);
        }
        if self.policy.replay_falls_back_to_last_recording
            && let Some(old_last) = self.last_recording_path.replace(audio_path)
        {
            candidates.push(old_last);
        }
        self.voice_status = AsyncStatus::Ready(transcript);
        self.attempt = Some(outcome);
        self.answer_shown = true;
        self.reclaim_effects(candidates)
    }

    /// Collects all recording paths currently referenced by this session (active voice slot,
    /// last recording fallback, and any optimistic rollback snapshots / deferred reclaim paths).
    pub fn collect_all_recording_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(p) = &self.voice_audio_path {
            out.push(p.clone());
        }
        if let Some(p) = &self.last_recording_path {
            out.push(p.clone());
        }
        for pending in self.pending_ratings.values() {
            if let Some(p) = &pending.snapshot.voice_audio_path {
                out.push(p.clone());
            }
            if let Some(p) = &pending.snapshot.last_recording_path {
                out.push(p.clone());
            }
            out.extend(pending.deferred_reclaim_paths.iter().cloned());
        }
        out
    }

    /// Detaches an abandoned recording path from active session slots so it can be reclaimed.
    pub fn detach_recording_path(&mut self, path: &std::path::Path) {
        if self.voice_audio_path.as_deref() == Some(path) {
            self.voice_audio_path = None;
        }
        if self.last_recording_path.as_deref() == Some(path) {
            self.last_recording_path = None;
        }
    }

    /// Applies an asynchronous ASR error only when all four guards hold (stale or cancelled
    /// errors never clobber newer cards or active loading states).
    pub fn apply_voice_failed(
        &mut self,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        message: String,
        retryable: bool,
    ) -> Vec<RecallEffect> {
        if session_epoch != self.session_epoch
            || !self.voice_slot.is_active(seq)
            || self.target_card().map(|c| c.id) != Some(card_id)
            || !self.voice_status.is_loading()
        {
            return Vec::new();
        }
        self.voice_status = AsyncStatus::Error {
            message: message.clone(),
            retryable,
        };
        vec![RecallEffect::ToastError {
            scope: self.policy.error_scope,
            message,
            retryable,
        }]
    }

    /// Clears loading state on ASR cancellation only when `session_epoch` and `seq` match.
    pub fn cancel_voice_loading(&mut self, session_epoch: u64, seq: u64) {
        if session_epoch == self.session_epoch
            && self.voice_slot.is_current(seq)
            && self.voice_status.is_loading()
        {
            self.voice_status = AsyncStatus::Idle;
        }
    }

    /// Removes cards that no longer exist in `ctx.cards` from `queue` and `current`, refreshing
    /// the active challenge if the current card was deleted or replaced at the queue head.
    pub fn prune_to_existing_cards(&mut self, ctx: &RecallContext<'_>) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        let existing = |id: Uuid| ctx.cards.iter().any(|c| c.id == id);
        self.queue.retain(|c| existing(c.id));

        let current_missing = self.current.as_ref().is_some_and(|c| !existing(c.id));
        let head_changed = self.policy.sync_current_from_queue_head
            && self.current.as_ref().map(|c| c.id) != self.queue.first().map(|c| c.id);
        if current_missing || head_changed {
            self.current = self.queue.first().cloned();
            self.answer_shown = false;
            self.dictation_diff = None;
            if self.is_recording {
                self.is_recording = false;
                self.recording_elapsed_ms = 0;
                effects.push(RecallEffect::StopRecording);
            }
            let mut reclaimed: Vec<PathBuf> = self.last_recording_path.take().into_iter().collect();
            reclaimed.extend(self.refresh_challenge_collecting_paths(ctx));
            effects.extend(self.reclaim_effects(reclaimed));
        }
        effects
    }

    /// Schedules FSRS review for the current card, blocks duplicate submission while pending,
    /// applies optimistic queue advancement if configured, and emits `PersistRating`.
    pub fn request_rate(&mut self, rating: Rating, ctx: &RecallContext<'_>) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        if self.is_recording {
            self.is_recording = false;
            self.recording_elapsed_ms = 0;
            effects.push(RecallEffect::StopRecording);
        }
        let Some(card) = self.target_card().cloned() else {
            return effects;
        };
        if self.pending_ratings.contains_key(&card.id) {
            return effects;
        }

        let outcome = match schedule(&card, rating, ctx.now_ms, ctx.desired_retention) {
            Ok(out) => out,
            Err(err) => {
                effects.push(RecallEffect::ToastError {
                    scope: self.policy.error_scope,
                    message: err.to_string(),
                    retryable: false,
                });
                return effects;
            }
        };

        let mut updated_card = card.clone();
        updated_card.due = outcome.next_due_ms;
        updated_card.stability = outcome.stability;
        updated_card.difficulty = outcome.difficulty;
        updated_card.reps = outcome.reps;
        updated_card.lapses = outcome.lapses;
        updated_card.last_review = Some(outcome.last_review);

        let elapsed_ms =
            (self.card_started_at_ms > 0).then(|| (ctx.now_ms - self.card_started_at_ms).max(0));
        let review = Review {
            id: Uuid::new_v4(),
            card_id: card.id,
            rating,
            reviewed_at: ctx.now_ms,
            elapsed_ms,
        };
        let is_again = rating == Rating::Again;
        let capture_mistake = (is_again && self.policy.capture_mistake_on_again)
            .then(|| self.build_again_mistake(&card, ctx.now_ms));

        let snapshot = self.capture_prompt_snapshot();
        let prev_queue_index = self.queue.iter().position(|c| c.id == card.id).unwrap_or(0);
        let prev_done = self.done;
        let prev_current = self.current.clone();

        self.next_attempt_id = self.next_attempt_id.wrapping_add(1).max(1);
        let attempt_id = self.next_attempt_id;
        let applied_optimistically = self.policy.advance_timing == RatingAdvanceTiming::Optimistic;

        let mut triggered_step_advance = false;
        let mut deferred_reclaim_paths = Vec::new();
        if applied_optimistically {
            let (adv_effects, deferred_paths, advanced_step) = self.apply_queue_advance(
                card.id,
                is_again.then(|| updated_card.clone()),
                ctx,
                true,
            );
            triggered_step_advance = advanced_step;
            deferred_reclaim_paths = deferred_paths;
            effects.extend(adv_effects);
        }

        self.pending_ratings.insert(
            card.id,
            PendingRating {
                attempt_id,
                session_epoch: self.session_epoch,
                host: self.policy.host,
                prev_card: card.clone(),
                prev_queue_index,
                prev_done,
                prev_current,
                snapshot,
                updated_card: updated_card.clone(),
                is_again,
                applied_optimistically,
                triggered_step_advance,
                deferred_reclaim_paths,
            },
        );

        effects.push(RecallEffect::PersistRating(Box::new(RatingPersistJob {
            card,
            outcome,
            review,
            updated_card_for_requeue: is_again.then_some(updated_card),
            session_epoch: self.session_epoch,
            host: self.policy.host,
            attempt_id,
            applied_optimistically,
            capture_mistake,
        })));
        effects
    }

    /// Idempotently settles a previously dispatched rating persistence attempt.
    ///
    /// - Late settlements from an exited `session_epoch` never mutate the current session queue
    ///   or prompt state.
    /// - `Ok` in `AfterPersistAck` advances/requeues the card and emits `RefreshCardsAndStats`;
    ///   `Ok` in `Optimistic` releases the pending lock, reclaims any deferred snapshot recordings,
    ///   and emits `RefreshCardsAndStats` without advancing a second time.
    /// - `Err` in `AfterPersistAck` leaves queue/prompt untouched and releases the lock for retry.
    /// - `Err` in `Optimistic` undoes only this rating's own `done` delta (never clobbering
    ///   concurrent completions), restores pre-rating queue position and `PromptSnapshot` unless
    ///   the card was deleted from `ctx.cards` in the meantime (preserving the current next card's
    ///   draft if the target card did not change), cleans up any displaced recording/ASR state,
    ///   and emits `RollbackGuidedStep` once when the session previously advanced past warm-up and
    ///   the learner has not progressed in post-warmup steps.
    pub fn apply_rating_settled(
        &mut self,
        card_id: Uuid,
        session_epoch: u64,
        attempt_id: u64,
        result: Result<i64, String>,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        if session_epoch != self.session_epoch {
            let mut effects = Vec::new();
            if let Some(p) = self.pending_ratings.get(&card_id)
                && p.session_epoch == session_epoch
                && (attempt_id == 0 || p.attempt_id == attempt_id)
                && let Some(removed) = self.pending_ratings.remove(&card_id)
            {
                effects.extend(self.reclaim_effects(Self::pending_recording_paths(removed)));
            }
            match result {
                Ok(_) => effects.push(RecallEffect::RefreshCardsAndStats),
                Err(message) => effects.push(RecallEffect::ToastError {
                    scope: self.policy.error_scope,
                    message,
                    retryable: true,
                }),
            }
            return effects;
        }

        let matches_pending = self.pending_ratings.get(&card_id).is_some_and(|p| {
            p.session_epoch == session_epoch && (attempt_id == 0 || p.attempt_id == attempt_id)
        });
        if !matches_pending {
            return Vec::new();
        }
        let pending = self
            .pending_ratings
            .remove(&card_id)
            .expect("pending rating verified present");

        match result {
            Ok(_next_due_ms) => {
                let mut effects = Vec::new();
                if pending.applied_optimistically {
                    effects.extend(self.reclaim_effects(Self::pending_recording_paths(pending)));
                } else {
                    let still_in_session = self.queue.iter().any(|c| c.id == card_id)
                        || self.current.as_ref().is_some_and(|c| c.id == card_id);
                    if still_in_session {
                        let (adv_effects, _, _) = self.apply_queue_advance(
                            card_id,
                            pending.is_again.then_some(pending.updated_card),
                            ctx,
                            false,
                        );
                        effects.extend(adv_effects);
                    }
                }
                effects.push(RecallEffect::RefreshCardsAndStats);
                effects
            }
            Err(message) => {
                let mut effects = Vec::new();
                if pending.applied_optimistically {
                    if !pending.is_again {
                        self.done = self.done.saturating_sub(1);
                    }
                    let prev_target_id = self.target_card().map(|c| c.id);
                    self.queue.retain(|c| c.id != card_id);
                    let card_still_exists = ctx.cards.iter().any(|c| c.id == card_id);
                    if card_still_exists {
                        let insert_idx = pending.prev_queue_index.min(self.queue.len());
                        self.queue.insert(insert_idx, pending.prev_card);
                        self.current = if self.policy.sync_current_from_queue_head {
                            self.queue.first().cloned()
                        } else {
                            pending.prev_current
                        };
                        let mut reclaim_candidates = pending.deferred_reclaim_paths;
                        if self.target_card().map(|c| c.id) == Some(card_id) {
                            if self.is_recording {
                                self.is_recording = false;
                                self.recording_elapsed_ms = 0;
                                effects.push(RecallEffect::StopRecording);
                            }
                            self.voice_slot.cancel();
                            if let Some(p) = self.voice_audio_path.take() {
                                reclaim_candidates.push(p);
                            }
                            if let Some(p) = self.last_recording_path.take() {
                                reclaim_candidates.push(p);
                            }
                            self.restore_prompt_snapshot(pending.snapshot);
                        } else {
                            if let Some(p) = pending.snapshot.voice_audio_path {
                                reclaim_candidates.push(p);
                            }
                            if let Some(p) = pending.snapshot.last_recording_path {
                                reclaim_candidates.push(p);
                            }
                            if self.target_card().map(|c| c.id) != prev_target_id {
                                if self.is_recording {
                                    self.is_recording = false;
                                    self.recording_elapsed_ms = 0;
                                    effects.push(RecallEffect::StopRecording);
                                }
                                if let Some(p) = self.last_recording_path.take() {
                                    reclaim_candidates.push(p);
                                }
                                reclaim_candidates
                                    .extend(self.refresh_challenge_collecting_paths(ctx));
                            }
                        }
                        effects.extend(self.reclaim_effects(reclaim_candidates));
                        if self.guided_step_advanced && !self.guided_post_warmup_progressed {
                            self.guided_step_advanced = false;
                            effects.push(RecallEffect::RollbackGuidedStep);
                        }
                    } else {
                        // Ghost-card invariant: never resurrect a card deleted while in flight.
                        if self.policy.sync_current_from_queue_head
                            || self.current.as_ref().is_some_and(|c| c.id == card_id)
                        {
                            self.current = self.queue.first().cloned();
                        }
                        let mut reclaim_candidates = Self::pending_recording_paths(pending);
                        let new_target_id = self.target_card().map(|c| c.id);
                        if new_target_id != prev_target_id {
                            if self.is_recording {
                                self.is_recording = false;
                                self.recording_elapsed_ms = 0;
                                effects.push(RecallEffect::StopRecording);
                            }
                            if let Some(old_last) = self.last_recording_path.take() {
                                reclaim_candidates.push(old_last);
                            }
                            reclaim_candidates.extend(self.refresh_challenge_collecting_paths(ctx));
                        }
                        effects.extend(self.reclaim_effects(reclaim_candidates));
                    }
                }
                effects.push(RecallEffect::ToastError {
                    scope: self.policy.error_scope,
                    message,
                    retryable: true,
                });
                effects
            }
        }
    }

    /// Compatibility settlement path for legacy `AppEvent::CardRated` events (including synthetic
    /// test events injected without a preceding `request_rate` call).
    pub fn apply_legacy_card_rated(
        &mut self,
        card_id: Uuid,
        next_due_ms: i64,
        requeue_card: Option<Card>,
        from_review_queue: bool,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        if from_review_queue && self.pending_ratings.contains_key(&card_id) {
            return self.apply_rating_settled(card_id, self.session_epoch, 0, Ok(next_due_ms), ctx);
        }
        let mut effects = Vec::new();
        if let Some(removed) = self.pending_ratings.remove(&card_id) {
            effects.extend(self.reclaim_effects(Self::pending_recording_paths(removed)));
        }
        if from_review_queue && self.queue.iter().any(|c| c.id == card_id) {
            let (adv_effects, _, _) = self.apply_queue_advance(card_id, requeue_card, ctx, false);
            effects.extend(adv_effects);
        }
        effects.push(RecallEffect::RefreshCardsAndStats);
        effects
    }

    fn apply_queue_advance(
        &mut self,
        card_id: Uuid,
        requeue_card: Option<Card>,
        ctx: &RecallContext<'_>,
        defer_reclaim: bool,
    ) -> (Vec<RecallEffect>, Vec<PathBuf>, bool) {
        let mut effects = Vec::new();
        self.queue.retain(|c| c.id != card_id);
        let is_again = requeue_card.is_some();
        if let Some(updated) = requeue_card {
            self.queue.push(updated);
            effects.push(RecallEffect::ToastInfo(self.policy.again_toast.to_owned()));
        } else {
            self.done = self.done.saturating_add(1);
        }

        self.answer_shown = false;
        self.dictation_edit = TextEdit::default();
        self.dictation_diff = None;
        self.is_recording = false;
        self.recording_elapsed_ms = 0;
        let mut removed_paths: Vec<PathBuf> = self.last_recording_path.take().into_iter().collect();
        self.current = self.queue.first().cloned();
        removed_paths.extend(self.refresh_challenge_collecting_paths(ctx));

        let deferred = if defer_reclaim {
            let mut unique = Vec::new();
            for p in removed_paths {
                if !unique.contains(&p) {
                    unique.push(p);
                }
            }
            unique
        } else {
            effects.extend(self.reclaim_effects(removed_paths));
            Vec::new()
        };

        let advanced_step =
            !is_again && self.queue.is_empty() && self.policy.write_unit_progress_on_finish;
        if advanced_step {
            self.guided_step_advanced = true;
            self.guided_post_warmup_progressed = false;
            effects.push(RecallEffect::AdvanceGuidedStep);
        }
        (effects, deferred, advanced_step)
    }

    fn pending_recording_paths(pending: PendingRating) -> Vec<PathBuf> {
        let mut paths = pending.deferred_reclaim_paths;
        if let Some(p) = pending.snapshot.voice_audio_path {
            paths.push(p);
        }
        if let Some(p) = pending.snapshot.last_recording_path {
            paths.push(p);
        }
        paths
    }

    fn is_path_referenced(&self, path: &PathBuf) -> bool {
        if self.voice_audio_path.as_ref() == Some(path)
            || self.last_recording_path.as_ref() == Some(path)
        {
            return true;
        }
        self.pending_ratings.values().any(|p| {
            p.snapshot.voice_audio_path.as_ref() == Some(path)
                || p.snapshot.last_recording_path.as_ref() == Some(path)
                || p.deferred_reclaim_paths.iter().any(|d| d == path)
        })
    }

    fn reclaim_effects(&self, candidates: Vec<PathBuf>) -> Vec<RecallEffect> {
        let mut unique = Vec::new();
        for path in candidates {
            if !self.is_path_referenced(&path) && !unique.contains(&path) {
                unique.push(path);
            }
        }
        if unique.is_empty() {
            Vec::new()
        } else {
            vec![RecallEffect::ReclaimRecordings(unique)]
        }
    }

    fn capture_prompt_snapshot(&self) -> PromptSnapshot {
        PromptSnapshot {
            challenge: self.challenge.clone(),
            input_edit: self.input_edit.clone(),
            selected_choice: self.selected_choice,
            hint_level: self.hint_level,
            attempt: self.attempt.clone(),
            answer_shown: self.answer_shown,
            dictation_edit: self.dictation_edit.clone(),
            dictation_diff: self.dictation_diff.clone(),
            voice_audio_path: self.voice_audio_path.clone(),
            last_recording_path: self.last_recording_path.clone(),
            voice_status: self.voice_status.clone(),
            card_started_at_ms: self.card_started_at_ms,
        }
    }

    fn restore_prompt_snapshot(&mut self, snap: PromptSnapshot) {
        self.challenge = snap.challenge;
        self.input_edit = snap.input_edit;
        self.selected_choice = snap.selected_choice;
        self.hint_level = snap.hint_level;
        self.attempt = snap.attempt;
        self.answer_shown = snap.answer_shown;
        self.dictation_edit = snap.dictation_edit;
        self.dictation_diff = snap.dictation_diff;
        self.voice_audio_path = snap.voice_audio_path;
        self.last_recording_path = snap.last_recording_path;
        self.voice_status = if snap.voice_status.is_loading() {
            AsyncStatus::Idle
        } else {
            snap.voice_status
        };
        self.card_started_at_ms = snap.card_started_at_ms;
    }

    fn build_again_mistake(&self, card: &Card, now_ms: i64) -> Mistake {
        let (source, error_tag, detail_json, orig, corr) = match card.card_type {
            CardType::Word => {
                let target = self
                    .challenge
                    .as_ref()
                    .map(|c| c.meta.english_target.clone())
                    .unwrap_or_else(|| card.back.clone());
                let typed = self.input_edit.text.trim().to_owned();
                if self.dictation_diff.is_some() && !typed.is_empty() {
                    let pat = classify_spelling_error(&target, &typed);
                    (
                        MistakeSource::Spelling,
                        pat.tag,
                        Some(pat.detail_json),
                        typed,
                        target,
                    )
                } else {
                    let meaning = self
                        .challenge
                        .as_ref()
                        .map(|c| c.meta.meaning_zh.clone())
                        .filter(|m| !m.trim().is_empty())
                        .unwrap_or_else(|| card.back.clone());
                    (
                        MistakeSource::Vocab,
                        MistakeErrorTag::VOCAB_MEANING,
                        None,
                        meaning,
                        target,
                    )
                }
            }
            CardType::Listening => (
                MistakeSource::Listening,
                MistakeErrorTag::LISTENING_UNKNOWN_WORD,
                None,
                self.input_edit.text.trim().to_owned(),
                card.back.clone(),
            ),
            CardType::Speaking => (
                MistakeSource::Speaking,
                MistakeErrorTag::SPEAKING_EXPRESSION,
                None,
                card.front.clone(),
                card.back.clone(),
            ),
            CardType::Sentence => (
                MistakeSource::Grammar,
                MistakeErrorTag::GRAMMAR_USAGE,
                None,
                card.front.clone(),
                card.back.clone(),
            ),
        };
        new_mistake(
            orig,
            corr,
            Some("复习忘记".to_owned()),
            source,
            None,
            Some(error_tag.to_owned()),
            None,
            detail_json,
            now_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use english_core::{CefrLevel, ItemKind, UnitLine, UnitOrigin, UnitPayload};

    fn mk_item(word: &str, meaning: &str) -> Item {
        Item {
            id: Uuid::new_v4(),
            kind: ItemKind::Word,
            text: word.to_owned(),
            translation: Some(meaning.to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        }
    }

    fn mk_card(item: &Item, reps: i32) -> Card {
        Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Word,
            front: item.text.clone(),
            back: item.translation.clone().unwrap_or_default(),
            due: 100,
            stability: if reps > 0 { 2.5 } else { 0.0 },
            difficulty: if reps > 0 { 5.0 } else { 0.0 },
            reps,
            lapses: 0,
            last_review: (reps > 0).then_some(1_000),
            created_at: 1_000,
        }
    }

    fn mk_unit(id: &str, line_count: usize, prefix: &str) -> CurriculumUnit {
        CurriculumUnit {
            id: id.to_owned(),
            slug: id.to_owned(),
            title: id.to_owned(),
            cefr: CefrLevel::A1,
            goal_tag: "daily".to_owned(),
            ord: 1,
            est_minutes: 10,
            origin: UnitOrigin::Builtin,
            summary: String::new(),
            payload: UnitPayload {
                lines: (0..line_count)
                    .map(|i| UnitLine {
                        speaker: None,
                        text: format!("{prefix} line {i}"),
                        translation: format!("翻译 {i}"),
                    })
                    .collect(),
                key_vocab: Vec::new(),
                exercises: Vec::new(),
                speaking_prompts: Vec::new(),
            },
            created_at: 1_000,
        }
    }

    fn extract_persist_job(effects: &[RecallEffect]) -> &RatingPersistJob {
        effects
            .iter()
            .find_map(|e| match e {
                RecallEffect::PersistRating(job) => Some(job.as_ref()),
                _ => None,
            })
            .expect("expected PersistRating effect")
    }

    #[test]
    fn choice_second_click_ignored_after_attempt() {
        let items = vec![
            mk_item("apple", "苹果"),
            mk_item("river", "河流"),
            mk_item("bridge", "桥梁"),
            mk_item("window", "窗户"),
        ];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 10_000,
        };

        for policy in [
            RecallPolicy::standalone_default(),
            RecallPolicy::guided_warmup_default(),
        ] {
            let mut s = RecallSession::new(policy);
            s.mode_pref = WarmupModePreference::Choice;
            s.start_queue(vec![cards[0].clone()], 1, &ctx);
            let opt_len = s
                .challenge
                .as_ref()
                .and_then(|c| c.choice.as_ref())
                .map(|ch| ch.options.len())
                .unwrap_or(0);
            assert!(opt_len >= 2);

            // Out-of-bounds click is ignored before any attempt.
            s.choose_option(opt_len + 5);
            assert!(s.attempt.is_none());
            assert!(!s.answer_shown);

            // First valid click locks choice & attempt.
            s.choose_option(0);
            let first_attempt = s.attempt.clone();
            assert_eq!(s.selected_choice, Some(0));
            assert!(first_attempt.is_some());
            assert!(s.answer_shown);

            // Second click on another option MUST be ignored.
            s.choose_option(1);
            assert_eq!(s.selected_choice, Some(0));
            assert_eq!(s.attempt, first_attempt);
        }
    }

    #[test]
    fn typing_hint_reveal_retry_rules_match_spec() {
        let items = vec![mk_item("horizon", "地平线")];
        let cards = vec![mk_card(&items[0], 0)];
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 20_000,
        };

        for policy in [
            RecallPolicy::standalone_default(),
            RecallPolicy::guided_warmup_default(),
        ] {
            let mut s = RecallSession::new(policy);
            s.mode_pref = WarmupModePreference::Typing;
            s.start_queue(vec![cards[0].clone()], 1, &ctx);

            // Hint caps strictly at 2.
            for _ in 0..4 {
                s.request_hint();
            }
            assert_eq!(s.hint_level, 2);

            // Blank submit warns and does NOT reveal answer.
            s.input_edit.text = "   ".to_owned();
            let effects = s.submit_typing();
            assert!(
                effects
                    .iter()
                    .any(|e| matches!(e, RecallEffect::ToastWarning(_)))
            );
            assert!(!s.answer_shown);
            assert!(s.attempt.is_none());

            // Non-empty case/punctuation-insensitive match evaluates identically & records diff.
            s.input_edit.text = "  HORIZON! ".to_owned();
            let effects = s.submit_typing();
            assert!(effects.is_empty());
            assert!(s.answer_shown);
            assert!(matches!(s.attempt, Some(WarmupEvalOutcome::Correct { .. })));
            assert!(s.dictation_diff.is_some());

            // Reveal marks GaveUp.
            s.reveal_answer();
            assert_eq!(s.attempt, Some(WarmupEvalOutcome::GaveUp));
            assert!(s.answer_shown);

            // Retry keeps hint_level and voice_audio_path, clears input/choice/attempt/diff/shown.
            let kept_audio = PathBuf::from("audio/kept.wav");
            s.voice_audio_path = Some(kept_audio.clone());
            s.retry();
            assert_eq!(s.hint_level, 2);
            assert_eq!(s.voice_audio_path.as_ref(), Some(&kept_audio));
            assert!(s.input_edit.text.is_empty());
            assert!(s.selected_choice.is_none());
            assert!(s.attempt.is_none());
            assert!(s.dictation_diff.is_none());
            assert!(!s.answer_shown);
            assert!(matches!(s.voice_status, AsyncStatus::Idle));
        }
    }

    #[test]
    fn distractor_policies_preserve_standalone_and_unit_first_rules() {
        let u_big = mk_unit("u-big", 15, "big");
        let u_small = mk_unit("u-small", 2, "small");
        let u_other = mk_unit("u-other", 12, "other");
        let units = vec![u_big, u_small, u_other];

        // Standalone caps strictly at 12 lines across units.
        let ctx_standalone = RecallContext {
            items: &[],
            cards: &[],
            builtin_lexicon: &[],
            curriculum_units: &units,
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 1_000,
        };
        let standalone = RecallSession::new(RecallPolicy::standalone_default());
        let standalone_lines = standalone.build_distractor_lines(&ctx_standalone);
        assert_eq!(standalone_lines.len(), 12);
        assert_eq!(standalone_lines[0], "big line 0");
        assert_eq!(standalone_lines[11], "big line 11");

        // Guided warm-up keeps ALL 15 lines of current unit without truncating to 12.
        let ctx_big = RecallContext {
            current_unit_id: Some("u-big"),
            ..ctx_standalone
        };
        let warmup = RecallSession::new(RecallPolicy::guided_warmup_default());
        let big_lines = warmup.build_distractor_lines(&ctx_big);
        assert_eq!(big_lines.len(), 15);
        assert_eq!(big_lines[14], "big line 14");

        // Guided warm-up with < 4 lines in current unit backfills from other units up to >= 12.
        let ctx_small = RecallContext {
            current_unit_id: Some("u-small"),
            ..ctx_standalone
        };
        let small_lines = warmup.build_distractor_lines(&ctx_small);
        assert!(small_lines.len() >= 12);
        assert_eq!(small_lines[0], "small line 0");
        assert_eq!(small_lines[1], "small line 1");
        assert_eq!(small_lines[2], "big line 0");
    }

    #[test]
    fn stale_voice_transcript_and_error_ignored() {
        let items = vec![mk_item("bright", "明亮"), mk_item("quiet", "安静")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 10_000,
        };

        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.mode_pref = WarmupModePreference::Voice;
        s.start_queue(cards.clone(), 1, &ctx);

        let rec1 = PathBuf::from("audio/v1.wav");
        let effects = s.apply_voice_recording_stopped(rec1.clone(), true, false);
        let (seq1, card1) = effects
            .iter()
            .find_map(|e| match e {
                RecallEffect::StartVoiceTranscribe { seq, card_id, .. } => Some((*seq, *card_id)),
                _ => None,
            })
            .expect("must emit StartVoiceTranscribe");
        assert_eq!(card1, cards[0].id);
        assert!(s.voice_status.is_loading());

        // Start a newer transcription (seq2) -> old seq1 transcript & error must be ignored.
        let rec2 = PathBuf::from("audio/v2.wav");
        let effects2 = s.apply_voice_recording_stopped(rec2.clone(), true, false);
        let seq2 = effects2
            .iter()
            .find_map(|e| match e {
                RecallEffect::StartVoiceTranscribe { seq, .. } => Some(*seq),
                _ => None,
            })
            .unwrap();
        assert!(seq2 > seq1);

        let stale_tr = s.apply_voice_transcript(
            1,
            seq1,
            card1,
            PathBuf::from("audio/stale.wav"),
            "wrong".to_owned(),
        );
        assert!(
            stale_tr
                .iter()
                .any(|e| matches!(e, RecallEffect::ReclaimRecordings(_)))
        );
        assert!(s.voice_status.is_loading());
        assert!(s.attempt.is_none());

        let stale_err = s.apply_voice_failed(1, seq1, card1, "old timeout".to_owned(), true);
        assert!(stale_err.is_empty());
        assert!(s.voice_status.is_loading());

        // Wrong session_epoch or wrong card_id are also ignored.
        let wrong_epoch = s.apply_voice_transcript(
            99,
            seq2,
            card1,
            PathBuf::from("audio/wrong-ep.wav"),
            "bright".to_owned(),
        );
        assert!(
            wrong_epoch
                .iter()
                .any(|e| matches!(e, RecallEffect::ReclaimRecordings(_)))
        );
        let wrong_card = s.apply_voice_failed(1, seq2, cards[1].id, "wrong card".to_owned(), true);
        assert!(wrong_card.is_empty());
        assert!(s.voice_status.is_loading());

        // Matching epoch + seq2 + card1 + loading writes transcript and reveals answer.
        let ok_effects = s.apply_voice_transcript(1, seq2, card1, rec2, "bright".to_owned());
        assert!(ok_effects.is_empty());
        assert!(matches!(
            &s.voice_status,
            AsyncStatus::Ready(t) if t == "bright"
        ));
        assert!(s.answer_shown);
        assert!(s.attempt.is_some());
    }

    #[test]
    fn same_rating_sequence_matches_fsrs_across_policies() {
        let item = mk_item("focus", "专注");
        let base_card = mk_card(&item, 0);
        let ratings = [Rating::Good, Rating::Again, Rating::Hard, Rating::Easy];
        let timestamps = [
            100_000,
            100_000 + 86_400_000,
            100_000 + 172_800_000,
            100_000 + 259_200_000,
        ];

        let mut card_s = base_card.clone();
        let mut card_w = base_card.clone();

        for (&rating, &ts) in ratings.iter().zip(timestamps.iter()) {
            let items = [item.clone()];
            let cards_s = [card_s.clone()];
            let cards_w = [card_w.clone()];
            let ctx_s = RecallContext {
                items: &items,
                cards: &cards_s,
                builtin_lexicon: &[],
                curriculum_units: &[],
                current_unit_id: None,
                desired_retention: 0.90,
                now_ms: ts,
            };
            let ctx_w = RecallContext {
                cards: &cards_w,
                ..ctx_s
            };

            let mut standalone = RecallSession::new(RecallPolicy::standalone_default());
            standalone.start_queue(vec![card_s.clone()], 1, &ctx_s);
            let ef_s = standalone.request_rate(rating, &ctx_s);
            let job_s = extract_persist_job(&ef_s);

            let mut warmup = RecallSession::new(RecallPolicy::guided_warmup_default());
            warmup.start_queue(vec![card_w.clone()], 1, &ctx_w);
            let ef_w = warmup.request_rate(rating, &ctx_w);
            let job_w = extract_persist_job(&ef_w);

            assert_eq!(job_s.outcome.next_due_ms, job_w.outcome.next_due_ms);
            assert!((job_s.outcome.stability - job_w.outcome.stability).abs() < 1e-6);
            assert!((job_s.outcome.difficulty - job_w.outcome.difficulty).abs() < 1e-6);
            assert_eq!(job_s.outcome.reps, job_w.outcome.reps);
            assert_eq!(job_s.outcome.lapses, job_w.outcome.lapses);
            assert_eq!(job_s.outcome.last_review, job_w.outcome.last_review);
            assert_eq!(job_s.review.rating, job_w.review.rating);

            // Policy check: Again captures mistake in standalone, NOT in guided warmup.
            if rating == Rating::Again {
                assert!(job_s.capture_mistake.is_some());
                assert!(job_w.capture_mistake.is_none());
            }

            // Advance both cards to the identical next FSRS state for the next step.
            for (c, o) in [(&mut card_s, &job_s.outcome), (&mut card_w, &job_w.outcome)] {
                c.due = o.next_due_ms;
                c.stability = o.stability;
                c.difficulty = o.difficulty;
                c.reps = o.reps;
                c.lapses = o.lapses;
                c.last_review = Some(o.last_review);
            }
        }
    }

    #[test]
    fn profile_desired_retention_drives_both_policies() {
        let item = mk_item("retain", "保持");
        let card = mk_card(&item, 2);
        let items = [item];
        let cards = [card.clone()];
        let now_ms = 1_000 + 86_400_000 * 2;

        let ctx_80 = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.80,
            now_ms,
        };
        let ctx_90 = RecallContext {
            desired_retention: 0.90,
            ..ctx_80
        };

        let mut s80 = RecallSession::new(RecallPolicy::standalone_default());
        s80.start_queue(vec![card.clone()], 1, &ctx_80);
        let j_s80 = extract_persist_job(&s80.request_rate(Rating::Good, &ctx_80)).clone();

        let mut w80 = RecallSession::new(RecallPolicy::guided_warmup_default());
        w80.start_queue(vec![card.clone()], 1, &ctx_80);
        let j_w80 = extract_persist_job(&w80.request_rate(Rating::Good, &ctx_80)).clone();

        let mut s90 = RecallSession::new(RecallPolicy::standalone_default());
        s90.start_queue(vec![card.clone()], 1, &ctx_90);
        let j_s90 = extract_persist_job(&s90.request_rate(Rating::Good, &ctx_90)).clone();

        assert_eq!(j_s80.outcome.next_due_ms, j_w80.outcome.next_due_ms);
        assert!(
            j_s80.outcome.next_due_ms > j_s90.outcome.next_due_ms,
            "lower desired_retention (0.80) must schedule a longer interval than 0.90"
        );
    }

    #[test]
    fn duplicate_rate_while_pending_is_ignored() {
        let items = vec![mk_item("alpha", "甲"), mk_item("beta", "乙")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 50_000,
        };

        let mut s = RecallSession::new(RecallPolicy::standalone_default());
        s.start_queue(cards.clone(), 1, &ctx);

        let first = s.request_rate(Rating::Good, &ctx);
        assert_eq!(
            first
                .iter()
                .filter(|e| matches!(e, RecallEffect::PersistRating(_)))
                .count(),
            1
        );
        assert!(s.is_current_rating_pending());

        // Second rapid click before settlement MUST be ignored.
        let second = s.request_rate(Rating::Easy, &ctx);
        assert!(second.is_empty());
        assert_eq!(s.pending_ratings.len(), 1);
        assert_eq!(s.done, 0);

        let job = extract_persist_job(&first);
        let settle = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Ok(job.outcome.next_due_ms),
            &ctx,
        );
        assert!(
            settle
                .iter()
                .any(|e| matches!(e, RecallEffect::RefreshCardsAndStats))
        );
        assert_eq!(s.done, 1);
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[1].id));

        // Duplicate settlement delivery is idempotent.
        let dup_settle = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Ok(job.outcome.next_due_ms),
            &ctx,
        );
        assert!(dup_settle.is_empty());
        assert_eq!(s.done, 1);
    }

    #[test]
    fn again_requeues_to_tail_without_bumping_done() {
        let items = vec![mk_item("first", "第一"), mk_item("second", "第二")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 1)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 90_000,
        };

        for policy in [
            RecallPolicy::standalone_default(),
            RecallPolicy::guided_warmup_default(),
        ] {
            let is_opt = policy.advance_timing == RatingAdvanceTiming::Optimistic;
            let mut s = RecallSession::new(policy);
            s.start_queue(cards.clone(), 1, &ctx);

            let ef = s.request_rate(Rating::Again, &ctx);
            let job = extract_persist_job(&ef).clone();
            if !is_opt {
                s.apply_rating_settled(
                    cards[0].id,
                    1,
                    job.attempt_id,
                    Ok(job.outcome.next_due_ms),
                    &ctx,
                );
            }

            assert_eq!(s.queue.len(), 2);
            assert_eq!(s.done, 0);
            assert_eq!(s.queue[0].id, cards[1].id);
            assert_eq!(s.queue[1].id, cards[0].id);
            assert_eq!(s.queue[1].due, job.outcome.next_due_ms);
            assert_eq!(s.queue[1].lapses, cards[0].lapses + 1);
        }
    }

    #[test]
    fn confirm_mode_failure_keeps_queue_and_unlocks_retry() {
        let items = vec![mk_item("retryable", "可重试"), mk_item("next", "下一个")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 60_000,
        };

        let mut s = RecallSession::new(RecallPolicy::standalone_default());
        s.start_queue(cards.clone(), 1, &ctx);
        s.reveal_answer();

        let ef = s.request_rate(Rating::Good, &ctx);
        let job = extract_persist_job(&ef).clone();
        assert!(s.is_current_rating_pending());

        let fail_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Err("disk full".to_owned()),
            &ctx,
        );
        assert!(fail_ef.iter().any(|e| matches!(
            e,
            RecallEffect::ToastError {
                scope: ErrorScope::Review,
                retryable: true,
                ..
            }
        )));
        assert!(!s.is_current_rating_pending());
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[0].id));
        assert_eq!(s.done, 0);
        assert!(s.answer_shown);

        // Retry now succeeds and advances cleanly.
        let retry_ef = s.request_rate(Rating::Good, &ctx);
        let retry_job = extract_persist_job(&retry_ef).clone();
        s.apply_rating_settled(
            cards[0].id,
            1,
            retry_job.attempt_id,
            Ok(retry_job.outcome.next_due_ms),
            &ctx,
        );
        assert_eq!(s.done, 1);
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[1].id));
    }

    #[test]
    fn optimistic_failure_restores_snapshot_and_skips_deleted_card() {
        let items = vec![mk_item("c1", "一"), mk_item("c2", "二")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 70_000,
        };

        // Case A: Card still exists -> restores exact queue position, done, and prompt snapshot.
        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.mode_pref = WarmupModePreference::Typing;
        s.start_queue(cards.clone(), 1, &ctx);
        s.input_edit.text = "c1".to_owned();
        s.request_hint();
        s.submit_typing();
        assert!(s.answer_shown);

        let ef = s.request_rate(Rating::Good, &ctx);
        let job = extract_persist_job(&ef).clone();
        // Optimistically advanced to c2 with done == 1.
        assert_eq!(s.done, 1);
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[1].id));

        let fail_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Err("sqlite locked".to_owned()),
            &ctx,
        );
        assert!(fail_ef.iter().any(|e| matches!(
            e,
            RecallEffect::ToastError {
                scope: ErrorScope::Guided,
                retryable: true,
                ..
            }
        )));
        assert_eq!(s.done, 0);
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.queue[0].id, cards[0].id);
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[0].id));
        assert_eq!(s.input_edit.text, "c1");
        assert_eq!(s.hint_level, 1);
        assert!(s.answer_shown);
        assert!(!s.is_card_rating_pending(cards[0].id));

        // Case B: Card was deleted before failure arrived -> MUST NOT resurrect ghost card,
        // must undo optimistic `done + 1`, and must preserve user's draft on the next card.
        let ef2 = s.request_rate(Rating::Good, &ctx);
        let job2 = extract_persist_job(&ef2).clone();
        assert_eq!(s.done, 1);
        s.input_edit.text = "typing on c2".to_owned();
        let remaining_cards = vec![cards[1].clone()];
        let ctx_after_delete = RecallContext {
            cards: &remaining_cards,
            ..ctx
        };
        s.apply_rating_settled(
            cards[0].id,
            1,
            job2.attempt_id,
            Err("foreign key failed".to_owned()),
            &ctx_after_delete,
        );
        assert!(
            s.queue.iter().all(|c| c.id != cards[0].id),
            "optimistic rollback must never resurrect a card removed from ctx.cards"
        );
        assert_eq!(s.target_card().map(|c| c.id), Some(cards[1].id));
        assert_eq!(
            s.done, 0,
            "failed optimistic rating of a deleted card must undo its own done increment"
        );
        assert_eq!(
            s.input_edit.text, "typing on c2",
            "deleted-card failure must not wipe draft on unchanged current card"
        );
    }

    #[test]
    fn late_failure_from_old_session_epoch_is_ignored() {
        let items = vec![mk_item("old", "旧"), mk_item("fresh", "新")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 80_000,
        };

        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.start_queue(vec![cards[0].clone()], 1, &ctx);
        let ef = s.request_rate(Rating::Good, &ctx);
        let old_job = extract_persist_job(&ef).clone();

        // User starts a brand-new session (epoch 2) with cards[1] and types a draft.
        s.mode_pref = WarmupModePreference::Typing;
        s.start_queue(vec![cards[1].clone()], 2, &ctx);
        s.input_edit.text = "in progress".to_owned();

        // Late failure from epoch 1 arrives -> must NOT touch epoch 2 queue or draft.
        let late_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            old_job.attempt_id,
            Err("stale failure".to_owned()),
            &ctx,
        );
        assert!(late_ef.iter().any(|e| matches!(
            e,
            RecallEffect::ToastError {
                retryable: true,
                ..
            }
        )));
        assert_eq!(s.session_epoch, 2);
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.queue[0].id, cards[1].id);
        assert_eq!(s.input_edit.text, "in progress");
        assert!(s.pending_ratings.is_empty());
    }

    #[test]
    fn guided_last_card_step_advance_once_and_rollback_guard() {
        let items = vec![mk_item("final", "最后")];
        let cards = vec![mk_card(&items[0], 0)];
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 95_000,
        };

        // Branch 1: Learner has NOT progressed in post-warmup steps -> failure emits RollbackGuidedStep.
        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.start_queue(cards.clone(), 1, &ctx);
        let ef = s.request_rate(Rating::Good, &ctx);
        let job = extract_persist_job(&ef).clone();
        assert_eq!(
            ef.iter()
                .filter(|e| matches!(e, RecallEffect::AdvanceGuidedStep))
                .count(),
            1
        );
        assert!(s.queue.is_empty());

        let rb_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Err("write failed".to_owned()),
            &ctx,
        );
        assert!(
            rb_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::RollbackGuidedStep)),
            "unprogressed guided step must emit RollbackGuidedStep on last-card failure"
        );
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.done, 0);

        // Branch 2: Learner ALREADY acted in post-warmup steps -> failure restores card to queue
        // without forcefully yanking the user back (no RollbackGuidedStep).
        let ef2 = s.request_rate(Rating::Good, &ctx);
        let job2 = extract_persist_job(&ef2).clone();
        s.mark_guided_post_warmup_progressed();

        let no_yank_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job2.attempt_id,
            Err("late write failed".to_owned()),
            &ctx,
        );
        assert!(
            !no_yank_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::RollbackGuidedStep)),
            "must not emit RollbackGuidedStep once user progressed in subsequent guided steps"
        );
        assert_eq!(s.queue.len(), 1);

        // Branch 3: Successful settlement after optimistic advance does NOT emit AdvanceGuidedStep a second time.
        let ef3 = s.request_rate(Rating::Good, &ctx);
        let job3 = extract_persist_job(&ef3).clone();
        assert_eq!(
            ef3.iter()
                .filter(|e| matches!(e, RecallEffect::AdvanceGuidedStep))
                .count(),
            1
        );
        let ack_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job3.attempt_id,
            Ok(job3.outcome.next_due_ms),
            &ctx,
        );
        assert!(
            !ack_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::AdvanceGuidedStep))
        );
        assert!(
            ack_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::RefreshCardsAndStats))
        );
    }

    fn collect_reclaimed(effects: &[RecallEffect]) -> Vec<PathBuf> {
        effects
            .iter()
            .flat_map(|e| match e {
                RecallEffect::ReclaimRecordings(paths) => paths.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn optimistic_failure_done_delta_handles_concurrent_ratings_and_deleted_cards() {
        let items = vec![mk_item("alpha", "甲"), mk_item("beta", "乙")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 1)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 110_000,
        };

        // Scenario 1: c1=Again (done 0), c2=Good (done 1, Ok), then c1 fails -> done MUST stay 1.
        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.start_queue(cards.clone(), 1, &ctx);
        let ef_c1 = s.request_rate(Rating::Again, &ctx);
        let job_c1 = extract_persist_job(&ef_c1).clone();
        assert_eq!(s.done, 0);

        let ef_c2 = s.request_rate(Rating::Good, &ctx);
        let job_c2 = extract_persist_job(&ef_c2).clone();
        assert_eq!(s.done, 1);

        s.apply_rating_settled(
            cards[1].id,
            1,
            job_c2.attempt_id,
            Ok(job_c2.outcome.next_due_ms),
            &ctx,
        );
        assert_eq!(s.done, 1);

        s.apply_rating_settled(
            cards[0].id,
            1,
            job_c1.attempt_id,
            Err("c1 write failed".to_owned()),
            &ctx,
        );
        assert_eq!(
            s.done, 1,
            "failed Again rollback must not wipe out c2's completed count"
        );
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.queue[0].id, cards[0].id);

        // Scenario 2: c1=Good (done 1), c2=Good (done 2, Ok), then c1 fails -> done MUST be 1 (not 0).
        let mut s2 = RecallSession::new(RecallPolicy::guided_warmup_default());
        s2.start_queue(cards.clone(), 1, &ctx);
        let ef1 = s2.request_rate(Rating::Good, &ctx);
        let j1 = extract_persist_job(&ef1).clone();
        let ef2 = s2.request_rate(Rating::Good, &ctx);
        let j2 = extract_persist_job(&ef2).clone();
        assert_eq!(s2.done, 2);

        s2.apply_rating_settled(
            cards[1].id,
            1,
            j2.attempt_id,
            Ok(j2.outcome.next_due_ms),
            &ctx,
        );
        s2.apply_rating_settled(
            cards[0].id,
            1,
            j1.attempt_id,
            Err("c1 write failed".to_owned()),
            &ctx,
        );
        assert_eq!(
            s2.done, 1,
            "failed Good rollback must decrement done by 1 instead of resetting to prev_done=0"
        );
        assert_eq!(s2.queue.len(), 1);
        assert_eq!(s2.queue[0].id, cards[0].id);

        // Scenario 3: single-card c1=Again, then c1 is deleted while recording -> target changes,
        // recording stops, challenge clears, and done remains 0.
        let mut s3 = RecallSession::new(RecallPolicy::guided_warmup_default());
        s3.start_queue(vec![cards[0].clone()], 1, &ctx);
        let ef3 = s3.request_rate(Rating::Again, &ctx);
        let j3 = extract_persist_job(&ef3).clone();
        let active_wav = PathBuf::from("audio/c1-rec-after-again.wav");
        s3.begin_voice_recording(active_wav.clone());
        let empty_cards: Vec<Card> = Vec::new();
        let ctx_empty = RecallContext {
            cards: &empty_cards,
            ..ctx
        };
        let del_ef = s3.apply_rating_settled(
            cards[0].id,
            1,
            j3.attempt_id,
            Err("deleted".to_owned()),
            &ctx_empty,
        );
        assert!(
            del_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::StopRecording))
        );
        assert!(collect_reclaimed(&del_ef).contains(&active_wav));
        assert!(s3.queue.is_empty());
        assert!(s3.target_card().is_none());
        assert!(s3.challenge.is_none());
        assert_eq!(s3.done, 0);
    }

    #[test]
    fn optimistic_multi_card_rollback_emits_guided_step_once() {
        let items = vec![mk_item("one", "一"), mk_item("two", "二")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 120_000,
        };

        // Branch A: c1=Good (no advance), c2=Good (AdvanceGuidedStep), c2 Ok, c1 Err ->
        // MUST emit RollbackGuidedStep because the session left warm-up and c1 is back in queue.
        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.start_queue(cards.clone(), 1, &ctx);
        let ef1 = s.request_rate(Rating::Good, &ctx);
        let j1 = extract_persist_job(&ef1).clone();
        assert!(
            !ef1.iter()
                .any(|e| matches!(e, RecallEffect::AdvanceGuidedStep))
        );

        let ef2 = s.request_rate(Rating::Good, &ctx);
        let j2 = extract_persist_job(&ef2).clone();
        assert!(
            ef2.iter()
                .any(|e| matches!(e, RecallEffect::AdvanceGuidedStep))
        );
        assert!(s.guided_step_advanced);

        s.apply_rating_settled(
            cards[1].id,
            1,
            j2.attempt_id,
            Ok(j2.outcome.next_due_ms),
            &ctx,
        );
        let rb = s.apply_rating_settled(
            cards[0].id,
            1,
            j1.attempt_id,
            Err("c1 failed".to_owned()),
            &ctx,
        );
        assert_eq!(
            rb.iter()
                .filter(|e| matches!(e, RecallEffect::RollbackGuidedStep))
                .count(),
            1,
            "c1 rollback after c2 advanced guided step must emit RollbackGuidedStep"
        );
        assert!(!s.guided_step_advanced);
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.queue[0].id, cards[0].id);
        assert_eq!(s.done, 1);

        // Branch B: BOTH c1 and c2 fail after AdvanceGuidedStep -> emit RollbackGuidedStep ONCE.
        let mut s2 = RecallSession::new(RecallPolicy::guided_warmup_default());
        s2.start_queue(cards.clone(), 1, &ctx);
        let ef_a = s2.request_rate(Rating::Good, &ctx);
        let j_a = extract_persist_job(&ef_a).clone();
        let ef_b = s2.request_rate(Rating::Good, &ctx);
        let j_b = extract_persist_job(&ef_b).clone();

        let rb_first = s2.apply_rating_settled(
            cards[0].id,
            1,
            j_a.attempt_id,
            Err("a failed".to_owned()),
            &ctx,
        );
        let rb_second = s2.apply_rating_settled(
            cards[1].id,
            1,
            j_b.attempt_id,
            Err("b failed".to_owned()),
            &ctx,
        );
        let total_rollbacks = rb_first
            .iter()
            .chain(rb_second.iter())
            .filter(|e| matches!(e, RecallEffect::RollbackGuidedStep))
            .count();
        assert_eq!(
            total_rollbacks, 1,
            "multiple failures after a single step advance must emit RollbackGuidedStep only once"
        );
        assert_eq!(s2.done, 0);
        assert_eq!(s2.queue.len(), 2);
    }

    #[test]
    fn optimistic_rollback_defers_snapshot_reclaim_and_cleans_displaced_recording_and_asr() {
        let items = vec![mk_item("sun", "太阳"), mk_item("moon", "月亮")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 130_000,
        };

        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.mode_pref = WarmupModePreference::Voice;
        s.start_queue(cards.clone(), 1, &ctx);

        // Card 1 records p1 and enters ASR Loading before optimistic rating.
        let p1 = PathBuf::from("audio/c1-voice.wav");
        s.begin_voice_recording(p1.clone());
        s.apply_voice_recording_stopped(p1.clone(), true, false);
        assert!(s.voice_status.is_loading());

        let rate_ef = s.request_rate(Rating::Good, &ctx);
        let job = extract_persist_job(&rate_ef).clone();
        assert!(
            !collect_reclaimed(&rate_ef).contains(&p1),
            "optimistic rating must defer reclaiming snapshot recording p1 until persistence settles"
        );

        // On card 2, user starts recording p2 (and launches ASR seq2) while c1 is in flight.
        let p2 = PathBuf::from("audio/c2-voice.wav");
        s.begin_voice_recording(p2.clone());
        let stop2_ef = s.apply_voice_recording_stopped(p2.clone(), true, false);
        let seq2 = stop2_ef
            .iter()
            .find_map(|e| match e {
                RecallEffect::StartVoiceTranscribe { seq, .. } => Some(*seq),
                _ => None,
            })
            .unwrap();
        // Also simulate active recording on card 2 right when rollback fires.
        let p2_live = PathBuf::from("audio/c2-live.wav");
        let rec2_ef = s.begin_voice_recording(p2_live.clone());
        assert!(collect_reclaimed(&rec2_ef).contains(&p2));
        assert!(s.is_recording);

        let rb_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Err("db busy".to_owned()),
            &ctx,
        );
        assert!(
            rb_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::StopRecording)),
            "rollback must stop displaced card's active recording"
        );
        assert!(!s.is_recording);
        let rb_reclaimed = collect_reclaimed(&rb_ef);
        assert!(
            rb_reclaimed.contains(&p2_live),
            "rollback must reclaim displaced card's recording"
        );
        assert!(
            !rb_reclaimed.contains(&p1),
            "rollback must NOT reclaim restored snapshot recording p1"
        );
        assert_eq!(s.voice_audio_path.as_ref(), Some(&p1));
        assert!(
            matches!(s.voice_status, AsyncStatus::Idle),
            "restored snapshot with Loading voice_status must normalize to Idle"
        );
        assert!(
            !s.voice_slot.is_active(seq2),
            "rollback must cancel displaced card's voice_slot"
        );

        // Retrying c1=Good and succeeding NOW reclaims deferred p1.
        let retry_ef = s.request_rate(Rating::Good, &ctx);
        let retry_job = extract_persist_job(&retry_ef).clone();
        assert!(!collect_reclaimed(&retry_ef).contains(&p1));
        let ok_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            retry_job.attempt_id,
            Ok(retry_job.outcome.next_due_ms),
            &ctx,
        );
        assert!(
            collect_reclaimed(&ok_ef).contains(&p1),
            "successful optimistic settlement must reclaim deferred snapshot recording p1"
        );
    }

    #[test]
    fn reveal_answer_cancels_inflight_asr_and_voice_failed_requires_active_slot() {
        let items = vec![mk_item("ocean", "海洋")];
        let cards = vec![mk_card(&items[0], 0)];
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 140_000,
        };

        let mut s = RecallSession::new(RecallPolicy::guided_warmup_default());
        s.mode_pref = WarmupModePreference::Voice;
        s.start_queue(cards.clone(), 1, &ctx);

        let wav = PathBuf::from("audio/ocean.wav");
        s.begin_voice_recording(wav.clone());
        let stop_ef = s.apply_voice_recording_stopped(wav.clone(), true, false);
        let seq = stop_ef
            .iter()
            .find_map(|e| match e {
                RecallEffect::StartVoiceTranscribe { seq, .. } => Some(*seq),
                _ => None,
            })
            .unwrap();
        assert!(s.voice_status.is_loading());

        // Revealing answer during ASR Loading must cancel voice_slot and clear Loading.
        s.reveal_answer();
        assert_eq!(s.attempt, Some(WarmupEvalOutcome::GaveUp));
        assert!(s.answer_shown);
        assert!(matches!(s.voice_status, AsyncStatus::Idle));
        assert!(!s.voice_slot.is_active(seq));

        // Late transcript carrying the same held wav must NOT overwrite GaveUp or reclaim wav.
        let late_tr =
            s.apply_voice_transcript(1, seq, cards[0].id, wav.clone(), "ocean".to_owned());
        assert!(
            collect_reclaimed(&late_tr).is_empty(),
            "late transcript for still-held voice_audio_path must not reclaim it"
        );
        assert_eq!(s.attempt, Some(WarmupEvalOutcome::GaveUp));

        // Even if voice_status were Loading, a cancelled slot must reject apply_voice_failed.
        s.voice_status = AsyncStatus::Loading("stale".to_owned());
        let late_err = s.apply_voice_failed(1, seq, cards[0].id, "timeout".to_owned(), true);
        assert!(
            late_err.is_empty(),
            "apply_voice_failed must require voice_slot.is_active(seq)"
        );
    }

    #[test]
    fn standalone_last_recording_path_survives_mode_switch_and_prune_stops_recording() {
        let items = vec![mk_item("forest", "森林"), mk_item("valley", "山谷")];
        let cards: Vec<Card> = items.iter().map(|it| mk_card(it, 0)).collect();
        let ctx = RecallContext {
            items: &items,
            cards: &cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.90,
            now_ms: 150_000,
        };

        let mut s = RecallSession::new(RecallPolicy::standalone_default());
        s.mode_pref = WarmupModePreference::Voice;
        s.start_queue(cards.clone(), 1, &ctx);

        let p1 = PathBuf::from("audio/standalone-1.wav");
        assert!(s.begin_voice_recording(p1.clone()).is_empty());
        assert_eq!(s.last_recording_path.as_ref(), Some(&p1));
        // Overwriting with the identical path must never emit ReclaimRecordings for p1.
        assert!(s.begin_voice_recording(p1.clone()).is_empty());

        let stop_ef = s.apply_voice_recording_stopped(p1.clone(), true, false);
        assert!(collect_reclaimed(&stop_ef).is_empty());
        assert_eq!(s.last_recording_path.as_ref(), Some(&p1));
        let seq = stop_ef
            .iter()
            .find_map(|e| match e {
                RecallEffect::StartVoiceTranscribe { seq, .. } => Some(*seq),
                _ => None,
            })
            .unwrap();

        // After retry() or use_voice_self_check(), late transcript with same p1 must NOT reclaim p1.
        s.use_voice_self_check();
        let stale_same =
            s.apply_voice_transcript(1, seq, cards[0].id, p1.clone(), "forest".to_owned());
        assert!(collect_reclaimed(&stale_same).is_empty());

        // Switching mode clears voice_audio_path via refresh_challenge, but last_recording_path
        // stays intact and is NOT reclaimed so standalone replay fallback keeps working.
        let mode_ef = s.set_mode(WarmupModePreference::Typing, &ctx);
        assert!(collect_reclaimed(&mode_ef).is_empty());
        assert!(s.voice_audio_path.is_none());
        assert_eq!(s.last_recording_path.as_ref(), Some(&p1));
        assert!(matches!(
            s.replay_recording_effect(),
            Some(RecallEffect::ReplayRecording { path }) if path == p1
        ));

        // Advancing card clears last_recording_path and reclaims p1.
        let rate_ef = s.request_rate(Rating::Good, &ctx);
        let job = extract_persist_job(&rate_ef).clone();
        let ok_ef = s.apply_rating_settled(
            cards[0].id,
            1,
            job.attempt_id,
            Ok(job.outcome.next_due_ms),
            &ctx,
        );
        assert!(collect_reclaimed(&ok_ef).contains(&p1));
        assert!(s.last_recording_path.is_none());

        // Guided head-synced prune_to_existing_cards stops active recording when head switches.
        let mut g = RecallSession::new(RecallPolicy::guided_warmup_default());
        g.start_queue(cards.clone(), 1, &ctx);
        // Simulate head changing without current being deleted (current points to cards[1] while
        // queue head becomes cards[0] after pruning, or queue head switches while recording).
        g.current = Some(cards[1].clone());
        let g_wav = PathBuf::from("audio/guided-head-change.wav");
        g.begin_voice_recording(g_wav.clone());
        assert!(g.is_recording);
        let prune_ef = g.prune_to_existing_cards(&ctx);
        assert!(
            prune_ef
                .iter()
                .any(|e| matches!(e, RecallEffect::StopRecording)),
            "head-change prune must stop active recording"
        );
        assert!(!g.is_recording);
        assert!(collect_reclaimed(&prune_ef).contains(&g_wav));
    }
}
