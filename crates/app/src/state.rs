use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use antd_rune::desktop::DesktopLocale;
use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::{
    AiClient, AiConfig, AiConfigSources, SentenceAnalysis, SpeakingFeedback, WordExplanation,
};
use english_audio::{
    HybridAudioPlayer, LocalTtsService, LocalTtsServiceConfig, SpeakOrigin, TtsEngine,
};
use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, DailyPlan, DailyPlanInput, DialogueSession,
    DictationDiff, ExamWordbookScopes, Item, ItemKind, LearnerProfile, LexiconEntry,
    ListeningCardFront, Material, MaterialSourceType, Mistake, MistakeSource, PlacementQuestion,
    Review, RoleplayScenario, Segment, SpeakingSession, StudyStats, UnitProgress, UserWordState,
    WordFamiliarity, Wordbook, build_daily_plan, compare_dictation,
    compute_study_stats_with_boundary, exam_wordbook_scopes_from_raw_strings, infer_card_type,
    parse_subtitles, schedule,
};
use english_storage::{ImportBackupReport, Storage, WordbookProgress, seeds};
use rune::{FakeMicrophone, TextEdit, Tx, Waker};
use uuid::Uuid;

use crate::events::{AppEvent, AppSnapshot, AsyncStatus, ErrorScope, RecoveredStartup};
use crate::paths::{AppPaths, wav_duration_ms};
use crate::review_engine::ActiveRecallState;
use crate::state_mistakes::MistakesUiState;
use crate::state_phonetics::PhoneticsState;
use crate::state_shadowing::ShadowingState;
use crate::state_v2::{
    GradedListeningState, GuidedSessionState, OnboardingState, RoleplayState, SettingsDraft,
    TtsRuntimeState, WordLookupState,
};
use crate::wordbook_study::WordbookStudyState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PracticeTab {
    Phonetics,
    Wordbook,
    GradedReader,
    Listening,
    Speaking,
    MyMaterials,
}

impl PracticeTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Phonetics => "phonetics",
            Self::Wordbook => "wordbook",
            Self::GradedReader => "graded_reader",
            Self::Listening => "listening",
            Self::Speaking => "speaking",
            Self::MyMaterials => "my_materials",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryTab {
    WordStates,
    SavedItems,
    Mistakes,
}

impl LibraryTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::WordStates => "word_states",
            Self::SavedItems => "saved_items",
            Self::Mistakes => "mistakes",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrowthTab {
    Overview,
    Settings,
}

impl GrowthTab {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MyMaterialsTab {
    Reader,
    Listening,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavRoute {
    Onboarding,
    Learn,
    GuidedSession,
    Practice(PracticeTab),
    Library,
    GrowthSettings,
    ReviewQueue,
}

impl NavRoute {
    pub const fn menu_key(self) -> &'static str {
        match self {
            Self::Learn | Self::Onboarding | Self::GuidedSession | Self::ReviewQueue => "learn",
            Self::Practice(_) => "practice",
            Self::Library => "library",
            Self::GrowthSettings => "growth",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Onboarding => "学习画像引导",
            Self::Learn => "学习",
            Self::GuidedSession => "今日引导课",
            Self::Practice(PracticeTab::Phonetics) => "音标与辨音",
            Self::Practice(PracticeTab::Wordbook) => "背词书",
            Self::Practice(PracticeTab::GradedReader) => "分级精读",
            Self::Practice(PracticeTab::Listening) => "阶梯精听",
            Self::Practice(PracticeTab::Speaking) => "情景口语",
            Self::Practice(PracticeTab::MyMaterials) => "我的素材",
            Self::Library => "词库与错题",
            Self::GrowthSettings => "成长与设置",
            Self::ReviewQueue => "复习队列",
        }
    }
}

#[derive(Debug, Clone)]
pub enum AiExplainResult {
    Word {
        word: String,
        context: String,
        data: WordExplanation,
    },
    Sentence {
        sentence: String,
        data: SentenceAnalysis,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentPracticeStatus {
    Unpracticed,
    Passed,
    Failed(DictationDiff),
}

#[derive(Debug, Clone)]
pub struct PendingAiRetry {
    pub is_word: bool,
    pub text: String,
    pub context: String,
}

#[derive(Debug, Clone)]
pub struct PendingSpeakingRetry {
    pub item_id: Option<Uuid>,
    pub target_text: String,
    pub audio_path: PathBuf,
    pub existing_transcript: Option<String>,
}

/// Per-flow transcription slot combining monotonic request sequence and shared cancel flag.
/// Superseding or cancelling a slot never lets a stale request reset newer loading state.
#[derive(Debug, Default)]
pub struct TranscribeSlot {
    pub seq: u64,
    pub cancel: Arc<AtomicBool>,
}

impl TranscribeSlot {
    pub fn begin(&mut self) -> (u64, Arc<AtomicBool>) {
        self.cancel.store(true, Ordering::SeqCst);
        self.seq = self.seq.wrapping_add(1).max(1);
        let flag = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&flag);
        (self.seq, flag)
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_current(&self, seq: u64) -> bool {
        self.seq == seq
    }

    pub fn is_active(&self, seq: u64) -> bool {
        self.seq == seq && !self.cancel.load(Ordering::SeqCst)
    }
}

/// Tracks in-flight online TTS synthesis requests keyed by target cache path, storing the latest
/// `(line_idx, play_gen)` requested while synthesis is running.
pub(crate) type TtsInflightMap = HashMap<PathBuf, (Option<usize>, u64)>;

/// Context of the currently playing cached neural TTS clip so asynchronous `PlayerState::Failed`
/// errors can immediately self-heal (delete the corrupt cache file and fall back to local TTS).
#[derive(Debug, Clone)]
pub(crate) struct ActiveTtsPlayback {
    pub cache_path: PathBuf,
    pub text: String,
    pub line_idx: Option<usize>,
    pub rate: f64,
}

pub struct AppState {
    // Core §8 fields (audio upgraded to HybridAudioPlayer for v2 offline+cached TTS)
    pub storage: Arc<Mutex<Storage>>,
    pub logger: crate::logging::AppLogger,
    pub ai: Arc<AiClient>,
    pub hybrid_audio: Arc<Mutex<HybridAudioPlayer>>,
    pub local_tts: LocalTtsService,
    pub(crate) local_tts_intent_seq: u64,
    pub(crate) local_tts_last_applied_seq: u64,
    pub(crate) local_tts_notice_watermark_seq: u64,
    pub plan: DailyPlan,
    pub current_review: Option<Card>,

    // Async / host / UI infrastructure
    pub runtime: Arc<tokio::runtime::Runtime>,
    pub paths: AppPaths,
    pub event_tx: mpsc::Sender<AppEvent>,
    event_rx: mpsc::Receiver<AppEvent>,
    pub waker: Option<Waker>,
    pub host: Rc<dyn DesktopHost>,
    native_host: Option<Rc<RuneNativeHost<AppState>>>,
    pub store: WidgetStore,
    pub locale: AntLocale,
    pub messages: MessageState,
    pub notifications: NotificationState,
    pub seeded_once: Arc<AtomicBool>,

    // AI config & sources (never stored in SQLite)
    pub ai_config: AiConfig,
    pub ai_config_sources: AiConfigSources,

    // Navigation & shell state
    pub route: NavRoute,
    pub library_tab: LibraryTab,
    pub growth_tab: GrowthTab,
    pub my_materials_tab: MyMaterialsTab,
    pub ai_draft_open: bool,
    pub reader_import_open: bool,
    pub listening_import_open: bool,
    pub speaking_source_open: bool,
    pub speaking_seed_attempted: bool,
    pub last_error: Option<(ErrorScope, String, bool)>,
    pub loading_hint: Option<String>,
    // Startup initialization failure guard (BUG-7): when `Some`, the shell stays on the
    // full-screen fatal startup error view and never uses placeholder storage or runs normal tasks.
    pub fatal_startup_error: Option<String>,
    pub startup_retrying: bool,
    pub startup_recovery_notice: Option<(bool, String)>,
    startup_init_seq: u64,
    runtime_ready: bool,

    // v2 profile & onboarding
    pub profile: LearnerProfile,
    pub onboarding_completed: bool,
    pub v1_upgrade_banner: bool,
    pub initial_route_resolved: bool,
    pub snapshot_seq: u64,
    next_full_refresh_id: u64,
    last_applied_full_refresh_id: u64,
    next_cards_refresh_id: u64,
    last_applied_cards_refresh_id: u64,
    next_mistakes_refresh_id: u64,
    last_applied_mistakes_refresh_id: u64,
    pub profile_updated_seq_ms: i64,
    pub onboarding: OnboardingState,

    // v2 bundled read-only seeds & cached snapshots
    pub placement_bank: Vec<PlacementQuestion>,
    pub builtin_lexicon: Vec<LexiconEntry>,
    pub roleplay_scenarios: Vec<RoleplayScenario>,
    pub wordbooks: Vec<Wordbook>,
    pub exam_wordbook_scopes: ExamWordbookScopes,
    pub(crate) applied_exam_wordbook_scopes: ExamWordbookScopes,
    pub wordbook_scope_applying: bool,
    pub(crate) wordbook_scope_latest_seq: u64,
    pub(crate) wordbook_scope_applied_seq: u64,
    pub(crate) wordbook_scope_latest_seq_by_slug: Arc<Mutex<HashMap<String, u64>>>,
    pub(crate) wordbook_scope_worker_tx:
        Option<tokio::sync::mpsc::UnboundedSender<crate::state_wordbook::ExamWordbookScopeTask>>,
    pub active_wordbook_progress: Option<WordbookProgress>,
    pub active_wordbook_batch: Vec<LexiconEntry>,
    pub curriculum_units: Vec<CurriculumUnit>,
    pub unit_progress: HashMap<String, UnitProgress>,
    pub word_states: HashMap<String, UserWordState>,
    pub resolved_lemmas: HashMap<String, String>,
    pub dialogue_sessions: Vec<DialogueSession>,
    pub ecdict_attached: bool,
    pub ecdict_entry_count: Option<usize>,
    pub ecdict_cancel_flag: Option<Arc<AtomicBool>>,
    pub asr_installing: bool,
    pub asr_install_pct: f32,
    pub asr_install_stage: Option<String>,
    pub asr_install_notice: Option<(bool, String)>,
    pub asr_cancel_flag: Option<Arc<AtomicBool>>,
    pub selected_whisper_model_tier: english_storage::WhisperModelTier,
    pub homebrew_whisper_detecting: bool,
    pub homebrew_whisper_notice: Option<(bool, String)>,
    pub homebrew_whisper_cancel_flag: Option<Arc<AtomicBool>>,
    pub lexicon_count: usize,
    pub asr_speaking: TranscribeSlot,
    pub asr_guided: TranscribeSlot,
    pub asr_review: TranscribeSlot,
    pub asr_roleplay: TranscribeSlot,
    pub asr_shadowing: TranscribeSlot,
    pub tts_cache_clearing: bool,
    pub pending_deletions: usize,

    // v2 Learn roadmap & AI custom lesson generator
    pub roadmap_cefr_filter: Option<CefrLevel>,
    pub custom_unit_prompt_edit: TextEdit,
    pub custom_unit_status: AsyncStatus<CurriculumUnit>,

    // v2 Guided 15-min session
    pub guided: Option<GuidedSessionState>,

    // v2 Graded Reader (LingQ clickable tokens)
    pub graded_reader_unit_id: Option<String>,
    pub graded_reader_show_translation: bool,
    pub reader_lookup_popover: Option<WordLookupState>,
    pub lookup_return_to: Option<(String, String)>,
    pub openai_tts_cooldown_until_ms: i64,

    // v2 Graded Listening & Roleplay
    pub graded_listening: GradedListeningState,
    pub roleplay: RoleplayState,

    // v2 Library & Mistakes filters
    pub word_state_filter: Option<WordFamiliarity>,
    pub word_state_search_edit: TextEdit,
    pub word_state_visible_limit: usize,
    pub show_resolved_mistakes: bool,

    // v2 Settings draft & TTS runtime
    pub settings_draft: SettingsDraft,
    pub tts_state: TtsRuntimeState,

    // v3 Phonetics & minimal pairs
    pub phonetics: PhoneticsState,

    // v4 Mistakes UI & shadowing workbench
    pub mistakes_ui: MistakesUiState,
    pub shadowing: ShadowingState,
    pub shadowing_attempts: Vec<english_core::ShadowingAttempt>,
    pub quick_dict: crate::state_quick_dict::QuickDictState,

    // Cached v1 snapshots (populated asynchronously via spawn_blocking)
    pub materials: Vec<Material>,
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub card_counts_by_item: HashMap<Uuid, usize>,
    pub reviews: Vec<Review>,
    pub mistakes: Vec<Mistake>,
    pub speaking_sessions: Vec<SpeakingSession>,
    pub segments_by_material: HashMap<Uuid, Vec<Segment>>,
    pub(crate) ordered_segments_cache: Arc<[(Uuid, Vec<Segment>)]>,
    pub stats: StudyStats,

    // Reader / Materials state
    pub material_title_edit: TextEdit,
    pub material_paste_edit: TextEdit,
    pub active_material_id: Option<Uuid>,
    pub selected_text: String,
    pub selected_context: String,
    pub selection_popover_open: bool,

    // AI explanation & editable card draft (edit-before-save; never auto-writes)
    pub ai_status: AsyncStatus<AiExplainResult>,
    pub pending_ai_retry: Option<PendingAiRetry>,
    pub draft_front_edit: TextEdit,
    pub draft_back_edit: TextEdit,
    pub draft_translation_edit: TextEdit,
    pub draft_note_edit: TextEdit,
    pub draft_card_type: CardType,
    pub draft_source_material_id: Option<Uuid>,

    // Review Queue state
    pub review_queue: Vec<Card>,
    pub review_rating_pending: HashSet<Uuid>,
    pub(crate) next_recall_session_epoch: u64,
    pub lexicon_lookup_guard: crate::LatestRequestGuard,
    pub tts_play_guard: crate::LatestRequestGuard,
    pub tts_fallback_allowed: bool,
    pub(crate) tts_inflight: Arc<Mutex<TtsInflightMap>>,
    pub(crate) active_tts_playback: Option<ActiveTtsPlayback>,
    pub(crate) tts_bad_cache_pending_delete: HashSet<PathBuf>,
    pub ai_draft_guard: crate::LatestRequestGuard,
    pub wordbook_batch_guard: crate::LatestRequestGuard,
    pub wordbook_latest_req_id: Option<String>,
    pub wordbook_apply_watermark: u64,
    pub wordbook_pending_known: HashSet<String>,
    pub roleplay_session_guard: crate::LatestRequestGuard,
    pub roleplay_turn_guard: crate::LatestRequestGuard,
    pub(crate) standalone_last_rated_card: Option<Uuid>,
    pub review_answer_shown: bool,
    pub review_session_done: usize,
    pub review_dictation_edit: TextEdit,
    pub review_dictation_diff: Option<DictationDiff>,
    pub review_recall: ActiveRecallState,
    pub wordbook_study: WordbookStudyState,
    pub recording_level: f32,
    pub recorder_starting: bool,
    pub audio_input_devices: Vec<english_audio::AudioInputDevice>,
    pub selected_input_device_id: Option<String>,

    // Vocabulary Library state
    pub vocab_kind_filter: Option<ItemKind>,
    pub vocab_tag_edit: TextEdit,
    pub selected_vocab_item_id: Option<Uuid>,
    pub vocab_translation_edit: TextEdit,
    pub vocab_note_edit: TextEdit,
    pub vocab_manual_card_type: CardType,

    // Listening state
    pub listening_material_id: Option<Uuid>,
    pub listening_segments: Vec<Segment>,
    pub listening_active_segment_id: Option<Uuid>,
    pub listening_dictating_segment_id: Option<Uuid>,
    pub listening_dictation_edit: TextEdit,
    pub listening_dictation_last_attempt: HashMap<Uuid, String>,
    pub listening_segment_status: HashMap<Uuid, SegmentPracticeStatus>,
    pub listening_loop: bool,
    pub listening_material_rate: f32,
    pub listening_position_ms: u64,
    pub listening_duration_ms: u64,
    pub listening_is_playing: bool,
    pub listening_import_title_edit: TextEdit,
    pub listening_import_audio_path: Option<PathBuf>,
    pub listening_import_sub_path: Option<PathBuf>,

    // Speaking shadowing & mistake feedback state
    pub speaking_selected_item_id: Option<Uuid>,
    pub speaking_selected_segment_id: Option<Uuid>,
    pub speaking_target_text: String,
    pub speaking_custom_prompt_edit: TextEdit,
    pub speaking_is_recording: bool,
    pub speaking_recording_elapsed_ms: u64,
    pub speaking_last_audio_path: Option<PathBuf>,
    pub speaking_transcript: Option<String>,
    pub speaking_status: AsyncStatus<SpeakingFeedback>,
    pub speaking_create_card_with_mistakes: bool,
    pub pending_speaking_retry: Option<PendingSpeakingRetry>,

    // Review queue speaking card recording state
    pub review_is_recording: bool,
    pub review_recording_elapsed_ms: u64,
    pub review_last_recording_path: Option<PathBuf>,
    pub recording_owner: Option<RecordingOwner>,

    // JSON/ZIP export & restore state
    pub export_status: AsyncStatus<PathBuf>,
    pub import_status: AsyncStatus<ImportBackupReport>,
    pub pending_restore_path: Option<PathBuf>,
    /// Session-only toggle for bundling referenced external audio copies into ZIP backups.
    /// Defaults to `false` on every launch and is never persisted to config.toml or SQLite.
    pub include_external_audio_in_zip: bool,
    pub(crate) backup_cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,

    // Foreground active study time runtime
    pub active_study: crate::state_study_time::ActiveStudyRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingOwner {
    Shadowing,
    SpeakingPractice,
    Roleplay,
    GuidedSpeaking,
    Recall(crate::review::RecallHost),
    ReviewSpeaking,
}

pub(crate) fn format_recording_limit_zh(dur: Duration) -> String {
    let total_secs = dur.as_secs();
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    match (mins, secs) {
        (0, s) => format!("{s} 秒"),
        (m, 0) => format!("{m} 分钟"),
        (m, s) => format!("{m} 分 {s} 秒"),
    }
}

impl AppState {
    pub fn new() -> Self {
        let paths = AppPaths::default_app_dirs();
        let (ai_config, ai_config_sources) = AiConfig::load_with_sources(Some(&paths.config_path));
        let native_host = Rc::new(RuneNativeHost::<AppState>::new());
        let host: Rc<dyn DesktopHost> = native_host.clone();
        Self::build(paths, ai_config, ai_config_sources, host, Some(native_host))
    }

    pub fn new_with_paths(paths: AppPaths, ai_config: AiConfig, host: Rc<dyn DesktopHost>) -> Self {
        let (_, sources) = AiConfig::load_with_sources(Some(&paths.config_path));
        Self::build(paths, ai_config, sources, host, None)
    }

    pub fn new_with_paths_and_sources(
        paths: AppPaths,
        ai_config: AiConfig,
        ai_config_sources: AiConfigSources,
        host: Rc<dyn DesktopHost>,
    ) -> Self {
        Self::build(paths, ai_config, ai_config_sources, host, None)
    }

    pub fn set_tts_engine(&mut self, tts: TtsEngine) {
        self.tts_state.local_tts_available = None;
        self.tts_state.local_tts_voices.clear();
        self.tts_state.local_tts_voices_ready = false;
        self.tts_state.local_tts_is_active = false;
        self.tts_state.active_line_idx = None;
        self.tts_state.active_word = None;
        self.tts_state.active_sentence = None;
        let client = self.local_tts.client();
        let seq = client.replace_engine(tts);
        self.local_tts_intent_seq = self.local_tts_intent_seq.max(seq);
        self.local_tts_notice_watermark_seq = self.local_tts_notice_watermark_seq.max(seq);
        client.refresh_voices(true);
    }

    #[allow(clippy::arc_with_non_send_sync)] // Audio player stays on UI thread; Arc matches shared-handle field layout.
    fn build(
        paths: AppPaths,
        ai_config: AiConfig,
        ai_config_sources: AiConfigSources,
        host: Rc<dyn DesktopHost>,
        native_host: Option<Rc<RuneNativeHost<AppState>>>,
    ) -> Self {
        let logger_handle = crate::logging::AppLogger::open_default(paths.data_dir.join("logs"));
        logger_handle.info(&format!(
            "English Studio starting (version {}, schema v{})",
            env!("CARGO_PKG_VERSION"),
            english_storage::SCHEMA_VERSION
        ));

        let (storage, ai, runtime, runtime_ready, fatal_startup_error) =
            match initialize_startup_resources(&paths, &ai_config, true) {
                Ok((storage, ai, maybe_runtime)) => {
                    let rt = maybe_runtime.unwrap_or_else(|| {
                        tokio::runtime::Builder::new_current_thread()
                            .build()
                            .expect("fallback current-thread runtime allocation failed")
                    });
                    (storage, ai, rt, true, None)
                }
                Err(err_msg) => {
                    logger_handle.error(&format!("fatal startup error: {err_msg}"));
                    let placeholder_storage = Storage::open_in_memory_placeholder(&paths.user_dir)
                        .expect("in-memory sqlite placeholder allocation failed");
                    let disabled_ai = AiClient::disabled(ai_config.clone());
                    let fallback_runtime = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .expect("fallback current-thread runtime allocation failed");
                    (
                        placeholder_storage,
                        disabled_ai,
                        fallback_runtime,
                        false,
                        Some(err_msg),
                    )
                }
            };

        let mut settings_draft = SettingsDraft::from_config(&ai_config);
        settings_draft.apply_api_key_source(&ai_config_sources);
        let (event_tx, event_rx) = mpsc::channel();
        let now_ms = now_utc_ms();
        let placement_bank = seeds::load_builtin_placement_bank().unwrap_or_default();
        let builtin_lexicon = seeds::load_builtin_lexicon().unwrap_or_default();
        let roleplay_scenarios = seeds::load_builtin_scenarios().unwrap_or_default();
        let mut default_profile = LearnerProfile::default();
        if fatal_startup_error.is_none()
            && let Ok(Some(saved_profile)) = storage.get_learner_profile()
        {
            default_profile.day_rollover_hour = saved_profile.effective_day_rollover_hour() as i32;
        }
        let initial_boundary = english_core::DayBoundary::new(
            chrono::Local::now().offset().local_minus_utc(),
            default_profile.effective_day_rollover_hour(),
        );
        let initial_today_key = initial_boundary
            .date_key_from_ms(now_ms)
            .unwrap_or_else(|| {
                initial_boundary
                    .date_or_epoch_from_ms(now_ms)
                    .format("%Y-%m-%d")
                    .to_string()
            });
        let initial_active_ms = if fatal_startup_error.is_none() {
            storage.get_study_active_ms(&initial_today_key).unwrap_or(0)
        } else {
            0
        };
        let active_study = crate::state_study_time::ActiveStudyRuntime::new(
            now_ms,
            initial_today_key,
            initial_active_ms,
        );
        let selected_input_device_id = crate::paths::load_input_device_id(&paths.config_path);
        let initial_exam_scopes =
            exam_wordbook_scopes_from_raw_strings(&english_ai::read_config_string_subtable(
                &paths.config_path,
                "study",
                "exam_wordbook_scope",
            ));
        let mut hybrid_audio = HybridAudioPlayer::new();
        hybrid_audio
            .audio_mut()
            .set_input_device(selected_input_device_id.clone());

        let tx_for_tts = event_tx.clone();
        let local_tts = LocalTtsService::spawn(
            LocalTtsServiceConfig::default(),
            Box::new(TtsEngine::new),
            Arc::new(move |ev| {
                let _ = tx_for_tts.send(AppEvent::LocalTts(ev));
            }),
        );
        if fatal_startup_error.is_none() {
            // Non-blocking startup warm-up of OS voice catalog & availability cache.
            local_tts.client().refresh_voices(false);
        }
        let initial_whisper_tier = english_storage::WhisperModelTier::infer_from_model_path(
            ai_config.whisper_cpp_model.as_deref(),
        );
        Self {
            storage: Arc::new(Mutex::new(storage)),
            logger: logger_handle,
            ai: Arc::new(ai),
            hybrid_audio: Arc::new(Mutex::new(hybrid_audio)),
            local_tts,
            local_tts_intent_seq: 0,
            local_tts_last_applied_seq: 0,
            local_tts_notice_watermark_seq: 0,
            plan: DailyPlan {
                due_cards: Vec::new(),
                new_cards: Vec::new(),
                listening_segments: Vec::new(),
                speaking_prompts: Vec::new(),
            },
            current_review: None,
            runtime: Arc::new(runtime),
            paths,
            event_tx,
            event_rx,
            waker: None,
            host,
            native_host,
            store: WidgetStore::new(),
            locale: {
                let mut dl = DesktopLocale::zh_cn();
                dl.time_bar.zoom_hint = "点击时间轴跳转".to_owned();
                dl.time_bar.no_hotspots = String::new();
                AntLocale::zh_cn().with_ext(dl)
            },
            messages: MessageState::default().with_max_count(3),
            notifications: NotificationState::default(),
            seeded_once: Arc::new(AtomicBool::new(false)),
            ai_config,
            ai_config_sources,
            route: NavRoute::Learn,
            library_tab: LibraryTab::WordStates,
            growth_tab: GrowthTab::Overview,
            my_materials_tab: MyMaterialsTab::Reader,
            ai_draft_open: false,
            reader_import_open: false,
            listening_import_open: false,
            speaking_source_open: false,
            speaking_seed_attempted: false,
            last_error: None,
            loading_hint: None,
            fatal_startup_error,
            startup_retrying: false,
            startup_recovery_notice: None,
            startup_init_seq: 0,
            runtime_ready,
            profile: default_profile,
            onboarding_completed: false,
            v1_upgrade_banner: false,
            initial_route_resolved: false,
            snapshot_seq: 0,
            next_full_refresh_id: 0,
            last_applied_full_refresh_id: 0,
            next_cards_refresh_id: 0,
            last_applied_cards_refresh_id: 0,
            next_mistakes_refresh_id: 0,
            last_applied_mistakes_refresh_id: 0,
            profile_updated_seq_ms: 0,
            onboarding: OnboardingState::default(),
            placement_bank,
            builtin_lexicon,
            roleplay_scenarios,
            wordbooks: Vec::new(),
            exam_wordbook_scopes: initial_exam_scopes.clone(),
            applied_exam_wordbook_scopes: initial_exam_scopes,
            wordbook_scope_applying: false,
            wordbook_scope_latest_seq: 0,
            wordbook_scope_applied_seq: 0,
            wordbook_scope_latest_seq_by_slug: Arc::new(Mutex::new(HashMap::new())),
            wordbook_scope_worker_tx: None,
            active_wordbook_progress: None,
            active_wordbook_batch: Vec::new(),
            curriculum_units: Vec::new(),
            unit_progress: HashMap::new(),
            word_states: HashMap::new(),
            resolved_lemmas: HashMap::new(),
            dialogue_sessions: Vec::new(),
            ecdict_attached: false,
            ecdict_entry_count: None,
            ecdict_cancel_flag: None,
            asr_installing: false,
            asr_install_pct: 0.0,
            asr_install_stage: None,
            asr_install_notice: None,
            asr_cancel_flag: None,
            selected_whisper_model_tier: initial_whisper_tier,
            homebrew_whisper_detecting: false,
            homebrew_whisper_notice: None,
            homebrew_whisper_cancel_flag: None,
            lexicon_count: 0,
            asr_speaking: TranscribeSlot::default(),
            asr_guided: TranscribeSlot::default(),
            asr_review: TranscribeSlot::default(),
            asr_roleplay: TranscribeSlot::default(),
            asr_shadowing: TranscribeSlot::default(),
            tts_cache_clearing: false,
            pending_deletions: 0,
            roadmap_cefr_filter: None,
            custom_unit_prompt_edit: TextEdit::default(),
            custom_unit_status: AsyncStatus::Idle,
            guided: None,
            graded_reader_unit_id: None,
            graded_reader_show_translation: true,
            reader_lookup_popover: None,
            lookup_return_to: None,
            openai_tts_cooldown_until_ms: 0,
            graded_listening: GradedListeningState::default(),
            roleplay: RoleplayState::default(),
            word_state_filter: None,
            word_state_search_edit: TextEdit::default(),
            word_state_visible_limit: 60,
            show_resolved_mistakes: false,
            settings_draft,
            tts_state: TtsRuntimeState::default(),
            phonetics: PhoneticsState::default(),
            mistakes_ui: MistakesUiState::default(),
            shadowing: ShadowingState::default(),
            shadowing_attempts: Vec::new(),
            quick_dict: crate::state_quick_dict::QuickDictState::default(),
            materials: Vec::new(),
            items: Vec::new(),
            cards: Vec::new(),
            card_counts_by_item: HashMap::new(),
            reviews: Vec::new(),
            mistakes: Vec::new(),
            speaking_sessions: Vec::new(),
            segments_by_material: HashMap::new(),
            ordered_segments_cache: Arc::from([]),
            stats: compute_study_stats_with_boundary(
                now_ms,
                &[],
                &[],
                &[],
                &[],
                &HashMap::new(),
                english_core::DayBoundary::UTC,
            ),
            material_title_edit: TextEdit::default(),
            material_paste_edit: TextEdit::default(),
            active_material_id: None,
            selected_text: String::new(),
            selected_context: String::new(),
            selection_popover_open: false,
            ai_status: AsyncStatus::Idle,
            pending_ai_retry: None,
            draft_front_edit: TextEdit::default(),
            draft_back_edit: TextEdit::default(),
            draft_translation_edit: TextEdit::default(),
            draft_note_edit: TextEdit::default(),
            draft_card_type: CardType::Word,
            draft_source_material_id: None,
            review_queue: Vec::new(),
            review_rating_pending: HashSet::new(),
            next_recall_session_epoch: 0,
            lexicon_lookup_guard: crate::LatestRequestGuard::new(),
            tts_play_guard: crate::LatestRequestGuard::new(),
            tts_fallback_allowed: true,
            tts_inflight: Arc::new(Mutex::new(HashMap::new())),
            active_tts_playback: None,
            tts_bad_cache_pending_delete: HashSet::new(),
            ai_draft_guard: crate::LatestRequestGuard::new(),
            wordbook_batch_guard: crate::LatestRequestGuard::new(),
            wordbook_latest_req_id: None,
            wordbook_apply_watermark: 0,
            wordbook_pending_known: HashSet::new(),
            roleplay_session_guard: crate::LatestRequestGuard::new(),
            roleplay_turn_guard: crate::LatestRequestGuard::new(),
            standalone_last_rated_card: None,
            review_answer_shown: false,
            review_session_done: 0,
            review_dictation_edit: TextEdit::default(),
            review_dictation_diff: None,
            vocab_kind_filter: None,
            vocab_tag_edit: TextEdit::default(),
            selected_vocab_item_id: None,
            vocab_translation_edit: TextEdit::default(),
            vocab_note_edit: TextEdit::default(),
            vocab_manual_card_type: CardType::Word,
            listening_material_id: None,
            listening_segments: Vec::new(),
            listening_active_segment_id: None,
            listening_dictating_segment_id: None,
            listening_dictation_edit: TextEdit::default(),
            listening_dictation_last_attempt: HashMap::new(),
            listening_segment_status: HashMap::new(),
            listening_loop: false,
            listening_material_rate: 1.0,
            listening_position_ms: 0,
            listening_duration_ms: 0,
            listening_is_playing: false,
            listening_import_title_edit: TextEdit::default(),
            listening_import_audio_path: None,
            listening_import_sub_path: None,
            speaking_selected_item_id: None,
            speaking_selected_segment_id: None,
            speaking_target_text: String::new(),
            speaking_custom_prompt_edit: TextEdit::default(),
            speaking_is_recording: false,
            speaking_recording_elapsed_ms: 0,
            speaking_last_audio_path: None,
            speaking_transcript: None,
            speaking_status: AsyncStatus::Idle,
            speaking_create_card_with_mistakes: false,
            pending_speaking_retry: None,
            review_is_recording: false,
            review_recording_elapsed_ms: 0,
            review_last_recording_path: None,
            recording_owner: None,
            review_recall: ActiveRecallState::default(),
            wordbook_study: WordbookStudyState::default(),
            recording_level: 0.0,
            recorder_starting: false,
            audio_input_devices: Vec::new(),
            selected_input_device_id,
            export_status: AsyncStatus::Idle,
            import_status: AsyncStatus::Idle,
            pending_restore_path: None,
            include_external_audio_in_zip: false,
            backup_cancel_flag: None,
            active_study,
        }
    }

    pub fn theme(&self) -> AntTheme {
        ConfigProvider::new()
            .primary(hex(0x3B5BDB))
            .density(DensityProfile::Standard)
            .border_radius(10.0)
            .components(|c| {
                c.card_padding_lg = Some(24.0);
                c.menu_item_height = Some(42.0);
                c.table_header_bg = Some(hex(0xF8F9FC));
            })
            .resolve()
    }

    pub fn on_setup(&mut self, waker: Waker) {
        self.waker = Some(waker.clone());
        if let Some(nh) = &self.native_host {
            nh.set_waker(waker.clone());
        }
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_waker(waker.clone());
        }
        self.local_tts.set_waker(waker);
        if self.fatal_startup_error.is_some() {
            return;
        }
        self.start_normal_background_tasks();
    }

    fn start_normal_background_tasks(&mut self) {
        if !self.tts_state.local_tts_voices_ready {
            self.local_tts.client().refresh_voices(false);
        }
        self.refresh_all();
        self.refresh_audio_input_devices();
        self.cleanup_stale_temp_files_in_background();
        self.schedule_orphan_recording_sweep_in_background(
            crate::state_deletion::ORPHAN_SWEEP_STARTUP_DELAY,
            crate::state_deletion::ORPHAN_RECORDING_GRACE_PERIOD,
        );
    }

    pub fn retry_startup(&mut self) {
        self.retry_startup_with_user_dir(None);
    }

    pub fn choose_startup_user_dir(&mut self, tx: &mut Tx) {
        if self.fatal_startup_error.is_none() || self.startup_retrying {
            return;
        }
        let host = Rc::clone(&self.host);
        let opts = FileDialogOptions::new().title("选择其他用户数据目录");
        host.request_folder(
            HostState::Any(self),
            &opts,
            tx,
            Box::new(|state, picked, _| {
                if let Some(st) = state.cast::<AppState>()
                    && let Some(dir) = picked
                {
                    st.retry_startup_with_user_dir(Some(dir));
                }
            }),
        );
    }

    /// Re-attempts database opening/migration, AI client setup, and runtime initialization off
    /// the UI thread (optionally switching `user_dir` for this session). Uses a dedicated OS
    /// thread so recovery works even if the Tokio multi-thread runtime failed on initial startup.
    pub fn retry_startup_with_user_dir(&mut self, new_user_dir: Option<PathBuf>) {
        if self.fatal_startup_error.is_none() || self.startup_retrying {
            return;
        }
        let switched_user_dir = new_user_dir.is_some();
        let target_paths = match new_user_dir {
            Some(dir) => AppPaths::from_roots(self.paths.data_dir.clone(), dir),
            None => self.paths.clone(),
        };
        self.startup_retrying = true;
        self.startup_recovery_notice = None;
        self.startup_init_seq = self.startup_init_seq.saturating_add(1);
        let seq = self.startup_init_seq;
        let need_runtime = !self.runtime_ready;
        let fallback_ai_config = self.ai_config.clone();
        let fallback_ai_sources = self.ai_config_sources.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        let spawn_res = std::thread::Builder::new()
            .name("startup-recovery".to_owned())
            .spawn(move || {
                let (ai_config, ai_config_sources) = if target_paths.config_path.is_file() {
                    AiConfig::load_with_sources(Some(&target_paths.config_path))
                } else {
                    (fallback_ai_config, fallback_ai_sources)
                };
                let result = initialize_startup_resources(&target_paths, &ai_config, need_runtime)
                    .map(|(storage, ai, rt)| {
                        Box::new(RecoveredStartup {
                            storage: Arc::new(Mutex::new(storage)),
                            ai: Arc::new(ai),
                            ai_config,
                            ai_config_sources,
                            runtime: rt.map(Arc::new),
                        })
                    });
                let _ = tx.send(AppEvent::StartupRecoveryFinished {
                    seq,
                    target_paths,
                    switched_user_dir,
                    result,
                });
                if let Some(w) = waker {
                    w();
                }
            });

        if let Err(err) = spawn_res {
            self.startup_retrying = false;
            self.startup_recovery_notice = Some((false, format!("无法启动后台恢复线程：{err}")));
        }
    }

    /// Requests the OS file manager to reveal the local diagnostic logs directory without
    /// blocking the UI thread.
    pub fn open_startup_log_dir(&mut self) {
        let log_dir = self.logger.log_dir().to_path_buf();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let spawn_res = std::thread::Builder::new()
            .name("open-log-dir".to_owned())
            .spawn(move || {
                let (ok, message) = if let Err(err) = std::fs::create_dir_all(&log_dir) {
                    (
                        false,
                        format!(
                            "无法创建或访问日志目录（{err}），请手动访问：{}",
                            log_dir.display()
                        ),
                    )
                } else {
                    let (program, arg) = format_log_dir_open_command(&log_dir);
                    match std::process::Command::new(program).arg(&arg).spawn() {
                        Ok(_) => (
                            true,
                            format!("已请求系统打开日志目录：{}", log_dir.display()),
                        ),
                        Err(err) => (
                            false,
                            format!(
                                "无法自动打开日志目录（{err}），请手动访问：{}",
                                log_dir.display()
                            ),
                        ),
                    }
                };
                let _ = tx.send(AppEvent::StartupActionNotice { ok, message });
                if let Some(w) = waker {
                    w();
                }
            });
        if let Err(err) = spawn_res {
            self.startup_recovery_notice = Some((
                false,
                format!(
                    "无法启动打开日志目录任务（{err}），请手动访问：{}",
                    self.logger.log_dir().display()
                ),
            ));
        }
    }

    /// Removes abandoned app-owned `.tmp` files and `.asr-staging-*` dirs older than 24h in the
    /// background, and enforces the soft TTS cache size budget so interrupted jobs or long-term
    /// TTS cache growth never leak disk space forever. Best-effort; never blocks the UI thread.
    pub fn cleanup_stale_temp_files_in_background(&self) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let paths = self.paths.clone();
        let logger = self.logger.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let stale = paths.cleanup_stale_temp_files(crate::paths::STALE_TEMP_MAX_AGE);
                let tts_pruned =
                    paths.prune_tts_cache_to_budget(crate::paths::TTS_CACHE_MAX_BYTES);
                (stale, tts_pruned)
            })
            .await;
            if let Ok((report, tts_pruned)) = res {
                if report.files_removed > 0
                    || report.dirs_removed > 0
                    || report.migration_backups_removed > 0
                {
                    logger.info(&format!(
                        "startup temp cleanup removed {} stale file(s), {} staging dir(s), and {} old migration backup(s), reclaimed {} bytes",
                        report.files_removed,
                        report.dirs_removed,
                        report.migration_backups_removed,
                        report.bytes_reclaimed
                    ));
                }
                if tts_pruned.removed_files > 0 {
                    logger.info(&format!(
                        "startup TTS cache budget pruned {} oldest file(s), reclaimed {} bytes (skipped={})",
                        tts_pruned.removed_files,
                        tts_pruned.reclaimed_bytes,
                        tts_pruned.skipped_files
                    ));
                }
            }
        });
    }

    pub fn refresh_audio_input_devices(&mut self) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            if let Ok(devices) =
                tokio::task::spawn_blocking(english_audio::list_input_devices).await
            {
                let _ = tx.send(AppEvent::AudioInputDevicesLoaded(devices));
                if let Some(w) = waker {
                    w();
                }
            }
        });
    }

    pub fn select_audio_input_device(&mut self, device_id: Option<String>) {
        let normalized = device_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.selected_input_device_id = normalized.clone();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_input_device(normalized.clone());
        }
        let label = match normalized.as_deref() {
            Some(id) => self
                .audio_input_devices
                .iter()
                .find(|d| d.id() == id)
                .map(|d| format!("已切换麦克风：{}", d.name()))
                .unwrap_or_else(|| "已切换麦克风设备".to_owned()),
            None => "已切换为系统默认麦克风".to_owned(),
        };
        let cfg_path = self.paths.config_path.clone();
        let save_val = normalized;
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                crate::paths::save_input_device_id(&cfg_path, save_val.as_deref())
                    .map(|()| label)
                    .map_err(|e| format!("{e}"))
            })
            .await;
            let payload = match res {
                Ok(result) => result,
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AppEvent::AudioInputDeviceSaveResult(payload));
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn effective_input_device(&self) -> Option<&english_audio::AudioInputDevice> {
        if let Some(sel) = self.selected_input_device_id.as_deref()
            && let Some(found) = self.audio_input_devices.iter().find(|d| d.id() == sel)
        {
            return Some(found);
        }
        self.audio_input_devices
            .iter()
            .find(|d| d.is_default())
            .or_else(|| self.audio_input_devices.first())
    }

    pub fn suggested_physical_input_device(&self) -> Option<&english_audio::AudioInputDevice> {
        let eff = self.effective_input_device()?;
        if !english_audio::is_likely_virtual_microphone(eff.name()) {
            return None;
        }
        self.audio_input_devices
            .iter()
            .find(|d| !english_audio::is_likely_virtual_microphone(d.name()))
    }

    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut dirty = false;
        while let Ok(ev) = self.event_rx.try_recv() {
            self.apply_event(ev);
            dirty = true;
        }
        if self.fatal_startup_error.is_some() {
            dirty |= self.messages.tick(now, tx);
            dirty |= self.notifications.tick(now, tx);
            return dirty;
        }

        let mut media_snapshot: Option<(bool, bool, bool, u64)> = None;
        let mut player_failure: Option<(PathBuf, String)> = None;
        let mut recorder_failure: Option<String> = None;
        let mut recorder_interrupted: Option<(String, english_audio::Result<PathBuf>)> = None;
        let mut recorder_auto_stopped: Option<PathBuf> = None;
        let mut max_recording_duration: Option<Duration> = None;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio_changed = hybrid.tick();
            if audio_changed {
                dirty = true;
            }
            player_failure = hybrid.take_audio_player_failure();
            recorder_failure = hybrid.audio_mut().take_recorder_failure();
            recorder_interrupted = hybrid.audio_mut().take_recorder_interrupted();
            recorder_auto_stopped = hybrid.audio_mut().take_recorder_auto_stopped();
            max_recording_duration = hybrid.audio().max_recording_duration();
            let tts_active = self.tts_state.local_tts_is_active;
            let file_line = hybrid.cached_active_line_idx();
            let audio = hybrid.audio();
            let pos = audio.position_ms();
            let dur = audio.duration_ms();
            let playing = audio.is_playing();
            let recording = audio.is_recording();
            let starting = audio.is_recorder_starting();
            let elapsed = audio.recording_elapsed_ms();
            let level = audio.recording_level();
            if !tts_active {
                if playing {
                    if file_line.is_some() && self.tts_state.active_line_idx != file_line {
                        self.tts_state.active_line_idx = file_line;
                        dirty = true;
                    }
                } else if self.listening_is_playing && self.tts_state.active_line_idx.is_some() {
                    self.tts_state.active_line_idx = None;
                    dirty = true;
                }
            }
            if starting != self.recorder_starting {
                self.recorder_starting = starting;
                dirty = true;
            }
            if recording {
                if (level - self.recording_level).abs() > 0.015 {
                    self.recording_level = level;
                    dirty = true;
                }
            } else if self.recording_level != 0.0 {
                self.recording_level = 0.0;
                dirty = true;
            }
            if pos != self.listening_position_ms
                || dur != self.listening_duration_ms
                || playing != self.listening_is_playing
            {
                self.listening_position_ms = pos;
                self.listening_duration_ms = dur;
                self.listening_is_playing = playing;
                dirty = true;
            }
            match self.recording_owner {
                Some(RecordingOwner::Shadowing) => {
                    if self.speaking_is_recording {
                        self.speaking_is_recording = false;
                        self.speaking_recording_elapsed_ms = 0;
                        dirty = true;
                    }
                }
                Some(RecordingOwner::Recall(crate::review::RecallHost::GuidedWarmup)) => {
                    if let Some(gs) = self.guided.as_mut()
                        && (recording != gs.recall.is_recording
                            || elapsed != gs.recall.recording_elapsed_ms)
                    {
                        gs.recall.is_recording = recording;
                        gs.recall.recording_elapsed_ms = elapsed;
                        dirty = true;
                    }
                }
                Some(
                    RecordingOwner::Recall(crate::review::RecallHost::StandaloneReview)
                    | RecordingOwner::ReviewSpeaking,
                ) => {
                    if recording != self.review_is_recording
                        || elapsed != self.review_recording_elapsed_ms
                    {
                        self.review_is_recording = recording;
                        self.review_recording_elapsed_ms = elapsed;
                        dirty = true;
                    }
                }
                Some(
                    RecordingOwner::SpeakingPractice
                    | RecordingOwner::Roleplay
                    | RecordingOwner::GuidedSpeaking,
                ) => {
                    if recording != self.speaking_is_recording
                        || elapsed != self.speaking_recording_elapsed_ms
                    {
                        self.speaking_is_recording = recording;
                        self.speaking_recording_elapsed_ms = elapsed;
                        dirty = true;
                    }
                }
                None => {
                    if !recording {
                        if self.speaking_is_recording || self.speaking_recording_elapsed_ms != 0 {
                            self.speaking_is_recording = false;
                            self.speaking_recording_elapsed_ms = 0;
                            dirty = true;
                        }
                        if self.review_is_recording || self.review_recording_elapsed_ms != 0 {
                            self.review_is_recording = false;
                            self.review_recording_elapsed_ms = 0;
                            dirty = true;
                        }
                        if let Some(gs) = self.guided.as_mut()
                            && (gs.recall.is_recording || gs.recall.recording_elapsed_ms != 0)
                        {
                            gs.recall.is_recording = false;
                            gs.recall.recording_elapsed_ms = 0;
                            dirty = true;
                        }
                    }
                }
            }
            if playing || recording || tts_active {
                tx.wake_after(Duration::from_millis(50));
            }
            media_snapshot = Some((playing, recording, tts_active, elapsed));
        }
        if let Some((failed_path, err_msg)) = player_failure {
            self.handle_audio_player_failure(failed_path, err_msg);
            dirty = true;
        }
        if let Some(err_msg) = recorder_failure {
            let prev_owner = self.recording_owner.take();
            if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.shadowing.recording_elapsed_ms = 0;
            }
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.review_is_recording = false;
            self.review_recording_elapsed_ms = 0;
            let mut failed_warmup_path = None;
            if let Some(gs) = self.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
                if prev_owner
                    == Some(RecordingOwner::Recall(
                        crate::review::RecallHost::GuidedWarmup,
                    ))
                {
                    failed_warmup_path = gs.recall.voice_audio_path.take();
                }
            }
            self.reclaim_unreferenced_owned_recordings(failed_warmup_path);
            self.recording_level = 0.0;
            self.recorder_starting = false;
            self.messages
                .error(format!("无法启动麦克风录音：{err_msg}"));
            dirty = true;
        } else if let Some((reason, saved_res)) = recorder_interrupted {
            self.recording_owner = None;
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.review_is_recording = false;
            self.review_recording_elapsed_ms = 0;
            if let Some(gs) = self.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
            }
            self.recording_level = 0.0;
            self.recorder_starting = false;
            if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.shadowing.recording_elapsed_ms = 0;
                match saved_res {
                    Ok(saved_path) => {
                        self.finalize_shadowing_recording(saved_path);
                        self.messages
                            .warning(format!("麦克风连接中断，已分析已录片段：{reason}"));
                    }
                    Err(e) => {
                        self.messages
                            .warning(format!("麦克风连接中断：{reason}（{e}）"));
                    }
                }
            } else {
                if let Ok(abandoned_path) = saved_res {
                    self.detach_and_reclaim_abandoned_recording(abandoned_path);
                }
                self.messages.warning(format!("麦克风连接中断：{reason}"));
            }
            dirty = true;
        } else if let Some(saved_path) = recorder_auto_stopped {
            self.handle_recorder_auto_stopped(saved_path, max_recording_duration);
            dirty = true;
        } else if let Some((playing, recording, tts_active, elapsed)) = media_snapshot {
            if self.tick_shadowing_at(now_utc_ms(), playing, recording, tts_active) {
                dirty = true;
            }
            if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording
                && elapsed != self.shadowing.recording_elapsed_ms
            {
                self.shadowing.recording_elapsed_ms = elapsed;
                dirty = true;
            }
            if self.shadowing.phase != crate::state_shadowing::ShadowingPhase::Idle {
                tx.wake_after(Duration::from_millis(50));
            }
        }

        if self.tick_quick_dict_debounce(now_utc_ms(), tx) {
            dirty = true;
        }
        if self.tick_active_study(now_utc_ms(), tx.window_visible(), tx) {
            dirty = true;
        }
        dirty |= self.messages.tick(now, tx);
        dirty |= self.notifications.tick(now, tx);
        dirty
    }

    /// Inserts or updates a keyed toast in-place so rapid actions never stack duplicate banners.
    pub fn toast_keyed(&mut self, key: &str, kind: NoticeKind, content: impl Into<String>) {
        let content_str = content.into();
        if let Some(existing) = self
            .messages
            .items
            .iter_mut()
            .find(|m| m.key.as_deref() == Some(key))
        {
            existing.kind = kind;
            existing.content = content_str;
            existing.duration = MessageState::DEFAULT_DURATION_SECS;
            existing.expires_at = None;
            return;
        }
        self.messages.push(kind, content_str);
        if let Some(last) = self.messages.items.last_mut() {
            last.key = Some(key.to_owned());
        }
    }

    pub(crate) fn allocate_cards_refresh_id(&mut self) -> u64 {
        self.next_cards_refresh_id = self.next_cards_refresh_id.saturating_add(1);
        self.next_cards_refresh_id
    }

    pub(crate) fn allocate_mistakes_refresh_id(&mut self) -> u64 {
        self.next_mistakes_refresh_id = self.next_mistakes_refresh_id.saturating_add(1);
        self.next_mistakes_refresh_id
    }

    fn allocate_full_refresh_id(&mut self) -> u64 {
        self.next_full_refresh_id = self.next_full_refresh_id.saturating_add(1);
        self.next_full_refresh_id
    }

    /// Invariant: `review_queue` never contains cards missing from `self.cards`, and `current_review`
    /// stays consistent with `review_queue` after pruning stale entries.
    fn prune_review_queue_to_existing_cards(&mut self) {
        if self.review_queue.is_empty() {
            if self.current_review.is_some() {
                self.current_review = None;
                self.review_recall.challenge = None;
                self.review_answer_shown = false;
            }
            return;
        }
        let valid_ids: std::collections::HashSet<uuid::Uuid> =
            self.cards.iter().map(|c| c.id).collect();
        self.review_queue.retain(|c| valid_ids.contains(&c.id));
        let current_missing = self
            .current_review
            .as_ref()
            .is_some_and(|cur| !self.review_queue.iter().any(|c| c.id == cur.id));
        if current_missing {
            self.current_review = self.review_queue.first().cloned();
            self.review_answer_shown = false;
            if self.current_review.is_some() {
                self.refresh_review_challenge();
            } else {
                self.review_recall.challenge = None;
            }
        }
    }

    /// Test helper: drains all currently queued async events without needing a `Tx`.
    pub fn drain_events(&mut self) -> usize {
        let mut count = 0;
        while let Ok(ev) = self.event_rx.try_recv() {
            self.apply_event(ev);
            count += 1;
        }
        count
    }

    fn apply_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::SnapshotLoaded(snap) => {
                if snap.refresh_id < self.last_applied_full_refresh_id {
                    // Out-of-order stale snapshot: do not overwrite state, but count delivery for
                    // callers awaiting completion counts (`snapshot_seq`).
                    self.snapshot_seq = self.snapshot_seq.saturating_add(1);
                    return;
                }
                self.last_applied_full_refresh_id = snap.refresh_id;
                self.loading_hint = None;
                self.materials = snap.materials;
                self.items = snap.items;
                self.cards = snap.cards;
                self.card_counts_by_item = snap.card_counts_by_item;
                self.reviews = snap.reviews;
                self.mistakes = snap.mistakes;
                self.speaking_sessions = snap.speaking_sessions;
                self.segments_by_material = snap.segments_by_material;
                self.rebuild_ordered_segments_cache();
                self.plan = snap.plan;
                self.stats = snap.stats;

                // v2 snapshot fields
                self.wordbooks = snap.wordbooks;
                self.active_wordbook_progress = snap.active_wordbook_progress;
                self.active_wordbook_batch = snap.active_wordbook_batch;
                self.curriculum_units = snap.curriculum_units;
                self.unit_progress = snap.unit_progress;
                self.word_states = snap.word_states;
                self.dialogue_sessions = snap.dialogue_sessions;
                self.ecdict_attached = snap.ecdict_attached;
                self.ecdict_entry_count = snap.ecdict_entry_count;
                self.lexicon_count = snap.lexicon_count;
                self.phonetics.progress_by_id = snap.phoneme_progress;
                self.phonetics.confusions = snap.phoneme_confusions;
                self.phonetics.diagnostics = snap.phonetics_diagnostics;
                self.shadowing_attempts = snap.shadowing_attempts.clone();
                self.shadowing.recent_attempts =
                    snap.shadowing_attempts.into_iter().take(12).collect();
                self.active_study.merge_snapshot_days(
                    snap.study_active_days
                        .into_iter()
                        .map(|day| (day.study_day, day.active_ms)),
                );
                if let Some(note) = snap.ecdict_notice {
                    self.settings_draft.ecdict_notice = Some((false, note));
                }

                if let Some(prof) = snap.profile {
                    // A background snapshot may have read learner_profile before newer async profile
                    // saves committed. Never roll back in-memory profile with an older snapshot row.
                    if prof.updated_at >= self.profile_updated_seq_ms
                        && prof.updated_at >= self.profile.updated_at
                    {
                        self.profile_updated_seq_ms =
                            self.profile_updated_seq_ms.max(prof.updated_at);
                        self.onboarding_completed = prof.onboarding_completed;
                        let stage = english_core::StageProfile::for_level(prof.cefr_level);
                        let level_changed = prof.cefr_level != self.profile.cefr_level;
                        let voice_changed = prof.local_tts_voice != self.profile.local_tts_voice;
                        if self.roadmap_cefr_filter.is_none() {
                            self.roadmap_cefr_filter = Some(prof.cefr_level);
                        }
                        let tts_rate = prof.tts_rate.clamp(0.5, 1.5);
                        let material_rate = prof.listening_material_rate.clamp(0.5, 1.5);
                        let tts_rate_changed = (self.profile.tts_rate - tts_rate).abs() > 1e-4;
                        if !self.initial_route_resolved || level_changed {
                            self.graded_reader_show_translation = stage.show_translation_default;
                            self.graded_listening.drill_mode = stage.listening_drill;
                            self.listening_material_rate = material_rate as f32;
                            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                                hybrid.audio_mut().set_rate(material_rate);
                            }
                        }
                        if !self.initial_route_resolved || tts_rate_changed {
                            self.local_tts.client().set_rate(tts_rate);
                        }
                        if !self.initial_route_resolved || voice_changed {
                            self.local_tts
                                .client()
                                .set_voice(prof.local_tts_voice.clone());
                        }
                        self.profile = prof;
                    }
                } else {
                    self.onboarding_completed = false;
                }

                if !self.initial_route_resolved {
                    self.initial_route_resolved = true;
                    if !self.onboarding_completed && self.route == NavRoute::Learn {
                        self.route = NavRoute::Onboarding;
                        self.v1_upgrade_banner = snap.has_v1_history;
                    }
                }

                if self.graded_reader_unit_id.is_none() {
                    self.graded_reader_unit_id = self.recommended_unit().map(|u| u.id.clone());
                }
                if self.graded_listening.unit_id.is_none() {
                    self.graded_listening.unit_id = self.recommended_unit().map(|u| u.id.clone());
                }
                if self.roleplay.active_scenario_id.is_none()
                    && let Some(sc) = self
                        .roleplay_scenarios
                        .iter()
                        .find(|sc| sc.cefr == self.profile.cefr_level)
                        .or_else(|| self.roleplay_scenarios.first())
                {
                    self.roleplay.active_scenario_id = Some(sc.id.clone());
                }

                if self.active_material_id.is_none() {
                    self.active_material_id = self
                        .materials
                        .iter()
                        .find(|m| m.raw_text.is_some())
                        .or_else(|| self.materials.first())
                        .map(|m| m.id);
                }
                if let Some(lid) = self.listening_material_id
                    && let Some(segs) = self.segments_by_material.get(&lid)
                {
                    self.listening_segments = segs.clone();
                }
                if self.speaking_selected_item_id.is_none()
                    && self.speaking_target_text.is_empty()
                    && let Some(first_prompt) = self
                        .items
                        .iter()
                        .find(|i| i.kind == ItemKind::SpeakingPrompt)
                {
                    self.speaking_selected_item_id = Some(first_prompt.id);
                    self.speaking_selected_segment_id = first_prompt.source_segment_id;
                    self.speaking_target_text = first_prompt.text.clone();
                }
                if !self.speaking_seed_attempted
                    && !self
                        .items
                        .iter()
                        .any(|i| i.kind == ItemKind::SpeakingPrompt)
                {
                    self.speaking_seed_attempted = true;
                    self.seed_speaking_prompts();
                }
                self.rebuild_review_queue_if_idle();
                self.sync_wordbook_quiz_for_current();
                self.prune_review_queue_to_existing_cards();
                self.prune_guided_recall_to_existing_cards();
                self.snapshot_seq = self.snapshot_seq.saturating_add(1);
            }
            AppEvent::CardsAndStatsRefreshed(snap) => {
                if snap.refresh_id < self.last_applied_cards_refresh_id {
                    return;
                }
                self.last_applied_cards_refresh_id = snap.refresh_id;
                self.items = snap.items;
                self.cards = snap.cards;
                self.card_counts_by_item = snap.card_counts_by_item;
                self.reviews = snap.reviews;
                self.speaking_sessions = snap.speaking_sessions;
                self.plan = snap.plan;
                // `unresolved_mistakes_by_error_type` is owned by the mistakes pipeline
                // (`MistakesRefreshed` / `SnapshotLoaded`); `snap.stats` was computed from a
                // UI-thread clone of `self.mistakes` that may predate newer mistake refreshes.
                let unresolved_mistakes_by_error_type =
                    std::mem::take(&mut self.stats.unresolved_mistakes_by_error_type);
                self.stats = snap.stats;
                self.stats.unresolved_mistakes_by_error_type = unresolved_mistakes_by_error_type;
                if self.speaking_selected_item_id.is_none()
                    && self.speaking_target_text.is_empty()
                    && let Some(first_prompt) = self
                        .items
                        .iter()
                        .find(|i| i.kind == ItemKind::SpeakingPrompt)
                {
                    self.speaking_selected_item_id = Some(first_prompt.id);
                    self.speaking_selected_segment_id = first_prompt.source_segment_id;
                    self.speaking_target_text = first_prompt.text.clone();
                }
                self.rebuild_review_queue_if_idle();
                self.prune_review_queue_to_existing_cards();
                self.prune_guided_recall_to_existing_cards();
            }
            AppEvent::MistakesRefreshed(snap) => {
                if snap.refresh_id < self.last_applied_mistakes_refresh_id {
                    return;
                }
                self.last_applied_mistakes_refresh_id = snap.refresh_id;
                self.mistakes = snap.mistakes;
                self.stats.unresolved_mistakes_by_error_type =
                    snap.unresolved_mistakes_by_error_type;
            }
            AppEvent::MaterialCreated(mat) => {
                self.loading_hint = None;
                self.active_material_id = Some(mat.id);
                self.reader_import_open = false;
                self.materials.insert(0, mat.clone());
                self.rebuild_ordered_segments_cache();
                self.material_title_edit = TextEdit::default();
                self.material_paste_edit = TextEdit::default();
                self.messages.success(format!("已创建材料：{}", mat.title));
                self.refresh_all();
            }
            AppEvent::SegmentsLoaded {
                material_id,
                segments,
            } => {
                self.segments_by_material
                    .insert(material_id, segments.clone());
                self.rebuild_ordered_segments_cache();
                if self.listening_material_id == Some(material_id) {
                    self.listening_segments = segments;
                }
            }
            AppEvent::AiWordExplained {
                word,
                context,
                result,
                request_seq,
            } => {
                if !self.ai_draft_guard.is_current(request_seq) {
                    return;
                }
                let meanings = result.meanings.join("；");
                let note = format!(
                    "{}{}",
                    result
                        .phonetic
                        .as_deref()
                        .map(|p| format!("{p}\n"))
                        .unwrap_or_default(),
                    if result.collocations.is_empty() {
                        String::new()
                    } else {
                        format!("搭配：{}", result.collocations.join(", "))
                    }
                );
                self.draft_front_edit = TextEdit::new(&word);
                self.draft_back_edit = TextEdit::new(&meanings);
                self.draft_translation_edit = TextEdit::new(&meanings);
                self.draft_note_edit = TextEdit::new(note.trim());
                self.draft_card_type = CardType::Word;
                self.ai_status = AsyncStatus::Ready(AiExplainResult::Word {
                    word,
                    context,
                    data: result,
                });
                self.ai_draft_open = true;
            }
            AppEvent::AiSentenceSplit {
                sentence,
                result,
                request_seq,
            } => {
                if !self.ai_draft_guard.is_current(request_seq) {
                    return;
                }
                let trans = result.translation.clone();
                let clause_summary = result
                    .clauses
                    .iter()
                    .map(|c| format!("[{}] {}", c.role, c.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.draft_front_edit = TextEdit::new(&trans);
                self.draft_back_edit = TextEdit::new(&sentence);
                self.draft_translation_edit = TextEdit::new(&trans);
                self.draft_note_edit = TextEdit::new(&clause_summary);
                self.draft_card_type = CardType::Sentence;
                self.ai_status = AsyncStatus::Ready(AiExplainResult::Sentence {
                    sentence,
                    data: result,
                });
                self.ai_draft_open = true;
            }
            AppEvent::AiDraftRequestFailed {
                request_seq,
                message,
                retryable,
            } => {
                if self.ai_draft_guard.is_current(request_seq) {
                    self.ai_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                    self.logger.error(&format!("AI 解读/拆句失败: {message}"));
                    self.last_error = Some((ErrorScope::Ai, message.clone(), retryable));
                    self.messages.error(message);
                }
            }
            AppEvent::ItemSaved { item: _, message } => {
                self.messages.success(message);
                self.refresh_cards_and_stats();
            }
            AppEvent::CardSaved { item: _, card } => {
                self.ai_draft_guard.invalidate();
                self.ai_draft_open = false;
                self.messages
                    .success(format!("已保存词句并生成 {} 卡片", card.card_type));
                self.refresh_cards_and_stats();
            }
            AppEvent::CardRated {
                card_id,
                next_due_ms: _,
                requeue_card,
                from_review_queue,
                captured_mistake,
            } => {
                self.review_rating_pending.remove(&card_id);
                if from_review_queue && self.review_queue.iter().any(|c| c.id == card_id) {
                    self.review_queue.retain(|c| c.id != card_id);
                    if let Some(card) = requeue_card {
                        self.review_queue.push(card);
                        self.messages.info("已放回本轮队尾，稍后再巩固一次");
                    } else {
                        self.review_session_done = self.review_session_done.saturating_add(1);
                    }
                    self.review_answer_shown = false;
                    self.review_dictation_edit = TextEdit::default();
                    self.review_dictation_diff = None;
                    self.review_is_recording = false;
                    self.review_recording_elapsed_ms = 0;
                    let old_review_rec = self.review_last_recording_path.take();
                    self.current_review = self.review_queue.first().cloned();
                    self.refresh_review_challenge();
                    self.reclaim_unreferenced_owned_recordings(old_review_rec);
                }
                if let Some(mistake) = captured_mistake {
                    self.upsert_cached_mistake(mistake);
                    self.refresh_cards_and_stats_with_mistakes();
                } else {
                    self.refresh_cards_and_stats();
                }
            }
            AppEvent::CardRatingFailed { card_id, message } => {
                self.review_rating_pending.remove(&card_id);
                self.logger
                    .error(&format!("复习评分写库失败 (card={card_id}): {message}"));
                self.messages
                    .error(format!("评分保存失败，本题未提交，请重试：{message}"));
            }
            AppEvent::RatingSettled {
                host,
                card_id,
                session_epoch,
                attempt_id,
                applied_optimistically: _,
                captured_mistake,
                result,
            } => {
                self.apply_recall_rating_settled(
                    host,
                    card_id,
                    session_epoch,
                    attempt_id,
                    captured_mistake,
                    result,
                );
            }
            AppEvent::RecallVoiceTranscribed {
                host,
                session_epoch,
                seq,
                card_id,
                audio_path,
                transcript,
            } => {
                self.apply_recall_voice_transcribed(
                    host,
                    session_epoch,
                    seq,
                    card_id,
                    audio_path,
                    transcript,
                );
            }
            AppEvent::RecallAsrCancelled {
                host,
                session_epoch,
                seq,
            } => {
                self.apply_recall_asr_cancelled(host, session_epoch, seq);
            }
            AppEvent::RecallVoiceTranscribeFailed {
                host,
                session_epoch,
                seq,
                card_id,
                message,
                retryable,
            } => {
                self.apply_recall_voice_failed(
                    host,
                    session_epoch,
                    seq,
                    card_id,
                    message,
                    retryable,
                );
            }
            AppEvent::VocabUpdated {
                item_id,
                translation,
                note,
            } => {
                if let Some(it) = self.items.iter_mut().find(|i| i.id == item_id) {
                    it.translation = translation;
                    it.note = note;
                }
                self.messages.success("已更新词句详情");
            }
            AppEvent::ListeningImported {
                material,
                segments,
                copied_audio: _,
            } => {
                self.loading_hint = None;
                self.listening_import_open = false;
                self.listening_material_id = Some(material.id);
                self.listening_segments = segments.clone();
                self.segments_by_material.insert(material.id, segments);
                self.rebuild_ordered_segments_cache();
                self.listening_import_title_edit = TextEdit::default();
                self.listening_import_audio_path = None;
                self.listening_import_sub_path = None;
                self.listening_active_segment_id = None;
                self.listening_dictating_segment_id = None;
                self.listening_duration_ms = material.duration_ms.unwrap_or(0).max(0) as u64;
                self.messages
                    .success(format!("已导入听力材料：{}", material.title));
                self.refresh_all();
            }
            AppEvent::DictationCardCreated {
                segment_id,
                card: _,
                diff,
            } => {
                self.listening_segment_status
                    .insert(segment_id, SegmentPracticeStatus::Failed(diff));
                self.messages
                    .warning("听写有误，已自动生成 listening 复习卡片");
                self.refresh_cards_and_stats();
            }
            AppEvent::SpeakingPromptsSeeded(count) => {
                if count > 0 {
                    self.messages
                        .success(format!("已加载 {count} 条示例口语话题"));
                } else {
                    self.messages.info("示例口语话题已存在");
                }
                self.refresh_cards_and_stats();
            }
            AppEvent::SpeakingTargetReady(item) => {
                self.speaking_selected_item_id = Some(item.id);
                self.speaking_selected_segment_id = item.source_segment_id;
                self.speaking_target_text = item.text;
                self.speaking_source_open = false;
                self.speaking_custom_prompt_edit = TextEdit::default();
                self.speaking_transcript = None;
                self.speaking_status = AsyncStatus::Idle;
                let old_retry = self.pending_speaking_retry.take().map(|r| r.audio_path);
                let old_audio = self.speaking_last_audio_path.take();
                self.asr_speaking.cancel();
                self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
                self.messages.success("已设置口语目标句");
                self.refresh_cards_and_stats();
            }
            AppEvent::SpeakingTranscribed {
                audio_path: _,
                transcript,
                asr_seq,
            } => {
                if !self.asr_speaking.is_active(asr_seq) {
                    return;
                }
                self.speaking_transcript = Some(transcript.clone());
                if let Some(pending) = &mut self.pending_speaking_retry {
                    pending.existing_transcript = Some(transcript);
                }
                self.speaking_status = AsyncStatus::Loading("正在分析口语表达与语法...".to_owned());
            }
            AppEvent::SpeakingFeedbackReady {
                session,
                feedback,
                asr_seq,
            } => {
                if self.asr_speaking.is_active(asr_seq) {
                    self.speaking_selected_item_id = Some(session.item_id);
                    self.speaking_status = AsyncStatus::Ready(feedback);
                    self.messages.success("口语转写与纠错分析完成");
                }
                self.refresh_cards_and_stats();
            }
            AppEvent::MistakesSaved {
                mistake_count,
                card_created,
            } => {
                let msg = if card_created {
                    format!("已保存 {mistake_count} 条错误记录并生成 speaking 卡片")
                } else {
                    format!("已保存 {mistake_count} 条错误记录到错误本")
                };
                self.messages.success(msg);
                if card_created {
                    // Saving mistakes with a generated speaking card also inserted new Item/Card
                    // rows; refresh cards+stats and mistakes from one consistent snapshot pair.
                    self.refresh_cards_and_stats_with_mistakes();
                } else {
                    self.refresh_mistakes();
                }
            }
            AppEvent::MistakeResolved(_) => {
                self.messages.success("已标记错误为已解决");
                self.refresh_mistakes();
            }
            AppEvent::DataExported(path) => {
                self.backup_cancel_flag = None;
                self.logger
                    .info(&format!("JSON backup exported to {}", path.display()));
                self.export_status = AsyncStatus::Ready(path.clone());
                self.messages
                    .success(format!("数据已导出至 {}", path.display()));
            }
            AppEvent::BackupImported(report) => {
                self.backup_cancel_flag = None;
                let summary = report.summary_zh();
                self.logger
                    .info(&format!("JSON backup imported: {summary}"));
                self.import_status = AsyncStatus::Ready(report);
                self.messages.success(format!("备份恢复完成：{summary}"));
                self.refresh_all();
            }
            AppEvent::ZipBackupExported {
                path,
                audio_files,
                external_audio_files,
                skipped_external_audio_files,
                include_external_audio,
            } => {
                self.backup_cancel_flag = None;
                self.logger.info(&format!(
                    "ZIP backup exported (audio={audio_files}, external_audio={external_audio_files}, skipped_external={skipped_external_audio_files}, include_external={include_external_audio}) to {}",
                    path.display()
                ));
                self.export_status = AsyncStatus::Ready(path);
                let msg = if include_external_audio {
                    if external_audio_files > 0 && skipped_external_audio_files > 0 {
                        format!(
                            "完整 ZIP 备份已导出（含 {audio_files} 个个人音频、{external_audio_files} 个外部音频副本，跳过 {skipped_external_audio_files} 个超预算或不可读外部文件）"
                        )
                    } else if external_audio_files > 0 {
                        format!(
                            "完整 ZIP 备份已导出（含 {audio_files} 个个人音频、{external_audio_files} 个外部音频副本）"
                        )
                    } else if skipped_external_audio_files > 0 {
                        format!(
                            "完整 ZIP 备份已导出（含 {audio_files} 个个人音频，0 个外部音频副本被复制，跳过 {skipped_external_audio_files} 个超预算或不可读外部文件）"
                        )
                    } else {
                        format!(
                            "完整 ZIP 备份已导出（含 {audio_files} 个个人音频，无外部音频副本被复制）"
                        )
                    }
                } else {
                    format!("完整 ZIP 备份已导出（含 {audio_files} 个个人音频文件）")
                };
                self.messages.success(msg);
            }
            AppEvent::ZipBackupImported {
                report,
                extracted_audio,
                skipped_audio,
                extracted_external_audio,
                skipped_external_audio,
            } => {
                self.backup_cancel_flag = None;
                self.logger.info(&format!(
                    "ZIP backup imported: extracted_audio={extracted_audio}, skipped_audio={skipped_audio}, extracted_external_audio={extracted_external_audio}, skipped_external_audio={skipped_external_audio}, records={}",
                    report.summary_zh()
                ));
                self.import_status = AsyncStatus::Ready(report);
                let msg = if extracted_external_audio > 0 || skipped_external_audio > 0 {
                    format!(
                        "ZIP 备份恢复完成：个人音频新增 {extracted_audio} 个、跳过已存在 {skipped_audio} 个；外部音频副本恢复 {extracted_external_audio} 个、复用已存在 {skipped_external_audio} 个；本机较新记录已保留"
                    )
                } else {
                    format!(
                        "ZIP 备份恢复完成：新增 {extracted_audio} 个音频文件、跳过已存在 {skipped_audio} 个；本机较新记录已保留"
                    )
                };
                self.messages.success(msg);
                self.refresh_all();
            }
            AppEvent::BackupTransferProgress { is_import, message } => {
                if is_import {
                    if self.import_status.is_loading() {
                        self.import_status = AsyncStatus::Loading(message);
                    }
                } else if self.export_status.is_loading() {
                    self.export_status = AsyncStatus::Loading(message);
                }
            }
            AppEvent::BackupTransferCancelled { is_import } => {
                self.backup_cancel_flag = None;
                if is_import {
                    self.import_status = AsyncStatus::Idle;
                    self.messages.info("已取消备份恢复");
                } else {
                    self.export_status = AsyncStatus::Idle;
                    self.messages.info("已取消备份导出");
                }
            }
            AppEvent::ProfileSaved {
                profile,
                toast,
                refresh,
            } => {
                // Never overwrite profile fields with a stale save completion (save_learner_profile_opts
                // already mirrored the newest dispatched profile with monotonic `updated_at`).
                if profile.updated_at >= self.profile.updated_at {
                    self.profile_updated_seq_ms =
                        self.profile_updated_seq_ms.max(profile.updated_at);
                    self.onboarding_completed = profile.onboarding_completed;
                    self.v1_upgrade_banner = false;
                    self.roadmap_cefr_filter = Some(profile.cefr_level);
                    self.profile = profile;
                }
                // Keyed toast updates in place (never stacks), and each refresh still runs; snapshot
                // delivery is guarded by its own monotonic refresh_id.
                if let Some(msg) = toast {
                    self.toast_keyed("profile-saved", NoticeKind::Success, msg);
                }
                if refresh {
                    self.refresh_all();
                }
            }
            AppEvent::WordbookBatchLoaded {
                wordbook_id,
                progress,
                batch,
                request_seq,
            } => {
                if (self.wordbook_latest_req_id.is_none()
                    || self.wordbook_latest_req_id.as_deref() == Some(wordbook_id.as_str()))
                    && request_seq >= self.wordbook_apply_watermark
                {
                    self.wordbook_apply_watermark = request_seq;
                    let filtered = batch
                        .into_iter()
                        .filter(|e| !self.wordbook_pending_known.contains(&e.lemma))
                        .collect();
                    self.active_wordbook_progress = Some(progress);
                    self.active_wordbook_batch = filtered;
                    self.sync_wordbook_quiz_for_current();
                }
            }
            AppEvent::WordStateUpdated(state) => {
                let lemma_key = state.lemma.clone();
                self.word_states.insert(lemma_key.clone(), state);
                self.wordbook_pending_known.remove(&lemma_key);
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            AppEvent::WordStateWriteFailed {
                lemma,
                previous,
                message,
            } => {
                match previous {
                    Some(ws) => {
                        self.word_states.insert(lemma.clone(), ws);
                    }
                    None => {
                        self.word_states.remove(&lemma);
                    }
                }
                self.wordbook_pending_known.remove(&lemma);
                self.logger
                    .error(&format!("词态写库失败已回滚 (lemma={lemma}): {message}"));
                self.messages.error(message);
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            AppEvent::WordAddedToReview {
                lemma,
                created_new,
                word_state,
            } => {
                self.word_states
                    .insert(word_state.lemma.clone(), word_state);
                if created_new {
                    self.toast_keyed(
                        "word-review",
                        NoticeKind::Success,
                        format!("已将 \"{lemma}\" 加入 FSRS 复习队列"),
                    );
                } else {
                    self.toast_keyed(
                        "word-review",
                        NoticeKind::Info,
                        format!("\"{lemma}\" 已在复习队列中，未重复创建"),
                    );
                }
                self.refresh_cards_and_stats();
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            AppEvent::UnitKeyVocabEnrolled {
                unit_title,
                created_count,
                existing_count,
                word_states,
            } => {
                for ws in word_states {
                    if let Some(ref mut gs) = self.guided {
                        gs.vocab_marked.insert(ws.lemma.clone(), ws.state);
                    }
                    self.word_states.insert(ws.lemma.clone(), ws);
                }
                if let Some(ref mut gs) = self.guided {
                    gs.words_added_count += created_count;
                }
                let msg = if created_count > 0 && existing_count > 0 {
                    format!(
                        "「{unit_title}」已新增 {created_count} 张核心词组卡片（{existing_count} 张已在队列中）"
                    )
                } else if created_count > 0 {
                    format!("「{unit_title}」已将 {created_count} 个核心词组全部加入 FSRS 复习")
                } else {
                    format!("「{unit_title}」的 {existing_count} 个核心词组均已在复习队列中")
                };
                self.toast_keyed(
                    "unit-vocab-batch",
                    if created_count > 0 {
                        NoticeKind::Success
                    } else {
                        NoticeKind::Info
                    },
                    msg,
                );
                self.refresh_cards_and_stats();
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            AppEvent::LexiconLookupReady {
                surface,
                context,
                line_idx,
                tok_idx,
                entry,
                state,
                request_seq,
            } => {
                let surface_key = surface.trim().to_ascii_lowercase();
                if !surface_key.is_empty() {
                    let resolved_key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| surface_key.clone());
                    self.resolved_lemmas.insert(surface_key, resolved_key);
                }
                if !self.lexicon_lookup_guard.is_current(request_seq) {
                    return;
                }
                let lookup = WordLookupState {
                    surface,
                    context,
                    line_idx,
                    tok_idx,
                    entry,
                    state,
                };
                if self.route == NavRoute::GuidedSession {
                    if let Some(gs) = self.guided.as_mut() {
                        gs.lookup_popover = Some(lookup);
                    }
                } else {
                    self.reader_lookup_popover = Some(lookup);
                }
            }
            AppEvent::UnitProgressSaved(p) => {
                self.merge_unit_progress(p);
            }
            AppEvent::CustomUnitGenerated(unit) => {
                self.custom_unit_status = AsyncStatus::Ready(unit.clone());
                self.custom_unit_prompt_edit = TextEdit::default();
                let title = unit.title.clone();
                self.roadmap_cefr_filter = Some(unit.cefr);
                self.curriculum_units.push(unit);
                self.messages.success(format!("已生成 AI 定制课：{title}"));
            }
            AppEvent::RoleplaySessionStarted {
                session,
                turns,
                request_seq,
            } => {
                if !self.roleplay_session_guard.is_current(request_seq) {
                    return;
                }
                self.roleplay.session = Some(session.clone());
                self.roleplay.turns = turns;
                self.dialogue_sessions.insert(0, session);
            }
            AppEvent::RoleplayReplyReady {
                session_id,
                user_turn,
                assistant_turn,
                reply,
                request_seq,
            } => {
                if self.roleplay.session.as_ref().map(|s| s.id) == Some(session_id)
                    && self.roleplay_turn_guard.is_current(request_seq)
                    && !self.roleplay.turns.iter().any(|t| t.id == user_turn.id)
                {
                    self.roleplay.turns.push(user_turn);
                    self.roleplay.turns.push(assistant_turn);
                    self.roleplay.reply_status = AsyncStatus::Ready(reply);
                }
            }
            AppEvent::RoleplayTranscribed { transcript, seq } => {
                if !self.asr_roleplay.is_current(seq) {
                    return;
                }
                self.roleplay.reply_status = AsyncStatus::Idle;
                self.roleplay.input_edit = TextEdit::new(&transcript);
                self.send_roleplay_turn(transcript);
            }
            AppEvent::RoleplayIssueSaveFailed { key, message } => {
                self.roleplay.saved_issue_keys.remove(&key);
                self.logger
                    .error(&format!("口语问题保存失败已释放重试占位: {message}"));
                self.messages.error(message);
            }
            AppEvent::EcdictDownloadProgress {
                downloaded_bytes,
                total_bytes,
                stage,
            } => {
                self.settings_draft.ecdict_downloading = true;
                self.settings_draft.ecdict_download_stage = Some(stage);
                if let Some(total) = total_bytes
                    && total > 0
                {
                    let pct = ((downloaded_bytes as f64 / total as f64) * 90.0).clamp(0.0, 90.0);
                    self.settings_draft.ecdict_download_pct = pct as f32;
                }
            }
            AppEvent::EcdictStatusChanged {
                attached,
                path,
                entry_count,
                message,
            } => {
                if message.contains("失败") {
                    self.logger.warn(&format!(
                        "ECDICT status (failure) attached={attached}: {message}"
                    ));
                } else {
                    self.logger.info(&format!(
                        "ECDICT status attached={attached} entries={entry_count:?}: {message}"
                    ));
                }
                self.ecdict_cancel_flag = None;
                self.settings_draft.ecdict_downloading = false;
                self.settings_draft.ecdict_download_stage = None;
                self.settings_draft.ecdict_download_pct = if attached { 100.0 } else { 0.0 };
                self.ecdict_attached = attached;
                self.ecdict_entry_count = entry_count;
                self.resolved_lemmas.clear();
                self.profile.external_ecdict_path = path;
                self.settings_draft.ecdict_notice = Some((attached, message.clone()));
                if attached {
                    self.toast_keyed("ecdict-status", NoticeKind::Success, message);
                } else {
                    self.toast_keyed("ecdict-status", NoticeKind::Info, message);
                }
            }
            AppEvent::AiConfigSaved { config, sources } => {
                self.openai_tts_cooldown_until_ms = 0;
                self.tts_state.notice = None;
                let seq = self.local_tts.client().allocate_seq();
                self.local_tts_notice_watermark_seq = self.local_tts_notice_watermark_seq.max(seq);
                self.settings_draft.whisper_timeout_secs_edit =
                    TextEdit::new(config.whisper_timeout_secs.to_string());
                self.settings_draft
                    .mark_ai_config_saved_sync(&config, &sources);
                self.ai_config_sources = sources;
                if let Ok(client) = AiClient::from_config(config.clone()) {
                    self.ai = Arc::new(client);
                }
                self.ai_config = config;
                self.toast_keyed(
                    "ai-config-saved",
                    NoticeKind::Success,
                    "已保存 AI 配置至 config.toml",
                );
            }
            AppEvent::AiConnectionTested(res) => {
                self.settings_draft.test_status = AsyncStatus::Ready(res.clone());
                self.messages
                    .success(format!("连接成功：{}（{} ms）", res.model, res.latency_ms));
            }
            AppEvent::TtsAudioCached {
                path,
                text,
                line_idx,
                play_gen,
            } => {
                self.tts_bad_cache_pending_delete.remove(&path);
                if play_gen != self.tts_play_guard.current() {
                    return;
                }
                self.tts_state.notice = None;
                self.stop_local_tts();
                let rate = self.profile.tts_rate.clamp(0.5, 1.5);
                let play_res = self
                    .hybrid_audio
                    .lock()
                    .map_err(|e| e.to_string())
                    .and_then(|mut hybrid| {
                        hybrid.set_rate(rate);
                        hybrid
                            .play_cached_file_with_line(&path, line_idx)
                            .map_err(|e| e.to_string())
                    });
                match play_res {
                    Ok(_) => {
                        self.active_tts_playback = Some(ActiveTtsPlayback {
                            cache_path: path,
                            text,
                            line_idx,
                            rate,
                        });
                        self.listening_is_playing = true;
                        self.tts_state.active_line_idx = line_idx;
                    }
                    Err(err_msg) => {
                        self.active_tts_playback = Some(ActiveTtsPlayback {
                            cache_path: path.clone(),
                            text,
                            line_idx,
                            rate,
                        });
                        self.handle_audio_player_failure(path, err_msg);
                    }
                }
            }
            AppEvent::TtsBadCacheCleaned(path) => {
                self.tts_bad_cache_pending_delete.remove(&path);
            }
            AppEvent::ShadowingRecordingCleanup {
                attempt_id,
                audio_path,
            } => {
                if self.shadowing.active_attempt_id == Some(attempt_id) {
                    self.shadowing.analysis_loading = false;
                    if self.shadowing.last_user_audio_path.as_ref() == Some(&audio_path) {
                        self.shadowing.last_user_audio_path = None;
                    }
                    self.asr_shadowing.cancel();
                }
                self.reclaim_unreferenced_owned_recordings([audio_path]);
            }
            AppEvent::TtsFallbackLocal {
                text,
                reason,
                line_idx,
            } => {
                self.logger
                    .warn(&format!("TTS fallback to local: {reason}"));
                // Only unrecoverable endpoint/auth errors enter the long cooldown. Transient
                // failures (429/5xx/timeout/network) were already retried automatically inside
                // `AiClient`; keep them out of the cooldown so the next click can try again.
                self.openai_tts_cooldown_until_ms =
                    if reason.contains("（404）") || reason.contains("鉴权失败") {
                        now_utc_ms() + 10 * 60 * 1000
                    } else {
                        0
                    };
                if self.tts_fallback_allowed {
                    let rate = self.profile.tts_rate.clamp(0.5, 1.5);
                    self.tts_state.notice = Some(reason.clone());
                    self.toast_keyed("tts-fallback", NoticeKind::Warning, reason.clone());
                    let _ = self.speak_local_with_origin(
                        &text,
                        rate,
                        line_idx,
                        SpeakOrigin::OnlineFallback {
                            online_reason: reason,
                        },
                    );
                } else {
                    self.tts_state.notice = Some(reason);
                }
            }
            AppEvent::LocalTts(ev) => {
                self.apply_local_tts_worker_event(ev);
            }
            AppEvent::MistakeQueueReady { cards } => {
                self.review_queue = cards;
                self.current_review = self.review_queue.first().cloned();
                self.review_answer_shown = false;
                self.review_session_done = 0;
                self.refresh_review_challenge();
                self.navigate(NavRoute::ReviewQueue);
                self.messages.success("已加载未解决错题专项复习队列");
            }
            AppEvent::WarmupVoiceTranscribed {
                card_id,
                audio_path,
                transcript,
                asr_seq,
            } => {
                let active = self
                    .guided
                    .as_ref()
                    .is_some_and(|gs| gs.recall.voice_slot.is_active(asr_seq));
                if !active {
                    self.reclaim_unreferenced_owned_recordings([audio_path]);
                    return;
                }
                self.apply_warmup_voice_transcript(card_id, audio_path, transcript);
            }
            AppEvent::ReviewVoiceTranscribed {
                card_id,
                audio_path,
                transcript,
                asr_seq,
            } => {
                if !self.asr_review.is_active(asr_seq) {
                    self.reclaim_unreferenced_owned_recordings([audio_path]);
                    return;
                }
                self.apply_review_voice_transcript(card_id, audio_path, transcript);
            }
            AppEvent::GuidedSpeakingTranscribed {
                unit_id,
                transcript,
                asr_seq,
            } => {
                if !self.asr_guided.is_active(asr_seq) {
                    return;
                }
                self.apply_guided_speaking_transcript(unit_id, transcript);
            }
            AppEvent::GuidedSpeakingFeedbackReady { unit_id, feedback } => {
                self.apply_guided_speaking_feedback(unit_id, feedback);
            }
            AppEvent::PhoneticsAudioReady { ready, notice } => {
                // `audio_extract_started` is the in-flight/done guard: keep true on success to
                // avoid repeat extractions, reset to false on failure so entering the phonetics
                // page or tapping a phoneme can retry `ensure_phonetics_audio_extracted`.
                self.phonetics.audio_extract_started = ready;
                self.phonetics.audio_ready = ready;
                self.phonetics.audio_notice = notice;
            }
            AppEvent::PhoneticsProgressUpdated {
                progress,
                confusion,
            } => {
                for p in progress {
                    self.phonetics
                        .progress_by_id
                        .insert(p.phoneme_id.clone(), p);
                }
                if let Some(conf) = confusion {
                    if let Some(existing) = self
                        .phonetics
                        .confusions
                        .iter_mut()
                        .find(|c| c.pair_key == conf.pair_key)
                    {
                        *existing = conf;
                    } else {
                        self.phonetics.confusions.push(conf);
                    }
                    self.phonetics.confusions.sort_by(|a, b| {
                        b.wrong
                            .cmp(&a.wrong)
                            .then_with(|| b.attempts.cmp(&a.attempts))
                            .then_with(|| a.pair_key.cmp(&b.pair_key))
                    });
                }
            }
            AppEvent::PhoneticsDiagnosticSaved { record } => {
                self.phonetics.diagnostics.insert(0, record);
            }
            AppEvent::MistakeCaptured {
                mistake,
                listening_line_idx,
                listening_segment_id,
            } => {
                self.apply_mistake_captured(mistake, listening_line_idx, listening_segment_id);
            }
            AppEvent::MistakeUpdated { mistake, toast } => {
                self.apply_mistake_updated(mistake, toast);
            }
            AppEvent::MistakePersistenceFailed { kind, message } => {
                self.apply_mistake_write_failed(kind, message);
            }
            AppEvent::ShadowingAnalysisReady {
                attempt_id,
                ref_analysis,
                user_analysis,
                comparison,
                ref_notice,
            } => {
                if self.shadowing.active_attempt_id == Some(attempt_id) {
                    self.shadowing.analysis_loading = false;
                    self.shadowing
                        .set_analyses(ref_analysis, Some(user_analysis));
                    self.shadowing.comparison = comparison;
                    self.shadowing.ref_notice = ref_notice;
                }
            }
            AppEvent::ShadowingTranscribed {
                attempt_id,
                transcript,
            } => {
                self.apply_shadowing_transcript(attempt_id, transcript);
            }
            AppEvent::ShadowingAttemptSaved(attempt) => {
                self.shadowing_attempts.insert(0, attempt.clone());
                self.shadowing.recent_attempts.insert(0, attempt);
                self.shadowing.recent_attempts.truncate(12);
            }
            AppEvent::ShadowingMissedWordsCaptureFinished {
                requested,
                saved_count,
                failed_keys,
            } => {
                self.apply_shadowing_missed_words_finished(requested, saved_count, failed_keys);
            }
            AppEvent::TtsCacheCleared(res) => {
                self.on_tts_cache_cleared(res);
            }
            AppEvent::AsrCancelled { scope, seq } => {
                self.apply_asr_cancelled(scope, seq);
            }
            AppEvent::ShadowingAsrSoftFallback {
                attempt_id,
                seq,
                message,
            } => {
                self.apply_shadowing_asr_soft_fallback(attempt_id, seq, message);
            }
            AppEvent::ShadowingAsrFailed {
                attempt_id,
                seq,
                message,
            } => {
                self.apply_shadowing_asr_failed(attempt_id, seq, message);
            }
            AppEvent::UserRecordsDeleted(summary) => {
                self.apply_user_records_deleted(summary);
            }
            AppEvent::UserRecordDeleteFailed {
                scope,
                message,
                retryable,
            } => {
                self.logger.warn(&format!(
                    "User record deletion failed ({scope:?}, retryable={retryable}): {message}"
                ));
                self.apply_user_record_delete_failed(scope, message, retryable);
            }
            AppEvent::QuickDictReady {
                request_seq,
                result,
            } => {
                self.apply_quick_dict_ready(request_seq, result);
            }
            AppEvent::QuickDictFailed {
                request_seq,
                message,
            } => {
                self.apply_quick_dict_failed(request_seq, message);
            }
            AppEvent::AudioInputDevicesLoaded(devices) => {
                self.audio_input_devices = devices;
                if let Some(sel) = self.selected_input_device_id.as_deref()
                    && !self.audio_input_devices.is_empty()
                {
                    let present = self.audio_input_devices.iter().any(|d| d.id() == sel);
                    if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                        hybrid
                            .audio_mut()
                            .set_input_device(present.then(|| sel.to_owned()));
                    }
                }
            }
            AppEvent::AudioInputDeviceSaveResult(result) => match result {
                Ok(label) => {
                    self.toast_keyed("mic-selected", NoticeKind::Success, label);
                }
                Err(e) => {
                    self.logger.error(&format!("保存麦克风配置失败: {e}"));
                    self.messages
                        .error(format!("麦克风已切换，但写入 config.toml 失败：{e}"));
                }
            },
            AppEvent::AsrInstallProgress { percent, stage } => {
                self.asr_installing = true;
                self.asr_install_pct = percent.clamp(0.0, 99.0);
                self.asr_install_stage = Some(stage);
            }
            AppEvent::AsrInstallFinished {
                ok,
                cancelled,
                message,
                bin_path,
                model_path,
            } => {
                self.asr_installing = false;
                self.asr_install_pct = if ok { 100.0 } else { 0.0 };
                self.asr_install_stage = None;
                self.asr_cancel_flag = None;
                self.asr_install_notice = Some((ok, message.clone()));
                if ok {
                    if let Some(model) = model_path {
                        let (cfg, sources) =
                            AiConfig::load_with_sources(Some(&self.paths.config_path));
                        if let Ok(client) = AiClient::from_config(cfg.clone()) {
                            self.ai = Arc::new(client);
                        }
                        let bin_written = bin_path.is_some();
                        if let Some(bin) = bin_path {
                            self.settings_draft.whisper_cpp_bin_edit =
                                TextEdit::new(bin.to_string_lossy().into_owned());
                        }
                        self.settings_draft.whisper_cpp_model_edit =
                            TextEdit::new(model.to_string_lossy().into_owned());
                        let (cur_bin, cur_model) = self.settings_draft.current_whisper_paths();
                        if bin_written {
                            self.settings_draft.whisper_paths_baseline.0 = cur_bin;
                        }
                        self.settings_draft.whisper_paths_baseline.1 = cur_model;
                        self.settings_draft.whisper_paths_dirty =
                            self.settings_draft.current_whisper_paths()
                                != self.settings_draft.whisper_paths_baseline;
                        self.selected_whisper_model_tier =
                            english_storage::WhisperModelTier::infer_from_model_path(Some(&model));
                        self.ai_config = cfg;
                        self.ai_config_sources = sources;
                    }
                    self.logger
                        .info(&format!("Offline ASR install succeeded: {message}"));
                    self.messages.success(message.clone());
                } else if cancelled {
                    self.logger
                        .info(&format!("Offline ASR install cancelled: {message}"));
                    self.messages.warning(message.clone());
                } else {
                    self.logger
                        .warn(&format!("Offline ASR install failed: {message}"));
                    self.messages.error(message.clone());
                }
            }
            AppEvent::HomebrewWhisperDetectFinished {
                bin_path,
                model_path,
                message,
            } => {
                self.homebrew_whisper_detecting = false;
                self.homebrew_whisper_cancel_flag = None;
                let ok = bin_path.is_some();
                self.homebrew_whisper_notice = Some((ok, message.clone()));
                if let Some(bin) = bin_path {
                    let (cfg, sources) = AiConfig::load_with_sources(Some(&self.paths.config_path));
                    if let Ok(client) = AiClient::from_config(cfg.clone()) {
                        self.ai = Arc::new(client);
                    }
                    self.settings_draft.whisper_cpp_bin_edit =
                        TextEdit::new(bin.to_string_lossy().into_owned());
                    let model_written = model_path.is_some();
                    if let Some(model) = model_path {
                        self.settings_draft.whisper_cpp_model_edit =
                            TextEdit::new(model.to_string_lossy().into_owned());
                        self.selected_whisper_model_tier =
                            english_storage::WhisperModelTier::infer_from_model_path(Some(&model));
                    }
                    let (cur_bin, cur_model) = self.settings_draft.current_whisper_paths();
                    self.settings_draft.whisper_paths_baseline.0 = cur_bin;
                    if model_written {
                        self.settings_draft.whisper_paths_baseline.1 = cur_model;
                    }
                    self.settings_draft.whisper_paths_dirty =
                        self.settings_draft.current_whisper_paths()
                            != self.settings_draft.whisper_paths_baseline;
                    self.ai_config = cfg;
                    self.ai_config_sources = sources;
                    self.logger
                        .info(&format!("Homebrew whisper-cli detected: {message}"));
                    self.messages.success(message);
                } else {
                    self.logger
                        .warn(&format!("Homebrew whisper-cli detection missed: {message}"));
                    self.messages.warning(message);
                }
            }
            AppEvent::WhisperTimeoutSuggestedApplied {
                config,
                sources,
                applied,
            } => {
                self.settings_draft.whisper_timeout_secs_edit =
                    TextEdit::new(config.whisper_timeout_secs.to_string());
                self.ai_config_sources = sources;
                if let Ok(client) = AiClient::from_config(config.clone()) {
                    self.ai = Arc::new(client);
                }
                self.ai_config = config;
                if applied {
                    self.toast_keyed(
                        "whisper-timeout-applied",
                        NoticeKind::Success,
                        format!(
                            "已将本地转写超时调整为 {} 秒并写入 config.toml",
                            crate::asr_manager::SMALL_TIER_RECOMMENDED_TIMEOUT_SECS
                        ),
                    );
                } else {
                    self.toast_keyed(
                        "whisper-timeout-applied",
                        NoticeKind::Info,
                        "已保留配置文件中的自定义本地转写超时",
                    );
                }
            }
            AppEvent::StartupRecoveryFinished {
                seq,
                target_paths,
                switched_user_dir,
                result,
            } => {
                if seq != self.startup_init_seq || self.fatal_startup_error.is_none() {
                    return;
                }
                self.startup_retrying = false;
                match result {
                    Ok(recovered) => {
                        let recovered = *recovered;
                        let user_dir_display = target_paths.user_dir.display().to_string();
                        self.paths = target_paths;
                        self.storage = recovered.storage;
                        self.ai = recovered.ai;
                        self.ai_config = recovered.ai_config;
                        self.ai_config_sources = recovered.ai_config_sources;
                        self.selected_whisper_model_tier =
                            english_storage::WhisperModelTier::infer_from_model_path(
                                self.ai_config.whisper_cpp_model.as_deref(),
                            );
                        self.settings_draft = SettingsDraft::from_config(&self.ai_config);
                        self.settings_draft
                            .apply_api_key_source(&self.ai_config_sources);
                        if let Some(rt) = recovered.runtime {
                            self.runtime = rt;
                            self.runtime_ready = true;
                        }
                        self.seeded_once = Arc::new(AtomicBool::new(false));
                        self.initial_route_resolved = false;
                        self.fatal_startup_error = None;
                        self.startup_recovery_notice = None;
                        let rec_now = now_utc_ms();
                        let rec_boundary = self.current_day_boundary();
                        let rec_key = rec_boundary.date_key_from_ms(rec_now).unwrap_or_else(|| {
                            rec_boundary
                                .date_or_epoch_from_ms(rec_now)
                                .format("%Y-%m-%d")
                                .to_string()
                        });
                        self.active_study =
                            crate::state_study_time::ActiveStudyRuntime::new(rec_now, rec_key, 0);
                        self.logger.info(&format!(
                            "startup recovery succeeded (user_dir={user_dir_display}, switched={switched_user_dir})"
                        ));
                        self.messages.success(if switched_user_dir {
                            "已切换到新数据目录（本次会话生效），正在加载学习数据"
                        } else {
                            "本地数据库已恢复，正在加载学习数据"
                        });
                        self.start_normal_background_tasks();
                    }
                    Err(err_msg) => {
                        self.paths = target_paths;
                        self.logger
                            .error(&format!("startup recovery failed: {err_msg}"));
                        self.fatal_startup_error = Some(err_msg);
                        self.startup_recovery_notice = Some((
                            false,
                            "重新初始化失败，请查看上方错误原因或选择其他数据目录。".to_owned(),
                        ));
                    }
                }
            }
            AppEvent::StartupActionNotice { ok, message } => {
                self.startup_recovery_notice = Some((ok, message));
            }
            AppEvent::ExamWordbookScopeApplied {
                req_seq,
                slug,
                result,
            } => {
                self.apply_exam_wordbook_scope_applied(req_seq, slug, result);
            }
            AppEvent::StudyActiveTimeFlushed {
                flushed_deltas,
                new_totals,
                error,
            } => {
                self.apply_study_active_time_flushed(flushed_deltas, new_totals, error);
            }
            AppEvent::Error {
                scope,
                message,
                retryable,
            } => {
                self.logger.error(&format!(
                    "App error ({scope:?}, retryable={retryable}): {message}"
                ));
                self.loading_hint = None;
                self.shadowing.analysis_loading = false;
                if scope == ErrorScope::Guided
                    && let Some(gs) = self.guided.as_mut()
                {
                    if gs.speaking_asr_status.is_loading() {
                        gs.speaking_asr_status = AsyncStatus::Error {
                            message: message.clone(),
                            retryable,
                        };
                    }
                    if gs.speaking_ai_status.is_loading() {
                        gs.speaking_ai_status = AsyncStatus::Error {
                            message: message.clone(),
                            retryable,
                        };
                    }
                }
                if scope == ErrorScope::Review && self.review_recall.voice_status.is_loading() {
                    self.review_recall.voice_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                }
                if scope == ErrorScope::Ai {
                    self.ai_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                    self.custom_unit_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                    if self.route == NavRoute::Practice(PracticeTab::MyMaterials) {
                        self.ai_draft_open = true;
                    }
                } else if scope == ErrorScope::Speaking {
                    self.speaking_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else if scope == ErrorScope::Roleplay {
                    self.roleplay.reply_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else if scope == ErrorScope::Export {
                    self.backup_cancel_flag = None;
                    self.export_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else if scope == ErrorScope::Import {
                    self.backup_cancel_flag = None;
                    self.import_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else if scope == ErrorScope::AiTest {
                    self.settings_draft.test_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                } else if scope == ErrorScope::Settings {
                    // Legacy fallback only; never guess import vs AI-test from import_status.
                    if self.settings_draft.test_status.is_loading() {
                        self.settings_draft.test_status = AsyncStatus::Error {
                            message: message.clone(),
                            retryable,
                        };
                    }
                } else if scope == ErrorScope::Stats {
                    self.export_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                }
                self.last_error = Some((scope, message.clone(), retryable));
                self.messages.error(message);
            }
        }
    }

    pub fn refresh_all(&mut self) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let storage = Arc::clone(&self.storage);
        let seeded_once = Arc::clone(&self.seeded_once);
        let legacy_ecdict_path = self.paths.legacy_ecdict_path();
        let default_ecdict_path = self.paths.default_ecdict_path();
        let tx = self.event_tx.clone();
        let refresh_id = self.allocate_full_refresh_id();
        let waker = self.waker.clone();
        if !self.initial_route_resolved {
            self.loading_hint = Some("正在加载数据...".to_owned());
        }

        let day_boundary = self.current_day_boundary();
        let initial_exam_scopes = self.exam_wordbook_scopes.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<AppSnapshot, String> {
                let mut st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();

                if !seeded_once.swap(true, Ordering::SeqCst) {
                    st.seed_builtin_assets_with_exam_scopes(now_ms, &initial_exam_scopes)
                        .map_err(|e| e.to_string())?;
                }

                let mut profile = st.get_learner_profile().map_err(|e| e.to_string())?;
                let mut ecdict_notice = None;
                if let Some(ref mut p) = profile
                    && let Some(ref dict_path) = p.external_ecdict_path
                    && !st.has_external_ecdict()
                {
                    let candidate = Path::new(dict_path);
                    let resolved = if !candidate.is_file()
                        && candidate == legacy_ecdict_path.as_path()
                        && default_ecdict_path.is_file()
                    {
                        default_ecdict_path.clone()
                    } else {
                        candidate.to_path_buf()
                    };
                    match st.attach_external_ecdict(&resolved) {
                        Ok(()) => {
                            if resolved != candidate {
                                p.external_ecdict_path =
                                    Some(resolved.to_string_lossy().into_owned());
                                p.updated_at = now_ms;
                                let _ = st.upsert_learner_profile(p);
                            }
                        }
                        Err(e) => {
                            ecdict_notice =
                                Some(format!("外接 ECDICT 加载失败（已继续使用内置词典）：{e}"));
                        }
                    }
                }
                let ecdict_attached = st.has_external_ecdict();
                let ecdict_entry_count = st.external_ecdict_count();
                let lexicon_count = st
                    .total_builtin_lexicon_count()
                    .map_err(|e| e.to_string())?;

                let review_window_start = day_boundary
                    .heatmap_window_start_ms(now_ms, crate::refresh::HEATMAP_REVIEW_WEEKS);
                let materials = st.list_materials().map_err(|e| e.to_string())?;
                let items = st.list_items(None, None).map_err(|e| e.to_string())?;
                let cards = st.list_cards().map_err(|e| e.to_string())?;
                let reviews = st
                    .list_reviews_since(review_window_start)
                    .map_err(|e| e.to_string())?;
                let mut review_agg = st
                    .review_stats_aggregate(now_ms, day_boundary)
                    .map_err(|e| e.to_string())?;
                let mistakes = st.list_mistakes().map_err(|e| e.to_string())?;
                let speaking_sessions = st.list_speaking_sessions().map_err(|e| e.to_string())?;
                let has_v1_history = !materials.is_empty()
                    || !cards.is_empty()
                    || !reviews.is_empty()
                    || !review_agg.active_review_dates.is_empty()
                    || !mistakes.is_empty()
                    || items.iter().any(|i| i.kind != ItemKind::SpeakingPrompt);

                let wordbooks = st.list_wordbooks().map_err(|e| e.to_string())?;
                let active_wb_id = profile
                    .as_ref()
                    .and_then(|p| p.active_wordbook_id.clone())
                    .or_else(|| wordbooks.first().map(|w| w.id.clone()));
                let daily_new = profile
                    .as_ref()
                    .map(|p| p.daily_new_words.max(1) as usize)
                    .unwrap_or(15);
                let (active_wordbook_progress, active_wordbook_batch) = match active_wb_id {
                    Some(wb_id) => (
                        st.wordbook_progress(&wb_id).ok(),
                        st.wordbook_next_new_words(&wb_id, daily_new)
                            .unwrap_or_default(),
                    ),
                    None => (None, Vec::new()),
                };

                let curriculum_units = st
                    .list_curriculum_units(None, None)
                    .map_err(|e| e.to_string())?;
                let unit_progress: HashMap<String, UnitProgress> = st
                    .list_unit_progress()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|p| (p.unit_id.clone(), p))
                    .collect();
                let word_states: HashMap<String, UserWordState> = st
                    .list_word_states(None)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|ws| (ws.lemma.clone(), ws))
                    .collect();
                let dialogue_sessions = st.list_dialogue_sessions().map_err(|e| e.to_string())?;
                let phoneme_progress = st
                    .list_phoneme_progress()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|p| (p.phoneme_id.clone(), p))
                    .collect();
                let phoneme_confusions = st.list_phoneme_confusions().map_err(|e| e.to_string())?;
                let phonetics_diagnostics = st
                    .list_phonetics_diagnostics(10)
                    .map_err(|e| e.to_string())?;
                let shadowing_attempts = st
                    .list_all_shadowing_attempts()
                    .map_err(|e| e.to_string())?;
                let study_active_days = st.list_study_active_days().map_err(|e| e.to_string())?;
                let all_segments = st.list_all_segments().map_err(|e| e.to_string())?;
                let due_cards = st.due_cards(now_ms, 50).map_err(|e| e.to_string())?;
                let new_cards = st.new_cards(20).map_err(|e| e.to_string())?;
                drop(st); // release Storage lock before grouping, disk WAV probing, and stats

                let mut card_counts_by_item = HashMap::new();
                for c in &cards {
                    *card_counts_by_item.entry(c.item_id).or_insert(0) += 1;
                }

                let mut grouped_segments: HashMap<Uuid, Vec<Segment>> =
                    HashMap::with_capacity(materials.len());
                for seg in all_segments {
                    grouped_segments
                        .entry(seg.material_id)
                        .or_default()
                        .push(seg);
                }
                let mut segments_by_material = HashMap::with_capacity(materials.len());
                let mut ordered_segs = Vec::new();
                for m in &materials {
                    let segs = grouped_segments.remove(&m.id).unwrap_or_default();
                    if !segs.is_empty() {
                        ordered_segs.push((m.id, segs.clone()));
                    }
                    segments_by_material.insert(m.id, segs);
                }

                let today_start = day_boundary.day_start_ms_for_ts(now_ms);
                let completed_speaking_item_ids_today: HashSet<Uuid> = speaking_sessions
                    .iter()
                    .filter(|s| s.created_at >= today_start)
                    .map(|s| s.item_id)
                    .collect();

                let reviewed_card_ids_today: HashSet<Uuid> = reviews
                    .iter()
                    .filter(|r| r.reviewed_at >= today_start)
                    .map(|r| r.card_id)
                    .collect();
                let completed_segment_ids: HashSet<Uuid> = cards
                    .iter()
                    .filter(|c| {
                        c.card_type == CardType::Listening
                            && reviewed_card_ids_today.contains(&c.id)
                    })
                    .filter_map(|c| ListeningCardFront::from_json(&c.front).ok()?.segment_id)
                    .collect();

                let speaking_prompts: Vec<Item> = items
                    .iter()
                    .filter(|i| i.kind == ItemKind::SpeakingPrompt)
                    .cloned()
                    .collect();

                let plan = build_daily_plan(DailyPlanInput {
                    now_ms,
                    due_cards,
                    new_cards,
                    segments_by_material: ordered_segs,
                    completed_segment_ids,
                    speaking_prompts,
                    completed_speaking_item_ids_today,
                });
                let mut session_durations_ms = HashMap::new();
                for s in &speaking_sessions {
                    if s.created_at >= today_start
                        && let Some(dur) = wav_duration_ms(Path::new(&s.audio_path))
                    {
                        session_durations_ms.insert(s.id, dur);
                    }
                }
                review_agg.unresolved_mistakes_by_error_type =
                    english_core::count_unresolved_mistakes_by_error_type(&mistakes);
                let stats = english_core::compute_study_stats_from_aggregates(
                    now_ms,
                    review_agg,
                    &speaking_sessions,
                    &session_durations_ms,
                    day_boundary,
                );

                Ok(AppSnapshot {
                    refresh_id,
                    materials,
                    items,
                    cards,
                    card_counts_by_item,
                    reviews,
                    mistakes,
                    speaking_sessions,
                    segments_by_material,
                    plan,
                    stats,
                    profile,
                    has_v1_history,
                    wordbooks,
                    active_wordbook_progress,
                    active_wordbook_batch,
                    curriculum_units,
                    unit_progress,
                    word_states,
                    dialogue_sessions,
                    ecdict_attached,
                    ecdict_entry_count,
                    ecdict_notice,
                    lexicon_count,
                    phoneme_progress,
                    phoneme_confusions,
                    phonetics_diagnostics,
                    shadowing_attempts,
                    study_active_days,
                })
            })
            .await;

            match res {
                Ok(Ok(snap)) => {
                    let _ = tx.send(AppEvent::SnapshotLoaded(Box::new(snap)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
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

    pub fn create_text_material(&mut self, title: String, raw_text: String) {
        let title = title.trim().to_owned();
        let raw_text = raw_text.trim().to_owned();
        if raw_text.is_empty() {
            self.last_error = Some((ErrorScope::Reader, "正文内容不能为空".to_owned(), false));
            self.messages.warning("请先输入或粘贴文章正文");
            return;
        }
        let title = if title.is_empty() {
            "未命名文章".to_owned()
        } else {
            title
        };
        let now_ms = now_utc_ms();
        let mat = Material {
            id: Uuid::new_v4(),
            title,
            source_type: MaterialSourceType::Article,
            source_uri: None,
            raw_text: Some(raw_text),
            audio_path: None,
            duration_ms: None,
            created_at: now_ms,
            updated_at: now_ms,
        };
        self.insert_material_async(mat);
    }

    pub fn import_text_file(&mut self, path: &Path) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let path = path.to_path_buf();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Material, String> {
                let raw_text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("读取文件失败 {}: {e}", path.display()))?;
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("导入文章")
                    .to_owned();
                let now_ms = now_utc_ms();
                let mat = Material {
                    id: Uuid::new_v4(),
                    title,
                    source_type: MaterialSourceType::Article,
                    source_uri: Some(path.to_string_lossy().into_owned()),
                    raw_text: Some(raw_text),
                    audio_path: None,
                    duration_ms: None,
                    created_at: now_ms,
                    updated_at: now_ms,
                };
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_material(&mat).map_err(|e| e.to_string())?;
                Ok(mat)
            })
            .await;

            match res {
                Ok(Ok(mat)) => {
                    let _ = tx.send(AppEvent::MaterialCreated(mat));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: e.to_string(),
                        retryable: false,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    fn insert_material_async(&self, mat: Material) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Material, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_material(&mat).map_err(|e| e.to_string())?;
                Ok(mat)
            })
            .await;
            match res {
                Ok(Ok(mat)) => {
                    let _ = tx.send(AppEvent::MaterialCreated(mat));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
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

    pub fn set_reader_selection(&mut self, text: String, context: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            self.selection_popover_open = false;
            return;
        }
        let ctx = if context.trim().is_empty() {
            trimmed.clone()
        } else {
            context.trim().to_owned()
        };
        self.selected_text = trimmed.clone();
        self.selected_context = ctx;
        self.draft_source_material_id = self.active_material_id;
        self.draft_card_type = infer_card_type(&trimmed);
        self.selection_popover_open = true;
    }

    pub fn add_selected_to_vocab(&mut self) {
        let text = self.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let card_type = infer_card_type(&text);
        let kind = match card_type {
            CardType::Word => ItemKind::Word,
            _ => ItemKind::Sentence,
        };
        let item = Item {
            id: Uuid::new_v4(),
            kind,
            text,
            translation: None,
            note: Some(self.selected_context.clone()).filter(|s| !s.is_empty()),
            source_material_id: self.active_material_id,
            source_segment_id: None,
            tags: Some("reader".to_owned()),
            created_at: now_utc_ms(),
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.selection_popover_open = false;

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;
            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::ItemSaved {
                        item,
                        message: "已加入词句库".to_owned(),
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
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

    pub fn prepare_draft_from_selection(&mut self) {
        let text = self.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let ct = infer_card_type(&text);
        self.draft_card_type = ct;
        self.draft_source_material_id = self.active_material_id;
        match ct {
            CardType::Word => {
                self.draft_front_edit = TextEdit::new(&text);
                self.draft_back_edit = TextEdit::default();
            }
            _ => {
                self.draft_front_edit = TextEdit::default();
                self.draft_back_edit = TextEdit::new(&text);
            }
        }
        self.draft_translation_edit = TextEdit::default();
        self.draft_note_edit = TextEdit::new(&self.selected_context);
        self.ai_draft_open = true;
        self.selection_popover_open = false;
    }

    pub fn close_ai_explain_panel(&mut self) {
        self.ai_draft_guard.invalidate();
        self.ai_draft_open = false;
        self.ai_status = AsyncStatus::Idle;
        self.pending_ai_retry = None;
    }

    pub fn request_ai_for_selection(&mut self) {
        let text = self.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let ctx = if self.selected_context.trim().is_empty() {
            text.clone()
        } else {
            self.selected_context.trim().to_owned()
        };
        let is_word = infer_card_type(&text) == CardType::Word;
        self.selection_popover_open = false;
        if is_word {
            self.request_ai_explain_word(text, ctx);
        } else {
            self.request_ai_split_sentence(text);
        }
    }

    pub fn request_ai_explain_word(&mut self, word: String, context: String) {
        self.pending_ai_retry = Some(PendingAiRetry {
            is_word: true,
            text: word.clone(),
            context: context.clone(),
        });
        self.ai_status = AsyncStatus::Loading(format!("正在解释单词 \"{word}\"..."));
        self.ai_draft_open = true;
        let req_seq = self.ai_draft_guard.begin();

        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.explain_word(&word, &context).await {
                Ok(result) => {
                    let _ = tx.send(AppEvent::AiWordExplained {
                        word,
                        context,
                        result,
                        request_seq: req_seq,
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::AiDraftRequestFailed {
                        request_seq: req_seq,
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

    pub fn request_ai_split_sentence(&mut self, sentence: String) {
        self.pending_ai_retry = Some(PendingAiRetry {
            is_word: false,
            text: sentence.clone(),
            context: sentence.clone(),
        });
        self.ai_status = AsyncStatus::Loading("正在拆分句子...".to_owned());
        self.ai_draft_open = true;
        let req_seq = self.ai_draft_guard.begin();

        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.split_sentence(&sentence).await {
                Ok(result) => {
                    let _ = tx.send(AppEvent::AiSentenceSplit {
                        sentence,
                        result,
                        request_seq: req_seq,
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::AiDraftRequestFailed {
                        request_seq: req_seq,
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

    pub fn retry_last_ai(&mut self) {
        if let Some(req) = self.pending_ai_retry.clone() {
            if req.is_word {
                self.request_ai_explain_word(req.text, req.context);
            } else {
                self.request_ai_split_sentence(req.text);
            }
        }
    }

    /// Explicitly persists the user-edited draft as an `Item` and `Card` (edit-before-save).
    pub fn save_draft_as_item_and_card(&mut self) {
        let front = self.draft_front_edit.text.trim().to_owned();
        let back = self.draft_back_edit.text.trim().to_owned();
        let translation = {
            let t = self.draft_translation_edit.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        let note = {
            let n = self.draft_note_edit.text.trim();
            (!n.is_empty()).then(|| n.to_owned())
        };
        let item_text = if !self.selected_text.trim().is_empty() {
            self.selected_text.trim().to_owned()
        } else if !front.is_empty() {
            front.clone()
        } else {
            back.clone()
        };
        if item_text.is_empty() || (front.is_empty() && back.is_empty()) {
            self.messages.warning("请填写卡片正面和背面内容后再保存");
            return;
        }
        let card_type = self.draft_card_type;
        let kind = match card_type {
            CardType::Word => ItemKind::Word,
            CardType::Sentence => ItemKind::Sentence,
            CardType::Listening => ItemKind::ListeningClip,
            CardType::Speaking => ItemKind::SpeakingPrompt,
        };
        let now_ms = now_utc_ms();
        let item = Item {
            id: Uuid::new_v4(),
            kind,
            text: item_text,
            translation,
            note,
            source_material_id: self.draft_source_material_id.or(self.active_material_id),
            source_segment_id: None,
            tags: Some("reader".to_owned()),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type,
            front,
            back,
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
            let res = tokio::task::spawn_blocking(move || -> Result<(Item, Card), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok((item, card))
            })
            .await;
            match res {
                Ok(Ok((item, card))) => {
                    let _ = tx.send(AppEvent::CardSaved { item, card });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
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

    pub fn navigate(&mut self, route: NavRoute) {
        if self.route != route {
            self.asr_shadowing.cancel();
        }
        let warmup_recording = self.guided.as_ref().is_some_and(|g| g.recall.is_recording);
        if self.route != route
            && (self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording
                || self.speaking_is_recording
                || self.review_is_recording
                || warmup_recording
                || self.recording_owner.is_some())
        {
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.audio_mut().cancel_recording();
            }
            let prev_owner = self.recording_owner.take();
            if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.shadowing.recording_elapsed_ms = 0;
            }
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.review_is_recording = false;
            self.review_recording_elapsed_ms = 0;
            let mut aborted_warmup_path = None;
            if let Some(gs) = self.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
                if prev_owner
                    == Some(RecordingOwner::Recall(
                        crate::review::RecallHost::GuidedWarmup,
                    ))
                {
                    aborted_warmup_path = gs.recall.voice_audio_path.take();
                }
            }
            self.reclaim_unreferenced_owned_recordings(aborted_warmup_path);
            self.recording_level = 0.0;
            self.recorder_starting = false;
        }
        self.route = route;
    }

    pub fn start_review_queue(&mut self) {
        self.navigate(NavRoute::ReviewQueue);
        self.review_answer_shown = false;
        self.review_dictation_edit = TextEdit::default();
        self.review_dictation_diff = None;
        self.review_is_recording = false;
        self.review_recording_elapsed_ms = 0;
        let old_review_rec = self.review_last_recording_path.take();
        let old_voice_rec = self.review_recall.voice_audio_path.take();
        self.reclaim_unreferenced_owned_recordings(old_review_rec.into_iter().chain(old_voice_rec));
        self.review_session_done = 0;

        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        for c in self.plan.due_cards.iter().chain(self.plan.new_cards.iter()) {
            if seen.insert(c.id) {
                queue.push(c.clone());
            }
        }
        if queue.is_empty() {
            let now_ms = now_utc_ms();
            for c in &self.cards {
                if (c.due <= now_ms || c.reps == 0) && seen.insert(c.id) {
                    queue.push(c.clone());
                }
            }
        }
        self.review_queue = queue;
        self.current_review = self.review_queue.first().cloned();
        self.refresh_review_challenge();
    }

    fn rebuild_review_queue_if_idle(&mut self) {
        if self.route != NavRoute::ReviewQueue && self.current_review.is_none() {
            let mut seen = HashSet::new();
            let mut queue = Vec::new();
            for c in self.plan.due_cards.iter().chain(self.plan.new_cards.iter()) {
                if seen.insert(c.id) {
                    queue.push(c.clone());
                }
            }
            self.review_queue = queue;
            self.current_review = self.review_queue.first().cloned();
            self.refresh_review_challenge();
        }
    }

    pub fn rate_current_card(&mut self, rating: english_core::Rating) {
        self.stop_review_recording_if_active();
        let Some(card) = self.current_review.clone() else {
            return;
        };
        // Ignore repeat clicks/keys on the same current card while its rating is still pending.
        if self.standalone_last_rated_card == Some(card.id)
            && self.review_rating_pending.contains(&card.id)
        {
            return;
        }
        let now_ms = now_utc_ms();
        let again_mistake = (rating == english_core::Rating::Again).then(|| {
            let (source, error_tag, detail_json, orig, corr) = match card.card_type {
                CardType::Word => {
                    let target = self
                        .review_recall
                        .challenge
                        .as_ref()
                        .map(|c| c.meta.english_target.clone())
                        .unwrap_or_else(|| card.back.clone());
                    let typed = self.review_recall.input_edit.text.trim().to_owned();
                    if self.review_dictation_diff.is_some() && !typed.is_empty() {
                        let pat = english_core::classify_spelling_error(&target, &typed);
                        (
                            MistakeSource::Spelling,
                            pat.tag,
                            Some(pat.detail_json),
                            typed,
                            target,
                        )
                    } else {
                        let meaning = self
                            .review_recall
                            .challenge
                            .as_ref()
                            .map(|c| c.meta.meaning_zh.clone())
                            .filter(|m| !m.trim().is_empty())
                            .unwrap_or_else(|| card.back.clone());
                        (
                            MistakeSource::Vocab,
                            english_core::MistakeErrorTag::VOCAB_MEANING,
                            None,
                            meaning,
                            target,
                        )
                    }
                }
                CardType::Listening => (
                    MistakeSource::Listening,
                    english_core::MistakeErrorTag::LISTENING_UNKNOWN_WORD,
                    None,
                    self.review_recall.input_edit.text.trim().to_owned(),
                    card.back.clone(),
                ),
                CardType::Speaking => (
                    MistakeSource::Speaking,
                    english_core::MistakeErrorTag::SPEAKING_EXPRESSION,
                    None,
                    card.front.clone(),
                    card.back.clone(),
                ),
                CardType::Sentence => (
                    MistakeSource::Grammar,
                    english_core::MistakeErrorTag::GRAMMAR_USAGE,
                    None,
                    card.front.clone(),
                    card.back.clone(),
                ),
            };
            crate::state_mistakes::new_mistake(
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
        });
        let elapsed_ms = (self.review_recall.card_started_at_ms > 0)
            .then(|| (now_ms - self.review_recall.card_started_at_ms).max(0));
        let outcome = match schedule(
            &card,
            rating,
            now_ms,
            self.profile.effective_desired_retention(),
        ) {
            Ok(out) => out,
            Err(e) => {
                self.last_error = Some((ErrorScope::Review, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
        };
        let review = Review {
            id: Uuid::new_v4(),
            card_id: card.id,
            rating,
            reviewed_at: now_ms,
            elapsed_ms,
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        let requeue_card = (rating == english_core::Rating::Again).then(|| {
            let mut updated = card.clone();
            updated.due = outcome.next_due_ms;
            updated.stability = outcome.stability;
            updated.difficulty = outcome.difficulty;
            updated.reps = outcome.reps;
            updated.lapses = outcome.lapses;
            updated.last_review = Some(outcome.last_review);
            updated
        });

        self.review_rating_pending.insert(card.id);
        self.standalone_last_rated_card = Some(card.id);
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(i64, Option<Mistake>, Option<String>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.record_card_review_tx(&outcome, &review)
                        .map_err(|e| e.to_string())?;
                    let mut captured_mistake = None;
                    let mut mistake_err = None;
                    if let Some(ref m) = again_mistake {
                        match st.record_or_bump_mistake(m) {
                            Ok(saved) => captured_mistake = Some(saved),
                            Err(e) => mistake_err = Some(format!("写入错题本失败：{e}")),
                        }
                    }
                    Ok((outcome.next_due_ms, captured_mistake, mistake_err))
                },
            )
            .await;

            match res {
                Ok(Ok((next_due_ms, captured_mistake, mistake_err))) => {
                    if let Some(message) = mistake_err {
                        let _ = tx.send(AppEvent::MistakePersistenceFailed {
                            kind: crate::events::MistakeFailureKind::Capture,
                            message,
                        });
                    }
                    let _ = tx.send(AppEvent::CardRated {
                        card_id: card.id,
                        next_due_ms,
                        requeue_card,
                        from_review_queue: true,
                        captured_mistake,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::CardRatingFailed {
                        card_id: card.id,
                        message,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::CardRatingFailed {
                        card_id: card.id,
                        message: format!("评分后台任务异常：{join_err}"),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn select_vocab_item(&mut self, item_id: Uuid) {
        self.selected_vocab_item_id = Some(item_id);
        if let Some(item) = self.items.iter().find(|i| i.id == item_id) {
            self.vocab_translation_edit =
                TextEdit::new(item.translation.as_deref().unwrap_or_default());
            self.vocab_note_edit = TextEdit::new(item.note.as_deref().unwrap_or_default());
            self.vocab_manual_card_type = match item.kind {
                ItemKind::Word => CardType::Word,
                ItemKind::Sentence => CardType::Sentence,
                ItemKind::ListeningClip => CardType::Listening,
                ItemKind::SpeakingPrompt => CardType::Speaking,
            };
        }
    }

    pub fn save_selected_vocab_annotation(&mut self) {
        let Some(item_id) = self.selected_vocab_item_id else {
            return;
        };
        let translation = {
            let t = self.vocab_translation_edit.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        let note = {
            let n = self.vocab_note_edit.text.trim();
            (!n.is_empty()).then(|| n.to_owned())
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let t_clone = translation.clone();
            let n_clone = note.clone();
            let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.update_item_annotation(item_id, t_clone.as_deref(), n_clone.as_deref())
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    let _ = tx.send(AppEvent::VocabUpdated {
                        item_id,
                        translation,
                        note,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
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

    pub fn create_card_for_selected_vocab(&mut self) {
        let Some(item) = self
            .selected_vocab_item_id
            .and_then(|id| self.items.iter().find(|i| i.id == id))
            .cloned()
        else {
            return;
        };
        let card_type = self.vocab_manual_card_type;
        let now_ms = now_utc_ms();
        let (front, back) = match card_type {
            CardType::Sentence => (
                item.translation
                    .clone()
                    .unwrap_or_else(|| "请回忆英文表达".to_owned()),
                item.text.clone(),
            ),
            _ => (
                item.text.clone(),
                item.translation
                    .clone()
                    .or_else(|| item.note.clone())
                    .unwrap_or_else(|| item.text.clone()),
            ),
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type,
            front,
            back,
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
            let res = tokio::task::spawn_blocking(move || -> Result<(Item, Card), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok((item, card))
            })
            .await;
            match res {
                Ok(Ok((item, card))) => {
                    let _ = tx.send(AppEvent::CardSaved { item, card });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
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

    pub fn filtered_vocab_items(&self) -> Vec<&Item> {
        let needle = self.vocab_tag_edit.text.trim().to_ascii_lowercase();
        self.items
            .iter()
            .filter(|item| {
                let kind_ok = self.vocab_kind_filter.is_none_or(|k| item.kind == k);
                let tag_ok = needle.is_empty()
                    || item
                        .tags
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle));
                kind_ok && tag_ok
            })
            .collect()
    }

    pub fn import_audio_and_subtitles(
        &mut self,
        title: String,
        audio_src: PathBuf,
        subtitle_src: PathBuf,
    ) {
        let storage = Arc::clone(&self.storage);
        let paths = self.paths.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.loading_hint = Some("正在导入音频与字幕...".to_owned());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(Material, Vec<Segment>, PathBuf), String> {
                    let sub_raw = std::fs::read_to_string(&subtitle_src)
                        .map_err(|e| format!("读取字幕失败 {}: {e}", subtitle_src.display()))?;
                    let mat_id = Uuid::new_v4();
                    let segments = parse_subtitles(mat_id, &sub_raw)
                        .map_err(|e| format!("字幕解析失败: {e}"))?;
                    let copied_audio = paths
                        .copy_audio_into_app_dir(&audio_src)
                        .map_err(|e| format!("复制音频失败 {}: {e}", audio_src.display()))?;
                    let duration_ms = segments.last().map(|s| s.end_ms).unwrap_or(0);
                    let final_title = if title.trim().is_empty() {
                        audio_src
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("听力材料")
                            .to_owned()
                    } else {
                        title.trim().to_owned()
                    };
                    let now_ms = now_utc_ms();
                    let mat = Material {
                        id: mat_id,
                        title: final_title,
                        source_type: MaterialSourceType::Audio,
                        source_uri: Some(audio_src.to_string_lossy().into_owned()),
                        raw_text: None,
                        audio_path: Some(copied_audio.to_string_lossy().into_owned()),
                        duration_ms: Some(duration_ms),
                        created_at: now_ms,
                        updated_at: now_ms,
                    };

                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.insert_material(&mat).map_err(|e| e.to_string())?;
                    st.replace_segments(mat_id, &segments)
                        .map_err(|e| e.to_string())?;
                    Ok((mat, segments, copied_audio))
                },
            )
            .await;

            match res {
                Ok(Ok((material, segments, copied_audio))) => {
                    let _ = tx.send(AppEvent::ListeningImported {
                        material,
                        segments,
                        copied_audio,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message: e.to_string(),
                        retryable: false,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn select_listening_material(&mut self, material_id: Uuid) {
        // Never autoplay on selection; playback is strictly user-triggered.
        self.listening_material_id = Some(material_id);
        self.listening_active_segment_id = None;
        self.listening_dictating_segment_id = None;
        self.listening_position_ms = 0;
        self.listening_is_playing = false;
        if let Some(mat) = self.materials.iter().find(|m| m.id == material_id) {
            self.listening_duration_ms = mat.duration_ms.unwrap_or(0).max(0) as u64;
        }
        if let Some(segs) = self.segments_by_material.get(&material_id) {
            self.listening_segments = segs.clone();
        } else {
            self.listening_segments.clear();
            let storage = Arc::clone(&self.storage);
            let tx = self.event_tx.clone();
            let waker = self.waker.clone();
            self.runtime.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.segments_by_material(material_id)
                        .map_err(|e| e.to_string())
                })
                .await;
                if let Ok(Ok(segments)) = res {
                    let _ = tx.send(AppEvent::SegmentsLoaded {
                        material_id,
                        segments,
                    });
                    if let Some(w) = waker {
                        w();
                    }
                }
            });
        }
    }

    pub fn play_listening_segment(&mut self, segment_id: Uuid) {
        let Some(mat_id) = self.listening_material_id else {
            return;
        };
        let Some(mat) = self.materials.iter().find(|m| m.id == mat_id) else {
            return;
        };
        let Some(audio_path) = mat.audio_path.as_deref() else {
            self.messages.warning("当前材料未关联音频文件");
            return;
        };
        let Some(seg) = self
            .listening_segments
            .iter()
            .find(|s| s.id == segment_id)
            .cloned()
        else {
            return;
        };

        self.listening_active_segment_id = Some(segment_id);
        let path = PathBuf::from(audio_path);
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            let need_load = audio.current_path() != Some(path.as_path());
            if need_load && let Err(e) = audio.load_audio(&path) {
                self.last_error = Some((ErrorScope::Listening, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(f64::from(self.listening_material_rate));
            audio.play_segment(
                seg.start_ms.max(0) as u64,
                seg.end_ms.max(0) as u64,
                self.listening_loop,
            );
            self.listening_is_playing = true;
            self.listening_position_ms = seg.start_ms.max(0) as u64;
        }
    }

    pub fn toggle_listening_play_pause(&mut self) {
        let mut started_file = false;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if audio.is_playing() {
                audio.pause();
                self.listening_is_playing = false;
            } else if audio.current_path().is_some() {
                audio.play();
                self.listening_is_playing = true;
                started_file = true;
            }
        }
        if started_file {
            self.stop_local_tts();
        }
    }

    /// Local day boundary for study stats, streak, heatmap, daily goal, and mistake cross-day rules.
    pub fn current_day_boundary(&self) -> english_core::DayBoundary {
        let offset_secs = chrono::Local::now().offset().local_minus_utc();
        english_core::DayBoundary::new(offset_secs, self.profile.effective_day_rollover_hour())
    }

    /// Adjusts listening material playback rate only (never modifies TTS rate).
    pub fn set_listening_material_rate(&mut self, rate: f32) {
        let clamped = rate.clamp(0.5, 1.5);
        self.listening_material_rate = clamped;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_rate(f64::from(clamped));
        }
    }

    pub fn commit_listening_material_rate_preference(&mut self, rate: f32) {
        let rounded = (rate.clamp(0.5, 1.5) * 100.0).round() / 100.0;
        self.set_listening_material_rate(rounded);
        let rounded_f64 = f64::from(rounded);
        if (self.profile.listening_material_rate - rounded_f64).abs() < 1e-4 {
            return;
        }
        let mut prof = self.profile.clone();
        prof.listening_material_rate = rounded_f64;
        prof.updated_at = now_utc_ms();
        self.profile.listening_material_rate = rounded_f64;
        self.save_learner_profile_opts(
            prof,
            false,
            Some(format!("已保存听力材料语速 {:.2}×", rounded_f64)),
            false,
        );
    }

    pub fn set_listening_loop(&mut self, looping: bool) {
        self.listening_loop = looping;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_loop_segment(looping);
        }
    }

    pub fn seek_listening_ms(&mut self, ms: i64) {
        let target = ms.max(0) as u64;
        self.listening_position_ms = target;
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().seek(target);
        }
    }

    pub fn submit_listening_dictation(&mut self, segment_id: Uuid, attempt: String) {
        let Some(mat_id) = self.listening_material_id else {
            return;
        };
        let Some(mat) = self.materials.iter().find(|m| m.id == mat_id).cloned() else {
            return;
        };
        let Some(seg) = self
            .listening_segments
            .iter()
            .find(|s| s.id == segment_id)
            .cloned()
        else {
            return;
        };

        self.listening_dictation_last_attempt
            .insert(segment_id, attempt.clone());
        let diff = compare_dictation(&seg.text, &attempt);
        if diff.passed {
            self.listening_segment_status
                .insert(segment_id, SegmentPracticeStatus::Passed);
            self.messages.success("听写正确！");
            return;
        }

        let audio_path = mat.audio_path.clone().unwrap_or_default();
        let front_json = match (ListeningCardFront {
            material_id: mat.id,
            segment_id: Some(seg.id),
            audio_path,
            start_ms: seg.start_ms.max(0) as u64,
            end_ms: seg.end_ms.max(0) as u64,
        })
        .to_json()
        {
            Ok(j) => j,
            Err(e) => {
                self.messages.error(e.to_string());
                return;
            }
        };

        let now_ms = now_utc_ms();
        let listening_mistake = crate::state_mistakes::new_mistake(
            attempt,
            seg.text.clone(),
            Some("听写错误".to_owned()),
            MistakeSource::Listening,
            Some(mat.id),
            None,
            None,
            None,
            now_ms,
        );
        self.capture_mistake_async(listening_mistake, None, Some(segment_id));

        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::ListeningClip,
            text: seg.text.clone(),
            translation: seg.translation.clone(),
            note: Some(format!("听写缺失: {}", diff.missing_words.join(", "))),
            source_material_id: Some(mat.id),
            source_segment_id: Some(seg.id),
            tags: Some("listening".to_owned()),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Listening,
            front: front_json,
            back: seg.text,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };

        self.listening_segment_status
            .insert(segment_id, SegmentPracticeStatus::Failed(diff.clone()));

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Card, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok(card)
            })
            .await;
            match res {
                Ok(Ok(card)) => {
                    let _ = tx.send(AppEvent::DictationCardCreated {
                        segment_id,
                        card,
                        diff,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Listening,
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

    pub fn play_review_listening_card(&mut self) -> Result<(), String> {
        let Some(card) = self.current_review.as_ref() else {
            return Err("当前无复习卡片".to_owned());
        };
        let fallback_text = card.back.clone();
        if let Ok(slice) = ListeningCardFront::from_json(&card.front)
            && !slice.audio_path.trim().is_empty()
        {
            let path = PathBuf::from(&slice.audio_path);
            if path.is_file() {
                self.stop_local_tts();
                let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
                let audio = hybrid.audio_mut();
                audio.load_audio(&path).map_err(|e| e.to_string())?;
                audio.set_rate(f64::from(self.listening_material_rate));
                audio.play_segment(slice.start_ms, slice.end_ms, false);
                self.listening_is_playing = true;
                return Ok(());
            }
        }
        if fallback_text.trim().is_empty() {
            return Err("该听写卡片缺少可播放的音频或文本".to_owned());
        }
        self.speak_english(&fallback_text);
        Ok(())
    }

    pub fn check_review_dictation(&mut self) {
        let Some(card) = self.current_review.as_ref() else {
            return;
        };
        let diff = compare_dictation(&card.back, &self.review_dictation_edit.text);
        self.review_dictation_diff = Some(diff);
    }

    pub fn seed_speaking_prompts(&mut self) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<usize, String> {
                let raw = include_str!("../../../assets/seed/speaking_prompts.json");
                let entries: Vec<serde_json::Value> =
                    serde_json::from_str(raw).map_err(|e| format!("解析口语种子失败: {e}"))?;
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let mut inserted = 0usize;
                for entry in entries {
                    let Some(text) = entry.get("text").and_then(|v| v.as_str()).map(str::trim)
                    else {
                        continue;
                    };
                    if text.is_empty() {
                        continue;
                    }
                    if st
                        .find_item_by_text(ItemKind::SpeakingPrompt, text)
                        .map_err(|e| e.to_string())?
                        .is_some()
                    {
                        continue;
                    }
                    let translation = entry
                        .get("translation")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let tags = entry
                        .get("tags")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let item = Item {
                        id: Uuid::new_v4(),
                        kind: ItemKind::SpeakingPrompt,
                        text: text.to_owned(),
                        translation,
                        note: None,
                        source_material_id: None,
                        source_segment_id: None,
                        tags,
                        created_at: now_ms,
                    };
                    st.insert_item(&item).map_err(|e| e.to_string())?;
                    inserted += 1;
                }
                Ok(inserted)
            })
            .await;

            match res {
                Ok(Ok(count)) => {
                    let _ = tx.send(AppEvent::SpeakingPromptsSeeded(count));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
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

    pub fn select_speaking_prompt_item(&mut self, item_id: Uuid) {
        // Never autoplay on selection; playback is strictly user-triggered.
        if let Some(item) = self.items.iter().find(|i| i.id == item_id) {
            self.speaking_selected_item_id = Some(item.id);
            self.speaking_selected_segment_id = item.source_segment_id;
            self.speaking_target_text = item.text.clone();
            self.speaking_transcript = None;
            self.speaking_status = AsyncStatus::Idle;
            let old_retry = self.pending_speaking_retry.take().map(|r| r.audio_path);
            let old_audio = self.speaking_last_audio_path.take();
            self.asr_speaking.cancel();
            self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
        }
    }

    pub fn select_speaking_from_segment(&mut self, material_id: Uuid, segment_id: Uuid) {
        let Some(seg) = self
            .segments_by_material
            .get(&material_id)
            .and_then(|segs| segs.iter().find(|s| s.id == segment_id))
            .cloned()
        else {
            self.messages.warning("未找到对应片段");
            return;
        };

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                if let Some(existing) = st
                    .find_item_by_text(ItemKind::SpeakingPrompt, &seg.text)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(existing);
                }
                let item = Item {
                    id: Uuid::new_v4(),
                    kind: ItemKind::SpeakingPrompt,
                    text: seg.text,
                    translation: seg.translation,
                    note: None,
                    source_material_id: Some(material_id),
                    source_segment_id: Some(segment_id),
                    tags: Some("speaking".to_owned()),
                    created_at: now_utc_ms(),
                };
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;

            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::SpeakingTargetReady(item));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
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

    pub fn add_custom_speaking_prompt(&mut self, text: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            self.messages.warning("请先输入口语目标句");
            return;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                if let Some(existing) = st
                    .find_item_by_text(ItemKind::SpeakingPrompt, &trimmed)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(existing);
                }
                let item = Item {
                    id: Uuid::new_v4(),
                    kind: ItemKind::SpeakingPrompt,
                    text: trimmed,
                    translation: None,
                    note: None,
                    source_material_id: None,
                    source_segment_id: None,
                    tags: Some("speaking,custom".to_owned()),
                    created_at: now_utc_ms(),
                };
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;

            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::SpeakingTargetReady(item));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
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

    pub fn play_speaking_demo(&mut self) {
        let seg_audio = self.speaking_selected_segment_id.and_then(|seg_id| {
            self.materials.iter().find_map(|mat| {
                let audio_path = mat.audio_path.as_deref()?;
                let seg = self
                    .segments_by_material
                    .get(&mat.id)?
                    .iter()
                    .find(|s| s.id == seg_id)?;
                Some((
                    PathBuf::from(audio_path),
                    seg.start_ms.max(0) as u64,
                    seg.end_ms.max(0) as u64,
                ))
            })
        });
        if let Some((path, start_ms, end_ms)) = seg_audio {
            self.stop_local_tts();
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                let audio = hybrid.audio_mut();
                if let Err(e) = audio.load_audio(&path) {
                    self.last_error = Some((ErrorScope::Speaking, e.to_string(), false));
                    self.messages.error(e.to_string());
                    return;
                }
                audio.set_rate(f64::from(self.listening_material_rate));
                audio.play_segment(start_ms, end_ms, false);
                self.listening_is_playing = true;
                return;
            }
        }
        let target = self.speaking_target_text.clone();
        self.play_demo_for_text(&target);
    }

    pub fn play_demo_for_text(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.messages.warning("请先选择目标句");
            return;
        }
        self.speak_english(text);
    }

    pub fn play_last_speaking_recording(&mut self) {
        let Some(path) = self.speaking_last_audio_path.clone() else {
            return;
        };
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if let Err(e) = audio.load_audio(&path) {
                self.last_error = Some((ErrorScope::Speaking, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(1.0);
            audio.play();
            self.listening_is_playing = true;
        }
    }

    pub fn start_speaking_recording(&mut self) -> Result<PathBuf, String> {
        self.start_speaking_recording_inner(None)
    }

    pub fn start_speaking_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.start_speaking_recording_inner(Some(mic))
    }

    fn start_speaking_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        if self.speaking_target_text.trim().is_empty() {
            return Err("请先选择或输入口语目标句".to_owned());
        }
        self.paths.ensure_dirs().map_err(|e| e.to_string())?;
        let out = self.paths.next_recording_path();
        let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
        let audio = hybrid.audio_mut();
        let res = match fake {
            Some(mic) => audio.start_recording_with_fake(&out, mic),
            None => audio.start_recording(&out),
        };
        res.map_err(|e| e.to_string())?;
        self.recording_owner = Some(RecordingOwner::SpeakingPractice);
        self.speaking_is_recording = true;
        self.speaking_recording_elapsed_ms = 0;
        let old_audio = self.speaking_last_audio_path.replace(out.clone());
        let old_retry = self.pending_speaking_retry.take().map(|r| r.audio_path);
        self.asr_speaking.cancel();
        self.speaking_transcript = None;
        drop(hybrid);
        self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
        Ok(out)
    }

    pub fn stop_speaking_recording(&mut self) -> Result<PathBuf, String> {
        let path = {
            let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
            hybrid
                .audio_mut()
                .stop_recording()
                .map_err(|e| e.to_string())?
        };
        self.recording_owner = None;
        self.speaking_is_recording = false;
        self.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        self.finish_speaking_recording(path.clone());
        Ok(path)
    }

    fn finish_speaking_recording(&mut self, path: PathBuf) {
        self.speaking_last_audio_path = Some(path.clone());
        let item_id = self.speaking_selected_item_id;
        let target = self.speaking_target_text.clone();
        self.run_speaking_pipeline(item_id, target, path, None);
    }

    pub fn roleplay_toggle_recording(&mut self) {
        if self.speaking_is_recording {
            let stop_res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| h.audio_mut().stop_recording().map_err(|e| e.to_string()));
            self.recording_owner = None;
            self.speaking_is_recording = false;
            self.speaking_recording_elapsed_ms = 0;
            self.recorder_starting = false;
            self.recording_level = 0.0;
            match stop_res {
                Ok(path) => self.finish_roleplay_recording(path, false),
                Err(e) => {
                    self.messages.warning(e);
                }
            }
        } else if let Err(e) = self.paths.ensure_dirs() {
            self.messages.warning(e.to_string());
        } else {
            let out = self.paths.next_recording_path();
            let start_res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| {
                    h.audio_mut()
                        .start_recording(&out)
                        .map_err(|e| e.to_string())
                });
            match start_res {
                Ok(()) => {
                    self.recording_owner = Some(RecordingOwner::Roleplay);
                    self.speaking_is_recording = true;
                    self.speaking_recording_elapsed_ms = 0;
                    self.recording_level = 0.0;
                }
                Err(e) => {
                    self.messages.warning(e);
                }
            }
        }
    }

    pub(crate) fn finish_roleplay_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let old_audio = self.roleplay.last_audio_path.replace(path.clone());
        self.reclaim_unreferenced_owned_recordings(old_audio);
        if self.ai.has_asr_backend() {
            self.transcribe_and_send_roleplay_audio(path);
        } else if !auto_stopped {
            if self.ai.has_api_key() {
                self.messages.info(
                    "录音完成，可回放自查或文字发送（当前接口不支持远端 Whisper，配置本地 whisper.cpp 后可自动转写）",
                );
            } else {
                self.messages.success("离线录音完成，可点击回放自查");
            }
        }
    }

    pub(crate) fn handle_recorder_auto_stopped(
        &mut self,
        saved_path: PathBuf,
        max_duration: Option<Duration>,
    ) {
        let kind = self.recording_owner.take().or_else(|| {
            if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                Some(RecordingOwner::Shadowing)
            } else {
                None
            }
        });
        self.speaking_is_recording = false;
        self.speaking_recording_elapsed_ms = 0;
        self.review_is_recording = false;
        self.review_recording_elapsed_ms = 0;
        if let Some(gs) = self.guided.as_mut() {
            gs.recall.is_recording = false;
            gs.recall.recording_elapsed_ms = 0;
        }
        self.recording_level = 0.0;
        self.recorder_starting = false;
        if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
            self.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
            self.shadowing.recording_elapsed_ms = 0;
        }

        let limit_label = format_recording_limit_zh(
            max_duration.unwrap_or(english_audio::DEFAULT_MAX_RECORDING_DURATION),
        );
        match kind {
            Some(RecordingOwner::Shadowing) => {
                self.finalize_shadowing_recording(saved_path);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并开始声学分析"
                ));
            }
            Some(RecordingOwner::SpeakingPractice) => {
                self.finish_speaking_recording(saved_path);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并提交转写与分析"
                ));
            }
            Some(RecordingOwner::Roleplay) => {
                self.finish_roleplay_recording(saved_path, true);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
            Some(RecordingOwner::GuidedSpeaking) => {
                self.finish_guided_speaking_recording(saved_path, true);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
            Some(RecordingOwner::Recall(crate::review::RecallHost::GuidedWarmup)) => {
                self.finish_guided_warmup_recording(saved_path, true);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
            Some(RecordingOwner::Recall(crate::review::RecallHost::StandaloneReview)) => {
                self.finish_review_voice_recording(saved_path, true);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
            Some(RecordingOwner::ReviewSpeaking) => {
                let old_rec = self.review_last_recording_path.replace(saved_path);
                self.reclaim_unreferenced_owned_recordings(old_rec);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
            None => {
                self.detach_and_reclaim_abandoned_recording(saved_path);
                self.messages.warning(format!(
                    "已达到单次录音时长上限（{limit_label}），已自动停止并保存录音"
                ));
            }
        }
    }

    pub fn run_speaking_pipeline(
        &mut self,
        item_id: Option<Uuid>,
        target_text: String,
        audio_path: PathBuf,
        existing_transcript: Option<String>,
    ) {
        self.pending_speaking_retry = Some(PendingSpeakingRetry {
            item_id,
            target_text: target_text.clone(),
            audio_path: audio_path.clone(),
            existing_transcript: existing_transcript.clone(),
        });
        let tip = if existing_transcript.is_some() {
            "正在分析口语表达与语法..."
        } else {
            "正在转写口语音频..."
        };
        self.speaking_status = AsyncStatus::Loading(tip.to_owned());

        let (asr_seq, asr_flag) = self.asr_speaking.begin();
        let ai = Arc::clone(&self.ai);
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let emit_cancelled = |tx: &mpsc::Sender<AppEvent>, waker: &Option<Waker>| {
                let _ = tx.send(AppEvent::AsrCancelled {
                    scope: ErrorScope::Speaking,
                    seq: asr_seq,
                });
                if let Some(w) = waker {
                    w();
                }
            };

            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }

            let transcript = match existing_transcript {
                Some(t) => t,
                None => match ai
                    .transcribe_with_cancel(&audio_path, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(t) if !asr_flag.load(Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::SpeakingTranscribed {
                            audio_path: audio_path.clone(),
                            transcript: t.clone(),
                            asr_seq,
                        });
                        if let Some(w) = &waker {
                            w();
                        }
                        t
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        emit_cancelled(&tx, &waker);
                        return;
                    }
                    Err(err) => {
                        if asr_flag.load(Ordering::SeqCst) {
                            emit_cancelled(&tx, &waker);
                            return;
                        }
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Speaking,
                            message: err.to_string(),
                            retryable: err.is_retryable(),
                        });
                        if let Some(w) = waker {
                            w();
                        }
                        return;
                    }
                },
            };

            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }

            let mut feedback = match ai.correct_speaking(&target_text, &transcript).await {
                Ok(fb) => fb,
                Err(err) => {
                    if asr_flag.load(Ordering::SeqCst) {
                        emit_cancelled(&tx, &waker);
                        return;
                    }
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                    if let Some(w) = waker {
                        w();
                    }
                    return;
                }
            };
            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }
            feedback.issues.truncate(3);

            enum PersistOutcome {
                Saved(SpeakingSession),
                Cancelled,
                Err(String),
            }

            let feedback_for_db = feedback.clone();
            let transcript_for_db = transcript.clone();
            let audio_str = audio_path.to_string_lossy().into_owned();
            let cancel_for_db = Arc::clone(&asr_flag);
            let persist = tokio::task::spawn_blocking(move || -> PersistOutcome {
                let st = match storage.lock() {
                    Ok(st) => st,
                    Err(e) => return PersistOutcome::Err(e.to_string()),
                };
                // Re-check cancellation WHILE holding `storage.lock()` so this write is strictly
                // ordered against `reclaim_unreferenced_owned_recordings`'s DB reference check:
                // either we insert before reclaim checks (WAV preserved) or we see `cancel == true`
                // and abort without inserting a dangling `SpeakingSession`.
                if cancel_for_db.load(Ordering::SeqCst) {
                    return PersistOutcome::Cancelled;
                }
                let now_ms = now_utc_ms();
                let resolved_item_id = match item_id {
                    Some(id) => id,
                    None => match st.find_item_by_text(ItemKind::SpeakingPrompt, &target_text) {
                        Ok(Some(existing)) => existing.id,
                        Ok(None) => {
                            let new_item = Item {
                                id: Uuid::new_v4(),
                                kind: ItemKind::SpeakingPrompt,
                                text: target_text,
                                translation: None,
                                note: None,
                                source_material_id: None,
                                source_segment_id: None,
                                tags: Some("speaking".to_owned()),
                                created_at: now_ms,
                            };
                            if let Err(e) = st.insert_item(&new_item) {
                                return PersistOutcome::Err(e.to_string());
                            }
                            new_item.id
                        }
                        Err(e) => return PersistOutcome::Err(e.to_string()),
                    },
                };
                let session = SpeakingSession {
                    id: Uuid::new_v4(),
                    item_id: resolved_item_id,
                    audio_path: audio_str,
                    transcript: Some(transcript_for_db),
                    feedback_json: serde_json::to_string(&feedback_for_db).ok(),
                    created_at: now_ms,
                };
                if let Err(e) = st.insert_speaking_session(&session) {
                    return PersistOutcome::Err(e.to_string());
                }
                PersistOutcome::Saved(session)
            })
            .await;

            match persist {
                Ok(PersistOutcome::Saved(session)) => {
                    let _ = tx.send(AppEvent::SpeakingFeedbackReady {
                        session,
                        feedback,
                        asr_seq,
                    });
                }
                Ok(PersistOutcome::Cancelled) => {
                    emit_cancelled(&tx, &waker);
                    return;
                }
                Ok(PersistOutcome::Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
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

    pub fn retry_last_speaking(&mut self) {
        if let Some(req) = self.pending_speaking_retry.clone() {
            self.run_speaking_pipeline(
                req.item_id,
                req.target_text,
                req.audio_path,
                req.existing_transcript,
            );
        }
    }

    pub fn save_speaking_issues_to_mistakes(&mut self) {
        let AsyncStatus::Ready(fb) = &self.speaking_status else {
            self.messages.warning("暂无可保存的口语纠错结果");
            return;
        };
        let issues: Vec<_> = fb.issues.iter().take(3).cloned().collect();
        if issues.is_empty() {
            self.messages.info("本次表达没有需要保存的错误项");
            return;
        }
        let create_card = self.speaking_create_card_with_mistakes;
        let selected_item_id = self.speaking_selected_item_id;
        let target_text = self.speaking_target_text.clone();
        let material_id = selected_item_id.and_then(|id| {
            self.items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| i.source_material_id)
        });
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(usize, bool), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                for issue in &issues {
                    let (source, error_tag) =
                        crate::state_mistakes::classify_speaking_issue_source(&issue.error_type);
                    let mistake = crate::state_mistakes::new_mistake(
                        issue.original.clone(),
                        issue.corrected.clone(),
                        Some(issue.error_type.clone()),
                        source,
                        material_id,
                        Some(error_tag.to_owned()),
                        None,
                        None,
                        now_ms,
                    );
                    st.record_or_bump_mistake(&mistake)
                        .map_err(|e| e.to_string())?;
                }
                let mut card_created = false;
                if create_card {
                    let item_id = match selected_item_id {
                        Some(id) => id,
                        None => {
                            let text = if target_text.trim().is_empty() {
                                issues[0].corrected.clone()
                            } else {
                                target_text.clone()
                            };
                            if let Some(existing) = st
                                .find_item_by_text(ItemKind::SpeakingPrompt, &text)
                                .map_err(|e| e.to_string())?
                            {
                                existing.id
                            } else {
                                let item = Item {
                                    id: Uuid::new_v4(),
                                    kind: ItemKind::SpeakingPrompt,
                                    text,
                                    translation: None,
                                    note: None,
                                    source_material_id: material_id,
                                    source_segment_id: None,
                                    tags: Some("speaking".to_owned()),
                                    created_at: now_ms,
                                };
                                st.insert_item(&item).map_err(|e| e.to_string())?;
                                item.id
                            }
                        }
                    };
                    let summary = issues
                        .iter()
                        .map(|i| format!("{} → {}", i.original, i.corrected))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let card = Card {
                        id: Uuid::new_v4(),
                        item_id,
                        card_type: CardType::Speaking,
                        front: if target_text.trim().is_empty() {
                            issues[0].original.clone()
                        } else {
                            target_text
                        },
                        back: summary,
                        due: now_ms,
                        stability: 0.0,
                        difficulty: 0.0,
                        reps: 0,
                        lapses: 0,
                        last_review: None,
                        created_at: now_ms,
                    };
                    st.insert_card(&card).map_err(|e| e.to_string())?;
                    card_created = true;
                }
                Ok((issues.len(), card_created))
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
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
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

    pub fn resolve_mistake(&mut self, mistake_id: Uuid) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.resolve_mistake(mistake_id).map_err(|e| e.to_string())
            })
            .await;

            match res {
                Ok(Ok(())) => {
                    let _ = tx.send(AppEvent::MistakeResolved(mistake_id));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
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

    pub fn toggle_review_speaking_recording(&mut self) {
        if self.review_is_recording {
            let res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| h.audio_mut().stop_recording().map_err(|e| e.to_string()));
            self.recording_owner = None;
            match res {
                Ok(path) => {
                    self.review_is_recording = false;
                    self.review_recording_elapsed_ms = 0;
                    self.review_last_recording_path = Some(path);
                    self.messages.success("口语复习录音已保存");
                }
                Err(e) => {
                    self.review_is_recording = false;
                    self.review_recording_elapsed_ms = 0;
                    self.last_error = Some((ErrorScope::Review, e.clone(), false));
                    self.messages.error(e);
                }
            }
        } else {
            if let Err(e) = self.paths.ensure_dirs() {
                self.messages.error(e.to_string());
                return;
            }
            let out = self.paths.next_recording_path();
            let res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| {
                    h.audio_mut()
                        .start_recording(&out)
                        .map_err(|e| e.to_string())
                });
            match res {
                Ok(()) => {
                    self.recording_owner = Some(RecordingOwner::ReviewSpeaking);
                    self.review_is_recording = true;
                    self.review_recording_elapsed_ms = 0;
                    let old_rec = self.review_last_recording_path.replace(out);
                    self.reclaim_unreferenced_owned_recordings(old_rec);
                }
                Err(e) => {
                    self.last_error = Some((ErrorScope::Review, e.clone(), false));
                    self.messages.error(e);
                }
            }
        }
    }

    pub fn play_review_speaking_recording(&mut self) {
        let Some(path) = self.review_last_recording_path.clone() else {
            return;
        };
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if let Err(e) = audio.load_audio(&path) {
                self.last_error = Some((ErrorScope::Review, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(1.0);
            audio.play();
            self.listening_is_playing = true;
        }
    }

    pub fn override_listening_dictation_passed(&mut self, segment_id: Uuid) {
        self.listening_segment_status
            .insert(segment_id, SegmentPracticeStatus::Passed);
        self.messages.success("已手动标记本句听写通过");
    }

    pub fn open_listening_from_plan(&mut self, material_id: Uuid, segment_id: Uuid) {
        self.my_materials_tab = MyMaterialsTab::Listening;
        self.navigate(NavRoute::Practice(PracticeTab::MyMaterials));
        self.select_listening_material(material_id);
        self.listening_active_segment_id = Some(segment_id);
    }

    pub fn open_speaking_from_plan(&mut self, item_id: Uuid) {
        self.navigate(NavRoute::Practice(PracticeTab::Speaking));
        self.select_speaking_prompt_item(item_id);
    }

    pub fn export_all_data_to_path(&mut self, out_path: PathBuf) {
        if self.export_status.is_loading() || self.import_status.is_loading() {
            self.messages
                .warning("当前有导入或导出正在进行，请稍后再导出");
            return;
        }
        self.export_status = AsyncStatus::Loading("正在导出全部数据...".to_owned());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                let export = {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.export_all(now_utc_ms()).map_err(|e| e.to_string())?
                };
                english_storage::write_database_export_json_to_path(&export, &out_path)
                    .map_err(|e| e.to_string())?;
                Ok(out_path)
            })
            .await;

            match res {
                Ok(Ok(path)) => {
                    let _ = tx.send(AppEvent::DataExported(path));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Export,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Export,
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

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn now_utc_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn format_mm_ss(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

/// Returns the platform file-manager command and argument used to open the logs directory.
pub fn format_log_dir_open_command(log_dir: &Path) -> (&'static str, std::ffi::OsString) {
    #[cfg(target_os = "windows")]
    {
        ("explorer", log_dir.as_os_str().to_os_string())
    }
    #[cfg(target_os = "macos")]
    {
        ("open", log_dir.as_os_str().to_os_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        ("xdg-open", log_dir.as_os_str().to_os_string())
    }
}

fn initialize_startup_resources(
    paths: &AppPaths,
    ai_config: &AiConfig,
    build_runtime: bool,
) -> Result<(Storage, AiClient, Option<tokio::runtime::Runtime>), String> {
    if let Err(err) = paths.migrate_legacy_layout_if_needed() {
        return Err(format!(
            "无法准备数据目录或迁移旧版布局（user_dir={}，data_dir={}）：{err}。请检查目录读写权限与磁盘剩余空间。",
            paths.user_dir.display(),
            paths.data_dir.display()
        ));
    }
    let storage = Storage::open_with_user_dir(&paths.db_path, &paths.user_dir).map_err(|err| {
        format!(
            "无法打开本地数据库（{}）：{err}。请确认目录可写、磁盘空间充足且数据库文件未损坏。",
            paths.db_path.display()
        )
    })?;
    if let Err(err) = storage.migrate() {
        // Drop immediately so half-migrated or incompatible state is never retained.
        drop(storage);
        return Err(format!(
            "本地数据库结构迁移失败（{}）：{err}。为防止数据损坏，应用已停止继续运行。",
            paths.db_path.display()
        ));
    }
    let ai = AiClient::from_config(ai_config.clone())
        .map_err(|err| format!("初始化 AI 与网络客户端失败：{err}"))?;
    let runtime = if build_runtime {
        Some(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|err| format!("初始化后台异步运行时失败：{err}"))?,
        )
    } else {
        None
    };
    Ok((storage, ai, runtime))
}
