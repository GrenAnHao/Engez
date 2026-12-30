#![forbid(unsafe_code)]

pub mod curriculum;
pub mod daily_plan;
pub mod day_boundary;
pub mod dictation;
pub mod error;
pub mod exam_wordbook;
pub mod lexicon;
pub mod model;
pub mod phonetics;
pub mod phrases;
pub mod profile;
pub mod scheduler;
pub mod session;
pub mod stats;
pub mod study_time;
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
pub use day_boundary::DayBoundary;
pub use dictation::{DictationDiff, compare_dictation, normalize_tokens};
pub use error::CoreError;
pub use exam_wordbook::{
    EXAM_WORDBOOK_CET4_FULL_COUNT, EXAM_WORDBOOK_CET6_FULL_COUNT, EXAM_WORDBOOK_CORE_CAP,
    EXAM_WORDBOOK_KY_FULL_COUNT, EXAM_WORDBOOK_SLUGS, ExamWordbookScope, ExamWordbookScopes,
    effective_exam_wordbook_scope, exam_full_word_count, exam_tag_for_wordbook_slug,
    exam_wordbook_scopes_from_raw_strings, is_exam_wordbook_slug,
};
pub use lexicon::{
    LexiconEntry, TextToken, UserWordState, WordFamiliarity, common_exchange_items, entry_has_tag,
    entry_tag_labels, estimate_vocab_from_counts, estimate_vocab_size, lemmatize_candidates,
    pos_family, primary_pos_label, quiz_gloss_zh, tokenize_for_reading, zh_meanings_overlap,
};
pub use model::{
    Card, CardType, DailyPlan, Item, ItemKind, ListeningCardFront, Material, MaterialSourceType,
    Mistake, MistakeSource, Rating, Review, ReviewOutcome, Segment, ShadowingAttempt,
    ShadowingSourceKind, Skill, SpeakingSession, infer_card_type,
};
pub mod mistakes;
pub use mistakes::{
    ALL_ERROR_TAGS, LISTENING_CAUSE_TAGS, MistakeErrorTag, MistakeInsights,
    MistakeRemediationSession, MistakeTagInsight, RemediationDrillKind, RemediationItem,
    SpellingErrorPattern, apply_remediation_transition, apply_remediation_transition_with_date,
    classify_spelling_error, compute_mistake_insights, compute_mistake_insights_with_boundary,
    error_tag_label_zh, mistake_dedup_key, mistake_display_tag_label, mistake_summary_text,
    next_remediation_drill_kind, normalize_mistake_key,
};
pub use phonetics::{
    ArticulationProfile, CmuEntry, CmuPronunciationInfo, CuratedMinimalPair, DiagnosticQuestion,
    DiagnosticSummary, IntonationDirection, IntonationGuide, LipShape, MannerOfArticulation,
    MinimalPairDrillKind, MinimalPairFeedback, MinimalPairItem, MinimalPairPack,
    MinimalPairQuestion, MinimalPairQueueMode, MinimalPairSession, PhonemeCategory,
    PhonemeConfusionStat, PhonemeEntry, PhonemeExample, PhonemeMasteryStatus, PhonemeProgress,
    PhoneticsDiagnosticAnswer, PhoneticsDiagnosticEngine, PhoneticsDiagnosticRecord,
    PlaceOfArticulation, TongueTipTarget, WeakPhonemeHint, WordStressGuide, build_intonation_guide,
    canonical_pair_key, curated_to_item, extract_weak_phonemes_for_words, generate_minimal_pairs,
    lookup_cmu_pronunciation, parse_canonical_pair_key, phoneme_id_to_arpabet,
    promote_phoneme_mastery, strip_stress,
};
pub use phrases::{DetectedPhrase, detect_phrases_at_token, search_phrases};
pub use profile::{
    CefrLevel, DEFAULT_DAY_ROLLOVER_HOUR, DEFAULT_OPENAI_TTS_MODEL, DEFAULT_OPENAI_TTS_VOICE,
    LearnerGoal, LearnerProfile, ListeningDrillKind, PLACEMENT_TOTAL_QUESTIONS, PlacementEngine,
    PlacementQuestion, PlacementQuestionKind, PlacementResult, ReadingHighlightMode,
    SpeakingHintLevel, StageProfile, TtsMode, goal_tag_label_zh,
};
pub use scheduler::{DEFAULT_DESIRED_RETENTION, MS_PER_DAY, Scheduler, schedule};
pub use session::{
    GuidedSession, GuidedStep, POST_COMPLETION_RECENT_WINDOW, SpeakingPromptCheck,
    UNIT_MASTERY_SCORE, build_guided_session, evaluate_speaking_response,
    select_next_recommended_unit, select_next_recommended_unit_by,
    select_next_recommended_unit_by_progress,
    select_next_recommended_unit_by_progress_with_recent_window,
    select_next_recommended_unit_with_recent_window,
};
pub use stats::{
    ActivityHeatmap, ActivityHeatmapDay, DailyGoalProgress, ReviewStatsAggregate,
    ShadowingGrowthSummary, StudyStats, compute_activity_heatmap,
    compute_activity_heatmap_with_boundary, compute_daily_goal_progress,
    compute_daily_goal_progress_with_boundary, compute_shadowing_summary,
    compute_shadowing_summary_with_boundary, compute_study_stats,
    compute_study_stats_from_aggregates, compute_study_stats_with_boundary,
    count_unresolved_mistakes_by_error_type, percent_ratio, utc_date_from_ms, utc_day_start_ms,
};
pub use study_time::{
    ForegroundStudyTracker, STUDY_FLUSH_INTERVAL_MS, STUDY_IDLE_TIMEOUT_MS, StudyActiveDay,
    StudyInputKind, is_valid_study_day_key,
};
pub use subtitle::parse_subtitles;
pub use warmup::{
    WarmupCardMeta, WarmupChallenge, WarmupChoiceData, WarmupDrillKind, WarmupEvalOutcome,
    WarmupModePreference, build_typing_hint, build_warmup_challenge, check_warmup_choice,
    check_warmup_typing, check_warmup_voice, extract_warmup_card_meta, resolve_warmup_drill_kind,
};
