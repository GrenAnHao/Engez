use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use english_core::Mistake;
use uuid::Uuid;

use crate::curriculum::WarmupAdvanceRollback;
use crate::events::{AppEvent, ErrorScope, MistakeFailureKind};
use crate::mistakes::MistakeEvent;
use crate::review::{RatingPersistJob, RecallContext, RecallEffect, RecallHost, ReviewEvent};
use crate::state::{AppState, NavRoute, now_utc_ms};

/// Result returned by a rating persistence worker: `(next_due_ms, captured_mistake, mistake_err)`.
pub type PersistRatingOutcome = Result<(i64, Option<Mistake>, Option<String>), String>;

impl AppState {
    /// Synchronizes the standalone review queue with updated `self.lexicon.cards` and `self.plan` after
    /// `SnapshotLoaded` or `CardsAndStatsRefreshed` (idle rebuild + non-existent card pruning).
    pub(crate) fn sync_review_queue_after_cards_snapshot(&mut self) {
        let now_ms = now_utc_ms();
        let on_review_route = self.route == NavRoute::ReviewQueue;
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
            self.review
                .sync_after_cards_snapshot(on_review_route, &self.plan, &ctx)
        };
        self.execute_recall_effects(RecallHost::StandaloneReview, effects);
    }

    pub(crate) fn next_recall_epoch(&mut self) -> u64 {
        self.next_recall_session_epoch = self.next_recall_session_epoch.wrapping_add(1).max(1);
        self.next_recall_session_epoch
    }

    pub(crate) fn build_recall_context<'a>(
        &'a self,
        current_unit_id: Option<&'a str>,
        now_ms: i64,
    ) -> RecallContext<'a> {
        RecallContext {
            items: &self.lexicon.items,
            cards: &self.lexicon.cards,
            builtin_lexicon: &self.lexicon.builtin_lexicon,
            curriculum_units: &self.curriculum.curriculum_units,
            current_unit_id,
            desired_retention: self.profile.effective_desired_retention(),
            now_ms,
        }
    }

    /// Unified asynchronous SQLite persistence executor for [`RecallSession`] rating jobs.
    ///
    /// Executes `Storage::record_card_review_tx` (plus optional `Again` mistake capture) inside
    /// `spawn_blocking` and always replies with a single [`ReviewEvent::RatingSettled`] event.
    pub fn run_persist_rating(&self, job: RatingPersistJob) {
        let storage = Arc::clone(&self.storage);
        self.run_persist_rating_with(job, move |job| {
            let st = storage.lock().map_err(|e| e.to_string())?;
            st.record_card_review_tx(&job.outcome, &job.review)
                .map_err(|e| e.to_string())?;
            let mut captured_mistake = None;
            let mut mistake_err = None;
            if let Some(ref m) = job.capture_mistake {
                match st.record_or_bump_mistake(m) {
                    Ok(saved) => captured_mistake = Some(saved),
                    Err(e) => mistake_err = Some(format!("写入错题本失败：{e}")),
                }
            }
            Ok((job.outcome.next_due_ms, captured_mistake, mistake_err))
        });
    }

    /// Injectable persistence executor used by production (`run_persist_rating`) and integration
    /// tests that simulate DB failure settlement without mutating SQLite triggers.
    pub fn run_persist_rating_with<F>(&self, job: RatingPersistJob, persist_fn: F)
    where
        F: FnOnce(&RatingPersistJob) -> PersistRatingOutcome + Send + 'static,
    {
        let host = job.host;
        let card_id = job.card.id;
        let session_epoch = job.session_epoch;
        let attempt_id = job.attempt_id;
        let applied_optimistically = job.applied_optimistically;
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || persist_fn(&job)).await;
            match res {
                Ok(Ok((next_due_ms, captured_mistake, mistake_err))) => {
                    if let Some(message) = mistake_err {
                        let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                            kind: Box::new(MistakeFailureKind::Capture),
                            message,
                        }));
                    }
                    let _ = tx.send(AppEvent::Review(ReviewEvent::RatingSettled {
                        host,
                        card_id,
                        session_epoch,
                        attempt_id,
                        applied_optimistically,
                        captured_mistake,
                        result: Ok(next_due_ms),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Review(ReviewEvent::RatingSettled {
                        host,
                        card_id,
                        session_epoch,
                        attempt_id,
                        applied_optimistically,
                        captured_mistake: None,
                        result: Err(message),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Review(ReviewEvent::RatingSettled {
                        host,
                        card_id,
                        session_epoch,
                        attempt_id,
                        applied_optimistically,
                        captured_mistake: None,
                        result: Err(format!("评分后台任务异常：{join_err}")),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub(crate) fn execute_recall_effects(&mut self, host: RecallHost, effects: Vec<RecallEffect>) {
        self.execute_recall_effects_inner::<fn(&RatingPersistJob) -> PersistRatingOutcome>(
            host, effects, None,
        );
    }

    pub(crate) fn execute_recall_effects_with_persist<F>(
        &mut self,
        host: RecallHost,
        effects: Vec<RecallEffect>,
        persist_fn: F,
    ) where
        F: FnOnce(&RatingPersistJob) -> PersistRatingOutcome + Send + 'static,
    {
        self.execute_recall_effects_inner(host, effects, Some(persist_fn));
    }

    fn execute_recall_effects_inner<F>(
        &mut self,
        host: RecallHost,
        effects: Vec<RecallEffect>,
        mut persist_override: Option<F>,
    ) where
        F: FnOnce(&RatingPersistJob) -> PersistRatingOutcome + Send + 'static,
    {
        for effect in effects {
            match effect {
                RecallEffect::SpeakTarget { text } => {
                    self.speak_english(&text);
                }
                RecallEffect::PlayListeningCard { card: _ } => {
                    if let Err(e) = self.play_review_listening_card() {
                        self.last_error = Some((ErrorScope::Review, e.clone(), false));
                        self.messages.error(e);
                    }
                }
                RecallEffect::PlaySegmentOrSpeak {
                    front,
                    fallback_text,
                } => {
                    let path = PathBuf::from(&front.audio_path);
                    let mut played = false;
                    if path.is_file()
                        && let Ok(mut hybrid) = self.hybrid_audio.lock()
                    {
                        let audio = hybrid.audio_mut();
                        if audio.load_audio(&path).is_ok() {
                            audio.set_rate(f64::from(self.practice.listening_material_rate));
                            audio.play_segment(front.start_ms, front.end_ms, false);
                            played = true;
                        }
                    }
                    if played {
                        self.stop_local_tts();
                        self.practice.listening_is_playing = true;
                    } else if !fallback_text.trim().is_empty() {
                        self.speak_english(&fallback_text);
                    }
                }
                RecallEffect::StopRecording => match host {
                    RecallHost::GuidedWarmup => self.stop_warmup_recording_if_active(),
                    RecallHost::StandaloneReview => self.stop_review_recording_if_active(),
                },
                RecallEffect::ReplayRecording { path } => {
                    self.stop_local_tts();
                    if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                        let audio = hybrid.audio_mut();
                        if let Err(e) = audio.load_audio(&path) {
                            if host == RecallHost::StandaloneReview {
                                self.last_error = Some((ErrorScope::Review, e.to_string(), false));
                            }
                            self.messages.error(e.to_string());
                            continue;
                        }
                        audio.set_rate(1.0);
                        audio.play();
                        self.practice.listening_is_playing = true;
                    }
                }
                RecallEffect::ReclaimRecordings(paths) => {
                    self.reclaim_unreferenced_owned_recordings(paths);
                }
                RecallEffect::StartVoiceTranscribe {
                    host: ev_host,
                    session_epoch,
                    card_id,
                    path,
                    seq,
                    cancel,
                } => {
                    let ai = Arc::clone(&self.ai);
                    let tx = self.event_tx.clone();
                    let waker = self.waker.clone();
                    self.runtime.spawn(async move {
                        match ai
                            .transcribe_with_cancel(&path, Some(Arc::clone(&cancel)))
                            .await
                        {
                            Ok(transcript) if !cancel.load(Ordering::SeqCst) => {
                                let _ = tx.send(AppEvent::Review(
                                    ReviewEvent::RecallVoiceTranscribed {
                                        host: ev_host,
                                        session_epoch,
                                        seq,
                                        card_id,
                                        audio_path: path,
                                        transcript,
                                    },
                                ));
                            }
                            Ok(_) | Err(english_ai::AiError::Cancelled) => {
                                let _ =
                                    tx.send(AppEvent::Review(ReviewEvent::RecallAsrCancelled {
                                        host: ev_host,
                                        session_epoch,
                                        seq,
                                    }));
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::Review(
                                    ReviewEvent::RecallVoiceTranscribeFailed {
                                        host: ev_host,
                                        session_epoch,
                                        seq,
                                        card_id,
                                        message: err.to_string(),
                                        retryable: err.is_retryable(),
                                    },
                                ));
                            }
                        }
                        if let Some(w) = waker {
                            w();
                        }
                    });
                }
                RecallEffect::PersistRating(job) => {
                    if let Some(custom_persist) = persist_override.take() {
                        self.run_persist_rating_with(*job, custom_persist);
                    } else {
                        self.run_persist_rating(*job);
                    }
                }
                RecallEffect::AdvanceGuidedStep => {
                    let pre_snapshot = self.curriculum.guided.as_ref().map(|gs| {
                        (
                            gs.session.current_step_idx,
                            self.curriculum.unit_progress.get(&gs.unit.id).cloned(),
                        )
                    });
                    self.guided_next_step_inner(true);
                    if let Some((prev_step_idx, previous_unit_progress)) = pre_snapshot
                        && let Some(gs) = self.curriculum.guided.as_mut()
                    {
                        gs.warmup_advance_rollback = Some(WarmupAdvanceRollback {
                            prev_step_idx,
                            advanced_step_idx: gs.session.current_step_idx,
                            previous_unit_progress,
                        });
                    }
                }
                RecallEffect::RollbackGuidedStep => {
                    let rollback_info = self.curriculum.guided.as_mut().and_then(|gs| {
                        let rb = gs.warmup_advance_rollback.take()?;
                        if gs.session.current_step_idx == rb.advanced_step_idx {
                            gs.session.current_step_idx = rb.prev_step_idx;
                            Some((gs.unit.id.clone(), rb.previous_unit_progress))
                        } else {
                            None
                        }
                    });
                    if let Some((unit_id, previous_unit_progress)) = rollback_info {
                        match previous_unit_progress {
                            Some(progress) => {
                                self.curriculum.unit_progress.insert(unit_id, progress);
                            }
                            None => {
                                self.curriculum.unit_progress.remove(&unit_id);
                            }
                        }
                    }
                }
                RecallEffect::RefreshCardsAndStats => {
                    self.refresh_cards_and_stats();
                }
                RecallEffect::ToastInfo(msg) => {
                    self.messages.info(msg);
                }
                RecallEffect::ToastWarning(msg) => {
                    self.messages.warning(msg);
                }
                RecallEffect::ToastError {
                    scope,
                    message,
                    retryable,
                } => {
                    self.last_error = Some((scope, message.clone(), retryable));
                    self.messages.error(message);
                }
            }
        }
    }

    pub(crate) fn apply_recall_rating_settled(
        &mut self,
        host: RecallHost,
        card_id: Uuid,
        session_epoch: u64,
        attempt_id: u64,
        captured_mistake: Option<Mistake>,
        result: Result<i64, String>,
    ) {
        if let Err(ref message) = result {
            self.logger.error(&format!(
                "复习评分写库失败 (host={host:?}, card={card_id}): {message}"
            ));
        }

        match host {
            RecallHost::GuidedWarmup => {
                let Some(unit_id) = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone())
                else {
                    match result {
                        Ok(_) => {
                            if let Some(m) = captured_mistake {
                                self.upsert_cached_mistake(m);
                                self.refresh_cards_and_stats_with_mistakes();
                            } else {
                                self.refresh_cards_and_stats();
                            }
                        }
                        Err(raw) => {
                            let msg = format!("热身评分保存失败，请重试：{raw}");
                            self.last_error = Some((ErrorScope::Guided, msg.clone(), true));
                            self.messages.error(msg);
                        }
                    }
                    return;
                };

                let formatted_result = result.map_err(|raw| {
                    let will_restore_visible_prompt =
                        self.curriculum.guided.as_ref().is_some_and(|g| {
                            g.recall.session_epoch == session_epoch
                                && !g.recall.guided_post_warmup_progressed
                        });
                    let card_exists = self.lexicon.cards.iter().any(|c| c.id == card_id);
                    if will_restore_visible_prompt && card_exists {
                        format!("热身评分保存失败，已恢复本题，请重试：{raw}")
                    } else {
                        format!("热身评分保存失败，请重试：{raw}")
                    }
                });

                let now_ms = now_utc_ms();
                let mut effects = {
                    let items = &self.lexicon.items;
                    let cards = &self.lexicon.cards;
                    let builtin_lexicon = &self.lexicon.builtin_lexicon;
                    let curriculum_units = &self.curriculum.curriculum_units;
                    let desired_retention = self.profile.effective_desired_retention();
                    let ctx = RecallContext {
                        items,
                        cards,
                        builtin_lexicon,
                        curriculum_units,
                        current_unit_id: Some(unit_id.as_str()),
                        desired_retention,
                        now_ms,
                    };
                    let Some(gs) = self.curriculum.guided.as_mut() else {
                        return;
                    };
                    let eff = gs.recall.apply_rating_settled(
                        card_id,
                        session_epoch,
                        attempt_id,
                        formatted_result,
                        &ctx,
                    );
                    if gs.recall.pending_ratings.is_empty()
                        && (gs.recall.queue.is_empty() || gs.recall.guided_post_warmup_progressed)
                    {
                        gs.warmup_advance_rollback = None;
                    }
                    eff
                };

                if let Some(mistake) = captured_mistake {
                    self.upsert_cached_mistake(mistake);
                    let had_refresh = effects
                        .iter()
                        .any(|e| matches!(e, RecallEffect::RefreshCardsAndStats));
                    effects.retain(|e| !matches!(e, RecallEffect::RefreshCardsAndStats));
                    self.execute_recall_effects(host, effects);
                    if had_refresh {
                        self.refresh_cards_and_stats_with_mistakes();
                    }
                } else {
                    self.execute_recall_effects(host, effects);
                }
            }
            RecallHost::StandaloneReview => {
                let formatted_result =
                    result.map_err(|raw| format!("评分保存失败，本题未提交，请重试：{raw}"));
                let now_ms = now_utc_ms();
                let mut effects = {
                    let ctx = RecallContext {
                        items: &self.lexicon.items,
                        cards: &self.lexicon.cards,
                        builtin_lexicon: &self.lexicon.builtin_lexicon,
                        curriculum_units: &self.curriculum.curriculum_units,
                        current_unit_id: None,
                        desired_retention: self.profile.effective_desired_retention(),
                        now_ms,
                    };
                    self.review.recall.apply_rating_settled(
                        card_id,
                        session_epoch,
                        attempt_id,
                        formatted_result,
                        &ctx,
                    )
                };
                if let Some(mistake) = captured_mistake {
                    self.upsert_cached_mistake(mistake);
                    let had_refresh = effects
                        .iter()
                        .any(|e| matches!(e, RecallEffect::RefreshCardsAndStats));
                    effects.retain(|e| !matches!(e, RecallEffect::RefreshCardsAndStats));
                    self.execute_recall_effects(host, effects);
                    if had_refresh {
                        self.refresh_cards_and_stats_with_mistakes();
                    }
                } else {
                    self.execute_recall_effects(host, effects);
                }
            }
        }
    }

    pub(crate) fn apply_legacy_card_rated(
        &mut self,
        card_id: Uuid,
        next_due_ms: i64,
        requeue_card: Option<english_core::Card>,
        from_review_queue: bool,
        captured_mistake: Option<Mistake>,
    ) {
        let now_ms = now_utc_ms();
        let mut effects = {
            let ctx = RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.apply_legacy_card_rated(
                card_id,
                next_due_ms,
                requeue_card,
                from_review_queue,
                &ctx,
            )
        };
        if let Some(mistake) = captured_mistake {
            self.upsert_cached_mistake(mistake);
            let had_refresh = effects
                .iter()
                .any(|e| matches!(e, RecallEffect::RefreshCardsAndStats));
            effects.retain(|e| !matches!(e, RecallEffect::RefreshCardsAndStats));
            self.execute_recall_effects(RecallHost::StandaloneReview, effects);
            if had_refresh {
                self.refresh_cards_and_stats_with_mistakes();
            }
        } else {
            self.execute_recall_effects(RecallHost::StandaloneReview, effects);
        }
    }

    pub(crate) fn apply_legacy_card_rating_failed(&mut self, card_id: Uuid, message: String) {
        if self.review.recall.is_card_rating_pending(card_id) {
            let epoch = self.review.recall.session_epoch;
            self.apply_recall_rating_settled(
                RecallHost::StandaloneReview,
                card_id,
                epoch,
                0,
                None,
                Err(message),
            );
        } else {
            self.logger
                .error(&format!("复习评分写库失败 (card={card_id}): {message}"));
            let msg = format!("评分保存失败，本题未提交，请重试：{message}");
            self.last_error = Some((ErrorScope::Review, msg.clone(), true));
            self.messages.error(msg);
        }
    }

    pub(crate) fn apply_recall_voice_transcribed(
        &mut self,
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        match host {
            RecallHost::GuidedWarmup => {
                let effects = match self.curriculum.guided.as_mut() {
                    Some(gs) => gs.recall.apply_voice_transcript(
                        session_epoch,
                        seq,
                        card_id,
                        audio_path,
                        transcript,
                    ),
                    None => vec![RecallEffect::ReclaimRecordings(vec![audio_path])],
                };
                self.execute_recall_effects(host, effects);
            }
            RecallHost::StandaloneReview => {
                let effects = self.review.recall.apply_voice_transcript(
                    session_epoch,
                    seq,
                    card_id,
                    audio_path,
                    transcript,
                );
                self.execute_recall_effects(host, effects);
            }
        }
    }

    pub(crate) fn apply_recall_asr_cancelled(
        &mut self,
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
    ) {
        match host {
            RecallHost::GuidedWarmup => {
                if let Some(gs) = self.curriculum.guided.as_mut() {
                    gs.recall.cancel_voice_loading(session_epoch, seq);
                }
            }
            RecallHost::StandaloneReview => {
                self.review.recall.cancel_voice_loading(session_epoch, seq);
            }
        }
    }

    pub(crate) fn apply_recall_voice_failed(
        &mut self,
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        message: String,
        retryable: bool,
    ) {
        match host {
            RecallHost::GuidedWarmup => {
                let effects = match self.curriculum.guided.as_mut() {
                    Some(gs) => gs.recall.apply_voice_failed(
                        session_epoch,
                        seq,
                        card_id,
                        message,
                        retryable,
                    ),
                    None => Vec::new(),
                };
                self.execute_recall_effects(host, effects);
            }
            RecallHost::StandaloneReview => {
                let effects = self.review.recall.apply_voice_failed(
                    session_epoch,
                    seq,
                    card_id,
                    message,
                    retryable,
                );
                self.execute_recall_effects(host, effects);
            }
        }
    }
}
