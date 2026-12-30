use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use antd_rune::desktop::DesktopLocale;
use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::{AiClient, AiConfig, AiConfigSources};
use english_audio::{HybridAudioPlayer, LocalTtsService, LocalTtsServiceConfig, TtsEngine};
use english_core::{
    CardType, DailyPlan, DailyPlanInput, DictationDiff, Item, ItemKind, LearnerProfile,
    ListeningCardFront, Review, Segment, StageProfile, StudyStats, UnitProgress, UserWordState,
    WordFamiliarity, build_daily_plan, compare_dictation, compute_study_stats_with_boundary,
    estimate_vocab_from_counts, exam_wordbook_scopes_from_raw_strings,
};
use english_storage::{Storage, seeds};
use rune::{Tx, Waker};
use uuid::Uuid;

use crate::backup::BackupDomainState;
use crate::curriculum::{CurriculumDomainState, OnboardingState};
use crate::events::{AppEvent, AppSnapshot, CardsAndStatsSnapshot, ErrorScope, RecoveredStartup};
pub use crate::lexicon::{AiExplainResult, LexiconDomainState, LexiconEvent, PendingAiRetry};
use crate::mistakes::MistakesDomainState;
use crate::paths::{AppPaths, wav_duration_ms};
pub use crate::practice::PendingSpeakingRetry;
use crate::practice::PracticeDomainState;
use crate::review::ReviewDomainState;
use crate::roleplay::RoleplayState;
use crate::settings::{SettingsDomainState, SettingsDraft, SettingsEvent};
use crate::wordbook::WordbookDomainState;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentPracticeStatus {
    Unpracticed,
    Passed,
    Failed(DictationDiff),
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

pub struct AppState {
    // Core infrastructure & shared services
    pub storage: Arc<Mutex<Storage>>,
    pub logger: crate::logging::AppLogger,
    pub ai: Arc<AiClient>,
    pub hybrid_audio: Arc<Mutex<HybridAudioPlayer>>,

    // 9 Domain sub-states (sole owners of their domain fields & invariants)
    pub review: ReviewDomainState,
    pub curriculum: CurriculumDomainState,
    pub mistakes: MistakesDomainState,
    pub wordbook: WordbookDomainState,
    pub lexicon: LexiconDomainState,
    pub roleplay: RoleplayState,
    pub practice: PracticeDomainState,
    pub backup: BackupDomainState,
    pub settings: SettingsDomainState,

    // Cross-domain dashboard/schedule aggregates & study-time runtime
    pub plan: DailyPlan,
    pub reviews: Vec<Review>,
    pub stats: StudyStats,
    pub wordbook_study: WordbookStudyState,
    pub active_study: crate::state_study_time::ActiveStudyRuntime,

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

    // Navigation & shell state
    pub route: NavRoute,
    pub library_tab: LibraryTab,
    pub growth_tab: GrowthTab,
    pub my_materials_tab: MyMaterialsTab,
    pub last_error: Option<(ErrorScope, String, bool)>,
    pub loading_hint: Option<String>,
    // Startup initialization failure guard (BUG-7): when `Some`, the shell stays on the
    // full-screen fatal startup error view and never uses placeholder storage or runs normal tasks.
    pub fatal_startup_error: Option<String>,
    pub startup_retrying: bool,
    pub startup_recovery_notice: Option<(bool, String)>,
    startup_init_seq: u64,
    runtime_ready: bool,

    // Profile, onboarding & three-channel snapshot watermarks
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
    pub(crate) last_applied_mistakes_refresh_id: u64,
    pub profile_updated_seq_ms: i64,
    pub onboarding: OnboardingState,

    // Shared recall epoch & cross-domain recording coordination
    pub(crate) next_recall_session_epoch: u64,
    pub recording_level: f32,
    pub recorder_starting: bool,
    pub recording_owner: Option<RecordingOwner>,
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
        self.settings.tts_state.local_tts_available = None;
        self.settings.tts_state.local_tts_voices.clear();
        self.settings.tts_state.local_tts_voices_ready = false;
        self.settings.tts_state.local_tts_is_active = false;
        self.settings.tts_state.active_line_idx = None;
        self.settings.tts_state.active_word = None;
        self.settings.tts_state.active_sentence = None;
        let client = self.settings.local_tts.client();
        let seq = client.replace_engine(tts);
        self.settings.local_tts_intent_seq = self.settings.local_tts_intent_seq.max(seq);
        self.settings.local_tts_notice_watermark_seq =
            self.settings.local_tts_notice_watermark_seq.max(seq);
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
                let _ = tx_for_tts.send(AppEvent::Settings(SettingsEvent::LocalTts(ev)));
            }),
        );
        if fatal_startup_error.is_none() {
            // Non-blocking startup warm-up of OS voice catalog & availability cache.
            local_tts.client().refresh_voices(false);
        }
        let initial_whisper_tier = english_storage::WhisperModelTier::infer_from_model_path(
            ai_config.whisper_cpp_model.as_deref(),
        );
        let wordbook = WordbookDomainState::new(initial_exam_scopes);
        let settings = SettingsDomainState::new(
            ai_config,
            ai_config_sources,
            settings_draft,
            initial_whisper_tier,
            selected_input_device_id,
            local_tts,
        );
        Self {
            storage: Arc::new(Mutex::new(storage)),
            logger: logger_handle,
            ai: Arc::new(ai),
            hybrid_audio: Arc::new(Mutex::new(hybrid_audio)),
            plan: DailyPlan {
                due_cards: Vec::new(),
                new_cards: Vec::new(),
                listening_segments: Vec::new(),
                speaking_prompts: Vec::new(),
            },
            review: ReviewDomainState::default(),
            wordbook,
            settings,
            curriculum: CurriculumDomainState::default(),
            lexicon: LexiconDomainState::new(builtin_lexicon, placement_bank),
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
            route: NavRoute::Learn,
            library_tab: LibraryTab::WordStates,
            growth_tab: GrowthTab::Overview,
            my_materials_tab: MyMaterialsTab::Reader,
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
            roleplay: RoleplayState::with_scenarios(roleplay_scenarios),
            mistakes: MistakesDomainState::default(),
            practice: PracticeDomainState::default(),
            reviews: Vec::new(),
            stats: compute_study_stats_with_boundary(
                now_ms,
                &[],
                &[],
                &[],
                &[],
                &HashMap::new(),
                english_core::DayBoundary::UTC,
            ),
            next_recall_session_epoch: 0,
            recording_owner: None,
            wordbook_study: WordbookStudyState::default(),
            recording_level: 0.0,
            recorder_starting: false,
            backup: BackupDomainState::default(),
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
        self.settings.local_tts.set_waker(waker);
        if self.fatal_startup_error.is_some() {
            return;
        }
        self.start_normal_background_tasks();
    }

    fn start_normal_background_tasks(&mut self) {
        if !self.settings.tts_state.local_tts_voices_ready {
            self.settings.local_tts.client().refresh_voices(false);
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
        let fallback_ai_config = self.settings.ai_config.clone();
        let fallback_ai_sources = self.settings.ai_config_sources.clone();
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
                let _ = tx.send(AppEvent::Settings(SettingsEvent::AudioInputDevicesLoaded(
                    devices,
                )));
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
        self.settings.selected_input_device_id = normalized.clone();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            hybrid.audio_mut().set_input_device(normalized.clone());
        }
        let label = match normalized.as_deref() {
            Some(id) => self
                .settings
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
            let _ = tx.send(AppEvent::Settings(
                SettingsEvent::AudioInputDeviceSaveResult(payload),
            ));
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn effective_input_device(&self) -> Option<&english_audio::AudioInputDevice> {
        if let Some(sel) = self.settings.selected_input_device_id.as_deref()
            && let Some(found) = self
                .settings
                .audio_input_devices
                .iter()
                .find(|d| d.id() == sel)
        {
            return Some(found);
        }
        self.settings
            .audio_input_devices
            .iter()
            .find(|d| d.is_default())
            .or_else(|| self.settings.audio_input_devices.first())
    }

    pub fn suggested_physical_input_device(&self) -> Option<&english_audio::AudioInputDevice> {
        let eff = self.effective_input_device()?;
        if !english_audio::is_likely_virtual_microphone(eff.name()) {
            return None;
        }
        self.settings
            .audio_input_devices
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
            let tts_active = self.settings.tts_state.local_tts_is_active;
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
                    if file_line.is_some() && self.settings.tts_state.active_line_idx != file_line {
                        self.settings.tts_state.active_line_idx = file_line;
                        dirty = true;
                    }
                } else if self.practice.listening_is_playing
                    && self.settings.tts_state.active_line_idx.is_some()
                {
                    self.settings.tts_state.active_line_idx = None;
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
            if pos != self.practice.listening_position_ms
                || dur != self.practice.listening_duration_ms
                || playing != self.practice.listening_is_playing
            {
                self.practice.listening_position_ms = pos;
                self.practice.listening_duration_ms = dur;
                self.practice.listening_is_playing = playing;
                dirty = true;
            }
            match self.recording_owner {
                Some(RecordingOwner::Shadowing) => {
                    if self.practice.speaking_is_recording {
                        self.practice.speaking_is_recording = false;
                        self.practice.speaking_recording_elapsed_ms = 0;
                        dirty = true;
                    }
                }
                Some(RecordingOwner::Recall(crate::review::RecallHost::GuidedWarmup)) => {
                    if let Some(gs) = self.curriculum.guided.as_mut()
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
                    if recording != self.review.recall.is_recording
                        || elapsed != self.review.recall.recording_elapsed_ms
                    {
                        self.review.recall.is_recording = recording;
                        self.review.recall.recording_elapsed_ms = elapsed;
                        dirty = true;
                    }
                }
                Some(
                    RecordingOwner::SpeakingPractice
                    | RecordingOwner::Roleplay
                    | RecordingOwner::GuidedSpeaking,
                ) => {
                    if recording != self.practice.speaking_is_recording
                        || elapsed != self.practice.speaking_recording_elapsed_ms
                    {
                        self.practice.speaking_is_recording = recording;
                        self.practice.speaking_recording_elapsed_ms = elapsed;
                        dirty = true;
                    }
                }
                None => {
                    if !recording {
                        if self.practice.speaking_is_recording
                            || self.practice.speaking_recording_elapsed_ms != 0
                        {
                            self.practice.speaking_is_recording = false;
                            self.practice.speaking_recording_elapsed_ms = 0;
                            dirty = true;
                        }
                        if self.review.recall.is_recording
                            || self.review.recall.recording_elapsed_ms != 0
                        {
                            self.review.recall.is_recording = false;
                            self.review.recall.recording_elapsed_ms = 0;
                            dirty = true;
                        }
                        if let Some(gs) = self.curriculum.guided.as_mut()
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
            if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.practice.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.practice.shadowing.recording_elapsed_ms = 0;
            }
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.review.recall.is_recording = false;
            self.review.recall.recording_elapsed_ms = 0;
            let mut failed_recall_paths = Vec::new();
            if prev_owner
                == Some(RecordingOwner::Recall(
                    crate::review::RecallHost::StandaloneReview,
                ))
            {
                if let Some(p) = self.review.recall.voice_audio_path.take() {
                    failed_recall_paths.push(p);
                }
                if let Some(p) = self.review.recall.last_recording_path.take() {
                    failed_recall_paths.push(p);
                }
            } else if prev_owner == Some(RecordingOwner::ReviewSpeaking)
                && let Some(p) = self.review.recall.last_recording_path.take()
            {
                failed_recall_paths.push(p);
            } else if prev_owner == Some(RecordingOwner::SpeakingPractice)
                && let Some(p) = self.practice.speaking_last_audio_path.take()
            {
                failed_recall_paths.push(p);
            }
            if let Some(gs) = self.curriculum.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
                if prev_owner
                    == Some(RecordingOwner::Recall(
                        crate::review::RecallHost::GuidedWarmup,
                    ))
                    && let Some(p) = gs.recall.voice_audio_path.take()
                {
                    failed_recall_paths.push(p);
                }
            }
            self.reclaim_unreferenced_owned_recordings(failed_recall_paths);
            self.recording_level = 0.0;
            self.recorder_starting = false;
            self.messages
                .error(format!("无法启动麦克风录音：{err_msg}"));
            dirty = true;
        } else if let Some((reason, saved_res)) = recorder_interrupted {
            let prev_owner = self.recording_owner.take();
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.review.recall.is_recording = false;
            self.review.recall.recording_elapsed_ms = 0;
            if let Some(gs) = self.curriculum.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
            }
            self.recording_level = 0.0;
            self.recorder_starting = false;
            if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.practice.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.practice.shadowing.recording_elapsed_ms = 0;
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
                match saved_res {
                    Ok(abandoned_path) => {
                        self.detach_and_reclaim_abandoned_recording(abandoned_path);
                    }
                    Err(_) => {
                        let abandoned = match prev_owner {
                            Some(RecordingOwner::Recall(
                                crate::review::RecallHost::StandaloneReview,
                            )) => self.review.recall.voice_audio_path.take(),
                            Some(RecordingOwner::ReviewSpeaking) => {
                                self.review.recall.last_recording_path.take()
                            }
                            Some(RecordingOwner::Recall(
                                crate::review::RecallHost::GuidedWarmup,
                            )) => self
                                .curriculum
                                .guided
                                .as_mut()
                                .and_then(|gs| gs.recall.voice_audio_path.take()),
                            Some(RecordingOwner::SpeakingPractice) => {
                                self.practice.speaking_last_audio_path.take()
                            }
                            _ => None,
                        };
                        if let Some(path) = abandoned {
                            self.detach_and_reclaim_abandoned_recording(path);
                        }
                    }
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
            if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording
                && elapsed != self.practice.shadowing.recording_elapsed_ms
            {
                self.practice.shadowing.recording_elapsed_ms = elapsed;
                dirty = true;
            }
            if self.practice.shadowing.phase != crate::state_shadowing::ShadowingPhase::Idle {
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

    pub(crate) fn allocate_full_refresh_id(&mut self) -> u64 {
        self.next_full_refresh_id = self.next_full_refresh_id.saturating_add(1);
        self.next_full_refresh_id
    }

    pub(crate) fn invalidate_inflight_full_refreshes(&mut self) {
        self.last_applied_full_refresh_id = self
            .last_applied_full_refresh_id
            .max(self.next_full_refresh_id.saturating_add(1));
    }

    /// Invariant: standalone review queue never contains cards missing from `self.lexicon.cards`, and
    /// `current` stays consistent after pruning stale entries.
    pub(crate) fn prune_review_queue_to_existing_cards(&mut self) {
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = crate::review::RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.prune_to_existing_cards(&ctx)
        };
        self.execute_recall_effects(crate::review::RecallHost::StandaloneReview, effects);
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
            // 9 Domain sub-events
            AppEvent::Review(e) => self.handle_review_event(e),
            AppEvent::Curriculum(e) => self.handle_curriculum_event(e),
            AppEvent::Mistakes(e) => self.handle_mistake_event(e),
            AppEvent::Wordbook(e) => self.handle_wordbook_event(e),
            AppEvent::Lexicon(e) => self.handle_lexicon_event(e),
            AppEvent::Roleplay(e) => self.handle_roleplay_event(e),
            AppEvent::Practice(e) => self.handle_practice_event(e),
            AppEvent::Backup(e) => self.handle_backup_event(e),
            AppEvent::Settings(e) => self.handle_settings_event(e),

            // Shell & runtime lifecycle events
            AppEvent::SnapshotLoaded(snap) => self.apply_shell_snapshot_loaded(*snap),
            AppEvent::CardsAndStatsRefreshed(snap) => {
                self.apply_shell_cards_and_stats_refreshed(*snap);
            }
            AppEvent::AsrCancelled { scope, seq } => self.apply_asr_cancelled(scope, seq),
            AppEvent::StartupRecoveryFinished {
                seq,
                target_paths,
                switched_user_dir,
                result,
            } => self.apply_startup_recovery_finished(seq, target_paths, switched_user_dir, result),
            AppEvent::StartupActionNotice { ok, message } => {
                self.startup_recovery_notice = Some((ok, message));
            }
            AppEvent::StudyActiveTimeFlushed {
                flushed_deltas,
                new_totals,
                error,
            } => self.apply_study_active_time_flushed(flushed_deltas, new_totals, error),
            AppEvent::Error {
                scope,
                message,
                retryable,
            } => self.apply_shell_error(scope, message, retryable),
        }
    }

    pub(crate) fn apply_shell_snapshot_loaded(&mut self, snap: AppSnapshot) {
        if snap.refresh_id < self.last_applied_full_refresh_id {
            // Out-of-order stale snapshot: do not overwrite state, but count delivery for
            // callers awaiting completion counts (`snapshot_seq`).
            self.snapshot_seq = self.snapshot_seq.saturating_add(1);
            return;
        }
        self.last_applied_full_refresh_id = snap.refresh_id;
        self.loading_hint = None;

        // Fan out domain slices to each sole-owner domain handler
        self.apply_practice_snapshot_slice(
            snap.materials,
            snap.segments_by_material,
            snap.speaking_sessions,
            snap.phoneme_progress,
            snap.phoneme_confusions,
            snap.phonetics_diagnostics,
            snap.shadowing_attempts,
        );
        self.apply_lexicon_snapshot_slice(
            snap.items,
            snap.cards,
            snap.card_counts_by_item,
            snap.lexicon_count,
        );
        self.apply_mistakes_snapshot_slice(snap.mistakes);
        self.apply_wordbook_snapshot_slice(
            snap.wordbooks,
            snap.active_wordbook_progress,
            snap.active_wordbook_batch,
            snap.word_states,
        );
        self.apply_curriculum_snapshot_slice(snap.curriculum_units, snap.unit_progress);
        self.apply_roleplay_snapshot_slice(snap.dialogue_sessions);
        self.apply_settings_snapshot_slice(
            snap.ecdict_attached,
            snap.ecdict_entry_count,
            snap.ecdict_notice,
        );

        // Cross-domain shell aggregates & active-study runtime
        self.reviews = snap.reviews;
        self.plan = snap.plan;
        self.stats = snap.stats;
        self.active_study.merge_snapshot_days(
            snap.study_active_days
                .into_iter()
                .map(|day| (day.study_day, day.active_ms)),
        );

        // Profile timestamp fence & initial route resolution
        self.apply_profile_snapshot_slice(snap.profile);
        if !self.initial_route_resolved {
            self.initial_route_resolved = true;
            if !self.onboarding_completed && self.route == NavRoute::Learn {
                self.route = NavRoute::Onboarding;
                self.v1_upgrade_banner = snap.has_v1_history;
            }
        }

        // Post-snapshot domain defaults & queue synchronization
        self.roleplay
            .ensure_default_scenario(self.profile.cefr_level);
        self.sync_practice_defaults_after_full_snapshot();
        self.sync_wordbook_quiz_for_current();
        self.sync_review_queue_after_cards_snapshot();
        self.prune_guided_recall_to_existing_cards();
        self.snapshot_seq = self.snapshot_seq.saturating_add(1);
    }

    fn apply_shell_cards_and_stats_refreshed(&mut self, snap: CardsAndStatsSnapshot) {
        if snap.refresh_id < self.last_applied_cards_refresh_id {
            return;
        }
        self.last_applied_cards_refresh_id = snap.refresh_id;
        self.apply_lexicon_cards_snapshot_slice(snap.items, snap.cards, snap.card_counts_by_item);
        self.reviews = snap.reviews;
        self.plan = snap.plan;
        // `unresolved_mistakes_by_error_type` is owned by the mistakes pipeline
        // (`MistakeEvent::Refreshed` / `SnapshotLoaded`); `refresh_cards_and_stats` does not
        // query mistakes so we preserve the already-applied mistake counts here.
        let unresolved_mistakes_by_error_type =
            std::mem::take(&mut self.stats.unresolved_mistakes_by_error_type);
        self.stats = snap.stats;
        self.stats.unresolved_mistakes_by_error_type = unresolved_mistakes_by_error_type;
        self.apply_practice_cards_snapshot_slice(snap.speaking_sessions);
        self.sync_review_queue_after_cards_snapshot();
        self.prune_guided_recall_to_existing_cards();
    }

    fn apply_startup_recovery_finished(
        &mut self,
        seq: u64,
        target_paths: AppPaths,
        switched_user_dir: bool,
        result: Result<Box<RecoveredStartup>, String>,
    ) {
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
                self.settings.ai_config = recovered.ai_config;
                self.settings.ai_config_sources = recovered.ai_config_sources;
                self.settings.selected_whisper_model_tier =
                    english_storage::WhisperModelTier::infer_from_model_path(
                        self.settings.ai_config.whisper_cpp_model.as_deref(),
                    );
                self.settings.settings_draft = SettingsDraft::from_config(&self.settings.ai_config);
                self.settings
                    .settings_draft
                    .apply_api_key_source(&self.settings.ai_config_sources);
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

    fn apply_shell_error(&mut self, scope: ErrorScope, message: String, retryable: bool) {
        self.logger.error(&format!(
            "App error ({scope:?}, retryable={retryable}): {message}"
        ));
        self.loading_hint = None;
        self.practice.shadowing.analysis_loading = false;
        match scope {
            ErrorScope::Guided => self.handle_curriculum_guided_error(&message, retryable),
            ErrorScope::Ai => self.handle_lexicon_ai_error(&message, retryable),
            ErrorScope::CustomUnit => self.handle_curriculum_custom_unit_error(&message, retryable),
            ErrorScope::Speaking => self.handle_practice_error(scope, &message, retryable),
            ErrorScope::Roleplay => self.handle_roleplay_error(&message, retryable),
            ErrorScope::Export | ErrorScope::Import | ErrorScope::Stats => {
                self.handle_backup_error(scope, &message, retryable);
            }
            ErrorScope::AiTest | ErrorScope::Settings => {
                self.handle_settings_error(scope, &message, retryable);
            }
            _ => {}
        }
        self.last_error = Some((scope, message.clone(), retryable));
        self.messages.error(message);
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
        let initial_exam_scopes = self.wordbook.exam_wordbook_scopes.clone();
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

    pub fn open_practice(&mut self, tab: PracticeTab) {
        self.navigate(NavRoute::Practice(tab));
        match tab {
            PracticeTab::Phonetics => {
                self.ensure_phonetics_audio_extracted();
            }
            PracticeTab::GradedReader => {
                if self.practice.graded_reader_unit_id.is_none() {
                    self.practice.graded_reader_unit_id =
                        self.recommended_unit().map(|u| u.id.clone());
                    self.practice.graded_reader_show_translation =
                        self.stage_profile().show_translation_default;
                }
            }
            PracticeTab::Listening => {
                if self.practice.graded_listening.unit_id.is_none() {
                    let stage = self.stage_profile();
                    self.practice.graded_listening.unit_id =
                        self.recommended_unit().map(|u| u.id.clone());
                    self.practice.graded_listening.drill_mode = stage.listening_drill;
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
                self.lexicon.reader_lookup_popover = None;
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

    pub fn navigate(&mut self, route: NavRoute) {
        if self.route != route {
            self.practice.asr_shadowing.cancel();
        }
        let warmup_recording = self
            .curriculum
            .guided
            .as_ref()
            .is_some_and(|g| g.recall.is_recording);
        if self.route != route
            && (self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording
                || self.practice.speaking_is_recording
                || self.review.recall.is_recording
                || warmup_recording
                || self.recording_owner.is_some())
        {
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.audio_mut().cancel_recording();
            }
            let prev_owner = self.recording_owner.take();
            if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                self.practice.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
                self.practice.shadowing.recording_elapsed_ms = 0;
            }
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.review.recall.is_recording = false;
            self.review.recall.recording_elapsed_ms = 0;
            let mut aborted_recall_paths = Vec::new();
            if prev_owner
                == Some(RecordingOwner::Recall(
                    crate::review::RecallHost::StandaloneReview,
                ))
            {
                if let Some(p) = self.review.recall.voice_audio_path.take() {
                    aborted_recall_paths.push(p);
                }
                if let Some(p) = self.review.recall.last_recording_path.take() {
                    aborted_recall_paths.push(p);
                }
            } else if prev_owner == Some(RecordingOwner::ReviewSpeaking)
                && let Some(p) = self.review.recall.last_recording_path.take()
            {
                aborted_recall_paths.push(p);
            } else if prev_owner == Some(RecordingOwner::SpeakingPractice)
                && let Some(p) = self.practice.speaking_last_audio_path.take()
            {
                aborted_recall_paths.push(p);
            }
            if let Some(gs) = self.curriculum.guided.as_mut() {
                gs.recall.is_recording = false;
                gs.recall.recording_elapsed_ms = 0;
                if prev_owner
                    == Some(RecordingOwner::Recall(
                        crate::review::RecallHost::GuidedWarmup,
                    ))
                    && let Some(p) = gs.recall.voice_audio_path.take()
                {
                    aborted_recall_paths.push(p);
                }
            }
            self.reclaim_unreferenced_owned_recordings(aborted_recall_paths);
            self.recording_level = 0.0;
            self.recorder_starting = false;
        }
        self.route = route;
    }

    pub fn start_review_queue(&mut self) {
        self.navigate(NavRoute::ReviewQueue);
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        for c in self.plan.due_cards.iter().chain(self.plan.new_cards.iter()) {
            if seen.insert(c.id) {
                queue.push(c.clone());
            }
        }
        if queue.is_empty() {
            let now_ms = now_utc_ms();
            for c in &self.lexicon.cards {
                if (c.due <= now_ms || c.reps == 0) && seen.insert(c.id) {
                    queue.push(c.clone());
                }
            }
        }
        self.set_standalone_review_queue(queue);
    }

    pub fn rate_current_card(&mut self, rating: english_core::Rating) {
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = crate::review::RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.request_rate(rating, &ctx)
        };
        self.execute_recall_effects(crate::review::RecallHost::StandaloneReview, effects);
    }

    /// Test helper: rates the current standalone review card with an injectable persistence
    /// closure so integration tests can deterministically exercise DB failure settlement.
    pub fn rate_current_card_with_persist<F>(&mut self, rating: english_core::Rating, persist_fn: F)
    where
        F: FnOnce(&crate::review::RatingPersistJob) -> crate::review::PersistRatingOutcome
            + Send
            + 'static,
    {
        let now_ms = now_utc_ms();
        let effects = {
            let ctx = crate::review::RecallContext {
                items: &self.lexicon.items,
                cards: &self.lexicon.cards,
                builtin_lexicon: &self.lexicon.builtin_lexicon,
                curriculum_units: &self.curriculum.curriculum_units,
                current_unit_id: None,
                desired_retention: self.profile.effective_desired_retention(),
                now_ms,
            };
            self.review.recall.request_rate(rating, &ctx)
        };
        self.execute_recall_effects_with_persist(
            crate::review::RecallHost::StandaloneReview,
            effects,
            persist_fn,
        );
    }

    /// Local day boundary for study stats, streak, heatmap, daily goal, and mistake cross-day rules.
    pub fn current_day_boundary(&self) -> english_core::DayBoundary {
        let offset_secs = chrono::Local::now().offset().local_minus_utc();
        english_core::DayBoundary::new(offset_secs, self.profile.effective_day_rollover_hour())
    }

    pub fn play_review_listening_card(&mut self) -> Result<(), String> {
        let Some(card) = self.review.recall.target_card() else {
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
                audio.set_rate(f64::from(self.practice.listening_material_rate));
                audio.play_segment(slice.start_ms, slice.end_ms, false);
                self.practice.listening_is_playing = true;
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
        let Some(card) = self.review.recall.target_card() else {
            return;
        };
        let diff = compare_dictation(&card.back, &self.review.recall.dictation_edit.text);
        self.review.recall.dictation_diff = Some(diff);
    }

    pub(crate) fn handle_recorder_auto_stopped(
        &mut self,
        saved_path: PathBuf,
        max_duration: Option<Duration>,
    ) {
        let kind = self.recording_owner.take().or_else(|| {
            if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                Some(RecordingOwner::Shadowing)
            } else {
                None
            }
        });
        self.practice.speaking_is_recording = false;
        self.practice.speaking_recording_elapsed_ms = 0;
        self.review.recall.is_recording = false;
        self.review.recall.recording_elapsed_ms = 0;
        if let Some(gs) = self.curriculum.guided.as_mut() {
            gs.recall.is_recording = false;
            gs.recall.recording_elapsed_ms = 0;
        }
        self.recording_level = 0.0;
        self.recorder_starting = false;
        if self.practice.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
            self.practice.shadowing.phase = crate::state_shadowing::ShadowingPhase::Idle;
            self.practice.shadowing.recording_elapsed_ms = 0;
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
                let old_rec = self.review.recall.last_recording_path.replace(saved_path);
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

    pub fn toggle_review_speaking_recording(&mut self) {
        if self.review.recall.is_recording {
            let res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| h.audio_mut().stop_recording().map_err(|e| e.to_string()));
            if self.recording_owner == Some(RecordingOwner::ReviewSpeaking) {
                self.recording_owner = None;
            }
            match res {
                Ok(path) => {
                    self.review.recall.is_recording = false;
                    self.review.recall.recording_elapsed_ms = 0;
                    let old_rec = self.review.recall.last_recording_path.replace(path);
                    self.reclaim_unreferenced_owned_recordings(old_rec);
                    self.messages.success("口语复习录音已保存");
                }
                Err(e) => {
                    self.review.recall.is_recording = false;
                    self.review.recall.recording_elapsed_ms = 0;
                    if let Some(abandoned) = self.review.recall.last_recording_path.take() {
                        self.detach_and_reclaim_abandoned_recording(abandoned);
                    }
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
                    self.review.recall.is_recording = true;
                    self.review.recall.recording_elapsed_ms = 0;
                    let old_rec = self.review.recall.last_recording_path.replace(out);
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
        let Some(path) = self.review.recall.last_recording_path.clone() else {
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
            self.practice.listening_is_playing = true;
        }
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
