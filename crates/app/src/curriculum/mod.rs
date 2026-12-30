pub mod guided;
pub mod onboarding;

pub use onboarding::OnboardingState;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use english_ai::{GeneratedUnit, SpeakingFeedback};
use english_core::{
    CefrLevel, CurriculumUnit, DictationDiff, ExerciseKind, GuidedSession, LearnerGoal,
    SpeakingPromptCheck, UnitExercise, UnitKeyExpression, UnitLine, UnitOrigin, UnitPayload,
    UnitProgress, UnitSpeakingPrompt, UnitStage, WordFamiliarity, compare_dictation,
    normalize_tokens, select_next_recommended_unit_by_progress,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::LatestRequestGuard;
use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::lexicon::WordLookupState;
use crate::review::RecallSession;
use crate::state::{AppState, TranscribeSlot, now_utc_ms};

#[derive(Debug, Clone)]
pub struct GuidedExerciseOutcome {
    pub user_answer: String,
    pub passed: bool,
    pub accepted_override: bool,
    pub target_used: String,
    pub diff: Option<DictationDiff>,
}

pub fn shuffled_exercise_options(ex: &UnitExercise) -> Vec<String> {
    let mut out = ex.options.clone();
    if out.len() < 2 {
        return out;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in ex.id.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let mut state = if hash == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        hash
    };
    for i in (1..out.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let j = (state as usize) % (i + 1);
        out.swap(i, j);
    }
    if ex.kind == ExerciseKind::WordOrder && out == ex.options {
        out.rotate_left(1);
    }
    out
}

pub fn resolve_exercise_compare_target(ex: &UnitExercise, user_answer: &str) -> String {
    if ex.kind != ExerciseKind::Cloze {
        return ex.answer.clone();
    }
    let full_sentence = ex
        .audio_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if ex.prompt.contains("____") {
                ex.prompt.replace("____", &ex.answer)
            } else {
                String::new()
            }
        });
    if compare_dictation(&ex.answer, user_answer).passed {
        return ex.answer.clone();
    }
    if !full_sentence.trim().is_empty() && compare_dictation(&full_sentence, user_answer).passed {
        return full_sentence;
    }
    if !full_sentence.trim().is_empty()
        && normalize_tokens(user_answer).len() > normalize_tokens(&ex.answer).len().max(1)
    {
        return full_sentence;
    }
    ex.answer.clone()
}

#[derive(Debug, Clone)]
pub(crate) struct WarmupAdvanceRollback {
    pub prev_step_idx: usize,
    pub advanced_step_idx: usize,
    pub previous_unit_progress: Option<UnitProgress>,
}

#[derive(Debug, Clone)]
pub struct GuidedSessionState {
    pub session: GuidedSession,
    pub unit: CurriculumUnit,
    pub recall: RecallSession,
    pub(crate) warmup_advance_rollback: Option<WarmupAdvanceRollback>,
    pub show_translation: bool,
    pub exercise_idx: usize,
    pub exercise_results: HashMap<String, GuidedExerciseOutcome>,
    pub exercise_input_edit: TextEdit,
    pub exercise_word_order_picked: Vec<usize>,
    pub vocab_marked: HashMap<String, WordFamiliarity>,
    pub speaking_idx: usize,
    pub speaking_user_edit: TextEdit,
    pub speaking_last_audio_path: Option<PathBuf>,
    pub speaking_check: Option<SpeakingPromptCheck>,
    pub speaking_asr_status: AsyncStatus<String>,
    pub speaking_ai_status: AsyncStatus<SpeakingFeedback>,
    pub lookup_popover: Option<WordLookupState>,
    pub words_added_count: usize,
    pub final_score: Option<i32>,
}

impl GuidedSessionState {
    pub fn active_drill_indices(&self) -> Vec<usize> {
        let total = self.unit.payload.exercises.len();
        let filtered: Vec<usize> = self
            .session
            .drill_indices
            .iter()
            .copied()
            .filter(|&i| i < total)
            .collect();
        if filtered.is_empty() {
            (0..total).collect()
        } else {
            filtered
        }
    }

    pub fn current_drill_exercise(&self) -> Option<&UnitExercise> {
        let active = self.active_drill_indices();
        let pos = self.exercise_idx.min(active.len().saturating_sub(1));
        let ex_idx = *active.get(pos)?;
        self.unit.payload.exercises.get(ex_idx)
    }
}

pub fn generated_unit_to_curriculum_unit(
    generated: GeneratedUnit,
    cefr: CefrLevel,
    goal_tag: &str,
    ord: i32,
    now_ms: i64,
) -> CurriculumUnit {
    let slug = format!("ai-{}-{}", now_ms, &Uuid::new_v4().to_string()[..8]);
    let lines = generated
        .lines
        .into_iter()
        .map(|l| UnitLine {
            speaker: l.speaker,
            text: l.text,
            translation: l.translation,
        })
        .collect();
    let key_vocab = generated
        .key_vocab
        .into_iter()
        .map(|k| UnitKeyExpression {
            lemma: k.lemma.trim().to_ascii_lowercase(),
            phrase: k.phrase,
            meaning: k.meaning,
            note: k.note,
        })
        .collect();
    let exercises = generated
        .exercises
        .into_iter()
        .map(|e| {
            let kind = match e.kind.trim().to_ascii_lowercase().as_str() {
                "multiple_choice" => ExerciseKind::MultipleChoice,
                "cloze" => ExerciseKind::Cloze,
                "word_order" => ExerciseKind::WordOrder,
                _ => ExerciseKind::Dictation,
            };
            UnitExercise {
                id: e.id,
                kind,
                prompt: e.prompt,
                audio_text: e.audio_text,
                options: e.options,
                answer: e.answer,
                explanation: e.explanation,
            }
        })
        .collect();
    let speaking_prompts = generated
        .speaking_prompts
        .into_iter()
        .map(|sp| UnitSpeakingPrompt {
            prompt_zh: sp.prompt_zh,
            prompt_en: sp.prompt_en,
            template_a1: sp.template_a1,
            keywords_a2: sp.keywords_a2,
            hint_b1: sp.hint_b1,
        })
        .collect();

    CurriculumUnit {
        id: slug.clone(),
        slug,
        title: generated.title,
        cefr,
        goal_tag: goal_tag.to_owned(),
        ord,
        est_minutes: generated.est_minutes.clamp(5, 45),
        origin: UnitOrigin::AiGenerated,
        summary: generated.summary,
        payload: UnitPayload {
            lines,
            key_vocab,
            exercises,
            speaking_prompts,
        },
        created_at: now_ms,
    }
}

#[derive(Debug)]
pub struct CurriculumDomainState {
    pub curriculum_units: Vec<CurriculumUnit>,
    pub unit_progress: HashMap<String, UnitProgress>,
    pub roadmap_cefr_filter: Option<CefrLevel>,
    pub custom_unit_prompt_edit: TextEdit,
    pub custom_unit_status: AsyncStatus<CurriculumUnit>,
    pub guided: Option<GuidedSessionState>,
    pub asr_guided: TranscribeSlot,
    pub guided_speaking_ai_guard: LatestRequestGuard,
}

impl Default for CurriculumDomainState {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl CurriculumDomainState {
    pub fn new(curriculum_units: Vec<CurriculumUnit>) -> Self {
        Self {
            curriculum_units,
            unit_progress: HashMap::new(),
            roadmap_cefr_filter: None,
            custom_unit_prompt_edit: TextEdit::default(),
            custom_unit_status: AsyncStatus::Idle,
            guided: None,
            asr_guided: TranscribeSlot::default(),
            guided_speaking_ai_guard: LatestRequestGuard::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum CurriculumEvent {
    UnitProgressSaved(UnitProgress),
    CustomUnitGenerated(Box<CurriculumUnit>),
    CustomUnitGenerateFailed {
        message: String,
        retryable: bool,
    },
    GuidedSpeakingTranscribed {
        unit_id: String,
        transcript: String,
        asr_seq: u64,
    },
    GuidedSpeakingFeedbackReady {
        unit_id: String,
        request_seq: u64,
        feedback: Box<SpeakingFeedback>,
    },
    GuidedSpeakingFailed {
        unit_id: String,
        is_asr: bool,
        request_seq: u64,
        message: String,
        retryable: bool,
    },
    WarmupVoiceTranscribed {
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
}

impl AppState {
    pub(crate) fn apply_curriculum_snapshot_slice(
        &mut self,
        curriculum_units: Vec<CurriculumUnit>,
        unit_progress: HashMap<String, UnitProgress>,
    ) {
        self.curriculum.curriculum_units = curriculum_units;
        self.curriculum.unit_progress = unit_progress;
    }

    pub(crate) fn handle_curriculum_event(&mut self, event: CurriculumEvent) {
        match event {
            CurriculumEvent::UnitProgressSaved(p) => {
                self.merge_unit_progress(p);
            }
            CurriculumEvent::CustomUnitGenerated(unit) => {
                let unit = *unit;
                self.curriculum.custom_unit_status = AsyncStatus::Ready(unit.clone());
                self.curriculum.custom_unit_prompt_edit = TextEdit::default();
                let title = unit.title.clone();
                self.curriculum.roadmap_cefr_filter = Some(unit.cefr);
                self.curriculum.curriculum_units.push(unit);
                self.messages.success(format!("已生成 AI 定制课：{title}"));
            }
            CurriculumEvent::CustomUnitGenerateFailed { message, retryable } => {
                self.logger.error(&format!(
                    "Custom unit generation error (retryable={retryable}): {message}"
                ));
                self.handle_curriculum_custom_unit_error(&message, retryable);
                self.last_error = Some((ErrorScope::CustomUnit, message.clone(), retryable));
                self.messages.error(message);
            }
            CurriculumEvent::GuidedSpeakingTranscribed {
                unit_id,
                transcript,
                asr_seq,
            } => {
                if !self.curriculum.asr_guided.is_active(asr_seq) {
                    return;
                }
                self.apply_guided_speaking_transcript(unit_id, transcript);
            }
            CurriculumEvent::GuidedSpeakingFeedbackReady {
                unit_id,
                request_seq,
                feedback,
            } => {
                if !self
                    .curriculum
                    .guided_speaking_ai_guard
                    .is_current(request_seq)
                {
                    return;
                }
                self.apply_guided_speaking_feedback(unit_id, *feedback);
            }
            CurriculumEvent::GuidedSpeakingFailed {
                unit_id,
                is_asr,
                request_seq,
                message,
                retryable,
            } => {
                let seq_valid = if is_asr {
                    self.curriculum.asr_guided.is_active(request_seq)
                } else {
                    self.curriculum
                        .guided_speaking_ai_guard
                        .is_current(request_seq)
                };
                if !seq_valid {
                    return;
                }
                let Some(gs) = self.curriculum.guided.as_mut() else {
                    return;
                };
                if gs.unit.id != unit_id {
                    return;
                }
                if is_asr {
                    if !gs.speaking_asr_status.is_loading() {
                        return;
                    }
                    gs.speaking_asr_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else {
                    if !gs.speaking_ai_status.is_loading() {
                        return;
                    }
                    gs.speaking_ai_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                }
                self.logger.error(&format!(
                    "Guided speaking error (unit={unit_id}, is_asr={is_asr}, retryable={retryable}): {message}"
                ));
                self.last_error = Some((ErrorScope::Guided, message.clone(), retryable));
                self.messages.error(message);
            }
            CurriculumEvent::WarmupVoiceTranscribed {
                card_id,
                audio_path,
                transcript,
                asr_seq,
            } => {
                let active = self
                    .curriculum
                    .guided
                    .as_ref()
                    .is_some_and(|gs| gs.recall.voice_slot.is_active(asr_seq));
                if !active {
                    self.reclaim_unreferenced_owned_recordings([audio_path]);
                    return;
                }
                self.apply_warmup_voice_transcript(card_id, audio_path, transcript);
            }
        }
    }

    pub(crate) fn handle_curriculum_custom_unit_error(&mut self, message: &str, retryable: bool) {
        self.curriculum.custom_unit_status = AsyncStatus::Error {
            message: message.to_owned(),
            retryable,
        };
    }

    pub(crate) fn handle_curriculum_guided_error(&mut self, message: &str, retryable: bool) {
        if let Some(gs) = self.curriculum.guided.as_mut() {
            if gs.speaking_asr_status.is_loading() {
                gs.speaking_asr_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
            if gs.speaking_ai_status.is_loading() {
                gs.speaking_ai_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
        }
    }

    pub fn recommended_unit(&self) -> Option<&CurriculumUnit> {
        select_next_recommended_unit_by_progress(
            &self.curriculum.curriculum_units,
            |id| self.curriculum.unit_progress.get(id),
            &self.profile,
        )
    }

    pub fn completed_units_count(&self) -> usize {
        self.curriculum
            .unit_progress
            .values()
            .filter(|p| p.stage == UnitStage::Completed)
            .count()
    }

    pub(crate) fn merge_unit_progress(&mut self, incoming: UnitProgress) {
        let stage_rank = |s: UnitStage| -> u8 {
            match s {
                UnitStage::NotStarted => 0,
                UnitStage::InProgress => 1,
                UnitStage::Completed => 2,
            }
        };
        let entry = self
            .curriculum
            .unit_progress
            .entry(incoming.unit_id.clone())
            .or_insert_with(|| incoming.clone());
        if stage_rank(incoming.stage) > stage_rank(entry.stage) {
            entry.stage = incoming.stage;
        }
        entry.best_score = match (entry.best_score, incoming.best_score) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if incoming.updated_at > entry.updated_at {
            entry.last_step_idx = incoming.last_step_idx;
            entry.updated_at = incoming.updated_at;
        } else {
            entry.last_step_idx = entry.last_step_idx.max(incoming.last_step_idx);
        }
        entry.completed_at = entry.completed_at.or(incoming.completed_at);
    }

    pub fn persist_unit_progress(
        &mut self,
        unit_id: String,
        stage: UnitStage,
        best_score: Option<i32>,
        last_step_idx: i32,
        completed_at: Option<i64>,
    ) {
        let progress = UnitProgress {
            unit_id,
            stage,
            best_score,
            last_step_idx,
            completed_at,
            updated_at: now_utc_ms(),
        };
        self.merge_unit_progress(progress.clone());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<UnitProgress, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.upsert_unit_progress(&progress)
                    .map_err(|e| e.to_string())?;
                Ok(progress)
            })
            .await;
            match res {
                Ok(Ok(p)) => {
                    let _ = tx.send(AppEvent::Curriculum(CurriculumEvent::UnitProgressSaved(p)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    // ─── AI Custom Lesson Generator ───────────────────────────────────────

    pub fn request_generate_custom_unit(&mut self, topic: String) {
        let trimmed = topic.trim().to_owned();
        if trimmed.is_empty() {
            self.messages.warning("请先输入想学习的场景或主题");
            return;
        }
        if !self.ai.has_api_key() {
            self.curriculum.custom_unit_status = AsyncStatus::Error {
                message: "尚未配置 AI API Key，请前往「成长与设置」填写并保存后重试。".to_owned(),
                retryable: false,
            };
            return;
        }
        let cefr = self.profile.cefr_level;
        let goal = self
            .profile
            .goals
            .first()
            .copied()
            .unwrap_or(LearnerGoal::Daily)
            .as_str()
            .to_owned();
        let known_words: Vec<String> = self
            .word_states()
            .values()
            .filter(|s| s.state == WordFamiliarity::Known)
            .take(30)
            .map(|s| s.lemma.clone())
            .collect();
        let recent_mistakes: Vec<String> = self
            .mistakes
            .items
            .iter()
            .filter(|m| !m.resolved)
            .take(10)
            .map(|m| format!("{} -> {}", m.original, m.corrected))
            .collect();
        let next_ord = self.curriculum.curriculum_units.len() as i32 + 1;

        self.curriculum.custom_unit_status =
            AsyncStatus::Loading("正在按你的水平生成 i+1 定制微课...".to_owned());
        let ai = Arc::clone(&self.ai);
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai
                .generate_custom_unit(
                    &trimmed,
                    cefr.as_str(),
                    &goal,
                    &known_words,
                    &recent_mistakes,
                )
                .await
            {
                Ok(generated) => {
                    let unit = generated_unit_to_curriculum_unit(
                        generated,
                        cefr,
                        &goal,
                        next_ord,
                        now_utc_ms(),
                    );
                    let unit_for_db = unit.clone();
                    let saved = tokio::task::spawn_blocking(move || -> Result<(), String> {
                        let st = storage.lock().map_err(|e| e.to_string())?;
                        st.insert_curriculum_unit(&unit_for_db)
                            .map_err(|e| e.to_string())
                    })
                    .await;
                    match saved {
                        Ok(Ok(())) => {
                            let _ = tx.send(AppEvent::Curriculum(
                                CurriculumEvent::CustomUnitGenerated(Box::new(unit)),
                            ));
                        }
                        Ok(Err(message)) => {
                            let _ = tx.send(AppEvent::Curriculum(
                                CurriculumEvent::CustomUnitGenerateFailed {
                                    message,
                                    retryable: true,
                                },
                            ));
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Curriculum(
                                CurriculumEvent::CustomUnitGenerateFailed {
                                    message: e.to_string(),
                                    retryable: true,
                                },
                            ));
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Curriculum(
                        CurriculumEvent::CustomUnitGenerateFailed {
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
}
