mod tts;

pub use tts::friendly_tts_fallback_reason;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use antd_rune::prelude::NoticeKind;
use english_ai::{
    AiClient, AiConfig, AiConfigSources, ConnectionTestResult, DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE,
};
use english_audio::{LocalTtsService, SpeakOrigin, TtsWorkerEvent};
use english_core::{LearnerProfile, TtsMode};
use rune::TextEdit;

use crate::LatestRequestGuard;
use crate::ecdict_manager::DEFAULT_ECDICT_DOWNLOAD_URL;
use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::paths::TtsCacheClearReport;
use crate::state::{AppState, NavRoute, now_utc_ms};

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

    pub fn apply_api_key_source(&mut self, sources: &AiConfigSources) {
        self.api_key_from_env = sources.api_key == english_ai::ConfigValueSource::Env;
        if self.api_key_from_env {
            self.api_key_edit = TextEdit::new("");
            self.api_key_dirty = false;
        }
    }

    pub fn should_write_api_key(&self, cfg_key: &str) -> bool {
        self.api_key_dirty || !self.api_key_from_env || !cfg_key.trim().is_empty()
    }

    pub fn mark_ai_config_saved_sync(&mut self, _cfg: &AiConfig, sources: &AiConfigSources) {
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

/// Domain-owned events for profile preferences, AI/TTS runtime, audio input devices,
/// and offline assets (ECDICT & offline whisper.cpp installers).
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    ProfileSaved {
        profile: Box<LearnerProfile>,
        toast: Option<String>,
        refresh: bool,
    },
    AiConfigSaved {
        config: Box<AiConfig>,
        sources: Box<AiConfigSources>,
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
    LocalTts(TtsWorkerEvent),
    TtsBadCacheCleaned(PathBuf),
    TtsCacheCleared(Result<TtsCacheClearReport, String>),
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
        config: Box<AiConfig>,
        sources: Box<AiConfigSources>,
        applied: bool,
    },
    AudioInputDevicesLoaded(Vec<english_audio::AudioInputDevice>),
    AudioInputDeviceSaveResult(Result<String, String>),
}

/// Domain-owned state for Settings UI draft, AI configuration, local & online TTS runtime,
/// offline asset installers (ECDICT, whisper.cpp), and audio input device selection.
pub struct SettingsDomainState {
    pub settings_draft: SettingsDraft,
    pub ai_config: AiConfig,
    pub ai_config_sources: AiConfigSources,
    pub tts_state: TtsRuntimeState,
    pub tts_cache_clearing: bool,
    pub openai_tts_cooldown_until_ms: i64,
    pub local_tts: LocalTtsService,
    pub(crate) local_tts_intent_seq: u64,
    pub(crate) local_tts_last_applied_seq: u64,
    pub(crate) local_tts_notice_watermark_seq: u64,
    pub tts_play_guard: LatestRequestGuard,
    pub tts_fallback_allowed: bool,
    pub(crate) tts_inflight: Arc<Mutex<TtsInflightMap>>,
    pub(crate) active_tts_playback: Option<ActiveTtsPlayback>,
    pub(crate) tts_bad_cache_pending_delete: HashSet<PathBuf>,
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
    pub audio_input_devices: Vec<english_audio::AudioInputDevice>,
    pub selected_input_device_id: Option<String>,
}

impl SettingsDomainState {
    pub fn new(
        ai_config: AiConfig,
        ai_config_sources: AiConfigSources,
        settings_draft: SettingsDraft,
        selected_whisper_model_tier: english_storage::WhisperModelTier,
        selected_input_device_id: Option<String>,
        local_tts: LocalTtsService,
    ) -> Self {
        Self {
            settings_draft,
            ai_config,
            ai_config_sources,
            tts_state: TtsRuntimeState::default(),
            tts_cache_clearing: false,
            openai_tts_cooldown_until_ms: 0,
            local_tts,
            local_tts_intent_seq: 0,
            local_tts_last_applied_seq: 0,
            local_tts_notice_watermark_seq: 0,
            tts_play_guard: LatestRequestGuard::new(),
            tts_fallback_allowed: true,
            tts_inflight: Arc::new(Mutex::new(HashMap::new())),
            active_tts_playback: None,
            tts_bad_cache_pending_delete: HashSet::new(),
            ecdict_attached: false,
            ecdict_entry_count: None,
            ecdict_cancel_flag: None,
            asr_installing: false,
            asr_install_pct: 0.0,
            asr_install_stage: None,
            asr_install_notice: None,
            asr_cancel_flag: None,
            selected_whisper_model_tier,
            homebrew_whisper_detecting: false,
            homebrew_whisper_notice: None,
            homebrew_whisper_cancel_flag: None,
            audio_input_devices: Vec::new(),
            selected_input_device_id,
        }
    }
}

fn clean_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

impl AppState {
    pub(crate) fn apply_settings_snapshot_slice(
        &mut self,
        ecdict_attached: bool,
        ecdict_entry_count: Option<usize>,
        ecdict_notice: Option<String>,
    ) {
        self.settings.ecdict_attached = ecdict_attached;
        self.settings.ecdict_entry_count = ecdict_entry_count;
        if let Some(note) = ecdict_notice {
            self.settings.settings_draft.ecdict_notice = Some((false, note));
        }
    }

    pub(crate) fn apply_profile_snapshot_slice(&mut self, profile: Option<LearnerProfile>) {
        if let Some(prof) = profile {
            // A background snapshot may have read learner_profile before newer async profile
            // saves committed. Never roll back in-memory profile with an older snapshot row.
            if prof.updated_at >= self.profile_updated_seq_ms
                && prof.updated_at >= self.profile.updated_at
            {
                self.profile_updated_seq_ms = self.profile_updated_seq_ms.max(prof.updated_at);
                self.onboarding_completed = prof.onboarding_completed;
                let stage = english_core::StageProfile::for_level(prof.cefr_level);
                let level_changed = prof.cefr_level != self.profile.cefr_level;
                let voice_changed = prof.local_tts_voice != self.profile.local_tts_voice;
                if self.curriculum.roadmap_cefr_filter.is_none() {
                    self.curriculum.roadmap_cefr_filter = Some(prof.cefr_level);
                }
                let tts_rate = prof.tts_rate.clamp(0.5, 1.5);
                let material_rate = prof.listening_material_rate.clamp(0.5, 1.5);
                let tts_rate_changed = (self.profile.tts_rate - tts_rate).abs() > 1e-4;
                if !self.initial_route_resolved || level_changed {
                    self.practice.graded_reader_show_translation = stage.show_translation_default;
                    self.practice.graded_listening.drill_mode = stage.listening_drill;
                    self.practice.listening_material_rate = material_rate as f32;
                    if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                        hybrid.audio_mut().set_rate(material_rate);
                    }
                }
                if !self.initial_route_resolved || tts_rate_changed {
                    self.settings.local_tts.client().set_rate(tts_rate);
                }
                if !self.initial_route_resolved || voice_changed {
                    self.settings
                        .local_tts
                        .client()
                        .set_voice(prof.local_tts_voice.clone());
                }
                self.profile = prof;
            }
        } else {
            self.onboarding_completed = false;
        }
    }

    pub(crate) fn handle_settings_event(&mut self, ev: SettingsEvent) {
        match ev {
            SettingsEvent::ProfileSaved {
                profile,
                toast,
                refresh,
            } => self.handle_profile_saved(*profile, toast, refresh),
            SettingsEvent::AiConfigSaved { .. }
            | SettingsEvent::AiConnectionTested(_)
            | SettingsEvent::TtsAudioCached { .. }
            | SettingsEvent::TtsFallbackLocal { .. }
            | SettingsEvent::LocalTts(_)
            | SettingsEvent::TtsBadCacheCleaned(_)
            | SettingsEvent::TtsCacheCleared(_)
            | SettingsEvent::WhisperTimeoutSuggestedApplied { .. }
            | SettingsEvent::AudioInputDevicesLoaded(_)
            | SettingsEvent::AudioInputDeviceSaveResult(_) => self.handle_ai_tts_event(ev),
            SettingsEvent::EcdictDownloadProgress { .. }
            | SettingsEvent::EcdictStatusChanged { .. }
            | SettingsEvent::AsrInstallProgress { .. }
            | SettingsEvent::AsrInstallFinished { .. }
            | SettingsEvent::HomebrewWhisperDetectFinished { .. } => {
                self.handle_offline_asset_event(ev)
            }
        }
    }

    pub(crate) fn handle_profile_saved(
        &mut self,
        profile: LearnerProfile,
        toast: Option<String>,
        refresh: bool,
    ) {
        // Never overwrite profile fields with a stale save completion (save_learner_profile_opts
        // already mirrored the newest dispatched profile with monotonic `updated_at`).
        if profile.updated_at >= self.profile.updated_at {
            self.profile_updated_seq_ms = self.profile_updated_seq_ms.max(profile.updated_at);
            self.onboarding_completed = profile.onboarding_completed;
            self.v1_upgrade_banner = false;
            self.curriculum.roadmap_cefr_filter = Some(profile.cefr_level);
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

    pub(crate) fn handle_ai_tts_event(&mut self, ev: SettingsEvent) {
        match ev {
            SettingsEvent::AiConfigSaved { config, sources } => {
                let config = *config;
                let sources = *sources;
                self.settings.openai_tts_cooldown_until_ms = 0;
                self.settings.tts_state.notice = None;
                let seq = self.settings.local_tts.client().allocate_seq();
                self.settings.local_tts_notice_watermark_seq =
                    self.settings.local_tts_notice_watermark_seq.max(seq);
                self.settings.settings_draft.whisper_timeout_secs_edit =
                    TextEdit::new(config.whisper_timeout_secs.to_string());
                self.settings
                    .settings_draft
                    .mark_ai_config_saved_sync(&config, &sources);
                self.settings.ai_config_sources = sources;
                if let Ok(client) = AiClient::from_config(config.clone()) {
                    self.ai = Arc::new(client);
                }
                self.settings.ai_config = config;
                self.toast_keyed(
                    "ai-config-saved",
                    NoticeKind::Success,
                    "已保存 AI 配置至 config.toml",
                );
            }
            SettingsEvent::AiConnectionTested(res) => {
                self.settings.settings_draft.test_status = AsyncStatus::Ready(res.clone());
                self.messages
                    .success(format!("连接成功：{}（{} ms）", res.model, res.latency_ms));
            }
            SettingsEvent::TtsAudioCached {
                path,
                text,
                line_idx,
                play_gen,
            } => {
                self.settings.tts_bad_cache_pending_delete.remove(&path);
                if play_gen != self.settings.tts_play_guard.current() {
                    return;
                }
                self.settings.tts_state.notice = None;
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
                        self.settings.active_tts_playback = Some(ActiveTtsPlayback {
                            cache_path: path,
                            text,
                            line_idx,
                            rate,
                        });
                        self.practice.listening_is_playing = true;
                        self.settings.tts_state.active_line_idx = line_idx;
                    }
                    Err(err_msg) => {
                        self.settings.active_tts_playback = Some(ActiveTtsPlayback {
                            cache_path: path.clone(),
                            text,
                            line_idx,
                            rate,
                        });
                        self.handle_audio_player_failure(path, err_msg);
                    }
                }
            }
            SettingsEvent::TtsBadCacheCleaned(path) => {
                self.settings.tts_bad_cache_pending_delete.remove(&path);
            }
            SettingsEvent::TtsFallbackLocal {
                text,
                reason,
                line_idx,
            } => {
                self.logger
                    .warn(&format!("TTS fallback to local: {reason}"));
                self.settings.openai_tts_cooldown_until_ms =
                    if reason.contains("（404）") || reason.contains("鉴权失败") {
                        now_utc_ms() + 10 * 60 * 1000
                    } else {
                        0
                    };
                if self.settings.tts_fallback_allowed {
                    let rate = self.profile.tts_rate.clamp(0.5, 1.5);
                    self.settings.tts_state.notice = Some(reason.clone());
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
                    self.settings.tts_state.notice = Some(reason);
                }
            }
            SettingsEvent::LocalTts(ev) => {
                self.apply_local_tts_worker_event(ev);
            }
            SettingsEvent::TtsCacheCleared(res) => {
                self.on_tts_cache_cleared(res);
            }
            SettingsEvent::WhisperTimeoutSuggestedApplied {
                config,
                sources,
                applied,
            } => {
                let config = *config;
                let sources = *sources;
                self.settings.settings_draft.whisper_timeout_secs_edit =
                    TextEdit::new(config.whisper_timeout_secs.to_string());
                self.settings.ai_config_sources = sources;
                if let Ok(client) = AiClient::from_config(config.clone()) {
                    self.ai = Arc::new(client);
                }
                self.settings.ai_config = config;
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
            SettingsEvent::AudioInputDevicesLoaded(devices) => {
                self.settings.audio_input_devices = devices;
                if let Some(sel) = self.settings.selected_input_device_id.as_deref()
                    && !self.settings.audio_input_devices.is_empty()
                {
                    let present = self
                        .settings
                        .audio_input_devices
                        .iter()
                        .any(|d| d.id() == sel);
                    if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                        hybrid
                            .audio_mut()
                            .set_input_device(present.then(|| sel.to_owned()));
                    }
                }
            }
            SettingsEvent::AudioInputDeviceSaveResult(result) => match result {
                Ok(label) => {
                    self.toast_keyed("mic-selected", NoticeKind::Success, label);
                }
                Err(e) => {
                    self.logger.error(&format!("保存麦克风配置失败: {e}"));
                    self.messages
                        .error(format!("麦克风已切换，但写入 config.toml 失败：{e}"));
                }
            },
            _ => {}
        }
    }

    pub(crate) fn handle_offline_asset_event(&mut self, ev: SettingsEvent) {
        match ev {
            SettingsEvent::EcdictDownloadProgress {
                downloaded_bytes,
                total_bytes,
                stage,
            } => {
                self.settings.settings_draft.ecdict_downloading = true;
                self.settings.settings_draft.ecdict_download_stage = Some(stage);
                if let Some(total) = total_bytes
                    && total > 0
                {
                    let pct = ((downloaded_bytes as f64 / total as f64) * 90.0).clamp(0.0, 90.0);
                    self.settings.settings_draft.ecdict_download_pct = pct as f32;
                }
            }
            SettingsEvent::EcdictStatusChanged {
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
                self.settings.ecdict_cancel_flag = None;
                self.settings.settings_draft.ecdict_downloading = false;
                self.settings.settings_draft.ecdict_download_stage = None;
                self.settings.settings_draft.ecdict_download_pct =
                    if attached { 100.0 } else { 0.0 };
                self.settings.ecdict_attached = attached;
                self.settings.ecdict_entry_count = entry_count;
                self.lexicon.resolved_lemmas.clear();
                self.profile.external_ecdict_path = path;
                self.settings.settings_draft.ecdict_notice = Some((attached, message.clone()));
                if attached {
                    self.toast_keyed("ecdict-status", NoticeKind::Success, message);
                } else {
                    self.toast_keyed("ecdict-status", NoticeKind::Info, message);
                }
            }
            SettingsEvent::AsrInstallProgress { percent, stage } => {
                self.settings.asr_installing = true;
                self.settings.asr_install_pct = percent.clamp(0.0, 99.0);
                self.settings.asr_install_stage = Some(stage);
            }
            SettingsEvent::AsrInstallFinished {
                ok,
                cancelled,
                message,
                bin_path,
                model_path,
            } => {
                self.settings.asr_installing = false;
                self.settings.asr_install_pct = if ok { 100.0 } else { 0.0 };
                self.settings.asr_install_stage = None;
                self.settings.asr_cancel_flag = None;
                self.settings.asr_install_notice = Some((ok, message.clone()));
                if ok {
                    if let Some(model) = model_path {
                        let (cfg, sources) =
                            AiConfig::load_with_sources(Some(&self.paths.config_path));
                        if let Ok(client) = AiClient::from_config(cfg.clone()) {
                            self.ai = Arc::new(client);
                        }
                        let bin_written = bin_path.is_some();
                        if let Some(bin) = bin_path {
                            self.settings.settings_draft.whisper_cpp_bin_edit =
                                TextEdit::new(bin.to_string_lossy().into_owned());
                        }
                        self.settings.settings_draft.whisper_cpp_model_edit =
                            TextEdit::new(model.to_string_lossy().into_owned());
                        let (cur_bin, cur_model) =
                            self.settings.settings_draft.current_whisper_paths();
                        if bin_written {
                            self.settings.settings_draft.whisper_paths_baseline.0 = cur_bin;
                        }
                        self.settings.settings_draft.whisper_paths_baseline.1 = cur_model;
                        self.settings.settings_draft.whisper_paths_dirty =
                            self.settings.settings_draft.current_whisper_paths()
                                != self.settings.settings_draft.whisper_paths_baseline;
                        self.settings.selected_whisper_model_tier =
                            english_storage::WhisperModelTier::infer_from_model_path(Some(&model));
                        self.settings.ai_config = cfg;
                        self.settings.ai_config_sources = sources;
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
            SettingsEvent::HomebrewWhisperDetectFinished {
                bin_path,
                model_path,
                message,
            } => {
                self.settings.homebrew_whisper_detecting = false;
                self.settings.homebrew_whisper_cancel_flag = None;
                let ok = bin_path.is_some();
                self.settings.homebrew_whisper_notice = Some((ok, message.clone()));
                if let Some(bin) = bin_path {
                    let (cfg, sources) = AiConfig::load_with_sources(Some(&self.paths.config_path));
                    if let Ok(client) = AiClient::from_config(cfg.clone()) {
                        self.ai = Arc::new(client);
                    }
                    self.settings.settings_draft.whisper_cpp_bin_edit =
                        TextEdit::new(bin.to_string_lossy().into_owned());
                    let model_written = model_path.is_some();
                    if let Some(model) = model_path {
                        self.settings.settings_draft.whisper_cpp_model_edit =
                            TextEdit::new(model.to_string_lossy().into_owned());
                        self.settings.selected_whisper_model_tier =
                            english_storage::WhisperModelTier::infer_from_model_path(Some(&model));
                    }
                    let (cur_bin, cur_model) = self.settings.settings_draft.current_whisper_paths();
                    self.settings.settings_draft.whisper_paths_baseline.0 = cur_bin;
                    if model_written {
                        self.settings.settings_draft.whisper_paths_baseline.1 = cur_model;
                    }
                    self.settings.settings_draft.whisper_paths_dirty =
                        self.settings.settings_draft.current_whisper_paths()
                            != self.settings.settings_draft.whisper_paths_baseline;
                    self.settings.ai_config = cfg;
                    self.settings.ai_config_sources = sources;
                    self.logger
                        .info(&format!("Homebrew whisper-cli detected: {message}"));
                    self.messages.success(message);
                } else {
                    self.logger
                        .warn(&format!("Homebrew whisper-cli detection missed: {message}"));
                    self.messages.warning(message);
                }
            }
            _ => {}
        }
    }

    /// Explicit settings-domain error routing: updates `settings.settings_draft.test_status`
    /// without ever guessing or mutating `backup.import_status`.
    pub(crate) fn handle_settings_error(
        &mut self,
        scope: ErrorScope,
        message: &str,
        retryable: bool,
    ) {
        match scope {
            ErrorScope::AiTest => {
                self.settings.settings_draft.test_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
            ErrorScope::Settings => {
                // Legacy fallback only; never inspect or mutate backup.import_status.
                if self.settings.settings_draft.test_status.is_loading() {
                    self.settings.settings_draft.test_status = AsyncStatus::Error {
                        message: message.to_owned(),
                        retryable,
                    };
                }
            }
            _ => {}
        }
    }

    // ─── Profile & TTS Preferences ────────────────────────────────────────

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
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::ProfileSaved {
                        profile: Box::new(saved),
                        toast,
                        refresh,
                    }));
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
        self.settings.openai_tts_cooldown_until_ms = 0;
        if mode == TtsMode::Local {
            self.settings.tts_state.notice = None;
            let client = self.settings.local_tts.client();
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
        self.settings
            .local_tts
            .client()
            .set_voice(clean_non_empty(&clean));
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
        self.settings
            .local_tts
            .client()
            .set_rate(f64::from(clamped));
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
