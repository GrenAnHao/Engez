use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use english_ai::{
    AiClient, AiConfig, AiConfigSources, ConnectionTestResult, RoleplayReply, SentenceAnalysis,
    SpeakingFeedback, WordExplanation,
};
use english_audio::{AudioAnalysis, ContourComparison};
use english_core::{
    Card, CurriculumUnit, DailyPlan, DialogueSession, DialogueTurn, DictationDiff,
    ExamWordbookScope, ExamWordbookScopes, Item, LearnerProfile, LexiconEntry, Material, Mistake,
    PhonemeConfusionStat, PhonemeProgress, PhoneticsDiagnosticRecord, Review, Segment,
    ShadowingAttempt, SpeakingSession, StudyActiveDay, StudyStats, UnitProgress, UserWordState,
    Wordbook,
};
use english_storage::{ImportBackupReport, Storage, WordbookProgress};
use uuid::Uuid;

use crate::backup::BackupEvent;
use crate::curriculum::CurriculumEvent;
use crate::lexicon::LexiconEvent;
use crate::paths::AppPaths;
use crate::roleplay::RoleplayEvent;
use crate::settings::SettingsEvent;
use crate::wordbook::WordbookEvent;

#[derive(Clone)]
pub struct RecoveredStartup {
    pub storage: Arc<Mutex<Storage>>,
    pub ai: Arc<AiClient>,
    pub ai_config: AiConfig,
    pub ai_config_sources: AiConfigSources,
    pub runtime: Option<Arc<tokio::runtime::Runtime>>,
}

impl std::fmt::Debug for RecoveredStartup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveredStartup")
            .field("has_runtime", &self.runtime.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub enum AsyncStatus<T> {
    Idle,
    Loading(String),
    Ready(T),
    Error { message: String, retryable: bool },
}

impl<T> AsyncStatus<T> {
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(_))
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeletionSummary {
    pub material_ids: Vec<Uuid>,
    pub item_ids: Vec<Uuid>,
    pub card_ids: Vec<Uuid>,
    pub shadowing_ids: Vec<Uuid>,
    pub removed_files: usize,
    pub kept_files: usize,
}

#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub refresh_id: u64,
    // v1 tables & aggregates
    pub materials: Vec<Material>,
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub card_counts_by_item: HashMap<Uuid, usize>,
    pub reviews: Vec<Review>,
    pub mistakes: Vec<Mistake>,
    pub speaking_sessions: Vec<SpeakingSession>,
    pub segments_by_material: HashMap<Uuid, Vec<Segment>>,
    pub plan: DailyPlan,
    pub stats: StudyStats,
    // v2 tables & aggregates
    pub profile: Option<LearnerProfile>,
    pub has_v1_history: bool,
    pub wordbooks: Vec<Wordbook>,
    pub active_wordbook_progress: Option<WordbookProgress>,
    pub active_wordbook_batch: Vec<LexiconEntry>,
    pub curriculum_units: Vec<CurriculumUnit>,
    pub unit_progress: HashMap<String, UnitProgress>,
    pub word_states: HashMap<String, UserWordState>,
    pub dialogue_sessions: Vec<DialogueSession>,
    pub ecdict_attached: bool,
    pub ecdict_entry_count: Option<usize>,
    pub ecdict_notice: Option<String>,
    pub lexicon_count: usize,
    // v3 phonetics tables
    pub phoneme_progress: HashMap<String, PhonemeProgress>,
    pub phoneme_confusions: Vec<PhonemeConfusionStat>,
    pub phonetics_diagnostics: Vec<PhoneticsDiagnosticRecord>,
    // v4 shadowing table
    pub shadowing_attempts: Vec<ShadowingAttempt>,
    // v7 foreground active study time table
    pub study_active_days: Vec<StudyActiveDay>,
}

#[derive(Debug, Clone)]
pub struct CardsAndStatsSnapshot {
    pub refresh_id: u64,
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub card_counts_by_item: HashMap<Uuid, usize>,
    pub reviews: Vec<Review>,
    pub speaking_sessions: Vec<SpeakingSession>,
    pub plan: DailyPlan,
    pub stats: StudyStats,
}

#[derive(Debug, Clone)]
pub struct MistakesSnapshot {
    pub refresh_id: u64,
    pub mistakes: Vec<Mistake>,
    pub unresolved_mistakes_by_error_type: std::collections::BTreeMap<String, usize>,
}

#[derive(Debug, Clone)]
pub enum MistakeFailureKind {
    Capture,
    TagListening {
        mistake_id: uuid::Uuid,
        attempted_tag: String,
        previous_error_tag: Option<String>,
        previous_ui_tag: Option<String>,
    },
    Remediation {
        previous_feedback: Option<crate::state_mistakes::RemediationFeedback>,
        previous_session: Option<english_core::MistakeRemediationSession>,
    },
}

#[derive(Debug, Clone)]
pub struct ExamWordbookScopeAppliedPayload {
    pub scope: ExamWordbookScope,
    pub applied_scopes: ExamWordbookScopes,
    pub wordbooks: Vec<Wordbook>,
    pub active_batch: Option<(WordbookProgress, Vec<LexiconEntry>)>,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    SnapshotLoaded(Box<AppSnapshot>),
    CardsAndStatsRefreshed(Box<CardsAndStatsSnapshot>),
    MistakesRefreshed(Box<MistakesSnapshot>),
    MaterialCreated(Material),
    SegmentsLoaded {
        material_id: Uuid,
        segments: Vec<Segment>,
    },
    AiWordExplained {
        word: String,
        context: String,
        result: WordExplanation,
        request_seq: u64,
    },
    AiSentenceSplit {
        sentence: String,
        result: SentenceAnalysis,
        request_seq: u64,
    },
    AiDraftRequestFailed {
        request_seq: u64,
        message: String,
        retryable: bool,
    },
    ItemSaved {
        item: Item,
        message: String,
    },
    CardSaved {
        item: Item,
        card: Card,
    },
    CardRated {
        card_id: Uuid,
        next_due_ms: i64,
        requeue_card: Option<Card>,
        from_review_queue: bool,
        captured_mistake: Option<Mistake>,
    },
    CardRatingFailed {
        card_id: Uuid,
        message: String,
    },
    RatingSettled {
        host: crate::review::RecallHost,
        card_id: Uuid,
        session_epoch: u64,
        attempt_id: u64,
        applied_optimistically: bool,
        captured_mistake: Option<Mistake>,
        result: Result<i64, String>,
    },
    RecallVoiceTranscribed {
        host: crate::review::RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    },
    RecallAsrCancelled {
        host: crate::review::RecallHost,
        session_epoch: u64,
        seq: u64,
    },
    RecallVoiceTranscribeFailed {
        host: crate::review::RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        message: String,
        retryable: bool,
    },
    VocabUpdated {
        item_id: Uuid,
        translation: Option<String>,
        note: Option<String>,
    },
    ListeningImported {
        material: Material,
        segments: Vec<Segment>,
        copied_audio: PathBuf,
    },
    DictationCardCreated {
        segment_id: Uuid,
        card: Card,
        diff: DictationDiff,
    },
    SpeakingPromptsSeeded(usize),
    SpeakingTargetReady(Item),
    SpeakingTranscribed {
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
    SpeakingFeedbackReady {
        session: SpeakingSession,
        feedback: SpeakingFeedback,
        asr_seq: u64,
    },
    MistakesSaved {
        mistake_count: usize,
        card_created: bool,
    },
    MistakeResolved(Uuid),
    DataExported(PathBuf),
    BackupImported(ImportBackupReport),

    // v2 events
    ProfileSaved {
        profile: LearnerProfile,
        toast: Option<String>,
        refresh: bool,
    },
    WordbookBatchLoaded {
        wordbook_id: String,
        progress: WordbookProgress,
        batch: Vec<LexiconEntry>,
        request_seq: u64,
    },
    WordStateUpdated(UserWordState),
    WordStateWriteFailed {
        lemma: String,
        previous: Option<UserWordState>,
        message: String,
    },
    WordAddedToReview {
        lemma: String,
        created_new: bool,
        word_state: UserWordState,
    },
    UnitKeyVocabEnrolled {
        unit_title: String,
        created_count: usize,
        existing_count: usize,
        word_states: Vec<UserWordState>,
    },
    LexiconLookupReady {
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
        entry: Option<LexiconEntry>,
        state: Option<UserWordState>,
        request_seq: u64,
    },
    UnitProgressSaved(UnitProgress),
    CustomUnitGenerated(CurriculumUnit),
    RoleplaySessionStarted {
        session: DialogueSession,
        turns: Vec<DialogueTurn>,
        request_seq: u64,
    },
    RoleplayReplyReady {
        session_id: Uuid,
        user_turn: DialogueTurn,
        assistant_turn: DialogueTurn,
        reply: RoleplayReply,
        request_seq: u64,
    },
    RoleplayTranscribed {
        transcript: String,
        seq: u64,
    },
    RoleplayIssueSaveFailed {
        key: String,
        message: String,
    },
    EcdictDownloadProgress {
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        stage: String,
    },
    EcdictStatusChanged {
        attached: bool,
        path: Option<String>,
        entry_count: Option<usize>,
        message: String,
    },
    AiConfigSaved {
        config: AiConfig,
        sources: AiConfigSources,
    },
    AiConnectionTested(ConnectionTestResult),
    TtsAudioCached {
        path: PathBuf,
        text: String,
        line_idx: Option<usize>,
        play_gen: u64,
    },
    TtsFallbackLocal {
        text: String,
        reason: String,
        line_idx: Option<usize>,
    },
    /// Asynchronous status/catalog/highlight event from the dedicated local TTS worker thread.
    LocalTts(english_audio::TtsWorkerEvent),
    /// Emitted after a corrupt cached TTS file finishes background deletion so the path can be
    /// synthesized cleanly on the next playback click.
    TtsBadCacheCleaned(PathBuf),
    /// Emitted when shadowing acoustic analysis or SQLite insertion fails so the unpersisted
    /// recording WAV is detached from UI state and reclaimed safely if unreferenced.
    ShadowingRecordingCleanup {
        attempt_id: Uuid,
        audio_path: PathBuf,
    },
    MistakeQueueReady {
        cards: Vec<Card>,
    },
    WarmupVoiceTranscribed {
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
    ReviewVoiceTranscribed {
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
    GuidedSpeakingTranscribed {
        unit_id: String,
        transcript: String,
        asr_seq: u64,
    },
    GuidedSpeakingFeedbackReady {
        unit_id: String,
        feedback: SpeakingFeedback,
    },
    // v3 phonetics events
    PhoneticsAudioReady {
        ready: bool,
        notice: Option<String>,
    },
    PhoneticsProgressUpdated {
        progress: Vec<PhonemeProgress>,
        confusion: Option<PhonemeConfusionStat>,
    },
    PhoneticsDiagnosticSaved {
        record: PhoneticsDiagnosticRecord,
    },
    // v4 mistakes & shadowing events
    MistakeCaptured {
        mistake: Mistake,
        listening_line_idx: Option<usize>,
        listening_segment_id: Option<Uuid>,
    },
    MistakeUpdated {
        mistake: Mistake,
        toast: Option<String>,
    },
    MistakePersistenceFailed {
        kind: MistakeFailureKind,
        message: String,
    },
    ShadowingMissedWordsCaptureFinished {
        requested: usize,
        saved_count: usize,
        failed_keys: Vec<String>,
    },
    ShadowingAnalysisReady {
        attempt_id: Uuid,
        ref_analysis: Option<AudioAnalysis>,
        user_analysis: AudioAnalysis,
        comparison: Option<ContourComparison>,
        ref_notice: Option<String>,
    },
    ShadowingTranscribed {
        attempt_id: Uuid,
        transcript: String,
    },
    ShadowingAttemptSaved(ShadowingAttempt),
    AudioInputDevicesLoaded(Vec<english_audio::AudioInputDevice>),
    AudioInputDeviceSaveResult(Result<String, String>),
    QuickDictReady {
        request_seq: u64,
        result: crate::state_quick_dict::QuickDictResult,
    },
    QuickDictFailed {
        request_seq: u64,
        message: String,
    },
    TtsCacheCleared(Result<crate::paths::TtsCacheClearReport, String>),
    AsrCancelled {
        scope: ErrorScope,
        seq: u64,
    },
    ShadowingAsrSoftFallback {
        attempt_id: Uuid,
        seq: u64,
        message: Option<String>,
    },
    ShadowingAsrFailed {
        attempt_id: Uuid,
        seq: u64,
        message: String,
    },
    UserRecordsDeleted(DeletionSummary),
    UserRecordDeleteFailed {
        scope: ErrorScope,
        message: String,
        retryable: bool,
    },
    ZipBackupExported {
        path: PathBuf,
        audio_files: usize,
        external_audio_files: usize,
        skipped_external_audio_files: usize,
        include_external_audio: bool,
    },
    ZipBackupImported {
        report: ImportBackupReport,
        extracted_audio: usize,
        skipped_audio: usize,
        extracted_external_audio: usize,
        skipped_external_audio: usize,
    },
    BackupTransferProgress {
        is_import: bool,
        message: String,
    },
    BackupTransferCancelled {
        is_import: bool,
    },
    AsrInstallProgress {
        percent: f32,
        stage: String,
    },
    AsrInstallFinished {
        ok: bool,
        cancelled: bool,
        message: String,
        bin_path: Option<PathBuf>,
        model_path: Option<PathBuf>,
    },
    HomebrewWhisperDetectFinished {
        bin_path: Option<PathBuf>,
        model_path: Option<PathBuf>,
        message: String,
    },
    WhisperTimeoutSuggestedApplied {
        config: AiConfig,
        sources: AiConfigSources,
        applied: bool,
    },
    StartupRecoveryFinished {
        seq: u64,
        target_paths: AppPaths,
        switched_user_dir: bool,
        result: Result<Box<RecoveredStartup>, String>,
    },
    StartupActionNotice {
        ok: bool,
        message: String,
    },
    ExamWordbookScopeApplied {
        req_seq: u64,
        slug: String,
        result: Result<ExamWordbookScopeAppliedPayload, String>,
    },
    StudyActiveTimeFlushed {
        flushed_deltas: Vec<(String, i64)>,
        new_totals: Vec<(String, i64, i64)>,
        error: Option<String>,
    },
    Roleplay(RoleplayEvent),
    Backup(BackupEvent),
    Wordbook(WordbookEvent),
    Settings(SettingsEvent),
    Curriculum(CurriculumEvent),
    Lexicon(LexiconEvent),
    Error {
        scope: ErrorScope,
        message: String,
        retryable: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorScope {
    Global,
    Ai,
    CustomUnit,
    Listening,
    Speaking,
    Review,
    Vocabulary,
    Reader,
    Stats,
    // v2 scopes
    Onboarding,
    Guided,
    Wordbook,
    Roleplay,
    Tts,
    Settings,
    Export,
    Import,
    AiTest,
}
