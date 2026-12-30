use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use english_ai::{AiClient, AiConfig};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::settings::SettingsEvent;
use crate::state::{AppState, now_utc_ms};

pub const DEFAULT_ECDICT_DOWNLOAD_URL: &str =
    "https://github.com/skywind3000/ECDICT/releases/download/1.0.28/ecdict-sqlite-28.zip";
pub const MIRROR_ECDICT_DOWNLOAD_URL: &str = "https://gh-proxy.com/https://github.com/skywind3000/ECDICT/releases/download/1.0.28/ecdict-sqlite-28.zip";

/// Built-in official and default mirror URLs share the pinned official SHA-256 and byte size
/// (verified byte-identical); custom mirror URLs get strict size/schema/row-count limits without
/// pinning the official hash.
pub fn ecdict_options_for_url(url: &str) -> english_storage::EcdictInstallOptions {
    let t = url.trim();
    if t == DEFAULT_ECDICT_DOWNLOAD_URL || t == MIRROR_ECDICT_DOWNLOAD_URL {
        english_storage::EcdictInstallOptions::official()
    } else {
        english_storage::EcdictInstallOptions::default()
    }
}

impl AppState {
    // ─── Cache Maintenance ────────────────────────────────────────────────

    pub fn clear_tts_cache(&mut self) {
        if self.settings.tts_cache_clearing {
            return;
        }
        // Release any active cached-TTS player handle first (important on Windows so open
        // `.mp3` files do not trigger sharing violations during deletion).
        let playing_tts_cache = self.hybrid_audio.lock().ok().is_some_and(|mut hybrid| {
            hybrid
                .audio_mut()
                .unload_if_under(&self.paths.tts_cache_dir)
        });
        if playing_tts_cache {
            self.stop_all_audio();
        }
        self.settings.active_tts_playback = None;
        self.settings.tts_cache_clearing = true;
        let paths = self.paths.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                paths.clear_tts_cache_tolerant().map_err(|e| e.to_string())
            })
            .await;
            let ev = match res {
                Ok(inner) => AppEvent::Settings(SettingsEvent::TtsCacheCleared(inner)),
                Err(e) => AppEvent::Settings(SettingsEvent::TtsCacheCleared(Err(format!(
                    "后台清理任务异常：{e}"
                )))),
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub(crate) fn on_tts_cache_cleared(
        &mut self,
        res: Result<crate::paths::TtsCacheClearReport, String>,
    ) {
        self.settings.tts_cache_clearing = false;
        match res {
            Ok(rep) if rep.removed_files == 0 && rep.skipped_files == 0 => {
                self.toast_keyed(
                    "tts-cache-clear",
                    antd_rune::prelude::NoticeKind::Info,
                    "TTS 缓存目录当前为空",
                );
            }
            Ok(rep) if rep.removed_files == 0 && rep.skipped_files > 0 => {
                self.toast_keyed(
                    "tts-cache-clear",
                    antd_rune::prelude::NoticeKind::Warning,
                    format!(
                        "有 {} 个 TTS 缓存文件正被占用，已跳过清理",
                        rep.skipped_files
                    ),
                );
            }
            Ok(rep) => {
                let bytes = rep.reclaimed_bytes;
                let size_label = if bytes >= 1024 * 1024 {
                    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
                } else {
                    format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
                };
                if rep.skipped_files > 0 {
                    self.toast_keyed(
                        "tts-cache-clear",
                        antd_rune::prelude::NoticeKind::Warning,
                        format!(
                            "已清理 {} 个 TTS 缓存文件（释放 {size_label}），另有 {} 个被占用已跳过",
                            rep.removed_files, rep.skipped_files
                        ),
                    );
                } else {
                    self.toast_keyed(
                        "tts-cache-clear",
                        antd_rune::prelude::NoticeKind::Success,
                        format!(
                            "已清理 {} 个 TTS 缓存文件（释放 {size_label}）",
                            rep.removed_files
                        ),
                    );
                }
            }
            Err(e) => {
                self.toast_keyed(
                    "tts-cache-clear",
                    antd_rune::prelude::NoticeKind::Error,
                    format!("清理 TTS 缓存失败：{e}"),
                );
            }
        }
    }

    // ─── Settings: External ECDICT & AI Config Save + Test ────────────────

    pub fn attach_external_ecdict_path(&mut self, path: PathBuf) {
        let storage = Arc::clone(&self.storage);
        let mut profile = self.profile.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let path_str = path.to_string_lossy().into_owned();
            let res =
                tokio::task::spawn_blocking(move || -> Result<(String, Option<usize>), String> {
                    let mut st = storage.lock().map_err(|e| e.to_string())?;
                    st.attach_external_ecdict(&path)
                        .map_err(|e| e.to_string())?;
                    profile.external_ecdict_path = Some(path_str.clone());
                    profile.updated_at = now_utc_ms();
                    st.upsert_learner_profile(&profile)
                        .map_err(|e| e.to_string())?;
                    Ok((path_str, st.external_ecdict_count()))
                })
                .await;
            match res {
                Ok(Ok((p, entry_count))) => {
                    let count_suffix = entry_count
                        .map(|c| format!("（{c} 词条）"))
                        .unwrap_or_default();
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                        attached: true,
                        path: Some(p.clone()),
                        entry_count,
                        message: format!("已挂载外部词典{count_suffix}：{p}"),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                        attached: false,
                        path: None,
                        entry_count: None,
                        message: format!("挂载失败：{message}"),
                    }));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                        attached: false,
                        path: None,
                        entry_count: None,
                        message: format!("挂载失败：{e}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn cancel_ecdict_download(&mut self) {
        if let Some(flag) = self.settings.ecdict_cancel_flag.as_ref() {
            flag.store(true, Ordering::SeqCst);
            self.settings.settings_draft.ecdict_download_stage = Some("正在取消下载...".to_owned());
        }
    }

    pub fn download_and_attach_ecdict(&mut self) {
        let raw = self
            .settings
            .settings_draft
            .ecdict_url_edit
            .text
            .trim()
            .to_owned();
        let url = if raw.is_empty() {
            DEFAULT_ECDICT_DOWNLOAD_URL.to_owned()
        } else {
            raw
        };
        self.download_and_attach_ecdict_from_url(url);
    }

    pub fn download_and_attach_ecdict_from_url(&mut self, url: String) {
        let trimmed = url.trim().to_owned();
        let opts = ecdict_options_for_url(&trimmed);
        self.download_and_attach_ecdict_with_options(trimmed, opts);
    }

    /// Orchestrates layered download + candidate validation + atomic install.
    ///
    /// - HTTP streaming download runs in `english-ai` (writes unique `.download.tmp`, cleans on error/cancel).
    /// - Extraction + hash/schema/row-count validation runs in `english-storage` WITHOUT `storage.lock()`
    ///   and WITHOUT detaching or touching the currently attached dictionary.
    /// - Only after validation succeeds do we briefly lock `storage` to swap and attach (with `.prev` rollback).
    pub fn download_and_attach_ecdict_with_options(
        &mut self,
        url: String,
        mut opts: english_storage::EcdictInstallOptions,
    ) {
        if self.settings.settings_draft.ecdict_downloading {
            return;
        }
        let trimmed = url.trim().to_owned();
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            self.settings.settings_draft.ecdict_notice = Some((
                false,
                "请输入有效的 http:// 或 https:// 下载地址。".to_owned(),
            ));
            return;
        }

        let prev_attached = self.settings.ecdict_attached;
        let prev_path = self.profile.external_ecdict_path.clone();
        let prev_count = self.settings.ecdict_entry_count;

        self.settings.settings_draft.ecdict_downloading = true;
        self.settings.settings_draft.ecdict_download_pct = 0.0;
        self.settings.settings_draft.ecdict_download_stage = Some("正在连接下载源...".to_owned());
        self.settings.settings_draft.ecdict_notice = None;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.settings.ecdict_cancel_flag = Some(Arc::clone(&cancel_flag));
        opts.cancel_flag = Some(Arc::clone(&cancel_flag));

        let storage = Arc::clone(&self.storage);
        let dict_dir = self.paths.dict_dir.clone();
        let dest = self.paths.default_ecdict_path();
        let zip_tmp = dict_dir.join(format!("ecdict-{}.download.tmp", Uuid::new_v4()));
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            const CANCELLED: &str = "__CANCELLED__";

            let run: Result<(String, usize), String> = async {
                // 1. Stream download via english-ai (no direct reqwest/zip in english-app).
                let tx_prog = tx.clone();
                let dl_res = english_ai::download_to_file_with_progress(
                    english_ai::DownloadRequest {
                        url: trimmed.clone(),
                        dest_path: zip_tmp.clone(),
                        max_bytes: opts.max_zip_bytes,
                        stall_timeout_secs: None,
                        cancel_flag: opts.cancel_flag.clone(),
                    },
                    move |downloaded, total| {
                        let dmb = downloaded as f64 / (1024.0 * 1024.0);
                        let stage = match total {
                            Some(t) if t > 0 => {
                                let tmb = t as f64 / (1024.0 * 1024.0);
                                format!("正在下载 {dmb:.1} / {tmb:.1} MB...")
                            }
                            _ => format!("正在下载 {dmb:.1} MB..."),
                        };
                        let _ = tx_prog.send(AppEvent::Settings(
                            SettingsEvent::EcdictDownloadProgress {
                                downloaded_bytes: downloaded,
                                total_bytes: total,
                                stage,
                            },
                        ));
                    },
                )
                .await;

                if let Err(e) = dl_res {
                    return Err(if matches!(e, english_ai::AiError::Cancelled) {
                        CANCELLED.to_owned()
                    } else {
                        format!("下载失败：{e}")
                    });
                }
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(CANCELLED.to_owned());
                }

                // 2. Extract + validate candidate in background WITHOUT Storage lock and WITHOUT touching old dict.
                let _ = tx.send(AppEvent::Settings(SettingsEvent::EcdictDownloadProgress {
                    downloaded_bytes: 100,
                    total_bytes: Some(100),
                    stage: "正在解压并预校验词典（当前词典保持可用）...".to_owned(),
                }));
                let zip_c = zip_tmp.clone();
                let dest_c = dest.clone();
                let opts_c = opts.clone();
                let prep = tokio::task::spawn_blocking(move || {
                    english_storage::prepare_ecdict_candidate_from_zip(&zip_c, &dest_c, &opts_c)
                })
                .await;
                let mut cand = match prep {
                    Ok(Ok(c)) => c,
                    Ok(Err(english_storage::StorageError::Cancelled)) => {
                        return Err(CANCELLED.to_owned());
                    }
                    Ok(Err(e)) => return Err(e.to_string()),
                    Err(e) => return Err(format!("词典预校验任务异常：{e}")),
                };
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(CANCELLED.to_owned());
                }

                // 3. Brief lock for atomic swap + attach + profile path update.
                let dest_for_lock = dest.clone();
                let tx2 = tx.clone();
                let _ = tx2.send(AppEvent::Settings(SettingsEvent::EcdictDownloadProgress {
                    downloaded_bytes: 100,
                    total_bytes: Some(100),
                    stage: "正在原子替换并挂载词典...".to_owned(),
                }));
                let swap = tokio::task::spawn_blocking(move || -> Result<(String, usize), String> {
                    let mut st = storage.lock().map_err(|e| e.to_string())?;
                    let installed_count = st
                        .install_validated_ecdict_candidate(&mut cand, &dest_for_lock)
                        .map_err(|e| e.to_string())?;
                    let dest_str = dest_for_lock.to_string_lossy().into_owned();
                    let mut prof = st
                        .get_learner_profile()
                        .map_err(|e| e.to_string())?
                        .unwrap_or_default();
                    prof.external_ecdict_path = Some(dest_str.clone());
                    prof.updated_at = now_utc_ms().max(prof.updated_at.saturating_add(1));
                    st.upsert_learner_profile(&prof)
                        .map_err(|e| e.to_string())?;
                    Ok((dest_str, installed_count))
                })
                .await;
                match swap {
                    Ok(Ok(ok)) => Ok(ok),
                    Ok(Err(message)) => Err(message),
                    Err(e) => Err(format!("词典替换任务异常：{e}")),
                }
            }
            .await;

            let _ = tokio::fs::remove_file(&zip_tmp).await;

            let ev = match run {
                Ok((dest_str, entry_count)) => {
                    AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                        attached: true,
                        path: Some(dest_str.clone()),
                        entry_count: Some(entry_count),
                        message: format!(
                            "已下载并挂载完整 ECDICT（{entry_count} 词条，已通过完整性校验）：{dest_str}"
                        ),
                    })
                }
                Err(message) => {
                    let display_msg = if message == CANCELLED {
                        "已取消完整 ECDICT 下载，当前词典未受影响。".to_owned()
                    } else {
                        format!("下载或安装失败（原有词典未受影响）：{message}")
                    };
                    AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                        attached: prev_attached,
                        path: prev_path,
                        entry_count: prev_count,
                        message: display_msg,
                    })
                }
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn detach_external_ecdict(&mut self) {
        let storage = Arc::clone(&self.storage);
        let mut profile = self.profile.clone();
        profile.external_ecdict_path = None;
        profile.updated_at = now_utc_ms();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut st = storage.lock().map_err(|e| e.to_string())?;
                st.detach_external_ecdict();
                st.upsert_learner_profile(&profile)
                    .map_err(|e| e.to_string())
            })
            .await;
            let _ = tx.send(AppEvent::Settings(SettingsEvent::EcdictStatusChanged {
                attached: false,
                path: None,
                entry_count: None,
                message: "已卸载外部词典，继续使用内置离线词典。".to_owned(),
            }));
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn apply_ai_preset(&mut self, preset: &english_ai::ProviderPreset) {
        self.settings.settings_draft.base_url_edit = TextEdit::new(preset.base_url);
        self.settings.settings_draft.chat_path_edit = TextEdit::new(preset.chat_path);
        self.settings.settings_draft.model_edit = TextEdit::new(preset.model);
        if let Some(key) = preset.default_api_key_placeholder
            && self
                .settings
                .settings_draft
                .api_key_edit
                .text
                .trim()
                .is_empty()
        {
            self.settings.settings_draft.api_key_edit = TextEdit::new(key);
            self.settings.settings_draft.api_key_dirty = true;
        }
        self.settings.settings_draft.test_status = AsyncStatus::Idle;
    }

    pub fn save_and_test_ai_config(&mut self, run_test: bool) {
        let timeout_secs = self
            .settings
            .settings_draft
            .timeout_secs_edit
            .text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(30);
        let whisper_timeout_secs = self
            .settings
            .settings_draft
            .whisper_timeout_secs_edit
            .text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| self.settings.ai_config.whisper_timeout_secs.max(1));
        let bin_str = self
            .settings
            .settings_draft
            .whisper_cpp_bin_edit
            .text
            .trim();
        let model_path_str = self
            .settings
            .settings_draft
            .whisper_cpp_model_edit
            .text
            .trim();

        let file_cfg = AiConfig {
            base_url: self
                .settings
                .settings_draft
                .base_url_edit
                .text
                .trim()
                .trim_end_matches('/')
                .to_owned(),
            chat_path: self
                .settings
                .settings_draft
                .chat_path_edit
                .text
                .trim()
                .to_owned(),
            api_key: self
                .settings
                .settings_draft
                .api_key_edit
                .text
                .trim()
                .to_owned(),
            model: self
                .settings
                .settings_draft
                .model_edit
                .text
                .trim()
                .to_owned(),
            whisper_model: self
                .settings
                .settings_draft
                .whisper_model_edit
                .text
                .trim()
                .to_owned(),
            whisper_cpp_bin: (!bin_str.is_empty()).then(|| PathBuf::from(bin_str)),
            whisper_cpp_model: (!model_path_str.is_empty()).then(|| PathBuf::from(model_path_str)),
            timeout_secs,
            whisper_timeout_secs,
        };

        let write_api_key = self
            .settings
            .settings_draft
            .should_write_api_key(&file_cfg.api_key);
        let (draft_bin, draft_model) = self.settings.settings_draft.current_whisper_paths();
        let write_whisper = self.settings.settings_draft.whisper_paths_dirty
            || draft_bin != self.settings.settings_draft.whisper_paths_baseline.0
            || draft_model != self.settings.settings_draft.whisper_paths_baseline.1;

        if let Err(e) =
            file_cfg.save_ai_settings_to_file(&self.paths.config_path, write_api_key, write_whisper)
        {
            self.settings.settings_draft.test_status = AsyncStatus::Error {
                message: format!("写入 config.toml 失败：{e}"),
                retryable: false,
            };
            self.logger
                .error(&format!("保存 AI 配置写入 config.toml 失败: {e}"));
            return;
        }

        if write_whisper {
            self.settings.settings_draft.whisper_paths_baseline = (draft_bin, draft_model);
            self.settings.settings_draft.whisper_paths_dirty = false;
        } else {
            let (file_cfg, _) = AiConfig::load_with_lookup(Some(&self.paths.config_path), |_| None);
            self.settings.settings_draft.whisper_cpp_bin_edit = TextEdit::new(
                file_cfg
                    .whisper_cpp_bin
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            self.settings.settings_draft.whisper_cpp_model_edit = TextEdit::new(
                file_cfg
                    .whisper_cpp_model
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            self.settings.settings_draft.whisper_paths_baseline =
                self.settings.settings_draft.current_whisper_paths();
            self.settings.settings_draft.whisper_paths_dirty = false;
        }

        let (effective_cfg, sources) = AiConfig::load_with_sources(Some(&self.paths.config_path));
        if let Ok(client) = AiClient::from_config(effective_cfg.clone()) {
            self.ai = Arc::new(client);
        }
        let _ = self
            .event_tx
            .send(AppEvent::Settings(SettingsEvent::AiConfigSaved {
                config: Box::new(effective_cfg),
                sources: Box::new(sources),
            }));

        if !run_test {
            return;
        }

        self.settings.settings_draft.test_status =
            AsyncStatus::Loading("正在测试 AI 连接...".to_owned());
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.test_connection().await {
                Ok(res) => {
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::AiConnectionTested(res)));
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::AiTest,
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
}
