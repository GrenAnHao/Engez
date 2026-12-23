#![forbid(unsafe_code)]

pub mod curriculum;
pub mod daily_plan;
pub mod dictation;
pub mod error;
pub mod lexicon;
pub mod model;
pub mod phrases;
pub mod profile;
pub mod scheduler;
pub mod session;
pub mod stats;
pub mod subtitle;
pub mod warmup;

pub use curriculum::{
    CurriculumUnit, CurriculumUnitSeed, DialogueMode, DialogueRole, DialogueSession, DialogueTurn,
    ExerciseKind, RoleplayScenario, UnitExercise, UnitKeyExpression, UnitLine, UnitOrigin,
    UnitPayload, UnitProgress, UnitSpeakingPrompt, UnitStage, Wordbook, WordbookSeed,
};
pub use daily_plan::{
    DailyPlanInput, MAX_DUE_CARDS, MAX_LISTENING_MATERIALS, MAX_NEW_CARDS,
    MAX_SEGMENTS_PER_MATERIAL, MAX_SPEAKING_PROMPTS, build_daily_plan, build_daily_plan_with_rng,
};
pub use dictation::{DictationDiff, compare_dictation, normalize_tokens};
pub use error::CoreError;
pub use lexicon::{
    LexiconEntry, TextToken, UserWordState, WordFamiliarity, estimate_vocab_size,
    lemmatize_candidates, tokenize_for_reading,
};
pub use model::{
    Card, CardType, DailyPlan, Item, ItemKind, ListeningCardFront, Material, MaterialSourceType,
    Mistake, MistakeSource, Rating, Review, ReviewOutcome, Segment, Skill, SpeakingSession,
    infer_card_type,
};
pub use phrases::{DetectedPhrase, detect_phrases_at_token};
pub use profile::{
    CefrLevel, LearnerGoal, LearnerProfile, ListeningDrillKind, PLACEMENT_TOTAL_QUESTIONS,
    PlacementEngine, PlacementQuestion, PlacementQuestionKind, PlacementResult,
    ReadingHighlightMode, SpeakingHintLevel, StageProfile, TtsMode,
};
pub use scheduler::{DEFAULT_DESIRED_RETENTION, MS_PER_DAY, Scheduler, schedule};
pub use session::{
    GuidedSession, GuidedStep, SpeakingPromptCheck, build_guided_session,
    evaluate_speaking_response, select_next_recommended_unit,
};
pub use stats::{StudyStats, compute_study_stats, utc_date_from_ms, utc_day_start_ms};
pub use subtitle::parse_subtitles;
pub use warmup::{
    WarmupCardMeta, WarmupChallenge, WarmupChoiceData, WarmupDrillKind, WarmupEvalOutcome,
    WarmupModePreference, build_typing_hint, build_warmup_challenge, check_warmup_choice,
    check_warmup_typing, check_warmup_voice, extract_warmup_card_meta, resolve_warmup_drill_kind,
};
