use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use english_ai::{GeneratedUnit, SpeakingFeedback};
use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, DictationDiff, ExerciseKind, GuidedSession,
    GuidedStep, Item, ItemKind, LearnerGoal, LearnerProfile, LexiconEntry, ListeningCardFront,
    ListeningDrillKind, Mistake, MistakeSource, PlacementEngine, PlacementResult, Rating,
    SpeakingPromptCheck, StageProfile, UnitExercise, UnitKeyExpression, UnitLine, UnitOrigin,
    UnitPayload, UnitProgress, UnitSpeakingPrompt, UnitStage, UserWordState, WarmupModePreference,
    WordFamiliarity, build_guided_session, compare_dictation, estimate_vocab_from_counts,
    evaluate_speaking_response, normalize_tokens, select_next_recommended_unit_by_progress,
};
use rune::{FakeMicrophone, TextEdit};
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::review::{
    PersistRatingOutcome, RatingPersistJob, RecallContext, RecallHost, RecallPolicy, RecallSession,
};
use crate::state::{
    AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab, RecordingOwner, SegmentPracticeStatus,
    now_utc_ms,
};

#[derive(Debug, Clone)]
pub struct WordLookupState {
    pub surface: String,
    pub context: String,
    pub line_idx: usize,
    pub tok_idx: usize,
    pub entry: Option<LexiconEntry>,
    pub state: Option<UserWordState>,
}

pub use crate::settings::friendly_tts_fallback_reason;

#[derive(Debug, Clone)]
pub struct OnboardingState {
    pub step: usize,
    pub selected_goals: Vec<LearnerGoal>,
    pub mode_test: bool,
    pub selected_cefr: CefrLevel,
    pub daily_minutes: i32,
    pub daily_new_words: i32,
    pub placement_engine: Option<PlacementEngine>,
    pub placement_result: Option<PlacementResult>,
    pub retest_only: bool,
    pub start_with_phonetics: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            step: 0,
            selected_goals: vec![LearnerGoal::Daily],
            mode_test: false,
            selected_cefr: CefrLevel::A2,
            daily_minutes: 20,
            daily_new_words: 15,
            placement_engine: None,
            placement_result: None,
            retest_only: false,
            start_with_phonetics: false,
        }
    }
}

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

/// Builds up to 4 distinct Chinese translation choices for a listening line and
/// deterministically shuffles them so the correct option is not fixed at index 0.
pub fn graded_listening_choice_options(
    unit: &CurriculumUnit,
    target_idx: usize,
    all_units: &[CurriculumUnit],
) -> Vec<String> {
    let Some(target_line) = unit.payload.lines.get(target_idx) else {
        return Vec::new();
    };
    let mut opts = vec![target_line.translation.clone()];
    for other in &unit.payload.lines {
        if opts.len() >= 4 {
            break;
        }
        if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
            opts.push(other.translation.clone());
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr == unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr != unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 2 {
        return opts;
    }

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in unit.id.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= u64::from(b':');
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for b in target_idx.to_le_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let mut rng = if hash == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        hash
    };
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    // Warm up xorshift state for better distribution across sequential line indices.
    let _ = next_u64();
    let _ = next_u64();
    for i in (1..opts.len()).rev() {
        let j = (next_u64() as usize) % (i + 1);
        opts.swap(i, j);
    }
    opts
}

/// Masks the middle word of a sentence while preserving outer punctuation.
/// Returns `(masked_sentence, missing_core_word)`.
pub fn graded_listening_cloze_mask(sentence: &str) -> (String, String) {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if words.len() < 3 {
        return (sentence.to_owned(), String::new());
    }
    let mask_idx = words.len() / 2;
    let mut missing = String::new();
    let masked = words
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            if i != mask_idx {
                return w.to_owned();
            }
            let start = w.find(|c: char| c.is_ascii_alphanumeric()).unwrap_or(0);
            let end = w
                .rfind(|c: char| c.is_ascii_alphanumeric())
                .map(|idx| idx + w[idx..].chars().next().map(char::len_utf8).unwrap_or(1))
                .unwrap_or(w.len());
            if start < end {
                let prefix = &w[..start];
                let core = &w[start..end];
                let suffix = &w[end..];
                missing = core.to_owned();
                format!("{prefix}_____{suffix}")
            } else {
                missing = w.to_owned();
                "_____".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (masked, missing)
}

pub fn resolve_graded_listening_target(
    drill_mode: ListeningDrillKind,
    line_text: &str,
    attempt: &str,
) -> String {
    if drill_mode != ListeningDrillKind::Cloze {
        return line_text.to_owned();
    }
    let (_, missing) = graded_listening_cloze_mask(line_text);
    if !missing.is_empty() && compare_dictation(&missing, attempt).passed {
        return missing;
    }
    if compare_dictation(line_text, attempt).passed {
        return line_text.to_owned();
    }
    if !missing.is_empty()
        && normalize_tokens(attempt).len() <= normalize_tokens(&missing).len().max(1)
    {
        return missing;
    }
    line_text.to_owned()
}

#[derive(Debug, Clone)]
pub struct GradedListeningState {
    pub unit_id: Option<String>,
    pub drill_mode: ListeningDrillKind,
    pub blind_mode: bool,
    pub active_line_idx: Option<usize>,
    pub dictation_edit: TextEdit,
    pub choice_selected: Option<String>,
    pub line_status: HashMap<usize, SegmentPracticeStatus>,
    pub last_attempt_by_line: HashMap<usize, (String, String)>,
    pub last_recording_path: Option<PathBuf>,
}

impl Default for GradedListeningState {
    fn default() -> Self {
        Self {
            unit_id: None,
            drill_mode: ListeningDrillKind::Cloze,
            blind_mode: false,
            active_line_idx: Some(0),
            dictation_edit: TextEdit::default(),
            choice_selected: None,
            line_status: HashMap::new(),
            last_attempt_by_line: HashMap::new(),
            last_recording_path: None,
        }
    }
}

pub use crate::roleplay::RoleplayState;

pub use crate::ecdict_manager::{DEFAULT_ECDICT_DOWNLOAD_URL, MIRROR_ECDICT_DOWNLOAD_URL};
pub use crate::settings::{SettingsDraft, TtsRuntimeState};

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

impl AppState {
    pub fn stage_profile(&self) -> StageProfile {
        StageProfile::for_level(self.profile.cefr_level)
    }

    pub fn estimated_vocab(&self) -> i32 {
        let mut known = 0i32;
        let mut learning = 0i32;
        for s in self.word_states().values() {
            match s.state {
                WordFamiliarity::Known => known += 1,
                WordFamiliarity::Learning => learning += 1,
                _ => {}
            }
        }
        let baseline = self
            .profile
            .placement_vocab_est
            .or(Some(self.profile.cefr_level.baseline_vocab_est()));
        estimate_vocab_from_counts(known, learning, baseline)
    }

    pub fn recommended_unit(&self) -> Option<&CurriculumUnit> {
        select_next_recommended_unit_by_progress(
            &self.curriculum_units,
            |id| self.unit_progress.get(id),
            &self.profile,
        )
    }

    pub fn completed_units_count(&self) -> usize {
        self.unit_progress
            .values()
            .filter(|p| p.stage == UnitStage::Completed)
            .count()
    }

    pub fn open_practice(&mut self, tab: PracticeTab) {
        self.navigate(NavRoute::Practice(tab));
        match tab {
            PracticeTab::Phonetics => {
                self.ensure_phonetics_audio_extracted();
            }
            PracticeTab::GradedReader => {
                if self.graded_reader_unit_id.is_none() {
                    self.graded_reader_unit_id = self.recommended_unit().map(|u| u.id.clone());
                    self.graded_reader_show_translation =
                        self.stage_profile().show_translation_default;
                }
            }
            PracticeTab::Listening => {
                if self.graded_listening.unit_id.is_none() {
                    let stage = self.stage_profile();
                    self.graded_listening.unit_id = self.recommended_unit().map(|u| u.id.clone());
                    self.graded_listening.drill_mode = stage.listening_drill;
                    self.set_listening_material_rate(stage.default_rate as f32);
                }
            }
            PracticeTab::Wordbook => {
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    self.load_wordbook_batch(wb_id, self.profile.daily_new_words as usize);
                }
            }
            PracticeTab::Speaking => {
                self.roleplay
                    .ensure_default_scenario(self.profile.cefr_level);
            }
            PracticeTab::MyMaterials => {
                self.reader_lookup_popover = None;
            }
        }
    }

    pub fn open_library(&mut self, tab: LibraryTab) {
        self.library_tab = tab;
        self.navigate(NavRoute::Library);
    }

    pub fn open_growth(&mut self, tab: GrowthTab) {
        self.growth_tab = tab;
        self.navigate(NavRoute::GrowthSettings);
    }

    // ─── Onboarding & Adaptive Placement Test ─────────────────────────────

    pub fn toggle_onboarding_goal(&mut self, goal: LearnerGoal) {
        if let Some(pos) = self
            .onboarding
            .selected_goals
            .iter()
            .position(|g| *g == goal)
        {
            if self.onboarding.selected_goals.len() > 1 {
                self.onboarding.selected_goals.remove(pos);
            }
        } else {
            self.onboarding.selected_goals.push(goal);
        }
    }

    pub fn start_placement_test(&mut self, retest_only: bool) {
        let engine = PlacementEngine::new(self.placement_bank.clone());
        self.onboarding.mode_test = true;
        self.onboarding.retest_only = retest_only;
        self.onboarding.placement_engine = Some(engine);
        self.onboarding.placement_result = None;
        self.onboarding.step = 1;
        if retest_only {
            self.onboarding.selected_goals = self.profile.goals.clone();
            self.onboarding.selected_cefr = self.profile.cefr_level;
            self.onboarding.daily_minutes = self.profile.daily_minutes;
            self.onboarding.daily_new_words = self.profile.daily_new_words;
            self.navigate(NavRoute::Onboarding);
        }
    }

    pub fn answer_placement_question(&mut self, option_idx: usize) {
        let Some(engine) = self.onboarding.placement_engine.as_mut() else {
            return;
        };
        engine.answer(option_idx);
        if engine.is_finished() {
            let result = engine.result();
            self.onboarding.selected_cefr = result.recommended_level;
            self.onboarding.placement_result = Some(result);
        }
    }

    pub fn complete_onboarding(&mut self) {
        let cefr = self.onboarding.selected_cefr;
        let stage = StageProfile::for_level(cefr);
        let vocab_est = self
            .onboarding
            .placement_result
            .as_ref()
            .map(|r| r.estimated_vocab)
            .or(Some(cefr.baseline_vocab_est()));
        let goals = if self.onboarding.selected_goals.is_empty() {
            vec![LearnerGoal::Daily]
        } else {
            self.onboarding.selected_goals.clone()
        };
        let now_ms = now_utc_ms();
        let profile = LearnerProfile {
            goals,
            cefr_level: cefr,
            daily_minutes: self.onboarding.daily_minutes,
            active_wordbook_id: Some(stage.default_wordbook_slug.to_owned()),
            daily_new_words: self.onboarding.daily_new_words,
            placement_vocab_est: vocab_est,
            onboarding_completed: true,
            tts_mode: self.profile.tts_mode,
            local_tts_voice: self.profile.local_tts_voice.clone(),
            openai_tts_voice: self.profile.openai_tts_voice.clone(),
            openai_tts_model: self.profile.openai_tts_model.clone(),
            tts_rate: stage.default_rate,
            external_ecdict_path: self.profile.external_ecdict_path.clone(),
            phonetics_onboarding_done: !self.onboarding.start_with_phonetics
                && cefr != CefrLevel::A1,
            desired_retention: 0.9,
            day_rollover_hour: 4,
            listening_material_rate: stage.default_rate,
            updated_at: now_ms,
        };
        if self.onboarding.start_with_phonetics {
            self.phonetics.kickstart_opted_in = true;
        }
        self.onboarding.retest_only = false;
        self.roadmap_cefr_filter = Some(cefr);
        self.graded_reader_show_translation = stage.show_translation_default;
        self.graded_listening.drill_mode = stage.listening_drill;
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.save_learner_profile(profile, true);
    }

    pub fn switch_cefr_level(&mut self, cefr: CefrLevel) {
        let stage = StageProfile::for_level(cefr);
        let mut updated = self.profile.clone();
        updated.cefr_level = cefr;
        updated.tts_rate = stage.default_rate;
        updated.listening_material_rate = stage.default_rate;
        self.profile.listening_material_rate = stage.default_rate;
        updated.updated_at = now_utc_ms();
        self.roadmap_cefr_filter = Some(cefr);
        self.graded_reader_show_translation = stage.show_translation_default;
        self.graded_listening.drill_mode = stage.listening_drill;
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.save_learner_profile(updated, false);
    }

    // ─── Guided 15-Minute Session ─────────────────────────────────────────

    pub fn start_guided_session(&mut self, unit_id: &str) {
        let Some(unit) = self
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
        if let Some(old) = self.guided.as_mut() {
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

        self.guided = Some(GuidedSessionState {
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
        self.asr_guided.cancel();
        self.execute_recall_effects(RecallHost::GuidedWarmup, start_effects);
        self.reclaim_unreferenced_owned_recordings(old_guided_recordings);
        self.navigate(NavRoute::GuidedSession);
        self.persist_unit_progress(unit.id, UnitStage::InProgress, None, 0, None);
    }

    pub fn exit_guided_session(&mut self) {
        self.stop_warmup_recording_if_active();
        self.stop_guided_speaking_recording_if_active();
        self.stop_all_audio();
        self.asr_guided.cancel();
        let mut old_guided_recordings = Vec::new();
        if let Some(mut old) = self.guided.take() {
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
        if let Some(gs) = self.guided.as_mut() {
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
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.lookup_popover = None;
            if gs.session.current_step_idx > 0 {
                gs.session.current_step_idx -= 1;
            }
        }
    }

    pub fn guided_return_to_drill(&mut self) {
        if let Some(gs) = self.guided.as_mut()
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
        self.asr_guided.cancel();
        let mut old_audio = None;
        if let Some(gs) = self.guided.as_mut()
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
        let Some(gs) = self.guided.as_mut() else {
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
        let Some((unit_id, target, response)) = self.guided.as_ref().and_then(|gs| {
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
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            gs.speaking_ai_status = AsyncStatus::Loading("AI 正在点评你的表达与语法...".to_owned());
        }
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            match ai.correct_speaking(&target, &response).await {
                Ok(feedback) => {
                    let _ = tx.send(AppEvent::GuidedSpeakingFeedbackReady { unit_id, feedback });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn guided_speaking_toggle_recording(&mut self) {
        let guided_speaking_recording = self.speaking_is_recording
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
        if let Some(gs) = self.guided.as_mut() {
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
        self.speaking_is_recording = true;
        self.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        self.asr_guided.cancel();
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
        self.speaking_is_recording = false;
        self.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        let path = stop_res?;
        self.finish_guided_speaking_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_guided_speaking_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let unit_id = self.guided.as_ref().map(|g| g.unit.id.clone());
        let asr_ok = self.ai.has_asr_backend();
        let mut old_audio = None;
        if let Some(g) = self.guided.as_mut() {
            old_audio = g.speaking_last_audio_path.replace(path.clone());
            if asr_ok {
                g.speaking_asr_status = AsyncStatus::Loading("正在转写你的开口回答...".to_owned());
            }
        }
        self.asr_guided.cancel();
        self.reclaim_unreferenced_owned_recordings(old_audio);
        if asr_ok && let Some(unit_id) = unit_id {
            let (asr_seq, asr_flag) = self.asr_guided.begin();
            let ai = Arc::clone(&self.ai);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            self.runtime.spawn(async move {
                match ai
                    .transcribe_with_cancel(&path, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(transcript) if !asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::GuidedSpeakingTranscribed {
                            unit_id,
                            transcript,
                            asr_seq,
                        });
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        let _ = tx.send(AppEvent::AsrCancelled {
                            scope: ErrorScope::Guided,
                            seq: asr_seq,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Guided,
                            message: err.to_string(),
                            retryable: err.is_retryable(),
                        });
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
        if self.guided.as_ref().map(|g| g.unit.id.as_str()) != Some(unit_id.as_str()) {
            return;
        }
        if let Some(gs) = self.guided.as_mut() {
            gs.speaking_asr_status = AsyncStatus::Ready(transcript.clone());
            gs.speaking_user_edit = TextEdit::new(&transcript);
        }
        self.guided_speaking_check_text();
    }

    pub fn apply_guided_speaking_feedback(&mut self, unit_id: String, feedback: SpeakingFeedback) {
        if self.guided.as_ref().map(|g| g.unit.id.as_str()) != Some(unit_id.as_str()) {
            return;
        }
        if let Some(gs) = self.guided.as_mut() {
            gs.speaking_ai_status = AsyncStatus::Ready(feedback);
        }
    }

    pub fn warmup_asr_available(&self) -> bool {
        self.ai.has_asr_backend()
    }

    pub(crate) fn stop_warmup_recording_if_active(&mut self) {
        let warmup_active = self.recording_owner
            == Some(RecordingOwner::Recall(RecallHost::GuidedWarmup))
            || self.guided.as_ref().is_some_and(|g| g.recall.is_recording);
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
            if let Some(gs) = self.guided.as_mut() {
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
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub(crate) fn prune_guided_recall_to_existing_cards(&mut self) {
        let Some(unit_id) = self.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
            let items = &self.items;
            let cards = &self.cards;
            let builtin_lexicon = &self.builtin_lexicon;
            let curriculum_units = &self.curriculum_units;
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
            let Some(gs) = self.guided.as_mut() else {
                return;
            };
            gs.recall.prune_to_existing_cards(&ctx)
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_set_warmup_mode(&mut self, pref: WarmupModePreference) {
        self.stop_warmup_recording_if_active();
        let Some(unit_id) = self.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
            let items = &self.items;
            let cards = &self.cards;
            let builtin_lexicon = &self.builtin_lexicon;
            let curriculum_units = &self.curriculum_units;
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
            let Some(gs) = self.guided.as_mut() else {
                return;
            };
            gs.recall.set_mode(pref, &ctx)
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_play_audio(&mut self) {
        let effects = self
            .guided
            .as_ref()
            .map(|g| g.recall.play_audio_effects())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_choose_option(&mut self, option_idx: usize) {
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.choose_option(option_idx);
        }
    }

    pub fn guided_warmup_submit_typing(&mut self) {
        let effects = self
            .guided
            .as_mut()
            .map(|gs| gs.recall.submit_typing())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_request_hint(&mut self) {
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.request_hint();
        }
    }

    pub fn guided_warmup_reveal_answer(&mut self) {
        self.stop_warmup_recording_if_active();
        let effects = self
            .guided
            .as_mut()
            .map(|gs| gs.recall.reveal_answer())
            .unwrap_or_default();
        self.execute_recall_effects(RecallHost::GuidedWarmup, effects);
    }

    pub fn guided_warmup_retry_current(&mut self) {
        self.stop_warmup_recording_if_active();
        let effects = self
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
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.is_recording = false;
            gs.recall.recording_elapsed_ms = 0;
        }
        let path = match stop_res {
            Ok(path) => path,
            Err(e) => {
                if let Some(p) = self
                    .guided
                    .as_mut()
                    .and_then(|gs| gs.recall.voice_audio_path.take())
                {
                    self.detach_and_reclaim_abandoned_recording(p);
                }
                return Err(e);
            }
        };
        self.finish_guided_warmup_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_guided_warmup_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let asr_ok = self.warmup_asr_available();
        let effects = self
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
        let warmup_recording = self.guided.as_ref().is_some_and(|g| g.recall.is_recording)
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
            .guided
            .as_ref()
            .and_then(|g| g.recall.replay_recording_effect())
        else {
            return;
        };
        self.execute_recall_effects(RecallHost::GuidedWarmup, vec![effect]);
    }

    pub fn guided_warmup_use_voice_self_check(&mut self) {
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.use_voice_self_check();
        }
    }

    pub fn apply_warmup_voice_transcript(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        let effects = match self.guided.as_mut() {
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
        let Some(unit_id) = self.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
            let items = &self.items;
            let cards = &self.cards;
            let builtin_lexicon = &self.builtin_lexicon;
            let curriculum_units = &self.curriculum_units;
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
            let Some(gs) = self.guided.as_mut() else {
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
        let Some(unit_id) = self.guided.as_ref().map(|g| g.unit.id.clone()) else {
            return;
        };
        let now_ms = now_utc_ms();
        let effects = {
            let items = &self.items;
            let cards = &self.cards;
            let builtin_lexicon = &self.builtin_lexicon;
            let curriculum_units = &self.curriculum_units;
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
            let Some(gs) = self.guided.as_mut() else {
                return;
            };
            gs.recall.request_rate(rating, &ctx)
        };
        self.execute_recall_effects_with_persist(RecallHost::GuidedWarmup, effects, persist_fn);
    }

    pub fn guided_check_exercise(&mut self, ex_id: &str, user_answer: String) {
        let Some(gs) = self.guided.as_mut() else {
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
        if let Some(gs) = self.guided.as_mut()
            && let Some(outcome) = gs.exercise_results.get_mut(ex_id)
        {
            gs.recall.mark_guided_post_warmup_progressed();
            gs.warmup_advance_rollback = None;
            outcome.passed = true;
            outcome.accepted_override = true;
        }
    }

    pub fn guided_drill_pick_word_tile(&mut self, tile_idx: usize, word: String) {
        let Some(gs) = self.guided.as_mut() else {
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
        let Some(gs) = self.guided.as_mut() else {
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
        if let Some(gs) = self.guided.as_mut() {
            gs.exercise_word_order_picked.clear();
            gs.exercise_input_edit = TextEdit::default();
        }
    }

    pub fn guided_drill_select_cloze_option(&mut self, ex_id: &str, opt: String) {
        if let Some(gs) = self.guided.as_mut() {
            gs.exercise_input_edit = TextEdit::new(&opt);
        }
        self.guided_check_exercise(ex_id, opt);
    }

    pub fn guided_drill_switch_index(&mut self, next_idx: usize) {
        if let Some(gs) = self.guided.as_mut()
            && next_idx < gs.active_drill_indices().len()
        {
            gs.exercise_idx = next_idx;
            gs.exercise_input_edit = TextEdit::default();
            gs.exercise_word_order_picked.clear();
        }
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
                    let _ = tx.send(AppEvent::UnitProgressSaved(p));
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
            self.custom_unit_status = AsyncStatus::Error {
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
            .iter()
            .filter(|m| !m.resolved)
            .take(10)
            .map(|m| format!("{} -> {}", m.original, m.corrected))
            .collect();
        let next_ord = self.curriculum_units.len() as i32 + 1;

        self.custom_unit_status =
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
                            let _ = tx.send(AppEvent::CustomUnitGenerated(unit));
                        }
                        Ok(Err(message)) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Ai,
                                message,
                                retryable: true,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Ai,
                                message: e.to_string(),
                                retryable: true,
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Ai,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn lookup_selected_text_offline(&mut self) {
        let selected = self.selected_text.trim().to_owned();
        if selected.is_empty() {
            return;
        }
        let context = if self.selected_context.trim().is_empty() {
            selected.clone()
        } else {
            self.selected_context.trim().to_owned()
        };
        self.selection_popover_open = false;

        let sel_tokens = english_core::tokenize_for_reading(&selected);
        let word_tokens: Vec<String> = sel_tokens
            .iter()
            .filter(|t| t.is_word)
            .map(|t| t.raw.clone())
            .collect();
        let word_count = word_tokens.len();
        let first_word = word_tokens
            .first()
            .cloned()
            .unwrap_or_else(|| selected.clone());
        let first_norm = first_word.to_ascii_lowercase();
        let ctx_tokens = english_core::tokenize_for_reading(&context);
        let tok_idx = ctx_tokens
            .iter()
            .position(|t| {
                t.is_word
                    && t.normalized
                        .as_deref()
                        .unwrap_or(t.raw.as_str())
                        .eq_ignore_ascii_case(&first_norm)
            })
            .unwrap_or(0);

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.lexicon_lookup_guard.begin();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(String, Option<LexiconEntry>, Option<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let (display_surface, entry) = if (2..=4).contains(&word_count) {
                        if let Some(phrase_entry) =
                            st.lookup_lexicon(&selected).map_err(|e| e.to_string())?
                        {
                            (selected.clone(), Some(phrase_entry))
                        } else {
                            let fallback =
                                st.lookup_lexicon(&first_word).map_err(|e| e.to_string())?;
                            (first_word.clone(), fallback)
                        }
                    } else {
                        let single = st.lookup_lexicon(&first_word).map_err(|e| e.to_string())?;
                        (first_word.clone(), single)
                    };
                    let key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| display_surface.trim().to_ascii_lowercase());
                    let state = st.get_word_state(&key).map_err(|e| e.to_string())?;
                    Ok((display_surface, entry, state))
                },
            )
            .await;

            match res {
                Ok(Ok((surface, entry, state))) => {
                    let _ = tx.send(AppEvent::LexiconLookupReady {
                        surface,
                        context,
                        line_idx: 0,
                        tok_idx,
                        entry,
                        state,
                        request_seq: req_seq,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词任务异常终止：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn lookup_word_token(
        &mut self,
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
    ) {
        self.lookup_return_to = None;
        self.lookup_word_token_keep_return(surface, context, line_idx, tok_idx);
    }

    /// Looks up a word clicked inside the current popover's example sentence without moving the
    /// popover anchor: replaces popover content in place and remembers how to return to parent word.
    pub fn lookup_example_word_in_popover(&mut self, word: String, example_context: String) {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return;
        }
        let current = if self.route == NavRoute::GuidedSession {
            self.guided.as_ref().and_then(|g| g.lookup_popover.as_ref())
        } else {
            self.reader_lookup_popover.as_ref()
        };
        if let Some(lp) = current {
            let (line_idx, tok_idx, cur_surface, cur_context) = (
                lp.line_idx,
                lp.tok_idx,
                lp.surface.clone(),
                lp.context.clone(),
            );
            if !trimmed.eq_ignore_ascii_case(cur_surface.trim()) {
                if self.lookup_return_to.is_none() {
                    self.lookup_return_to = Some((cur_surface, cur_context));
                }
                self.lookup_word_token_keep_return(word, example_context, line_idx, tok_idx);
            }
        } else {
            self.lookup_word_token(word, example_context, 0, 0);
        }
    }

    /// Returns popover back to the parent word after viewing a clicked example-sentence word.
    pub fn restore_lookup_parent(&mut self) {
        if let Some((surface, context)) = self.lookup_return_to.take() {
            let current = if self.route == NavRoute::GuidedSession {
                self.guided.as_ref().and_then(|g| g.lookup_popover.as_ref())
            } else {
                self.reader_lookup_popover.as_ref()
            };
            let (line_idx, tok_idx) = current
                .map(|lp| (lp.line_idx, lp.tok_idx))
                .unwrap_or((0, 0));
            self.lookup_word_token_keep_return(surface, context, line_idx, tok_idx);
        }
    }

    fn lookup_word_token_keep_return(
        &mut self,
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
    ) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.lexicon_lookup_guard.begin();

        self.runtime.spawn(async move {
            let s_lookup = surface.clone();
            let res = tokio::task::spawn_blocking(
                move || -> Result<(Option<LexiconEntry>, Option<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let entry = st.lookup_lexicon(&s_lookup).map_err(|e| e.to_string())?;
                    let key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| s_lookup.trim().to_ascii_lowercase());
                    let state = st.get_word_state(&key).map_err(|e| e.to_string())?;
                    Ok((entry, state))
                },
            )
            .await;
            match res {
                Ok(Ok((entry, state))) => {
                    let _ = tx.send(AppEvent::LexiconLookupReady {
                        surface,
                        context,
                        line_idx,
                        tok_idx,
                        entry,
                        state,
                        request_seq: req_seq,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词任务异常终止：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn resolve_word_state(&self, token: &str) -> Option<&UserWordState> {
        let norm = token.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        if let Some(resolved) = self.resolved_lemmas.get(&norm) {
            return self.word_state(resolved);
        }
        if let Some(ws) = self.word_state(&norm) {
            return Some(ws);
        }
        if let Some(lemma) = english_storage::seeds::resolve_builtin_lemma(&norm)
            && lemma != norm
        {
            return self.word_state(&lemma);
        }
        None
    }

    pub fn word_familiarity_for_token(&self, token: &str) -> WordFamiliarity {
        self.resolve_word_state(token)
            .map(|ws| ws.state)
            .unwrap_or(WordFamiliarity::New)
    }

    // ─── Graded Listening (Built-in Units) ────────────────────────────────

    pub fn accept_graded_listening_override(&mut self, line_idx: usize) {
        self.graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Passed);
        self.messages.success("已忽略小错并标为通过");
    }

    pub fn submit_graded_listening_attempt(
        &mut self,
        unit: &CurriculumUnit,
        line_idx: usize,
        attempt: String,
    ) {
        let Some(line) = unit.payload.lines.get(line_idx).cloned() else {
            return;
        };
        let target =
            resolve_graded_listening_target(self.graded_listening.drill_mode, &line.text, &attempt);
        self.graded_listening
            .last_attempt_by_line
            .insert(line_idx, (attempt.clone(), target.clone()));
        let diff = compare_dictation(&target, &attempt);
        if diff.passed {
            self.graded_listening
                .line_status
                .insert(line_idx, SegmentPracticeStatus::Passed);
            self.messages.success("听写准确！");
            return;
        }
        self.graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Failed(diff.clone()));

        let now_ms = now_utc_ms();
        let listening_mistake = crate::state_mistakes::new_mistake(
            attempt,
            target,
            Some("听写错误".to_owned()),
            MistakeSource::Listening,
            None,
            None,
            None,
            None,
            now_ms,
        );
        self.capture_mistake_async(listening_mistake, Some(line_idx), None);

        let front = ListeningCardFront {
            material_id: Uuid::nil(),
            segment_id: None,
            audio_path: String::new(),
            start_ms: 0,
            end_ms: 0,
        };
        let front_json = front.to_json().unwrap_or_else(|_| "{}".to_owned());
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::ListeningClip,
            text: line.text.clone(),
            translation: Some(line.translation.clone()),
            note: Some(format!(
                "单元 {} 听写缺失: {}",
                unit.title,
                diff.missing_words.join(", ")
            )),
            source_material_id: None,
            source_segment_id: None,
            tags: Some(format!("listening,{}", unit.cefr)),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Listening,
            front: front_json,
            back: line.text,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Card, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.with_transaction(|st| {
                    st.insert_item(&item)?;
                    st.insert_card(&card)?;
                    Ok(card)
                })
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(card)) => {
                    let _ = tx.send(AppEvent::DictationCardCreated {
                        segment_id: Uuid::nil(),
                        card,
                        diff,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    // ─── Unified Library: Mistake-Targeted Review Queue ───────────────────

    pub fn launch_mistake_review_queue(&mut self) {
        let unresolved: Vec<Mistake> = self
            .mistakes
            .iter()
            .filter(|m| !m.resolved)
            .cloned()
            .collect();
        if unresolved.is_empty() {
            self.messages.info("当前没有未解决错题");
            return;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<Card>, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let mut cards = Vec::new();
                for m in unresolved {
                    let text = m.corrected.trim();
                    if text.is_empty() {
                        continue;
                    }
                    let existing = st
                        .find_item_by_text(ItemKind::Sentence, text)
                        .map_err(|e| e.to_string())?;
                    if let Some(item) = existing {
                        let existing_cards =
                            st.list_cards_by_item(item.id).map_err(|e| e.to_string())?;
                        if let Some(c) = existing_cards.into_iter().next() {
                            cards.push(c);
                            continue;
                        }
                    }
                    let item = Item {
                        id: Uuid::new_v4(),
                        kind: ItemKind::Sentence,
                        text: text.to_owned(),
                        translation: Some(format!("原错表达：{}", m.original)),
                        note: m.error_type.clone(),
                        source_material_id: m.material_id,
                        source_segment_id: None,
                        tags: Some("mistake-drill".to_owned()),
                        created_at: now_ms,
                    };
                    let card = Card {
                        id: Uuid::new_v4(),
                        item_id: item.id,
                        card_type: CardType::Sentence,
                        front: format!("纠正并回忆更自然表达：{}", m.original),
                        back: text.to_owned(),
                        due: now_ms,
                        stability: 0.0,
                        difficulty: 0.0,
                        reps: 0,
                        lapses: 0,
                        last_review: None,
                        created_at: now_ms,
                    };
                    st.insert_item(&item).map_err(|e| e.to_string())?;
                    st.insert_card(&card).map_err(|e| e.to_string())?;
                    cards.push(card);
                }
                Ok(cards)
            })
            .await;

            match res {
                Ok(Ok(cards)) => {
                    let _ = tx.send(AppEvent::MistakeQueueReady { cards });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Review,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Review,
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
}
