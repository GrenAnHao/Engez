use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use antd_rune::prelude::NoticeKind;

use english_ai::{
    AiConfig, ConnectionTestResult, DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE, GeneratedUnit,
    RoleplayContext, RoleplayReply, RoleplayTurnInput, SpeakingFeedback, SpeakingIssue,
    tts_cache_key, tts_cache_path,
};
use english_audio::{LocalTtsFailure, SpeakOrigin, TtsWorkerEvent};
use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, DialogueMode, DialogueRole, DialogueSession,
    DialogueTurn, DictationDiff, ExerciseKind, GuidedSession, GuidedStep, Item, ItemKind,
    LearnerGoal, LearnerProfile, LexiconEntry, ListeningCardFront, ListeningDrillKind, Mistake,
    MistakeSource, PlacementEngine, PlacementResult, Rating, Review, RoleplayScenario,
    SpeakingPromptCheck, StageProfile, TtsMode, UnitExercise, UnitKeyExpression, UnitLine,
    UnitOrigin, UnitPayload, UnitProgress, UnitSpeakingPrompt, UnitStage, UserWordState,
    WarmupChallenge, WarmupEvalOutcome, WarmupModePreference, WordFamiliarity,
    build_guided_session, build_warmup_challenge, check_warmup_choice, check_warmup_typing,
    check_warmup_voice, compare_dictation, estimate_vocab_from_counts, evaluate_speaking_response,
    normalize_tokens, schedule, select_next_recommended_unit_by_progress,
};
use rune::{FakeMicrophone, TextEdit};
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::state::{
    AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab, SegmentPracticeStatus, now_utc_ms,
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

/// Converts low-level OpenAI TTS errors (which may embed raw JSON bodies with request IDs) into a
/// concise actionable Chinese reason plus a cooldown duration. Only unrecoverable endpoint/auth
/// errors (404 / 401 / 403) enter the long 10-minute cooldown; transient failures (429, timeout,
/// 5xx, network) were already retried automatically inside `AiClient` and return a 0 cooldown so
/// the next click can try again instead of falling back to local speech for a minute. Never
/// includes raw JSON braces.
pub fn friendly_tts_fallback_reason(err_text: &str) -> (String, i64) {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("404") || lower.contains("not_found_error") {
        (
            "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned(),
            10 * 60 * 1000,
        )
    } else if lower.contains("401")
        || lower.contains("403")
        || lower.contains("invalid_api_key")
        || lower.contains("unauthorized")
    {
        (
            "在线语音鉴权失败（请检查 API Key 与 TTS 权限），已自动回退本地语音".to_owned(),
            10 * 60 * 1000,
        )
    } else if lower.contains("429") || lower.contains("rate_limit") {
        (
            "在线语音请求过于频繁（限流），已自动回退本地语音".to_owned(),
            0,
        )
    } else if lower.contains("timeout") || lower.contains("timed out") || err_text.contains("超时")
    {
        ("在线语音请求超时，已自动回退本地语音".to_owned(), 0)
    } else if err_text.contains('{') {
        ("在线语音服务返回异常响应，已自动回退本地语音".to_owned(), 0)
    } else {
        let cleaned = err_text
            .split("({")
            .next()
            .unwrap_or(err_text)
            .split('{')
            .next()
            .unwrap_or("")
            .trim();
        let short: String = cleaned.chars().take(48).collect();
        if short.is_empty() {
            ("在线语音暂不可用，已自动回退本地语音".to_owned(), 0)
        } else {
            (
                format!("在线语音暂不可用（{short}），已自动回退本地语音"),
                0,
            )
        }
    }
}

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
pub struct GuidedSessionState {
    pub session: GuidedSession,
    pub unit: CurriculumUnit,
    pub warmup_queue: Vec<Card>,
    pub warmup_answer_shown: bool,
    pub warmup_done: usize,
    pub warmup_mode_pref: WarmupModePreference,
    pub warmup_challenge: Option<WarmupChallenge>,
    pub warmup_input_edit: TextEdit,
    pub warmup_selected_choice: Option<usize>,
    pub warmup_hint_level: u8,
    pub warmup_attempt: Option<WarmupEvalOutcome>,
    pub warmup_voice_audio_path: Option<PathBuf>,
    pub warmup_voice_status: AsyncStatus<String>,
    pub warmup_card_started_at_ms: i64,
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

/// Snapshot captured before a guided warmup card is optimistically rated so a failed
/// database write can restore the queue order, completion count, and session step exactly.
#[derive(Debug, Clone)]
pub struct GuidedWarmupRateSnapshot {
    pub previous_gs: GuidedSessionState,
    pub previous_unit_progress: Option<UnitProgress>,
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

#[derive(Debug, Clone)]
pub struct RoleplayState {
    pub cefr_filter: Option<CefrLevel>,
    pub goal_filter: Option<LearnerGoal>,
    pub active_scenario_id: Option<String>,
    pub session: Option<DialogueSession>,
    pub turns: Vec<DialogueTurn>,
    pub input_edit: TextEdit,
    pub reply_status: AsyncStatus<RoleplayReply>,
    pub create_card_with_issue: bool,
    pub show_translation: bool,
    pub last_audio_path: Option<PathBuf>,
    pub saved_issue_keys: HashSet<String>,
}

impl Default for RoleplayState {
    fn default() -> Self {
        Self {
            cefr_filter: None,
            goal_filter: None,
            active_scenario_id: None,
            session: None,
            turns: Vec::new(),
            input_edit: TextEdit::default(),
            reply_status: AsyncStatus::Idle,
            create_card_with_issue: true,
            show_translation: true,
            last_audio_path: None,
            saved_issue_keys: HashSet::new(),
        }
    }
}

pub use crate::ecdict_manager::{DEFAULT_ECDICT_DOWNLOAD_URL, MIRROR_ECDICT_DOWNLOAD_URL};

#[derive(Clone)]
pub struct SettingsDraft {
    pub base_url_edit: TextEdit,
    pub chat_path_edit: TextEdit,
    pub api_key_edit: TextEdit,
    pub model_edit: TextEdit,
    pub whisper_model_edit: TextEdit,
    pub whisper_cpp_bin_edit: TextEdit,
    pub whisper_cpp_model_edit: TextEdit,
    pub timeout_secs_edit: TextEdit,
    pub whisper_timeout_secs_edit: TextEdit,
    pub api_key_visible: bool,
    pub test_status: AsyncStatus<ConnectionTestResult>,
    pub ecdict_notice: Option<(bool, String)>,
    pub ecdict_url_edit: TextEdit,
    pub ecdict_downloading: bool,
    pub ecdict_download_pct: f32,
    pub ecdict_download_stage: Option<String>,
    pub api_key_dirty: bool,
    pub api_key_from_env: bool,
    pub whisper_paths_dirty: bool,
    pub whisper_paths_baseline: (Option<PathBuf>, Option<PathBuf>),
}

impl SettingsDraft {
    pub fn from_config(cfg: &AiConfig) -> Self {
        Self {
            base_url_edit: TextEdit::new(&cfg.base_url),
            chat_path_edit: TextEdit::new(&cfg.chat_path),
            api_key_edit: TextEdit::new(&cfg.api_key),
            model_edit: TextEdit::new(&cfg.model),
            whisper_model_edit: TextEdit::new(&cfg.whisper_model),
            whisper_cpp_bin_edit: TextEdit::new(
                cfg.whisper_cpp_bin
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            whisper_cpp_model_edit: TextEdit::new(
                cfg.whisper_cpp_model
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            timeout_secs_edit: TextEdit::new(cfg.timeout_secs.to_string()),
            whisper_timeout_secs_edit: TextEdit::new(cfg.whisper_timeout_secs.to_string()),
            api_key_visible: false,
            test_status: AsyncStatus::Idle,
            ecdict_notice: None,
            ecdict_url_edit: TextEdit::new(DEFAULT_ECDICT_DOWNLOAD_URL),
            ecdict_downloading: false,
            ecdict_download_pct: 0.0,
            ecdict_download_stage: None,
            api_key_dirty: false,
            api_key_from_env: false,
            whisper_paths_dirty: false,
            whisper_paths_baseline: (
                Self::norm_path(&cfg.whisper_cpp_bin),
                Self::norm_path(&cfg.whisper_cpp_model),
            ),
        }
    }

    pub fn apply_api_key_source(&mut self, sources: &english_ai::AiConfigSources) {
        self.api_key_from_env = sources.api_key == english_ai::ConfigValueSource::Env;
        if self.api_key_from_env {
            self.api_key_edit = TextEdit::new("");
            self.api_key_dirty = false;
        }
    }

    pub fn should_write_api_key(&self, cfg_key: &str) -> bool {
        self.api_key_dirty || !self.api_key_from_env || !cfg_key.trim().is_empty()
    }

    pub fn mark_ai_config_saved_sync(
        &mut self,
        _cfg: &AiConfig,
        sources: &english_ai::AiConfigSources,
    ) {
        self.api_key_from_env = sources.api_key == english_ai::ConfigValueSource::Env;
        self.api_key_dirty = false;
        self.whisper_paths_dirty = false;
        if self.api_key_from_env {
            self.api_key_edit = TextEdit::new("");
        }
        self.whisper_paths_baseline = self.current_whisper_paths();
    }

    fn norm_path(p: &Option<PathBuf>) -> Option<PathBuf> {
        p.as_ref().filter(|p| !p.as_os_str().is_empty()).cloned()
    }

    pub(crate) fn current_whisper_paths(&self) -> (Option<PathBuf>, Option<PathBuf>) {
        let bin_text = self.whisper_cpp_bin_edit.text.trim();
        let model_text = self.whisper_cpp_model_edit.text.trim();
        let bin = (!bin_text.is_empty()).then(|| PathBuf::from(bin_text));
        let model = (!model_text.is_empty()).then(|| PathBuf::from(model_text));
        (Self::norm_path(&bin), Self::norm_path(&model))
    }
}

impl std::fmt::Debug for SettingsDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let api_key_debug = if self.api_key_edit.text.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("SettingsDraft")
            .field("base_url_edit", &self.base_url_edit)
            .field("chat_path_edit", &self.chat_path_edit)
            .field("api_key_edit", &api_key_debug)
            .field("model_edit", &self.model_edit)
            .field("whisper_model_edit", &self.whisper_model_edit)
            .field("whisper_cpp_bin_edit", &self.whisper_cpp_bin_edit)
            .field("whisper_cpp_model_edit", &self.whisper_cpp_model_edit)
            .field("timeout_secs_edit", &self.timeout_secs_edit)
            .field("whisper_timeout_secs_edit", &self.whisper_timeout_secs_edit)
            .field("api_key_visible", &self.api_key_visible)
            .field("test_status", &self.test_status)
            .field("ecdict_notice", &self.ecdict_notice)
            .field("ecdict_url_edit", &self.ecdict_url_edit)
            .field("ecdict_downloading", &self.ecdict_downloading)
            .field("ecdict_download_pct", &self.ecdict_download_pct)
            .field("ecdict_download_stage", &self.ecdict_download_stage)
            .field("api_key_dirty", &self.api_key_dirty)
            .field("api_key_from_env", &self.api_key_from_env)
            .field("whisper_paths_dirty", &self.whisper_paths_dirty)
            .field("whisper_paths_baseline", &self.whisper_paths_baseline)
            .finish()
    }
}

fn clean_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

#[derive(Debug, Clone, Default)]
pub struct TtsRuntimeState {
    pub active_line_idx: Option<usize>,
    pub active_word: Option<Range<usize>>,
    pub active_sentence: Option<Range<usize>>,
    pub notice: Option<String>,
    pub local_tts_is_active: bool,
    pub local_tts_available: Option<bool>,
    pub local_tts_voices: Vec<rune::SpeechVoice>,
    pub local_tts_voices_ready: bool,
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

impl AppState {
    pub fn stage_profile(&self) -> StageProfile {
        StageProfile::for_level(self.profile.cefr_level)
    }

    pub fn estimated_vocab(&self) -> i32 {
        let mut known = 0i32;
        let mut learning = 0i32;
        for s in self.word_states.values() {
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
                if self.roleplay.active_scenario_id.is_none()
                    && let Some(sc) = self
                        .roleplay_scenarios
                        .iter()
                        .find(|sc| sc.cefr == self.profile.cefr_level)
                        .or_else(|| self.roleplay_scenarios.first())
                {
                    self.roleplay.active_scenario_id = Some(sc.id.clone());
                }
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

    pub fn save_learner_profile(&mut self, profile: LearnerProfile, go_learn: bool) {
        self.save_learner_profile_opts(profile, go_learn, Some("已保存学习画像".to_owned()), true);
    }

    pub fn save_learner_profile_opts(
        &mut self,
        mut profile: LearnerProfile,
        go_learn: bool,
        toast: Option<String>,
        refresh: bool,
    ) {
        // Strictly increasing per-dispatch timestamps so SQLite's `updated_at` guard and
        // `ProfileSaved` ignore stale saves even when async writes complete out of order.
        let ts = now_utc_ms().max(self.profile_updated_seq_ms.saturating_add(1));
        self.profile_updated_seq_ms = ts;
        profile.updated_at = ts;
        // Optimistically mirror the latest dispatched profile (with its monotonic timestamp) into
        // memory so older in-flight ProfileSaved completions and stale snapshot profiles cannot
        // roll back newer field edits while SQLite writes are still in flight.
        self.profile = profile.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<LearnerProfile, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.upsert_learner_profile(&profile)
                    .map_err(|e| e.to_string())?;
                if refresh && let Some(ref wb_id) = profile.active_wordbook_id {
                    st.enroll_wordbook(wb_id, profile.updated_at)
                        .map_err(|e| e.to_string())?;
                }
                Ok(profile)
            })
            .await;

            match res {
                Ok(Ok(saved)) => {
                    let _ = tx.send(AppEvent::ProfileSaved {
                        profile: saved,
                        toast,
                        refresh,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Onboarding,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Onboarding,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
        if go_learn {
            self.navigate(NavRoute::Learn);
        }
    }

    pub fn set_tts_mode_preference(&mut self, mode: TtsMode) {
        if self.profile.tts_mode == mode {
            return;
        }
        let mut prof = self.profile.clone();
        prof.tts_mode = mode;
        prof.updated_at = now_utc_ms();
        self.profile.tts_mode = mode;
        self.stop_all_audio();
        self.openai_tts_cooldown_until_ms = 0;
        if mode == TtsMode::Local {
            self.tts_state.notice = None;
            let client = self.local_tts.client();
            client.set_voice(prof.local_tts_voice.clone());
            // Explicit switch back to Local mode bypasses any 30s negative availability cooldown.
            client.refresh_voices(true);
        }
        self.save_learner_profile_opts(
            prof,
            false,
            Some(format!("已切换语音引擎：{}", mode.label_zh())),
            false,
        );
    }

    pub fn set_local_tts_voice_preference(&mut self, voice_id: String) {
        let clean = voice_id.trim().to_owned();
        let next = (!clean.is_empty()).then(|| clean.clone());
        if self.profile.local_tts_voice == next {
            return;
        }
        let mut prof = self.profile.clone();
        prof.local_tts_voice = next.clone();
        prof.updated_at = now_utc_ms();
        self.profile.local_tts_voice = next;
        self.local_tts.client().set_voice(clean_non_empty(&clean));
        self.save_learner_profile_opts(
            prof,
            false,
            Some("已更新本地系统英文音色".to_owned()),
            false,
        );
    }

    pub fn set_openai_tts_voice_preference(&mut self, voice: String) {
        let clean = voice.trim().to_owned();
        if self.profile.openai_tts_voice == clean {
            return;
        }
        let mut prof = self.profile.clone();
        prof.openai_tts_voice = if clean.is_empty() {
            DEFAULT_TTS_VOICE.to_owned()
        } else {
            clean
        };
        prof.updated_at = now_utc_ms();
        self.profile.openai_tts_voice = prof.openai_tts_voice.clone();
        self.save_learner_profile_opts(
            prof,
            false,
            Some("已更新在线神经语音音色".to_owned()),
            false,
        );
    }

    pub fn set_openai_tts_model_preference(&mut self, model: String) {
        let clean = model.trim().to_owned();
        if self.profile.openai_tts_model == clean {
            return;
        }
        let mut prof = self.profile.clone();
        prof.openai_tts_model = if clean.is_empty() {
            DEFAULT_TTS_MODEL.to_owned()
        } else {
            clean
        };
        prof.updated_at = now_utc_ms();
        self.profile.openai_tts_model = prof.openai_tts_model.clone();
        self.save_learner_profile_opts(
            prof,
            false,
            Some("已更新在线神经语音模型".to_owned()),
            false,
        );
    }

    /// Adjusts TTS speech rate only (never modifies listening material rate).
    pub fn set_tts_rate(&mut self, rate: f32) {
        let clamped = rate.clamp(0.5, 1.5);
        self.profile.tts_rate = f64::from(clamped);
        self.local_tts.client().set_rate(f64::from(clamped));
    }

    pub fn commit_tts_rate_preference(&mut self, rate: f32) {
        let rounded = (rate.clamp(0.5, 1.5) * 100.0).round() / 100.0;
        self.set_tts_rate(rounded);
        let rounded_f64 = f64::from(rounded);
        let mut prof = self.profile.clone();
        prof.tts_rate = rounded_f64;
        prof.updated_at = now_utc_ms();
        self.profile.tts_rate = rounded_f64;
        self.save_learner_profile_opts(
            prof,
            false,
            Some(format!("已保存默认语速 {:.2}×", rounded_f64)),
            false,
        );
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

    // ─── Hybrid TTS (User-Triggered Only) ─────────────────────────────────

    pub fn speak_english(&mut self, text: &str) {
        self.speak_english_opt(text, None);
    }

    pub fn speak_english_line(&mut self, text: &str, line_idx: usize) {
        self.speak_english_opt(text, Some(line_idx));
    }

    pub(crate) fn openai_tts_voice_key(&self) -> String {
        let v = self.profile.openai_tts_voice.trim();
        if v.is_empty() {
            DEFAULT_TTS_VOICE.to_owned()
        } else {
            v.to_owned()
        }
    }

    pub(crate) fn openai_tts_model_key(&self) -> String {
        let m = self.profile.openai_tts_model.trim();
        if m.is_empty() {
            DEFAULT_TTS_MODEL.to_owned()
        } else {
            m.to_owned()
        }
    }

    /// Single neutral-speed cache path for OpenAI-compatible neural TTS.
    ///
    /// Both online playback and the shadowing reference player resolve cached files here so
    /// a cached MP3 is always synthesized at `speed = 1.0` and sped up only by the local player.
    pub(crate) fn openai_tts_cached_path(&self, text: &str) -> PathBuf {
        let mode_tag = format!("openai:{}", self.openai_tts_model_key());
        let key = tts_cache_key(&mode_tag, &self.openai_tts_voice_key(), 1.0, text);
        tts_cache_path(&self.paths.tts_cache_dir, &key)
    }

    fn speak_english_opt(&mut self, text: &str, line_idx: Option<usize>) {
        self.speak_english_opt_with_rate(text, line_idx, None);
    }

    /// Speaks English TTS at an explicit temporary rate without mutating profile `tts_rate` or material rate.
    pub fn speak_english_at_rate(&mut self, text: &str, rate: f64) {
        self.speak_english_opt_with_rate(text, None, Some(rate));
    }

    /// Returns `true` while an online neural TTS synthesis request for `cache_path` is already
    /// in flight.
    pub fn is_tts_inflight(&self, cache_path: &std::path::Path) -> bool {
        self.tts_inflight
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(cache_path))
    }

    /// Handles an asynchronous `PlayerState::Failed` transition (or synchronous playback load error).
    ///
    /// When the failed file lives directly inside `cache/tts/` (non-symlink regular file), it is
    /// removed asynchronously so the broken cache cannot permanently silence that sentence, and
    /// playback falls back immediately to local TTS when fallback is still allowed. Files outside
    /// `cache/tts/` (e.g. user materials or recordings) are NEVER deleted.
    pub fn handle_audio_player_failure(&mut self, failed_path: PathBuf, err_msg: String) {
        self.listening_is_playing = false;
        let is_tts_cache_file = is_owned_tts_cache_file(&self.paths.tts_cache_dir, &failed_path);
        if is_tts_cache_file {
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.audio_mut().unload_if_matches(&failed_path);
            }
            self.logger.warn(&format!(
                "corrupt TTS cache failed playback ({err_msg}): {}; removing and falling back to local TTS",
                failed_path.display()
            ));
            // Only spawn async removal if no fresh synthesis is already in flight for this exact
            // path (an in-flight synthesis will atomically overwrite it via `rename`).
            if !self.is_tts_inflight(&failed_path)
                && self
                    .tts_bad_cache_pending_delete
                    .insert(failed_path.clone())
            {
                let path_to_del = failed_path.clone();
                let tx = self.event_tx.clone();
                let waker = self.waker.clone();
                self.runtime.spawn(async move {
                    let path_for_io = path_to_del.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = std::fs::remove_file(&path_for_io);
                    })
                    .await;
                    let _ = tx.send(AppEvent::TtsBadCacheCleaned(path_to_del));
                    if let Some(w) = waker {
                        w();
                    }
                });
            }

            let matched_active = self.active_tts_playback.take().filter(|active| {
                active.cache_path == failed_path
                    || match (active.cache_path.canonicalize(), failed_path.canonicalize()) {
                        (Ok(a), Ok(b)) => a == b,
                        _ => false,
                    }
            });
            let base_notice = "检测到损坏的在线语音缓存，已自动清理并切换为本地语音".to_owned();
            self.tts_state.notice = Some(base_notice.clone());
            self.toast_keyed("tts-bad-cache", NoticeKind::Warning, base_notice.clone());
            if let Some(active) = matched_active
                && self.tts_fallback_allowed
            {
                let _ = self.speak_local_with_origin(
                    &active.text,
                    active.rate,
                    active.line_idx,
                    SpeakOrigin::BadCacheFallback { base_notice },
                );
            }
        } else {
            self.logger.warn(&format!(
                "audio playback failed for {} ({err_msg})",
                failed_path.display()
            ));
            self.messages.warning(format!("音频播放失败：{err_msg}"));
        }
    }

    fn speak_english_opt_with_rate(
        &mut self,
        text: &str,
        line_idx: Option<usize>,
        rate_override: Option<f64>,
    ) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let rate = rate_override
            .unwrap_or(self.profile.tts_rate)
            .clamp(0.5, 1.5);
        self.tts_fallback_allowed = true;
        let tts_gen = self.tts_play_guard.begin();

        match self.profile.tts_mode {
            TtsMode::Local => {
                self.speak_local_now(trimmed, rate, line_idx);
            }
            TtsMode::OpenAi => {
                let cache_path = self.openai_tts_cached_path(trimmed);
                let pending_delete = self.tts_bad_cache_pending_delete.contains(&cache_path);
                // While async bad-cache deletion is still in flight, fall back directly to local
                // TTS instead of launching a concurrent synthesis whose freshly written file could
                // be unlinked by the lagging `remove_file`.
                if pending_delete {
                    self.speak_local_now(trimmed, rate, line_idx);
                    return;
                }
                let on_cooldown = now_utc_ms() < self.openai_tts_cooldown_until_ms;
                if cache_path.is_file() {
                    let file_len = std::fs::metadata(&cache_path).map(|m| m.len()).unwrap_or(0);
                    if file_len == 0 {
                        // Zero-byte truncated cache file:
                        // - If online synthesis will run right below, DO NOT spawn a competing
                        //   `remove_file`; `write_tts_cache_atomic` atomically replaces it via
                        //   `rename` without any delete-vs-write race.
                        // - Only when on cooldown (falling back to local TTS) clean up the 0-byte
                        //   file in the background after re-verifying it is still 0 bytes.
                        if on_cooldown {
                            if self.tts_bad_cache_pending_delete.insert(cache_path.clone()) {
                                let path_to_del = cache_path.clone();
                                let tx = self.event_tx.clone();
                                let waker = self.waker.clone();
                                self.runtime.spawn(async move {
                                    let path_for_io = path_to_del.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        if std::fs::metadata(&path_for_io)
                                            .is_ok_and(|m| m.len() == 0)
                                        {
                                            let _ = std::fs::remove_file(&path_for_io);
                                        }
                                    })
                                    .await;
                                    let _ = tx.send(AppEvent::TtsBadCacheCleaned(path_to_del));
                                    if let Some(w) = waker {
                                        w();
                                    }
                                });
                            }
                            self.speak_local_now(trimmed, rate, line_idx);
                            return;
                        }
                    } else {
                        self.stop_local_tts();
                        let play_res = self
                            .hybrid_audio
                            .lock()
                            .map_err(|e| e.to_string())
                            .and_then(|mut hybrid| {
                                hybrid.set_rate(rate);
                                hybrid
                                    .play_cached_file_with_line(&cache_path, line_idx)
                                    .map_err(|e| e.to_string())
                            });
                        match play_res {
                            Ok(_) => {
                                self.active_tts_playback = Some(crate::state::ActiveTtsPlayback {
                                    cache_path,
                                    text: trimmed.to_owned(),
                                    line_idx,
                                    rate,
                                });
                                self.tts_state.notice = None;
                                self.tts_state.active_line_idx = line_idx;
                                self.listening_is_playing = true;
                            }
                            Err(e) => {
                                self.active_tts_playback = Some(crate::state::ActiveTtsPlayback {
                                    cache_path: cache_path.clone(),
                                    text: trimmed.to_owned(),
                                    line_idx,
                                    rate,
                                });
                                self.handle_audio_player_failure(cache_path, e);
                            }
                        }
                        return;
                    }
                }

                if on_cooldown {
                    self.speak_local_now(trimmed, rate, line_idx);
                    return;
                }

                // Deduplicate rapid repeat clicks for the exact same uncached sentence so we never
                // fire duplicate paid online synthesis requests, while keeping the latest
                // `(line_idx, play_gen)` for both success and fallback events.
                let already_inflight = self.tts_inflight.lock().ok().is_some_and(|mut map| {
                    map.insert(cache_path.clone(), (line_idx, tts_gen))
                        .is_some()
                });
                if already_inflight {
                    return;
                }

                let inflight_map = Arc::clone(&self.tts_inflight);
                let ai = Arc::clone(&self.ai);
                let tx = self.event_tx.clone();
                let waker = self.waker.clone();
                let text_owned = trimmed.to_owned();
                let voice_owned = self.openai_tts_voice_key();
                let model_owned = self.openai_tts_model_key();
                self.runtime.spawn(async move {
                    struct TtsInflightGuard {
                        map: Arc<std::sync::Mutex<crate::state::TtsInflightMap>>,
                        key: PathBuf,
                        released: bool,
                    }
                    impl TtsInflightGuard {
                        fn take(&mut self) -> Option<(Option<usize>, u64)> {
                            self.released = true;
                            self.map.lock().ok().and_then(|mut m| m.remove(&self.key))
                        }
                    }
                    impl Drop for TtsInflightGuard {
                        fn drop(&mut self) {
                            if !self.released
                                && let Ok(mut guard) = self.map.lock()
                            {
                                guard.remove(&self.key);
                            }
                        }
                    }
                    let mut inflight_guard = TtsInflightGuard {
                        map: inflight_map,
                        key: cache_path.clone(),
                        released: false,
                    };

                    // Synthesize at neutral speed = 1.0 so cached MP3 works at every playback rate;
                    // local AudioController applies `rate` exactly once on playback.
                    let res = ai
                        .synthesize_speech_openai(
                            &text_owned,
                            Some(&voice_owned),
                            Some(&model_owned),
                            1.0,
                        )
                        .await;
                    match res {
                        Ok(bytes) => {
                            let path_for_write = cache_path.clone();
                            let write_ok = tokio::task::spawn_blocking(move || {
                                crate::paths::write_tts_cache_atomic(&path_for_write, &bytes)
                            })
                            .await
                            .is_ok_and(|r| r.is_ok());
                            // Release inflight slot before notifying UI so the file is already
                            // visible on disk (or failed cleanly) and latest `(line_idx, gen)` is
                            // atomically consumed on both success and failure.
                            let (eff_line_idx, eff_gen) =
                                inflight_guard.take().unwrap_or((line_idx, tts_gen));
                            if write_ok {
                                let _ = tx.send(AppEvent::TtsAudioCached {
                                    path: cache_path,
                                    text: text_owned,
                                    line_idx: eff_line_idx,
                                    play_gen: eff_gen,
                                });
                            } else {
                                let _ = tx.send(AppEvent::TtsFallbackLocal {
                                    text: text_owned,
                                    reason: "TTS 缓存写入失败，已自动切换为本地语音".to_owned(),
                                    line_idx: eff_line_idx,
                                });
                            }
                        }
                        Err(e) => {
                            let (eff_line_idx, _eff_gen) =
                                inflight_guard.take().unwrap_or((line_idx, tts_gen));
                            let (reason, _cooldown_ms) =
                                friendly_tts_fallback_reason(&e.to_string());
                            let _ = tx.send(AppEvent::TtsFallbackLocal {
                                text: text_owned,
                                reason,
                                line_idx: eff_line_idx,
                            });
                        }
                    }
                    if let Some(w) = waker {
                        w();
                    }
                });
            }
        }
    }

    /// Requests a background refresh of the OS local TTS voice catalog, bypassing the 30s
    /// negative availability cooldown.
    pub fn refresh_local_tts_voices(&mut self) {
        self.local_tts.client().refresh_voices(true);
    }

    pub(crate) fn stop_local_tts(&mut self) {
        let seq = self.local_tts.client().stop();
        self.local_tts_intent_seq = self.local_tts_intent_seq.max(seq);
        self.tts_state.local_tts_is_active = false;
        self.tts_state.active_line_idx = None;
        self.tts_state.active_word = None;
        self.tts_state.active_sentence = None;
    }

    pub(crate) fn speak_local_with_origin(
        &mut self,
        text: &str,
        rate: f64,
        line_idx: Option<usize>,
        origin: SpeakOrigin,
    ) -> u64 {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return 0;
        }
        self.active_tts_playback = None;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.pause_for_tts();
        }
        self.listening_is_playing = false;
        match origin {
            SpeakOrigin::Single
            | SpeakOrigin::OnlineFallback { .. }
            | SpeakOrigin::BadCacheFallback { .. } => {
                self.tts_state.active_line_idx = line_idx;
            }
            SpeakOrigin::Lines => {
                self.tts_state.active_line_idx = Some(0);
            }
            SpeakOrigin::Drill => {}
        }
        let seq = self.local_tts.client().speak(
            trimmed,
            line_idx,
            rate.clamp(0.5, 1.5),
            self.profile.local_tts_voice.clone(),
            origin,
        );
        self.local_tts_intent_seq = self.local_tts_intent_seq.max(seq);
        self.tts_state.local_tts_is_active = true;
        self.tts_state.active_word = None;
        self.tts_state.active_sentence = None;
        seq
    }

    pub(crate) fn speak_lines_with_origin(
        &mut self,
        lines: &[String],
        rate: f64,
        origin: SpeakOrigin,
    ) -> u64 {
        if lines.is_empty() || !lines.iter().any(|l| !l.trim().is_empty()) {
            return 0;
        }
        self.active_tts_playback = None;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.pause_for_tts();
        }
        self.listening_is_playing = false;
        if matches!(origin, SpeakOrigin::Lines) {
            self.tts_state.active_line_idx = Some(0);
        }
        let seq = self.local_tts.client().enqueue_lines(
            lines.to_vec(),
            rate.clamp(0.5, 1.5),
            self.profile.local_tts_voice.clone(),
            origin,
        );
        self.local_tts_intent_seq = self.local_tts_intent_seq.max(seq);
        self.tts_state.local_tts_is_active = true;
        self.tts_state.active_word = None;
        self.tts_state.active_sentence = None;
        seq
    }

    pub fn speak_local_now(&mut self, text: &str, rate: f64, line_idx: Option<usize>) {
        let _ = self.speak_local_with_origin(text, rate, line_idx, SpeakOrigin::Single);
    }

    pub fn speak_lines_queue(&mut self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        self.tts_fallback_allowed = true;
        let _ = self.tts_play_guard.begin();
        let rate = self.profile.tts_rate.clamp(0.5, 1.5);
        let _ = self.speak_lines_with_origin(lines, rate, SpeakOrigin::Lines);
    }

    fn format_single_local_tts_error(failure: &LocalTtsFailure) -> String {
        match failure {
            LocalTtsFailure::NoEnglishVoice => {
                "未检测到系统英文语音包。可在 Windows 设置 → 时间和语言 → 语音 中添加 English (US)，或在「成长与设置」切换 OpenAI 兼容神经语音。"
                    .to_owned()
            }
            LocalTtsFailure::SpeechUnavailable => {
                "本地系统语音合成服务不可用，可在「成长与设置」切换在线神经语音。".to_owned()
            }
            LocalTtsFailure::Failed(e) => format!("语音播报失败：{e}"),
        }
    }

    pub fn apply_local_tts_worker_event(&mut self, ev: TtsWorkerEvent) {
        match ev {
            TtsWorkerEvent::CatalogUpdated {
                available,
                english_voices,
            } => {
                self.tts_state.local_tts_available = Some(available);
                self.tts_state.local_tts_voices = english_voices;
                self.tts_state.local_tts_voices_ready = true;
            }
            TtsWorkerEvent::PlaybackState {
                seq,
                active_line_idx,
                active_word,
                active_sentence,
                is_active,
            } => {
                if seq < self.local_tts_intent_seq || seq < self.local_tts_last_applied_seq {
                    return;
                }
                self.local_tts_last_applied_seq = seq;
                self.tts_state.local_tts_is_active = is_active;
                self.tts_state.active_word = active_word;
                self.tts_state.active_sentence = active_sentence;
                if active_line_idx.is_some() || !self.listening_is_playing {
                    self.tts_state.active_line_idx = active_line_idx;
                }
            }
            TtsWorkerEvent::SpeakOutcome {
                seq,
                origin,
                result,
            } => {
                if seq < self.local_tts_intent_seq {
                    return;
                }
                match result {
                    Ok(()) => {
                        if seq < self.local_tts_notice_watermark_seq {
                            return;
                        }
                        match origin {
                            SpeakOrigin::Lines => {
                                self.tts_state.notice = None;
                            }
                            SpeakOrigin::OnlineFallback { online_reason } => {
                                if self.tts_state.notice.as_deref() != Some(online_reason.as_str())
                                {
                                    self.tts_state.notice = Some(online_reason);
                                }
                            }
                            SpeakOrigin::BadCacheFallback { base_notice } => {
                                if self.tts_state.notice.as_deref() != Some(base_notice.as_str()) {
                                    self.tts_state.notice = Some(base_notice);
                                }
                            }
                            SpeakOrigin::Single | SpeakOrigin::Drill => {}
                        }
                    }
                    Err(failure) => {
                        self.tts_state.local_tts_is_active = false;
                        self.tts_state.active_word = None;
                        self.tts_state.active_sentence = None;
                        if !self.listening_is_playing {
                            self.tts_state.active_line_idx = None;
                        }
                        if seq < self.local_tts_notice_watermark_seq {
                            return;
                        }
                        match origin {
                            SpeakOrigin::OnlineFallback { online_reason } => {
                                let shown = format!("{online_reason}（本地语音引擎当前也不可用）");
                                if self.tts_state.notice.as_deref() != Some(shown.as_str()) {
                                    self.tts_state.notice = Some(shown.clone());
                                }
                                self.toast_keyed("tts-fallback", NoticeKind::Warning, shown);
                            }
                            SpeakOrigin::BadCacheFallback { base_notice } => {
                                let local_err = Self::format_single_local_tts_error(&failure);
                                let shown = format!("{base_notice}（{local_err}）");
                                if self.tts_state.notice.as_deref() != Some(shown.as_str()) {
                                    self.tts_state.notice = Some(shown.clone());
                                }
                                self.toast_keyed("tts-bad-cache", NoticeKind::Warning, shown);
                            }
                            SpeakOrigin::Lines => {
                                let msg = match failure {
                                    LocalTtsFailure::NoEnglishVoice
                                    | LocalTtsFailure::SpeechUnavailable => {
                                        "未检测到可用系统英文语音包，请安装 English 语音包或在设置中开启在线 TTS。"
                                            .to_owned()
                                    }
                                    LocalTtsFailure::Failed(e) => {
                                        format!("朗读队列启动失败：{e}")
                                    }
                                };
                                if self.tts_state.notice.as_deref() != Some(msg.as_str()) {
                                    self.tts_state.notice = Some(msg);
                                }
                            }
                            SpeakOrigin::Single | SpeakOrigin::Drill => {
                                let msg = Self::format_single_local_tts_error(&failure);
                                if self.tts_state.notice.as_deref() != Some(msg.as_str()) {
                                    self.tts_state.notice = Some(msg);
                                }
                            }
                        }
                    }
                }
            }
            TtsWorkerEvent::PlaybackFailed { seq, message } => {
                if seq < self.local_tts_intent_seq {
                    return;
                }
                self.tts_state.local_tts_is_active = false;
                self.tts_state.active_word = None;
                self.tts_state.active_sentence = None;
                if !self.listening_is_playing {
                    self.tts_state.active_line_idx = None;
                }
                if seq < self.local_tts_notice_watermark_seq {
                    return;
                }
                let msg = format!("语音播报异常：{message}");
                if self.tts_state.notice.as_deref() != Some(msg.as_str()) {
                    self.tts_state.notice = Some(msg);
                }
            }
        }
    }

    pub fn stop_all_audio(&mut self) {
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.stop_all();
        }
        self.listening_is_playing = false;
        self.active_tts_playback = None;
        self.tts_state.active_line_idx = None;
        self.tts_state.active_word = None;
        self.tts_state.active_sentence = None;
        self.tts_fallback_allowed = false;
        self.tts_play_guard.invalidate();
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
        let session = build_guided_session(&self.plan, Some(&unit), unit.cefr, 8, now_utc_ms());
        let warmup_queue = session.warmup_cards.clone();

        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.stop_all_audio();
        let started_ms = now_utc_ms();
        let old_guided_recordings: Vec<PathBuf> = self
            .guided
            .as_ref()
            .into_iter()
            .flat_map(|g| {
                g.warmup_voice_audio_path
                    .iter()
                    .chain(g.speaking_last_audio_path.iter())
                    .cloned()
            })
            .collect();
        self.guided = Some(GuidedSessionState {
            session,
            unit: unit.clone(),
            warmup_queue,
            warmup_answer_shown: false,
            warmup_done: 0,
            warmup_mode_pref: WarmupModePreference::Auto,
            warmup_challenge: None,
            warmup_input_edit: TextEdit::default(),
            warmup_selected_choice: None,
            warmup_hint_level: 0,
            warmup_attempt: None,
            warmup_voice_audio_path: None,
            warmup_voice_status: AsyncStatus::Idle,
            warmup_card_started_at_ms: started_ms,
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
        self.reclaim_unreferenced_owned_recordings(old_guided_recordings);
        self.refresh_guided_warmup_challenge();
        self.navigate(NavRoute::GuidedSession);
        self.persist_unit_progress(unit.id, UnitStage::InProgress, None, 0, None);
    }

    pub fn exit_guided_session(&mut self) {
        self.stop_warmup_recording_if_active();
        self.stop_all_audio();
        self.asr_guided.cancel();
        let old_guided_recordings: Vec<PathBuf> = self
            .guided
            .take()
            .into_iter()
            .flat_map(|g| {
                g.warmup_voice_audio_path
                    .into_iter()
                    .chain(g.speaking_last_audio_path)
            })
            .collect();
        self.reclaim_unreferenced_owned_recordings(old_guided_recordings);
        self.navigate(NavRoute::Learn);
    }

    pub fn guided_next_step(&mut self) {
        self.stop_warmup_recording_if_active();
        type ProgressSaveArgs = (String, UnitStage, Option<i32>, i32, Option<i64>);
        let mut save_args: Option<ProgressSaveArgs> = None;
        if let Some(gs) = self.guided.as_mut() {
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
        if let Some(gs) = self.guided.as_mut() {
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
            gs.session.current_step_idx = pos;
        }
    }

    pub fn guided_switch_speaking_prompt(&mut self, next_idx: usize) {
        self.stop_warmup_recording_if_active();
        self.asr_guided.cancel();
        let mut old_audio = None;
        if let Some(gs) = self.guided.as_mut()
            && next_idx < gs.unit.payload.speaking_prompts.len()
        {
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
        if self.speaking_is_recording {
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
            self.active_recording_kind = None;
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            match stop_res {
                Ok(path) => {
                    self.finish_guided_speaking_recording(path, false);
                }
                Err(err) => {
                    self.messages.error(format!("停止录音失败：{err}"));
                }
            }
        } else if let Err(err) = self.paths.ensure_dirs() {
            self.messages.error(format!("创建录音目录失败：{err}"));
        } else {
            let out = self.paths.next_recording_path();
            let start_res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut hybrid| {
                    hybrid
                        .audio_mut()
                        .start_recording(&out)
                        .map_err(|e| e.to_string())
                });
            match start_res {
                Ok(()) => {
                    self.active_recording_kind =
                        Some(crate::state::ActiveRecordingKind::GuidedSpeaking);
                    self.speaking_is_recording = true;
                    self.speaking_recording_elapsed_ms = 0;
                    self.recording_level = 0.0;
                    self.asr_guided.cancel();
                }
                Err(err) => {
                    self.messages.error(format!("启动录音失败：{err}"));
                }
            }
        }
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

    fn stop_warmup_recording_if_active(&mut self) {
        if self.speaking_is_recording {
            let abandoned = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            self.active_recording_kind = None;
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            if let Some(path) = abandoned {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    fn refresh_guided_warmup_challenge(&mut self) {
        self.asr_guided.cancel();
        let old_warmup_audio = self
            .guided
            .as_mut()
            .and_then(|gs| gs.warmup_voice_audio_path.take());
        self.reclaim_unreferenced_owned_recordings(old_warmup_audio);
        let items = &self.items;
        let all_cards = &self.cards;
        let lexicon = &self.builtin_lexicon;
        let curriculum_units = &self.curriculum_units;
        let Some(gs) = self.guided.as_mut() else {
            return;
        };
        gs.warmup_input_edit = TextEdit::default();
        gs.warmup_selected_choice = None;
        gs.warmup_hint_level = 0;
        gs.warmup_attempt = None;
        gs.warmup_answer_shown = false;
        gs.warmup_voice_status = AsyncStatus::Idle;
        gs.warmup_card_started_at_ms = now_utc_ms();

        let Some(card) = gs.warmup_queue.first() else {
            gs.warmup_challenge = None;
            return;
        };
        let item = items.iter().find(|it| it.id == card.item_id);
        let mut unit_lines: Vec<String> = gs
            .unit
            .payload
            .lines
            .iter()
            .map(|l| l.text.clone())
            .collect();
        if unit_lines.len() < 4 {
            for u in curriculum_units {
                if u.id != gs.unit.id {
                    for l in &u.payload.lines {
                        unit_lines.push(l.text.clone());
                    }
                }
                if unit_lines.len() >= 12 {
                    break;
                }
            }
        }
        let mut challenge = build_warmup_challenge(
            card,
            item,
            all_cards,
            lexicon,
            &unit_lines,
            gs.warmup_mode_pref,
            gs.warmup_done,
        );
        crate::review_engine::enrich_warmup_challenge_lexicon(&mut challenge);
        gs.warmup_challenge = Some(challenge);
    }

    pub fn guided_set_warmup_mode(&mut self, pref: WarmupModePreference) {
        self.stop_warmup_recording_if_active();
        if let Some(gs) = self.guided.as_mut() {
            if gs.warmup_mode_pref == pref {
                return;
            }
            gs.warmup_mode_pref = pref;
        } else {
            return;
        }
        self.refresh_guided_warmup_challenge();
    }

    pub fn guided_warmup_play_audio(&mut self) {
        let Some((listening_front, english_target)) = self
            .guided
            .as_ref()
            .and_then(|g| g.warmup_challenge.as_ref())
            .map(|c| {
                (
                    c.meta.listening_front.clone(),
                    c.meta.english_target.clone(),
                )
            })
        else {
            return;
        };
        if let Some(front) = listening_front
            && !front.audio_path.trim().is_empty()
        {
            let path = PathBuf::from(&front.audio_path);
            if path.is_file() {
                let played = if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                    let audio = hybrid.audio_mut();
                    if audio.load_audio(&path).is_ok() {
                        audio.set_rate(f64::from(self.listening_material_rate));
                        audio.play_segment(front.start_ms, front.end_ms, false);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if played {
                    self.stop_local_tts();
                    self.listening_is_playing = true;
                    return;
                }
            }
        }
        self.speak_english(&english_target);
    }

    pub fn guided_warmup_choose_option(&mut self, option_idx: usize) {
        let Some(gs) = self.guided.as_mut() else {
            return;
        };
        if gs.warmup_attempt.is_some() {
            return;
        }
        let Some(choice) = gs.warmup_challenge.as_ref().and_then(|c| c.choice.as_ref()) else {
            return;
        };
        if option_idx >= choice.options.len() {
            return;
        }
        let outcome = check_warmup_choice(choice, option_idx);
        gs.warmup_selected_choice = Some(option_idx);
        gs.warmup_attempt = Some(outcome);
        gs.warmup_answer_shown = true;
    }

    pub fn guided_warmup_submit_typing(&mut self) {
        let Some((attempt, expected)) = self.guided.as_ref().and_then(|g| {
            let ch = g.warmup_challenge.as_ref()?;
            Some((
                g.warmup_input_edit.text.clone(),
                ch.meta.english_target.clone(),
            ))
        }) else {
            return;
        };
        if attempt.trim().is_empty() {
            self.messages.warning("请先输入你的答案后再核对");
            return;
        }
        let outcome = check_warmup_typing(&expected, &attempt);
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_attempt = Some(outcome);
            gs.warmup_answer_shown = true;
        }
    }

    pub fn guided_warmup_request_hint(&mut self) {
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_hint_level = gs.warmup_hint_level.saturating_add(1).min(2);
        }
    }

    pub fn guided_warmup_reveal_answer(&mut self) {
        self.stop_warmup_recording_if_active();
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_attempt = Some(WarmupEvalOutcome::GaveUp);
            gs.warmup_answer_shown = true;
        }
    }

    pub fn guided_warmup_retry_current(&mut self) {
        self.stop_warmup_recording_if_active();
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_attempt = None;
            gs.warmup_answer_shown = false;
            gs.warmup_selected_choice = None;
            gs.warmup_input_edit = TextEdit::default();
            gs.warmup_voice_status = AsyncStatus::Idle;
        }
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
            .and_then(|g| g.warmup_queue.first())
            .is_none()
        {
            return Err("当前没有待复习的热身卡片".to_owned());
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
        self.active_recording_kind = Some(crate::state::ActiveRecordingKind::GuidedWarmup);
        self.speaking_is_recording = true;
        self.speaking_recording_elapsed_ms = 0;
        self.asr_guided.cancel();
        let old_warmup = self.guided.as_mut().and_then(|gs| {
            let prev = gs.warmup_voice_audio_path.replace(out.clone());
            gs.warmup_voice_status = AsyncStatus::Idle;
            gs.warmup_attempt = None;
            prev
        });
        self.reclaim_unreferenced_owned_recordings(old_warmup);
        Ok(out)
    }

    pub fn guided_warmup_stop_recording(&mut self) -> Result<PathBuf, String> {
        let path = {
            let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
            hybrid
                .audio_mut()
                .stop_recording()
                .map_err(|e| e.to_string())?
        };
        self.active_recording_kind = None;
        self.speaking_is_recording = false;
        self.speaking_recording_elapsed_ms = 0;
        self.finish_guided_warmup_recording(path.clone(), false);
        Ok(path)
    }

    pub(crate) fn finish_guided_warmup_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let card_id = self
            .guided
            .as_ref()
            .and_then(|g| g.warmup_queue.first())
            .map(|c| c.id);
        let asr_ok = self.warmup_asr_available();

        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_voice_audio_path = Some(path.clone());
            if asr_ok && card_id.is_some() {
                gs.warmup_voice_status = AsyncStatus::Loading("正在识别你的英文发音...".to_owned());
            } else {
                gs.warmup_voice_status = AsyncStatus::Idle;
                gs.warmup_attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
                gs.warmup_answer_shown = true;
            }
        }

        if asr_ok && let Some(card_id) = card_id {
            let (asr_seq, asr_flag) = self.asr_guided.begin();
            let ai = Arc::clone(&self.ai);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            let path_for_task = path.clone();
            self.runtime.spawn(async move {
                match ai
                    .transcribe_with_cancel(&path_for_task, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(transcript) if !asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::WarmupVoiceTranscribed {
                            card_id,
                            audio_path: path_for_task,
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
        } else {
            self.asr_guided.cancel();
            if !auto_stopped {
                self.messages
                    .info("已完成本地录音，可回放自查并与示范发音对比");
            }
        }
    }

    pub fn guided_warmup_toggle_recording(&mut self) {
        let res = if self.speaking_is_recording {
            self.guided_warmup_stop_recording()
        } else {
            self.guided_warmup_start_recording()
        };
        if let Err(e) = res {
            self.messages.error(e);
        }
    }

    pub fn guided_warmup_replay_recording(&mut self) {
        let Some(path) = self
            .guided
            .as_ref()
            .and_then(|g| g.warmup_voice_audio_path.clone())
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

    pub fn guided_warmup_use_voice_self_check(&mut self) {
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_voice_status = AsyncStatus::Idle;
            gs.warmup_attempt = Some(WarmupEvalOutcome::VoiceSelfCheck);
            gs.warmup_answer_shown = true;
        }
    }

    pub fn apply_warmup_voice_transcript(
        &mut self,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    ) {
        let Some(gs) = self.guided.as_mut() else {
            self.reclaim_unreferenced_owned_recordings([audio_path]);
            return;
        };
        if gs.warmup_queue.first().map(|c| c.id) != Some(card_id) {
            self.reclaim_unreferenced_owned_recordings([audio_path]);
            return;
        }
        let expected = gs
            .warmup_challenge
            .as_ref()
            .map(|c| c.meta.english_target.clone())
            .unwrap_or_default();
        let outcome = check_warmup_voice(&expected, &transcript);
        let old_audio = gs.warmup_voice_audio_path.replace(audio_path);
        gs.warmup_voice_status = AsyncStatus::Ready(transcript);
        gs.warmup_attempt = Some(outcome);
        gs.warmup_answer_shown = true;
        self.reclaim_unreferenced_owned_recordings(old_audio);
    }

    pub fn guided_rate_warmup_card(&mut self, rating: Rating) {
        self.stop_warmup_recording_if_active();
        let Some((card, started_at_ms)) = self.guided.as_ref().and_then(|g| {
            let c = g.warmup_queue.first()?.clone();
            Some((c, g.warmup_card_started_at_ms))
        }) else {
            return;
        };
        // Block repeat clicks/keys on the same still-pending prompt, while still allowing
        // legitimate cycling through the queue (A -> B -> A) once another card was rated.
        if self.guided_warmup_last_rated_card == Some(card.id)
            && self.review_rating_pending.contains(&card.id)
        {
            return;
        }
        let now_ms = now_utc_ms();
        let outcome = match schedule(
            &card,
            rating,
            now_ms,
            self.profile.effective_desired_retention(),
        ) {
            Ok(out) => out,
            Err(e) => {
                self.messages.error(e.to_string());
                return;
            }
        };
        if let Some(gs) = self.guided.as_ref() {
            let snapshot = GuidedWarmupRateSnapshot {
                previous_gs: gs.clone(),
                previous_unit_progress: self.unit_progress.get(&gs.unit.id).cloned(),
            };
            self.guided_rate_snapshots.insert(card.id, snapshot);
        }
        let review = Review {
            id: Uuid::new_v4(),
            card_id: card.id,
            rating,
            reviewed_at: now_ms,
            elapsed_ms: Some((now_ms - started_at_ms).max(0)),
        };
        let mut advance_after = false;
        let requeue = rating == Rating::Again;
        let updated_card = if requeue {
            let mut c = card.clone();
            c.due = outcome.next_due_ms;
            c.stability = outcome.stability;
            c.difficulty = outcome.difficulty;
            c.reps = outcome.reps;
            c.lapses = outcome.lapses;
            c.last_review = Some(outcome.last_review);
            Some(c)
        } else {
            None
        };
        if let Some(gs) = self.guided.as_mut() {
            gs.warmup_queue.retain(|c| c.id != card.id);
            gs.warmup_answer_shown = false;
            if let Some(c) = updated_card {
                gs.warmup_queue.push(c);
                advance_after = false;
            } else {
                gs.warmup_done += 1;
                advance_after = gs.warmup_queue.is_empty();
            }
        }
        if requeue {
            self.messages.info("已放回热身队尾，稍后再巩固一次");
        }
        if advance_after {
            self.guided_next_step();
        } else {
            self.refresh_guided_warmup_challenge();
        }
        self.review_rating_pending.insert(card.id);
        self.guided_warmup_last_rated_card = Some(card.id);
        let card_id = card.id;
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<i64, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.record_card_review_tx(&outcome, &review)
                    .map_err(|e| e.to_string())?;
                Ok(outcome.next_due_ms)
            })
            .await;
            match res {
                Ok(Ok(next_due_ms)) => {
                    let _ = tx.send(AppEvent::CardRated {
                        card_id,
                        next_due_ms,
                        requeue_card: None,
                        from_review_queue: false,
                        captured_mistake: None,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::CardRatingFailed { card_id, message });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::CardRatingFailed {
                        card_id,
                        message: format!("热身评分后台任务异常：{join_err}"),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub(crate) fn apply_guided_warmup_rate_rollback(&mut self, snap: GuidedWarmupRateSnapshot) {
        let unit_id = snap.previous_gs.unit.id.clone();
        self.guided = Some(snap.previous_gs);
        match snap.previous_unit_progress {
            Some(progress) => {
                self.unit_progress.insert(unit_id, progress);
            }
            None => {
                self.unit_progress.remove(&unit_id);
            }
        }
        self.refresh_guided_warmup_challenge();
    }

    pub fn guided_check_exercise(&mut self, ex_id: &str, user_answer: String) {
        let Some(gs) = self.guided.as_mut() else {
            return;
        };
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
            outcome.passed = true;
            outcome.accepted_override = true;
        }
    }

    pub fn guided_drill_pick_word_tile(&mut self, tile_idx: usize, word: String) {
        let Some(gs) = self.guided.as_mut() else {
            return;
        };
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
            .word_states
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

    // ─── Wordbooks & Lexicon / LingQ Word States ──────────────────────────

    pub fn select_wordbook(&mut self, wordbook_id: String) {
        self.profile.active_wordbook_id = Some(wordbook_id.clone());
        let now_ms = now_utc_ms();
        self.profile.updated_at = now_ms.max(self.profile.updated_at.saturating_add(1));
        let limit = self.profile.daily_new_words.max(1) as usize;
        let profile = self.profile.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.wordbook_batch_guard.begin();
        self.wordbook_latest_req_id = Some(wordbook_id.clone());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.upsert_learner_profile(&profile)
                    .map_err(|e| e.to_string())?;
                st.enroll_wordbook(&wordbook_id, profile.updated_at)
                    .map_err(|e| e.to_string())?;
                let progress = st
                    .wordbook_progress(&wordbook_id)
                    .map_err(|e| e.to_string())?;
                let batch = st
                    .wordbook_next_new_words(&wordbook_id, limit)
                    .map_err(|e| e.to_string())?;
                Ok((wordbook_id, progress, batch))
            })
            .await;

            match res {
                Ok(Ok((wordbook_id, progress, batch))) => {
                    let _ = tx.send(AppEvent::WordbookBatchLoaded {
                        wordbook_id,
                        progress,
                        batch,
                        request_seq: req_seq,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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

    pub fn load_wordbook_batch(&mut self, wordbook_id: String, limit: usize) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.wordbook_batch_guard.begin();
        self.wordbook_latest_req_id = Some(wordbook_id.clone());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let progress = st
                    .wordbook_progress(&wordbook_id)
                    .map_err(|e| e.to_string())?;
                let batch = st
                    .wordbook_next_new_words(&wordbook_id, limit.max(1))
                    .map_err(|e| e.to_string())?;
                Ok((wordbook_id, progress, batch))
            })
            .await;
            match res {
                Ok(Ok((wordbook_id, progress, batch))) => {
                    let _ = tx.send(AppEvent::WordbookBatchLoaded {
                        wordbook_id,
                        progress,
                        batch,
                        request_seq: req_seq,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message: format!("词书批次加载失败：{message}"),
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message: format!("词书批次加载后台异常：{e}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    fn apply_optimistic_word_familiarity(
        &mut self,
        clean: &str,
        surface_sample: &Option<String>,
        familiarity: WordFamiliarity,
        inc_lookup: bool,
        now_ms: i64,
    ) {
        let next_optimistic = UserWordState {
            lemma: clean.to_owned(),
            surface_sample: surface_sample.clone(),
            state: familiarity,
            seen_count: self
                .word_states
                .get(clean)
                .map(|s| s.seen_count + 1)
                .unwrap_or(1),
            lookup_count: self
                .word_states
                .get(clean)
                .map(|s| s.lookup_count + i32::from(inc_lookup))
                .unwrap_or(i32::from(inc_lookup)),
            updated_at: now_ms,
        };
        self.word_states
            .insert(clean.to_owned(), next_optimistic.clone());
        if let Some(ref mut lp) = self.reader_lookup_popover
            && lp
                .entry
                .as_ref()
                .map(|e| e.lemma == clean)
                .unwrap_or_else(|| lp.surface.eq_ignore_ascii_case(clean))
        {
            lp.state = Some(next_optimistic.clone());
        }
        if let Some(ref mut qd) = self.quick_dict.result
            && qd
                .entry
                .as_ref()
                .map(|e| e.lemma == clean)
                .unwrap_or_else(|| qd.query.eq_ignore_ascii_case(clean))
        {
            qd.word_state = Some(next_optimistic.clone());
        }
        if let Some(ref mut gs) = self.guided {
            gs.vocab_marked.insert(clean.to_owned(), familiarity);
            if let Some(ref mut lp) = gs.lookup_popover
                && lp
                    .entry
                    .as_ref()
                    .map(|e| e.lemma == clean)
                    .unwrap_or_else(|| lp.surface.eq_ignore_ascii_case(clean))
            {
                lp.state = Some(next_optimistic);
            }
        }
        // Remove word from active wordbook batch when handled and prevent in-flight batch reloads
        // from resurrecting a word just marked Known before the DB commit lands.
        if familiarity != WordFamiliarity::New {
            self.active_wordbook_batch.retain(|e| e.lemma != clean);
            if familiarity == WordFamiliarity::Known {
                self.wordbook_pending_known.insert(clean.to_owned());
            }
        }
    }

    pub fn mark_word_familiarity(
        &mut self,
        lemma: String,
        surface_sample: Option<String>,
        familiarity: WordFamiliarity,
        inc_lookup: bool,
    ) {
        let clean = lemma.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return;
        }
        let now_ms = now_utc_ms();
        let previous_ws: Option<UserWordState> = self.word_states.get(&clean).cloned();
        self.apply_optimistic_word_familiarity(
            &clean,
            &surface_sample,
            familiarity,
            inc_lookup,
            now_ms,
        );

        let fail_lemma = clean.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<UserWordState, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.set_word_familiarity(
                    &clean,
                    surface_sample.as_deref(),
                    familiarity,
                    true,
                    inc_lookup,
                    now_ms,
                )
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(saved)) => {
                    let _ = tx.send(AppEvent::WordStateUpdated(saved));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::WordStateWriteFailed {
                        lemma: fail_lemma,
                        previous: previous_ws,
                        message: format!("词态保存失败：{message}"),
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::WordStateWriteFailed {
                        lemma: fail_lemma,
                        previous: previous_ws,
                        message: format!("词态保存失败（后台任务异常）：{join_err}"),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn add_word_to_review(
        &mut self,
        lemma: String,
        meaning: String,
        example: Option<String>,
        tags: Option<String>,
    ) {
        let clean = lemma.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return;
        }
        let now_ms = now_utc_ms();
        let surface_sample = Some(clean.clone());
        self.apply_optimistic_word_familiarity(
            &clean,
            &surface_sample,
            WordFamiliarity::Learning,
            true,
            now_ms,
        );
        if let Some(ref mut gs) = self.guided {
            gs.words_added_count += 1;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(String, bool, UserWordState), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        let saved_state = st.set_word_familiarity(
                            &clean,
                            surface_sample.as_deref(),
                            WordFamiliarity::Learning,
                            true,
                            true,
                            now_ms,
                        )?;
                        let (resolved_meaning, resolved_example) =
                            if meaning.trim().is_empty() || meaning.trim() == "待补充释义" {
                                let entry = st.lookup_lexicon(&clean).ok().flatten();
                                let m = entry
                                    .as_ref()
                                    .and_then(|e| {
                                        let zh = e.zh_meaning.trim();
                                        if !zh.is_empty() {
                                            Some(zh.to_owned())
                                        } else {
                                            e.en_brief
                                                .as_deref()
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                                .map(ToOwned::to_owned)
                                        }
                                    })
                                    .unwrap_or_else(|| "待补充释义".to_owned());
                                let ex = example.or_else(|| entry.and_then(|e| e.example_en));
                                (m, ex)
                            } else {
                                (meaning.trim().to_owned(), example)
                            };
                        let (_item, _card, created) = st.ensure_word_card(
                            &clean,
                            &resolved_meaning,
                            resolved_example.as_deref(),
                            tags.as_deref(),
                            now_ms,
                        )?;
                        Ok((clean, created, saved_state))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;
            match res {
                Ok(Ok((lemma, created_new, word_state))) => {
                    let _ = tx.send(AppEvent::WordAddedToReview {
                        lemma,
                        created_new,
                        word_state,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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

    pub fn add_unit_key_vocab_to_review(&mut self, unit: &CurriculumUnit) {
        let key_vocab = unit.payload.key_vocab.clone();
        if key_vocab.is_empty() {
            self.messages.info("本课暂无核心表达");
            return;
        }
        let unit_title = unit.title.clone();
        let now_ms = now_utc_ms();
        let mut seen_optimistic = HashSet::new();
        for kv in &key_vocab {
            let clean = kv.lemma.trim().to_ascii_lowercase();
            if clean.is_empty() || !seen_optimistic.insert(clean.clone()) {
                continue;
            }
            self.apply_optimistic_word_familiarity(
                &clean,
                &Some(kv.phrase.clone()),
                WordFamiliarity::Learning,
                true,
                now_ms,
            );
        }

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(usize, usize, Vec<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        let mut seen = HashSet::new();
                        let mut created_count = 0usize;
                        let mut existing_count = 0usize;
                        let mut word_states = Vec::new();
                        for kv in &key_vocab {
                            let clean = kv.lemma.trim().to_ascii_lowercase();
                            if clean.is_empty() || !seen.insert(clean.clone()) {
                                continue;
                            }
                            let saved_state = st.set_word_familiarity(
                                &clean,
                                Some(&kv.phrase),
                                WordFamiliarity::Learning,
                                true,
                                true,
                                now_ms,
                            )?;
                            let resolved_meaning = if kv.meaning.trim().is_empty() {
                                st.lookup_lexicon(&clean)
                                    .ok()
                                    .flatten()
                                    .map(|e| e.zh_meaning)
                                    .filter(|m| !m.trim().is_empty())
                                    .unwrap_or_else(|| "待补充释义".to_owned())
                            } else {
                                kv.meaning.trim().to_owned()
                            };
                            let (_item, _card, created) = st.ensure_word_card(
                                &clean,
                                &resolved_meaning,
                                kv.note.as_deref(),
                                Some("unit"),
                                now_ms,
                            )?;
                            if created {
                                created_count += 1;
                            } else {
                                existing_count += 1;
                            }
                            word_states.push(saved_state);
                        }
                        Ok((created_count, existing_count, word_states))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;

            match res {
                Ok(Ok((created_count, existing_count, word_states))) => {
                    let _ = tx.send(AppEvent::UnitKeyVocabEnrolled {
                        unit_title,
                        created_count,
                        existing_count,
                        word_states,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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
            return self.word_states.get(resolved);
        }
        if let Some(ws) = self.word_states.get(&norm) {
            return Some(ws);
        }
        if let Some(lemma) = english_storage::seeds::resolve_builtin_lemma(&norm)
            && lemma != norm
        {
            return self.word_states.get(&lemma);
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

    // ─── Multi-Turn Roleplay Coach & Offline Shadowing ────────────────────

    pub fn active_roleplay_scenario(&self) -> Option<&RoleplayScenario> {
        let id = self.roleplay.active_scenario_id.as_deref()?;
        self.roleplay_scenarios.iter().find(|s| s.id == id)
    }

    pub fn start_roleplay_scenario(&mut self, scenario_id: String) {
        let Some(sc) = self
            .roleplay_scenarios
            .iter()
            .find(|s| s.id == scenario_id)
            .cloned()
        else {
            return;
        };
        self.stop_all_audio();
        let req_seq = self.roleplay_session_guard.begin();
        self.roleplay_turn_guard.invalidate();
        let _ = self.asr_roleplay.begin();
        let mode = if self.ai.has_api_key() {
            DialogueMode::AiRoleplay
        } else {
            DialogueMode::OfflineShadow
        };
        let now_ms = now_utc_ms();
        let session = DialogueSession {
            id: Uuid::new_v4(),
            scenario_id: sc.id.clone(),
            scenario_title: sc.title.clone(),
            cefr: sc.cefr,
            mode,
            created_at: now_ms,
            updated_at: now_ms,
        };
        let starter = DialogueTurn {
            id: Uuid::new_v4(),
            session_id: session.id,
            turn_idx: 0,
            role: DialogueRole::Assistant,
            text: sc.starter_line,
            translation: Some(sc.starter_translation),
            natural_rewrite: None,
            issues_json: None,
            hints_json: serde_json::to_string(&sc.sample_replies).ok(),
            audio_path: None,
            created_at: now_ms,
        };

        self.roleplay.active_scenario_id = Some(sc.id);
        self.roleplay.session = Some(session.clone());
        self.roleplay.turns = vec![starter.clone()];
        self.roleplay.reply_status = AsyncStatus::Idle;
        self.roleplay.saved_issue_keys.clear();
        let old_rp_audio = self.roleplay.last_audio_path.take();
        self.reclaim_unreferenced_owned_recordings(old_rp_audio);

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(DialogueSession, Vec<DialogueTurn>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        st.insert_dialogue_session(&session)?;
                        st.insert_dialogue_turns_tx(std::slice::from_ref(&starter))?;
                        Ok((session, vec![starter]))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;
            match res {
                Ok(Ok((session, turns))) => {
                    let _ = tx.send(AppEvent::RoleplaySessionStarted {
                        session,
                        turns,
                        request_seq: req_seq,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: format!("创建角色扮演会话失败：{message}"),
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: format!("创建角色扮演会话后台任务异常：{e}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn send_roleplay_turn(&mut self, text: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let Some(sc) = self.active_roleplay_scenario().cloned() else {
            self.messages.warning("请先选择一个口语场景");
            return;
        };
        let Some(session) = self.roleplay.session.clone() else {
            self.start_roleplay_scenario(sc.id);
            return;
        };
        if self.roleplay.reply_status.is_loading() {
            return;
        }
        if !self.ai.has_api_key() {
            self.roleplay.reply_status = AsyncStatus::Error {
                message: "尚未配置 AI API Key，当前可使用下方离线跟读模式。".to_owned(),
                retryable: false,
            };
            return;
        }
        let req_seq = self.roleplay_turn_guard.begin();

        let next_idx = self
            .roleplay
            .turns
            .iter()
            .map(|t| t.turn_idx)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let history: Vec<RoleplayTurnInput> = self
            .roleplay
            .turns
            .iter()
            .map(|t| RoleplayTurnInput {
                role: t.role.as_str().to_owned(),
                text: t.text.clone(),
            })
            .collect();
        let target_words: Vec<String> = self
            .word_states
            .values()
            .filter(|s| s.state == WordFamiliarity::Learning)
            .take(5)
            .map(|s| s.lemma.clone())
            .collect();
        let recent_mistakes: Vec<String> = self
            .mistakes
            .iter()
            .filter(|m| !m.resolved)
            .take(5)
            .map(|m| format!("{} -> {}", m.original, m.corrected))
            .collect();

        let ctx = RoleplayContext {
            scenario_title: sc.title,
            setting: sc.setting,
            ai_role: sc.ai_role,
            user_role: sc.user_role,
            cefr: sc.cefr.as_str().to_owned(),
            target_words,
            recent_mistakes,
        };

        self.roleplay.input_edit = TextEdit::default();
        self.roleplay.reply_status = AsyncStatus::Loading("AI 对练教练思考中...".to_owned());

        let ai = Arc::clone(&self.ai);
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.reply_roleplay(&ctx, &history, &trimmed).await {
                Ok(mut reply) => {
                    reply.issues.truncate(3);
                    let now_ms = now_utc_ms();
                    let user_turn = DialogueTurn {
                        id: Uuid::new_v4(),
                        session_id: session.id,
                        turn_idx: next_idx,
                        role: DialogueRole::User,
                        text: trimmed,
                        translation: None,
                        natural_rewrite: reply.natural_rewrite.clone(),
                        issues_json: serde_json::to_string(&reply.issues).ok(),
                        hints_json: None,
                        audio_path: None,
                        created_at: now_ms,
                    };
                    let assistant_turn = DialogueTurn {
                        id: Uuid::new_v4(),
                        session_id: session.id,
                        turn_idx: next_idx + 1,
                        role: DialogueRole::Assistant,
                        text: reply.reply.clone(),
                        translation: Some(reply.translation.clone()),
                        natural_rewrite: None,
                        issues_json: None,
                        hints_json: serde_json::to_string(&reply.next_turn_hints).ok(),
                        audio_path: None,
                        created_at: now_ms + 1,
                    };
                    let ut_db = user_turn.clone();
                    let at_db = assistant_turn.clone();
                    let saved = tokio::task::spawn_blocking(move || -> Result<(), String> {
                        let st = storage.lock().map_err(|e| e.to_string())?;
                        st.insert_dialogue_turns_tx(&[ut_db, at_db])
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })
                    .await;
                    match saved {
                        Ok(Ok(())) => {
                            let _ = tx.send(AppEvent::RoleplayReplyReady {
                                session_id: session.id,
                                user_turn,
                                assistant_turn,
                                reply,
                                request_seq: req_seq,
                            });
                        }
                        Ok(Err(message)) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Roleplay,
                                message,
                                retryable: true,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Roleplay,
                                message: e.to_string(),
                                retryable: true,
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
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

    pub fn save_roleplay_issue_to_mistake(
        &mut self,
        issue: SpeakingIssue,
        create_speaking_card: bool,
    ) {
        let key = format!("{}|{}", issue.original, issue.corrected);
        if self.roleplay.saved_issue_keys.contains(&key) {
            return;
        }
        self.roleplay.saved_issue_keys.insert(key.clone());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(usize, bool), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let (source, error_tag) =
                    crate::state_mistakes::classify_speaking_issue_source(&issue.error_type);
                let mistake = crate::state_mistakes::new_mistake(
                    issue.original.clone(),
                    issue.corrected.clone(),
                    Some(issue.error_type.clone()),
                    source,
                    None,
                    Some(error_tag.to_owned()),
                    None,
                    None,
                    now_ms,
                );
                st.with_transaction(|st| {
                    st.record_or_bump_mistake(&mistake)?;
                    let mut card_created = false;
                    if create_speaking_card {
                        let item = Item {
                            id: Uuid::new_v4(),
                            kind: ItemKind::SpeakingPrompt,
                            text: issue.corrected.clone(),
                            translation: Some(issue.explanation.clone()),
                            note: Some(format!("原句：{}", issue.original)),
                            source_material_id: None,
                            source_segment_id: None,
                            tags: Some("roleplay,mistake".to_owned()),
                            created_at: now_ms,
                        };
                        let card = Card {
                            id: Uuid::new_v4(),
                            item_id: item.id,
                            card_type: CardType::Speaking,
                            front: format!("如何更自然地表达：{}", issue.original),
                            back: issue.corrected.clone(),
                            due: now_ms,
                            stability: 0.0,
                            difficulty: 0.0,
                            reps: 0,
                            lapses: 0,
                            last_review: None,
                            created_at: now_ms,
                        };
                        st.insert_item(&item)?;
                        st.insert_card(&card)?;
                        card_created = true;
                    }
                    Ok(card_created)
                })
                .map(|card_created| (1usize, card_created))
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok((mistake_count, card_created))) => {
                    let _ = tx.send(AppEvent::MistakesSaved {
                        mistake_count,
                        card_created,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::RoleplayIssueSaveFailed {
                        key,
                        message: format!("口语问题加入错题本失败：{message}"),
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::RoleplayIssueSaveFailed {
                        key,
                        message: format!("口语问题加入错题本后台任务异常：{join_err}"),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn transcribe_and_send_roleplay_audio(&mut self, audio_path: PathBuf) {
        self.roleplay.reply_status = AsyncStatus::Loading("正在转写口语录音...".to_owned());
        let (asr_seq, asr_flag) = self.asr_roleplay.begin();
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            match ai
                .transcribe_with_cancel(&audio_path, Some(Arc::clone(&asr_flag)))
                .await
            {
                Ok(transcript) if !asr_flag.load(std::sync::atomic::Ordering::SeqCst) => {
                    let _ = tx.send(AppEvent::RoleplayTranscribed {
                        transcript,
                        seq: asr_seq,
                    });
                }
                Ok(_) | Err(english_ai::AiError::Cancelled) => {
                    let _ = tx.send(AppEvent::AsrCancelled {
                        scope: ErrorScope::Roleplay,
                        seq: asr_seq,
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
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

    pub fn set_desired_retention_preference(&mut self, value: f64) {
        let clamped = if value.is_finite() {
            value.clamp(0.5, 0.99)
        } else {
            english_core::DEFAULT_DESIRED_RETENTION
        };
        if (self.profile.desired_retention - clamped).abs() < f64::EPSILON {
            return;
        }
        self.profile.desired_retention = clamped;
        let mut updated = self.profile.clone();
        updated.desired_retention = clamped;
        self.save_learner_profile_opts(
            updated,
            false,
            Some(format!(
                "FSRS 期望记忆保持率已设为 {:.0}%（越高复习越密集）",
                clamped * 100.0
            )),
            false,
        );
    }

    pub fn set_day_rollover_hour_preference(&mut self, hour: i32) {
        let h = hour.clamp(0, 23);
        if self.profile.day_rollover_hour == h {
            return;
        }
        // Settle foreground time accumulated so far under the previous rollover boundary before
        // switching `day_rollover_hour`.
        self.accrue_active_study_now(now_utc_ms());
        self.profile.day_rollover_hour = h;
        let mut updated = self.profile.clone();
        updated.day_rollover_hour = h;
        self.save_learner_profile_opts(
            updated,
            false,
            Some(if h == 0 {
                "学习日切日时间已设为 00:00（本地午夜）".to_owned()
            } else {
                format!("学习日切日时间已设为 {h:02}:00（此前学习计入前一天）")
            }),
            true,
        );
    }

    pub fn set_daily_goals(&mut self, daily_minutes: i32, daily_new_words: i32) {
        let mins = daily_minutes.clamp(5, 120);
        let words = daily_new_words.clamp(5, 100);
        let words_changed = self.profile.daily_new_words != words;
        if self.profile.daily_minutes == mins && !words_changed {
            return;
        }
        let mut updated = self.profile.clone();
        updated.daily_minutes = mins;
        updated.daily_new_words = words;
        updated.updated_at = now_utc_ms();
        self.profile.daily_minutes = mins;
        self.profile.daily_new_words = words;
        self.save_learner_profile_opts(
            updated,
            false,
            Some(format!("已更新每日目标：{mins} 分钟 / {words} 词")),
            false,
        );
        if words_changed && let Some(wb_id) = self.profile.active_wordbook_id.clone() {
            self.load_wordbook_batch(wb_id, words as usize);
        }
    }
}

/// Returns `true` iff `candidate` is an existing non-symlink regular file directly inside
/// `tts_cache_dir`. Ensures bad-cache self-healing can never delete user recordings, materials,
/// or symlink targets, and does not misreport already-deleted (`ENOENT`) cache files as corrupt.
fn is_owned_tts_cache_file(tts_cache_dir: &Path, candidate: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(candidate) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    match (tts_cache_dir.canonicalize(), candidate.canonicalize()) {
        (Ok(dir_c), Ok(file_c)) => file_c.parent() == Some(dir_c.as_path()),
        _ => candidate.parent() == Some(tts_cache_dir),
    }
}

#[cfg(test)]
mod local_tts_unit_tests {
    use std::rc::Rc;

    use antd_rune::prelude::DesktopHost;
    use english_ai::AiConfig;
    use english_audio::{LocalTtsFailure, SpeakOrigin, TtsWorkerEvent};

    use crate::paths::AppPaths;
    use crate::state::AppState;

    #[test]
    fn local_tts_worker_events_respect_intent_seq_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);

        state.local_tts_intent_seq = 10;
        state.local_tts_last_applied_seq = 10;
        state.tts_state.active_line_idx = Some(2);
        state.tts_state.local_tts_is_active = true;
        state.tts_state.notice = None;

        // Stale PlaybackState / SpeakOutcome / PlaybackFailed with seq < intent_seq must be dropped.
        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackState {
            seq: 9,
            active_line_idx: Some(0),
            active_word: Some(0..4),
            active_sentence: Some(0..10),
            is_active: false,
        });
        assert_eq!(state.tts_state.active_line_idx, Some(2));
        assert!(state.tts_state.local_tts_is_active);
        assert_eq!(state.tts_state.active_word, None);

        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 9,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::SpeechUnavailable),
        });
        assert_eq!(state.tts_state.notice, None);

        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackFailed {
            seq: 9,
            message: "stale failure".to_owned(),
        });
        assert_eq!(state.tts_state.notice, None);

        // Matching current intent seq updates state and notice cleanly.
        state.apply_local_tts_worker_event(TtsWorkerEvent::PlaybackState {
            seq: 10,
            active_line_idx: Some(4),
            active_word: Some(1..5),
            active_sentence: Some(0..12),
            is_active: true,
        });
        assert_eq!(state.tts_state.active_line_idx, Some(4));
        assert_eq!(state.tts_state.active_word, Some(1..5));
        assert!(state.tts_state.local_tts_is_active);

        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 10,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::NoEnglishVoice),
        });
        assert!(
            state
                .tts_state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("未检测到系统英文语音包"))
        );
        assert!(!state.tts_state.local_tts_is_active);

        // Notice watermark suppresses stale notices while allowing PlaybackState completion.
        state.local_tts_intent_seq = 12;
        state.local_tts_last_applied_seq = 12;
        state.local_tts_notice_watermark_seq = 15;
        state.tts_state.local_tts_is_active = true;
        state.tts_state.active_line_idx = Some(3);
        state.tts_state.notice = None;
        state.apply_local_tts_worker_event(TtsWorkerEvent::SpeakOutcome {
            seq: 12,
            origin: SpeakOrigin::Single,
            result: Err(LocalTtsFailure::SpeechUnavailable),
        });
        assert_eq!(
            state.tts_state.notice, None,
            "stale notice below notice_watermark must be suppressed"
        );
        assert!(!state.tts_state.local_tts_is_active);

        state.tts_state.local_tts_is_active = true;
        state.tts_state.active_line_idx = Some(3);
        state.tts_state.active_word = Some(0..3);
        state.tts_state.active_sentence = Some(0..8);
        state.stop_local_tts();
        assert!(!state.tts_state.local_tts_is_active);
        assert_eq!(state.tts_state.active_line_idx, None);
        assert_eq!(state.tts_state.active_word, None);
        assert_eq!(state.tts_state.active_sentence, None);
    }
}
