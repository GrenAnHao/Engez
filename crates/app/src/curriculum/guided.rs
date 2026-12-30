use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use english_ai::SpeakingFeedback;
use english_core::{
    ExerciseKind, GuidedStep, Rating, StageProfile, UnitStage, WarmupModePreference,
    build_guided_session, compare_dictation, evaluate_speaking_response,
};
use rune::{FakeMicrophone, TextEdit};
use uuid::Uuid;

use crate::curriculum::{
    CurriculumEvent, GuidedExerciseOutcome, GuidedSessionState, resolve_exercise_compare_target,
    shuffled_exercise_options,
};
use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::review::{
    PersistRatingOutcome, RatingPersistJob, RecallContext, RecallHost, RecallPolicy, RecallSession,
};
use crate::state::{AppState, NavRoute, RecordingOwner, now_utc_ms};

impl AppState {
    // ─── Guided 15-Minute Session ─────────────────────────────────────────

    pub fn start_guided_session(&mut self, unit_id: &str) {
        let Some(unit) = self
            .curriculum
            .curriculum_units
            .iter()
            .find(|u| u.id == unit_id || u.slug == unit_id)
            .cloned()
        else {
            self.messages.warning("未找到对应课程单元");
            return;
        };
        let stage = StageProfile::for_level(unit.cefr);
        let now_ms = now_utc_ms();
        let session = build_guided_session(&self.plan, Some(&unit), unit.cefr, 8, now_ms);
        let warmup_queue = session.warmup_cards.clone();

        self.stop_warmup_recording_if_active();
        self.stop_guided_speaking_recording_if_active();
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.stop_all_audio();

        let mut old_guided_recordings = Vec::new();
        if let Some(old) = self.curriculum.guided.as_mut() {
            old.recall.voice_slot.cancel();
            old_guided_recordings.extend(old.recall.collect_all_recording_paths());
            if let Some(p) = old.speaking_last_audio_path.clone() {
                old_guided_recordings.push(p);
            }
        }

        let epoch = self.next_recall_epoch();
        let mut recall = RecallSession::new(RecallPolicy::guided_warmup_default());
        let start_effects = {
            let ctx = self.build_recall_context(Some(unit.id.as_str()), now_ms);
            recall.start_queue(warmup_queue, epoch, &ctx)
        };

        self.curriculum.guided = Some(GuidedSessionState {
            session,
            unit: unit.clone(),
            recall,
            warmup_advance_rollback: None,
            show_translation: stage.show_translation_default,
            exercise_idx: 0,
            exercise_results: HashMap::new(),
            exercise_input_edit: TextEdit::default(),
            exercise_word_order_picked: Vec::new(),
            vocab_marked: HashMap::new(),
            speaking_idx: 0,
            speaking_user_edit: TextEdit::default(),
            speaking_last_audio_path: None,
            speaking_check: None,
            speaking_asr_status: AsyncStatus::Idle,
            speaking_ai_status: AsyncStatus::Idle,
            lookup_popover: None,
            words_added_count: 0,
            final_score: None,
        });
        self.curriculum.asr_guided.cancel();
        self.curriculum.guided_speaking_ai_guard.invalidate();
        self.execute_recall_effects(RecallHost::GuidedWarmup, start_effects);
        self.reclaim_unreferenced_owned_recordings(old_guided_recordings);
        self.navigate(NavRoute::GuidedSession);
        self.persist_unit_progress(unit.id, UnitStage::InProgress, None, 0, None);
    }

    pub fn exit_guided_session(&mut self) {
        self.stop_warmup_recording_if_active();
        self.stop_guided_speaking_recording_if_active();
        self.stop_all_audio();
        self.curriculum.asr_guided.cancel();
        self.curriculum.guided_speaking_ai_guard.invalidate();
        let mut old_guided_recordings = Vec::new();
        if let Some(mut old) = self.curriculum.guided.take() {
            old.recall.voice_slot.cancel();
            old_guided_recordings.extend(old.recall.collect_all_recording_paths());
            if let Some(p) = old.speaking_last_audio_path {
                old_guided_recordings.push(p);
            }
        }
        self.reclaim_unreferenced_owned_recordings(old_guided_recordings);
        self.navigate(NavRoute::Learn);
    }

    pub fn guided_next_step(&mut self) {
        self.guided_next_step_inner(false);
    }

    pub(crate) fn guided_next_step_inner(&mut self, from_warmup_auto: bool) {
        self.stop_warmup_recording_if_active();
        self.stop_guided_speaking_recording_if_active();
        type ProgressSaveArgs = (String, UnitStage, Option<i32>, i32, Option<i64>);
        let mut save_args: Option<ProgressSaveArgs> = None;
        if let Some(gs) = self.curriculum.guided.as_mut() {
            if !from_warmup_auto {
                gs.recall.mark_guided_post_warmup_progressed();
                gs.warmup_advance_rollback = None;
            }
            gs.lookup_popover = None;
            if gs.session.advance() {
                let step = gs.session.current_step();
                let step_idx = gs.session.current_step_idx as i32;
                if matches!(step, Some(GuidedStep::Summary)) {
                    let active = gs.active_drill_indices();
                    let total = active.len();
                    let correct = active
                        .iter()
                        .filter_map(|&i| gs.unit.payload.exercises.get(i))
                        .filter(|ex| gs.exercise_results.get(&ex.id).is_some_and(|r| r.passed))
                        .count();
                    let score = english_core::percent_ratio(correct, total, 100) as i32;
                    gs.final_score = Some(score);
                    let passed_mastery = total == 0 || score >= 60;
                    if passed_mastery {
                        let now_ms = now_utc_ms();
                        save_args = Some((
                            gs.unit.id.clone(),
                            UnitStage::Completed,
                            Some(score),
                            step_idx,
                            Some(now_ms),
                        ));
                    } else {
                        save_args = Some((
                            gs.unit.id.clone(),
                            UnitStage::InProgress,
                            Some(score),
                            step_idx,
                            None,
                        ));
                    }
                } else {
                    save_args = Some((
                        gs.unit.id.clone(),
                        UnitStage::InProgress,
                        None,
                        step_idx,
                        None,
                    ));
                }
            }
        }
        if let Some((unit_id, stage, best_score, step_idx, completed_at)) = save_args {
            self.persist_unit_progress(unit_id, stage, best_score, step_idx, completed_at);
        }
    }

    pub fn guided_prev_step(&mut self) {
        self.stop_warmup_recording_if_active();
        self.stop_guided_speaking_recording_if_active();
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.lookup_popover = None;
            if gs.session.current_step_idx > 0 {
                gs.session.current_step_idx -= 1;
            }
        }
    }

    pub fn guided_return_to_drill(&mut self) {
        if let Some(gs) = self.curriculum.guided.as_mut()
            && let Some(pos) = gs
                .session
                .steps
                .iter()
                .position(|st| *st == GuidedStep::UnitDrill)
        {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.session.current_step_idx = pos;
        }
    }

    pub fn guided_switch_speaking_prompt(&mut self, next_idx: usize) {
        self.stop_guided_speaking_recording_if_active();
        self.curriculum.asr_guided.cancel();
        self.curriculum.guided_speaking_ai_guard.invalidate();
        let mut old_audio = None;
        if let Some(gs) = self.curriculum.guided.as_mut()
            && next_idx < gs.unit.payload.speaking_prompts.len()
        {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.speaking_idx = next_idx;
            gs.speaking_user_edit = TextEdit::default();
            old_audio = gs.speaking_last_audio_path.take();
            gs.speaking_check = None;
            gs.speaking_asr_status = AsyncStatus::Idle;
            gs.speaking_ai_status = AsyncStatus::Idle;
        }
        self.reclaim_unreferenced_owned_recordings(old_audio);
    }

    pub fn guided_speaking_check_text(&mut self) {
        let Some(gs) = self.curriculum.guided.as_mut() else {
            return;
        };
        gs.recall.mark_guided_post_warmup_progressed();
        gs.warmup_advance_rollback = None;
        let Some(sp) = gs
            .unit
            .payload
            .speaking_prompts
            .get(gs.speaking_idx)
            .or_else(|| gs.unit.payload.speaking_prompts.first())
        else {
            return;
        };
        let text = gs.speaking_user_edit.text.trim().to_owned();
        if text.is_empty() {
            self.messages.warning("请先录入语音或写下英文回答后再检查");
            return;
        }
        let check = evaluate_speaking_response(&text, &sp.keywords_a2, &sp.template_a1);
        gs.speaking_check = Some(check);
    }

    pub fn guided_speaking_request_ai_feedback(&mut self) {
        let Some((unit_id, target, response)) = self.curriculum.guided.as_ref().and_then(|gs| {
            let sp = gs
                .unit
                .payload
                .speaking_prompts
                .get(gs.speaking_idx)
                .or_else(|| gs.unit.payload.speaking_prompts.first())?;
            Some((
                gs.unit.id.clone(),
                sp.template_a1.clone(),
                gs.speaking_user_edit.text.trim().to_owned(),
            ))
        }) else {
            return;
        };
        if response.is_empty() {
            self.messages
                .warning("请先录入语音或输入英文回答后再请求 AI 点评");
            return;
        }
        if !self.ai.has_api_key() {
            self.messages
                .warning("尚未配置 AI API Key，请先使用离线关键词检查");
            return;
        }
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.speaking_ai_status = AsyncStatus::Loading("AI 正在点评你的表达与语法...".to_owned());
        }
        let request_seq = self.curriculum.guided_speaking_ai_guard.begin();
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            match ai.correct_speaking(&target, &response).await {
                Ok(feedback) => {
                    let _ = tx.send(AppEvent::Curriculum(
                        CurriculumEvent::GuidedSpeakingFeedbackReady {
                            unit_id,
                            request_seq,
                            feedback: Box::new(feedback),
                        },
                    ));
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Curriculum(
                        CurriculumEvent::GuidedSpeakingFailed {
                            unit_id,
                            is_asr: false,
                            request_seq,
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

    pub fn guided_speaking_toggle_recording(&mut self) {
        let guided_speaking_recording = self.practice.speaking_is_recording
            && self.recording_owner == Some(RecordingOwner::GuidedSpeaking);
        if guided_speaking_recording {
            if let Err(err) = self.guided_speaking_stop_recording() {
                self.messages.error(format!("停止录音失败：{err}"));
            }
        } else if let Err(err) = self.guided_speaking_start_recording_inner(None) {
            self.messages.error(err);
        }
    }

    pub fn guided_speaking_start_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.guided_speaking_start_recording_inner(Some(mic))
    }

    fn guided_speaking_start_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        self.stop_warmup_recording_if_active();
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
        }
        self.paths
            .ensure_dirs()
            .map_err(|err| format!("创建录音目录失败：{err}"))?;
        let out = self.paths.next_recording_path();
        {
            let mut hybrid = self
                .hybrid_audio
                .lock()
                .map_err(|e| format!("启动录音失败：{e}"))?;
            let audio = hybrid.audio_mut();
            let res = match fake {
                Some(mic) => audio.start_recording_with_fake(&out, mic),
                None => audio.start_recording(&out),
            };
            res.map_err(|e| format!("启动录音失败：{e}"))?;
        }
        self.recording_owner = Some(RecordingOwner::GuidedSpeaking);
        self.practice.speaking_is_recording = true;
        self.practice.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        self.curriculum.asr_guided.cancel();
        Ok(out)
    }

    pub fn guided_speaking_stop_recording(&mut self) -> Result<PathBuf, String> {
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
        if self.recording_owner == Some(RecordingOwner::GuidedSpeaking) {
            self.recording_owner = None;
        }
        self.practice.speaking_is_recording = false;
        self.practice.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        let path = stop_res?;
        self.finish_guided_speaking_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_guided_speaking_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let unit_id = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone());
        let asr_ok = self.ai.has_asr_backend();
        let mut old_audio = None;
        if let Some(g) = self.curriculum.guided.as_mut() {
            old_audio = g.speaking_last_audio_path.replace(path.clone());
            if asr_ok {
                g.speaking_asr_status = AsyncStatus::Loading("正在转写你的开口回答...".to_owned());
            }
        }
        self.curriculum.asr_guided.cancel();
        self.reclaim_unreferenced_owned_recordings(old_audio);
        if asr_ok && let Some(unit_id) = unit_id {
            let (asr_seq, asr_flag) = self.curriculum.asr_guided.begin();
            let ai = Arc::clone(&self.ai);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            self.runtime.spawn(async move {
                match ai
                    .transcribe_with_cancel(&path, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(transcript) if !asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::Curriculum(
                            CurriculumEvent::GuidedSpeakingTranscribed {
                                unit_id,
                                transcript,
                                asr_seq,
                            },
                        ));
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        let _ = tx.send(AppEvent::AsrCancelled {
                            scope: ErrorScope::Guided,
                            seq: asr_seq,
                        });
                    }
                    Err(_) if asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::AsrCancelled {
                            scope: ErrorScope::Guided,
                            seq: asr_seq,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::Curriculum(
                            CurriculumEvent::GuidedSpeakingFailed {
                                unit_id,
                                is_asr: true,
                                request_seq: asr_seq,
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
        } else if !auto_stopped {
            if self.ai.has_api_key() {
                self.messages.info(
                    "录音完成，可回放自测或手动填写后点击「离线检查表达 / AI 表达点评」（当前接口不支持远端 Whisper）",
                );
            } else {
                self.messages
                    .success("已录制完成，可回放或写下要点进行离线检查");
            }
        }
    }

    pub fn apply_guided_speaking_transcript(&mut self, unit_id: String, transcript: String) {
        if self.curriculum.guided.as_ref().map(|g| g.unit.id.as_str()) != Some(unit_id.as_str()) {
            return;
        }
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.speaking_asr_status = AsyncStatus::Ready(transcript.clone());
            gs.speaking_user_edit = TextEdit::new(&transcript);
        }
        self.guided_speaking_check_text();
    }

    pub fn apply_guided_speaking_feedback(&mut self, unit_id: String, feedback: SpeakingFeedback) {
        if self.curriculum.guided.as_ref().map(|g| g.unit.id.as_str()) != Some(unit_id.as_str()) {
            return;
        }
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.speaking_ai_status = AsyncStatus::Ready(feedback);
        }
    }

    pub fn warmup_asr_available(&self) -> bool {
        self.ai.has_asr_backend()
    }

    pub(crate) fn stop_warmup_recording_if_active(&mut self) {
        let warmup_active = self.recording_owner
            == Some(RecordingOwner::Recall(RecallHost::GuidedWarmup))
            || self
                .curriculum
                .guided
                .as_ref()
                .is_some_and(|g| g.recall.is_recording);
        if warmup_active {
            let abandoned = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            if self.recording_owner == Some(RecordingOwner::Recall(RecallHost::GuidedWarmup)) {
                self.recording_owner = None;
            }
            self.recording_level = 0.0;
            if let Some(gs) = self.curriculum.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
            }
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub(crate) fn stop_guided_speaking_recording_if_active(&mut self) {
        let guided_speaking_active = self.recording_owner == Some(RecordingOwner::GuidedSpeaking);
        if guided_speaking_active {
            let abandoned = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            self.recording_owner = None;
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub(crate) fn prune_guided_recall_to_existing_cards(&mut self) {
        let Some(unit_id) = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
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
            gs.recall.prune_to_existing_cards(&ctx)
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_set_warmup_mode(&mut self, pref: WarmupModePreference) {
        self.stop_warmup_recording_if_active();
        let Some(unit_id) = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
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
            gs.recall.set_mode(pref, &ctx)
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_play_audio(&mut self) {
        let effects = self
            .curriculum
            .guided
            .as_ref()
            .map(|g| g.recall.play_audio_effects())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_choose_option(&mut self, option_idx: usize) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.choose_option(option_idx);
        }
    }

    pub fn guided_warmup_submit_typing(&mut self) {
        let effects = self
            .curriculum
            .guided
            .as_mut()
            .map(|gs| gs.recall.submit_typing())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_request_hint(&mut self) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.request_hint();
        }
    }

    pub fn guided_warmup_reveal_answer(&mut self) {
        self.stop_warmup_recording_if_active();
        let effects = self
            .curriculum
            .guided
            .as_mut()
            .map(|gs| gs.recall.reveal_answer())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_retry_current(&mut self) {
        self.stop_warmup_recording_if_active();
        let effects = self
            .curriculum
            .guided
            .as_mut()
            .map(|gs| gs.recall.retry())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_start_recording(&mut self) -> Result<PathBuf, String> {
        self.guided_warmup_start_recording_inner(None)
    }

    pub fn guided_warmup_start_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.guided_warmup_start_recording_inner(Some(mic))
    }

    fn guided_warmup_start_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        if self
            .curriculum
            .guided
            .as_ref()
            .and_then(|g| g.recall.target_card())
            .is_none()
        {
            return Err("当前没有待复习的热身卡片".to_owned());
        }
        self.stop_guided_speaking_recording_if_active();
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
        self.recording_owner = Some(RecordingOwner::Recall(RecallHost::GuidedWarmup));
        self.recording_level = 0.0;
        let effects = self
            .curriculum
            .guided
            .as_mut()
            .map(|gs| gs.recall.begin_voice_recording(out.clone()))
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
        Ok(out)
    }

    pub fn guided_warmup_stop_recording(&mut self) -> Result<PathBuf, String> {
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
        if self.recording_owner == Some(RecordingOwner::Recall(RecallHost::GuidedWarmup)) {
            self.recording_owner = None;
        }
        self.recording_level = 0.0;
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.is_recording = false;
            gs.recall.recording_elapsed_ms = 0;
        }
        let path = match stop_res {
            Ok(path) => path,
            Err(err) => {
                if let Some(abandoned) = self
                    .curriculum
                    .guided
                    .as_mut()
                    .and_then(|gs| gs.recall.voice_audio_path.take())
                {
                    self.detach_and_reclaim_abandoned_recording(abandoned);
                }
                return Err(err);
            }
        };
        self.finish_guided_warmup_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_guided_warmup_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let asr_ok = self.warmup_asr_available();
        let effects = self
            .curriculum
            .guided
            .as_mut()
            .map(|gs| {
                gs.recall
                    .apply_voice_recording_stopped(path, asr_ok, auto_stopped)
            })
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_toggle_recording(&mut self) {
        let warmup_recording = self
            .curriculum
            .guided
            .as_ref()
            .is_some_and(|g| g.recall.is_recording)
            || self.recording_owner == Some(RecordingOwner::Recall(RecallHost::GuidedWarmup));
        let res = if warmup_recording {
            self.guided_warmup_stop_recording()
        } else {
            self.guided_warmup_start_recording()
        };
        if let Err(e) = res {
            self.messages.error(e);
        }
    }

    pub fn guided_warmup_replay_recording(&mut self) {
        let Some(effect) = self
            .curriculum
            .guided
            .as_ref()
            .and_then(|g| g.recall.replay_recording_effect())
        else {
            return;
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, vec![effect]);
    }

    pub fn guided_warmup_use_voice_self_check(&mut self) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.use_voice_self_check();
        }
    }

    pub fn apply_warmup_voice_transcript(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        let effects = match self.curriculum.guided.as_mut() {
            Some(gs) => gs
                .recall
                .apply_voice_transcript_direct(card_id, audio_path, transcript),
            None => vec![crate::review::RecallEffect::ReclaimRecordings(vec![
                audio_path,
            ])],
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_rate_warmup_card(&mut self, rating: Rating) {
        self.stop_warmup_recording_if_active();
        let Some(unit_id) = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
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
            gs.recall.request_rate(rating, &ctx)
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    /// Test helper: rates the current guided warm-up card using an injectable persistence closure
    /// so failure settlement can be exercised deterministically without altering SQLite triggers.
    pub fn guided_rate_warmup_card_with_persist<F>(&mut self, rating: Rating, persist_fn: F)
    where
        F: FnOnce(&RatingPersistJob) -> PersistRatingOutcome + Send + 'static,
    {
        self.stop_warmup_recording_if_active();
        let Some(unit_id) = self.curriculum.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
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
            gs.recall.request_rate(rating, &ctx)
        };
        self.execute_recall_effects_with_persist(RecallHost::GuidedWarmup, effects, persist_fn);
    }

    pub fn guided_check_exercise(&mut self, ex_id: &str, user_answer: String) {
        let Some(gs) = self.curriculum.guided.as_mut() else {
            return;
        };
        gs.recall.mark_guided_post_warmup_progressed();
        gs.warmup_advance_rollback = None;
        let Some(ex) = gs.unit.payload.exercises.iter().find(|e| e.id == ex_id) else {
            return;
        };
        let outcome = match ex.kind {
            ExerciseKind::MultipleChoice => {
                let passed = user_answer.trim().eq_ignore_ascii_case(ex.answer.trim());
                GuidedExerciseOutcome {
                    user_answer,
                    passed,
                    accepted_override: false,
                    target_used: ex.answer.clone(),
                    diff: None,
                }
            }
            ExerciseKind::Cloze | ExerciseKind::WordOrder | ExerciseKind::Dictation => {
                let target_used = resolve_exercise_compare_target(ex, &user_answer);
                let diff = compare_dictation(&target_used, &user_answer);
                GuidedExerciseOutcome {
                    user_answer,
                    passed: diff.passed,
                    accepted_override: false,
                    target_used,
                    diff: Some(diff),
                }
            }
        };
        gs.exercise_results.insert(ex_id.to_owned(), outcome);
    }

    pub fn guided_accept_exercise_override(&mut self, ex_id: &str) {
        if let Some(gs) = self.curriculum.guided.as_mut()
            && let Some(outcome) = gs.exercise_results.get_mut(ex_id)
        {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            outcome.passed = true;
            outcome.accepted_override = true;
        }
    }

    pub fn guided_drill_pick_word_tile(&mut self, tile_idx: usize, word: String) {
        let Some(gs) = self.curriculum.guided.as_mut() else {
            return;
        };
        gs.recall.mark_guided_post_warmup_progressed();
        gs.warmup_advance_rollback = None;
        if gs.exercise_word_order_picked.contains(&tile_idx) {
            return;
        }
        let Some(ex) = gs.current_drill_exercise() else {
            return;
        };
        let tiles = shuffled_exercise_options(ex);
        if tile_idx >= tiles.len() {
            return;
        }
        let _ = word;
        gs.exercise_word_order_picked.push(tile_idx);
        let assembled = gs
            .exercise_word_order_picked
            .iter()
            .filter_map(|&idx| tiles.get(idx).map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        gs.exercise_input_edit = TextEdit::new(&assembled);
    }

    pub fn guided_drill_pop_word_tile(&mut self) {
        let Some(gs) = self.curriculum.guided.as_mut() else {
            return;
        };
        if gs.exercise_word_order_picked.pop().is_none() {
            return;
        }
        let Some(ex) = gs.current_drill_exercise() else {
            gs.exercise_input_edit = TextEdit::default();
            return;
        };
        let tiles = shuffled_exercise_options(ex);
        let assembled = gs
            .exercise_word_order_picked
            .iter()
            .filter_map(|&idx| tiles.get(idx).map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        gs.exercise_input_edit = TextEdit::new(&assembled);
    }

    pub fn guided_drill_clear_word_tiles(&mut self) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.exercise_word_order_picked.clear();
            gs.exercise_input_edit = TextEdit::default();
        }
    }

    pub fn guided_drill_select_cloze_option(&mut self, ex_id: &str, opt: String) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.exercise_input_edit = TextEdit::new(&opt);
        }
        self.guided_check_exercise(ex_id, opt);
    }

    pub fn guided_drill_switch_index(&mut self, next_idx: usize) {
        if let Some(gs) = self.curriculum.guided.as_mut()
            && next_idx < gs.active_drill_indices().len()
        {
            gs.exercise_idx = next_idx;
            gs.exercise_input_edit = TextEdit::default();
            gs.exercise_word_order_picked.clear();
        }
    }
}
