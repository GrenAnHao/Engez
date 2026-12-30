use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use english_ai::{AiClient, AiConfig, AiConfigSources};
use english_core::{
    Card, CurriculumUnit, DailyPlan, DialogueSession, ExamWordbookScope, ExamWordbookScopes, Item,
    LearnerProfile, LexiconEntry, Material, Mistake, PhonemeConfusionStat, PhonemeProgress,
    PhoneticsDiagnosticRecord, Review, Segment, ShadowingAttempt, SpeakingSession, StudyActiveDay,
    StudyStats, UnitProgress, UserWordState, Wordbook,
};
use english_storage::{Storage, WordbookProgress};
use uuid::Uuid;

use crate::backup::BackupEvent;
use crate::curriculum::CurriculumEvent;
use crate::lexicon::LexiconEvent;
use crate::mistakes::MistakeEvent;
use crate::paths::AppPaths;
use crate::practice::PracticeEvent;
use crate::review::ReviewEvent;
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
        previous_feedback: Option<crate::mistakes::RemediationFeedback>,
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

/// Top-level asynchronous event envelope converged to 9 domain sub-events plus shell/runtime
/// lifecycle events (`SnapshotLoaded`, `CardsAndStatsRefreshed`, `AsrCancelled`, `Error`,
/// `StartupRecoveryFinished`, `StartupActionNotice`, `StudyActiveTimeFlushed`).
#[derive(Debug, Clone)]
pub enum AppEvent {
    // 9 Domain sub-events
    Review(ReviewEvent),
    Curriculum(CurriculumEvent),
    Mistakes(MistakeEvent),
    Wordbook(WordbookEvent),
    Lexicon(LexiconEvent),
    Roleplay(RoleplayEvent),
    Practice(PracticeEvent),
    Backup(BackupEvent),
    Settings(SettingsEvent),

    // Shell & runtime lifecycle events
    SnapshotLoaded(Box<AppSnapshot>),
    CardsAndStatsRefreshed(Box<CardsAndStatsSnapshot>),
    AsrCancelled {
        scope: ErrorScope,
        seq: u64,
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
    StudyActiveTimeFlushed {
        flushed_deltas: Vec<(String, i64)>,
        new_totals: Vec<(String, i64, i64)>,
        error: Option<String>,
    },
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
