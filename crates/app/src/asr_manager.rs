use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use english_ai::{
    AiConfig, AiError, ConfigValueSource, DownloadRequest, download_to_file_with_progress,
};
use english_storage::{
    AsrBundleFormat, AsrBundleLimits, HOMEBREW_PROBE_TIMEOUT, HOMEBREW_WHISPER_CANDIDATES,
    StorageError, WhisperModelTier, commit_prepared_whisper_bin, install_verified_whisper_model,
    official_bin_bundle_for_current_platform, prepare_whisper_bundle_from_archive,
    probe_whisper_cli_candidates,
};
use uuid::Uuid;

use crate::events::{AppEvent, ErrorScope};
use crate::settings::SettingsEvent;
use crate::state::AppState;

/// Recommended minimum local Whisper timeout (in seconds) when using the `small.en` tier on CPU.
pub const SMALL_TIER_RECOMMENDED_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone)]
pub struct OfflineAsrInstallOptions {
    pub bin_url: String,
    pub model_url: String,
    pub format: AsrBundleFormat,
    pub bin_sha256: Option<String>,
    pub bin_bytes: Option<u64>,
    pub model_sha256: Option<String>,
    pub model_bytes: Option<u64>,
    pub model_file_name: String,
    pub asr_root: PathBuf,
    pub limits: AsrBundleLimits,
    /// When `true`, skips downloading/installing the `whisper.cpp` binary archive and installs
    /// ONLY the verified ggml model, patching only `[ai].whisper_cpp_model` in `config.toml`.
    pub model_only: bool,
}

impl OfflineAsrInstallOptions {
    /// Built-in official options for the current desktop platform with default `base.en` tier
    /// (`None` where upstream publishes no prebuilt CLI archive, e.g. macOS).
    pub fn official(asr_root: PathBuf) -> Option<Self> {
        Self::official_for_tier(asr_root, WhisperModelTier::Base)
    }

    /// Built-in official full-bundle options (binary + selected ggml tier) for supported targets.
    pub fn official_for_tier(asr_root: PathBuf, tier: WhisperModelTier) -> Option<Self> {
        let (bin_url, format, sha, bytes) = official_bin_bundle_for_current_platform()?;
        Some(Self {
            bin_url: bin_url.to_owned(),
            model_url: tier.model_url().to_owned(),
            format,
            bin_sha256: Some(sha.to_owned()),
            bin_bytes: Some(bytes),
            model_sha256: Some(tier.model_sha256().to_owned()),
            model_bytes: Some(tier.model_bytes()),
            model_file_name: tier.model_file_name().to_owned(),
            asr_root,
            limits: AsrBundleLimits::default(),
            model_only: false,
        })
    }

    /// Model-only installation options for any tier (used on platforms without prebuilt CLI
    /// archives such as macOS, or when switching model tiers without reinstalling the binary).
    pub fn model_only_for_tier(asr_root: PathBuf, tier: WhisperModelTier) -> Self {
        Self {
            bin_url: String::new(),
            model_url: tier.model_url().to_owned(),
            format: AsrBundleFormat::Zip,
            bin_sha256: None,
            bin_bytes: None,
            model_sha256: Some(tier.model_sha256().to_owned()),
            model_bytes: Some(tier.model_bytes()),
            model_file_name: tier.model_file_name().to_owned(),
            asr_root,
            limits: AsrBundleLimits::default(),
            model_only: true,
        }
    }
}

type BgOutcome<T> = std::result::Result<english_storage::Result<T>, tokio::task::JoinError>;

fn flatten_bg<T>(res: BgOutcome<T>) -> std::result::Result<T, (bool, String)> {
    match res {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(StorageError::Cancelled)) => Err((true, "已取消离线转写组件安装。".to_owned())),
        Ok(Err(e)) => Err((false, e.to_string())),
        Err(e) => Err((false, format!("离线转写安装后台任务异常：{e}"))),
    }
}

fn is_cancelled(cancel: &Arc<AtomicBool>) -> bool {
    cancel.load(Ordering::SeqCst)
}

impl AppState {
    /// Updates the in-memory tier selector ONLY. Never modifies `config.toml` or overwrites any
    /// user-entered custom `whisper_cpp_model` path until the user explicitly clicks apply/download.
    pub fn select_whisper_model_tier(&mut self, tier: WhisperModelTier) {
        self.settings.selected_whisper_model_tier = tier;
    }

    pub fn download_and_install_offline_asr(&mut self) {
        let asr_root = self.paths.assets_dir.join("asr");
        let tier = self.settings.selected_whisper_model_tier;
        let opts = match OfflineAsrInstallOptions::official_for_tier(asr_root.clone(), tier) {
            Some(full) => full,
            None => OfflineAsrInstallOptions::model_only_for_tier(asr_root, tier),
        };
        self.download_and_install_offline_asr_with_options(opts);
    }

    pub fn cancel_offline_asr_install(&mut self) {
        if let Some(flag) = &self.settings.asr_cancel_flag {
            flag.store(true, Ordering::SeqCst);
            self.settings.asr_install_stage = Some("正在取消离线转写下载...".to_owned());
        }
        if let Some(flag) = &self.settings.homebrew_whisper_cancel_flag {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn download_and_install_offline_asr_with_options(
        &mut self,
        opts: OfflineAsrInstallOptions,
    ) {
        if self.settings.asr_installing || self.settings.homebrew_whisper_detecting {
            return;
        }
        let bin_url = opts.bin_url.trim().to_owned();
        let model_url = opts.model_url.trim().to_owned();
        let valid_http = |u: &str| u.starts_with("http://") || u.starts_with("https://");
        if (!opts.model_only && !valid_http(&bin_url)) || !valid_http(&model_url) {
            self.settings.asr_install_notice = Some((
                false,
                "离线转写下载地址必须是 http:// 或 https:// 开头。".to_owned(),
            ));
            return;
        }

        let asr_root = opts.asr_root.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.settings.asr_cancel_flag = Some(Arc::clone(&cancel_flag));
        self.settings.asr_installing = true;
        self.settings.asr_install_pct = 0.0;
        self.settings.asr_install_stage = Some(if opts.model_only {
            format!("正在连接模型下载源（{}）...", opts.model_file_name)
        } else {
            "正在连接离线转写下载源...".to_owned()
        });
        self.settings.asr_install_notice = None;

        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let config_path = self.paths.config_path.clone();

        self.runtime.spawn(async move {
            let bin_dl_tmp = asr_root.join(format!(".bin-download-{}.tmp", Uuid::new_v4()));
            let model_dl_tmp = asr_root.join(format!(".model-download-{}.tmp", Uuid::new_v4()));
            let mut opts_clean = opts.clone();
            opts_clean.bin_url = bin_url;
            opts_clean.model_url = model_url;

            let run: std::result::Result<(Option<PathBuf>, PathBuf), (bool, String)> = async {
                if let Err(e) = tokio::fs::create_dir_all(&asr_root).await {
                    return Err((false, format!("创建 assets/asr 目录失败：{e}")));
                }

                let installed_bin = if opts_clean.model_only {
                    None
                } else {
                    // 1. Download binary archive (0% -> 38% overall).
                    let tx_b = tx.clone();
                    let w_b = waker.clone();
                    let dl_bin = download_to_file_with_progress(
                        DownloadRequest {
                            url: opts_clean.bin_url.clone(),
                            dest_path: bin_dl_tmp.clone(),
                            max_bytes: opts_clean.limits.max_archive_bytes,
                            stall_timeout_secs: None,
                            cancel_flag: Some(Arc::clone(&cancel_flag)),
                        },
                        move |downloaded, total| {
                            let mb = downloaded as f64 / (1024.0 * 1024.0);
                            let (pct, stage) = match total {
                                Some(t) if t > 0 => {
                                    let tmb = t as f64 / (1024.0 * 1024.0);
                                    let p = (downloaded as f32 / t as f32 * 38.0).clamp(0.0, 37.5);
                                    (
                                        p,
                                        format!(
                                            "正在下载 whisper.cpp 程序包（1/2）：{mb:.1}/{tmb:.1} MB..."
                                        ),
                                    )
                                }
                                _ => (
                                    3.0,
                                    format!("正在下载 whisper.cpp 程序包（1/2）：{mb:.1} MB..."),
                                ),
                            };
                            let _ = tx_b.send(AppEvent::Settings(
                                SettingsEvent::AsrInstallProgress {
                                    percent: pct,
                                    stage,
                                },
                            ));
                            if let Some(w) = &w_b {
                                w();
                            }
                        },
                    )
                    .await;
                    if let Err(e) = dl_bin {
                        if is_cancelled(&cancel_flag) || matches!(e, AiError::Cancelled) {
                            return Err((
                                true,
                                "已取消离线转写组件下载，未修改现有配置。".to_owned(),
                            ));
                        }
                        return Err((false, format!("程序包下载失败：{e}")));
                    }
                    if is_cancelled(&cancel_flag) {
                        return Err((
                            true,
                            "已取消离线转写组件下载，未修改现有配置。".to_owned(),
                        ));
                    }

                    // 2. Prepare candidate staging without touching existing bin/.
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::AsrInstallProgress {
                        percent: 39.0,
                        stage: "正在解压并校验程序包（旧版本保持可用）...".to_owned(),
                    }));
                    let a_root_p = asr_root.clone();
                    let bin_tmp_p = bin_dl_tmp.clone();
                    let fmt = opts_clean.format;
                    let b_sha = opts_clean.bin_sha256.clone();
                    let b_bytes = opts_clean.bin_bytes;
                    let limits1 = opts_clean.limits;
                    let cf1 = Some(Arc::clone(&cancel_flag));
                    let prep_res = tokio::task::spawn_blocking(move || {
                        prepare_whisper_bundle_from_archive(
                            &bin_tmp_p,
                            &a_root_p,
                            fmt,
                            b_sha.as_deref(),
                            b_bytes,
                            &limits1,
                            cf1,
                        )
                    })
                    .await;
                    let mut prepared = flatten_bg(prep_res)?;
                    if is_cancelled(&cancel_flag) {
                        return Err((
                            true,
                            "已取消离线转写组件安装，未替换原程序。".to_owned(),
                        ));
                    }

                    // 3. Atomic swap bin directory.
                    let _ = tx.send(AppEvent::Settings(SettingsEvent::AsrInstallProgress {
                        percent: 44.0,
                        stage: "正在原子切换 whisper.cpp 程序目录...".to_owned(),
                    }));
                    let a_root_c = asr_root.clone();
                    let commit_res = tokio::task::spawn_blocking(move || {
                        commit_prepared_whisper_bin(&a_root_c, &mut prepared)
                    })
                    .await;
                    let bin = flatten_bg(commit_res)?;
                    let _ = tokio::fs::remove_file(&bin_dl_tmp).await;

                    if is_cancelled(&cancel_flag) {
                        return Err((
                            true,
                            "已取消离线转写模型下载，配置路径未更新。".to_owned(),
                        ));
                    }
                    Some(bin)
                };

                // 4. Download ggml model (0% -> 94.5% for model_only, 45% -> 94.5% for full bundle).
                let tx_m = tx.clone();
                let w_m = waker.clone();
                let model_only = opts_clean.model_only;
                let model_label = opts_clean.model_file_name.clone();
                let dl_model = download_to_file_with_progress(
                    DownloadRequest {
                        url: opts_clean.model_url.clone(),
                        dest_path: model_dl_tmp.clone(),
                        max_bytes: opts_clean.limits.max_model_bytes,
                        stall_timeout_secs: None,
                        cancel_flag: Some(Arc::clone(&cancel_flag)),
                    },
                    move |downloaded, total| {
                        let mb = downloaded as f64 / (1024.0 * 1024.0);
                        let (base_pct, span_pct, step_tag) = if model_only {
                            (0.0_f32, 94.5_f32, "")
                        } else {
                            (45.0_f32, 49.5_f32, "（2/2）")
                        };
                        let (pct, stage) = match total {
                            Some(t) if t > 0 => {
                                let tmb = t as f64 / (1024.0 * 1024.0);
                                let p = (base_pct + downloaded as f32 / t as f32 * span_pct)
                                    .clamp(base_pct, 94.5);
                                (
                                    p,
                                    format!(
                                        "正在下载 ggml 模型 {model_label}{step_tag}：{mb:.1}/{tmb:.1} MB..."
                                    ),
                                )
                            }
                            _ => (
                                base_pct + 5.0,
                                format!(
                                    "正在下载 ggml 模型 {model_label}{step_tag}：{mb:.1} MB..."
                                ),
                            ),
                        };
                        let _ = tx_m.send(AppEvent::Settings(SettingsEvent::AsrInstallProgress {
                            percent: pct,
                            stage,
                        }));
                        if let Some(w) = &w_m {
                            w();
                        }
                    },
                )
                .await;
                if let Err(e) = dl_model {
                    if is_cancelled(&cancel_flag) || matches!(e, AiError::Cancelled) {
                        return Err((
                            true,
                            "已取消离线转写模型下载，未更新配置路径。".to_owned(),
                        ));
                    }
                    return Err((false, format!("模型下载失败：{e}")));
                }

                // 5. Verify and atomically install model.
                let _ = tx.send(AppEvent::Settings(SettingsEvent::AsrInstallProgress {
                    percent: 96.0,
                    stage: "正在校验模型 SHA-256 与 GGML 文件头...".to_owned(),
                }));
                let a_root_m = asr_root.clone();
                let model_tmp_m = model_dl_tmp.clone();
                let m_name = opts_clean.model_file_name.clone();
                let m_sha = opts_clean.model_sha256.clone();
                let m_bytes = opts_clean.model_bytes;
                let limits2 = opts_clean.limits;
                let cf2 = Some(Arc::clone(&cancel_flag));
                let inst_model_res = tokio::task::spawn_blocking(move || {
                    install_verified_whisper_model(
                        &model_tmp_m,
                        &a_root_m,
                        &m_name,
                        m_sha.as_deref(),
                        m_bytes,
                        &limits2,
                        cf2,
                    )
                })
                .await;
                let installed_model = flatten_bg(inst_model_res)?;
                let _ = tokio::fs::remove_file(&model_dl_tmp).await;

                if is_cancelled(&cancel_flag) {
                    return Err((true, "已取消离线转写组件安装。".to_owned()));
                }

                // 6. Patch ONLY target whisper key(s) in config.toml under shared atomic lock.
                let _ = tx.send(AppEvent::Settings(SettingsEvent::AsrInstallProgress {
                    percent: 99.0,
                    stage: "正在写入本地 config.toml 并启用离线转写...".to_owned(),
                }));
                let cfg_p = config_path.clone();
                let bin_for_cfg = installed_bin.clone();
                let model_for_cfg = installed_model.clone();
                let cfg_res = tokio::task::spawn_blocking(move || match bin_for_cfg {
                    Some(bin) => english_ai::patch_whisper_paths_in_config(
                        &cfg_p,
                        &bin,
                        &model_for_cfg,
                    )
                    .map_err(|e| e.to_string()),
                    None => english_ai::patch_whisper_model_in_config(&cfg_p, &model_for_cfg)
                        .map_err(|e| e.to_string()),
                })
                .await;
                match cfg_res {
                    Ok(Ok(())) => {}
                    Ok(Err(msg)) => {
                        return Err((false, format!("写入 config.toml 失败：{msg}")));
                    }
                    Err(e) => {
                        return Err((false, format!("写入配置任务异常：{e}")));
                    }
                }

                Ok((installed_bin, installed_model))
            }
            .await;

            // Always clean any remaining download temp files.
            let _ = tokio::fs::remove_file(&bin_dl_tmp).await;
            let _ = tokio::fs::remove_file(&model_dl_tmp).await;

            let ev = match run {
                Ok((bin, model)) => {
                    let fname = model
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let msg = if bin.is_some() {
                        format!(
                            "离线语音转写已就绪：{fname}（模型已校验并启用，离线转写无需 API Key；路径仅保存在 config.toml）"
                        )
                    } else {
                        format!(
                            "已下载并应用离线语音模型：{fname}（仅更新模型路径，未改动 whisper-cli 二进制路径；路径仅保存在 config.toml）"
                        )
                    };
                    AppEvent::Settings(SettingsEvent::AsrInstallFinished {
                        ok: true,
                        cancelled: false,
                        message: msg,
                        bin_path: bin,
                        model_path: Some(model),
                    })
                }
                Err((cancelled, msg)) => AppEvent::Settings(SettingsEvent::AsrInstallFinished {
                    ok: false,
                    cancelled,
                    message: msg,
                    bin_path: None,
                    model_path: None,
                }),
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Probes macOS Homebrew standard `whisper-cli` candidate locations asynchronously off the UI
    /// thread with a bounded per-candidate timeout.
    pub fn detect_homebrew_whisper_cli(&mut self) {
        let candidates: Vec<PathBuf> = HOMEBREW_WHISPER_CANDIDATES
            .iter()
            .map(PathBuf::from)
            .collect();
        self.detect_whisper_cli_with_candidates(candidates, HOMEBREW_PROBE_TIMEOUT);
    }

    /// Injectable version of Homebrew `whisper-cli` detection used by tests and platform wrapper.
    pub fn detect_whisper_cli_with_candidates(
        &mut self,
        candidates: Vec<PathBuf>,
        probe_timeout: Duration,
    ) {
        if self.settings.homebrew_whisper_detecting || self.settings.asr_installing {
            return;
        }
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.settings.homebrew_whisper_cancel_flag = Some(Arc::clone(&cancel_flag));
        self.settings.homebrew_whisper_detecting = true;
        self.settings.homebrew_whisper_notice = None;

        let config_path = self.paths.config_path.clone();
        let selected_tier_model = self
            .paths
            .assets_dir
            .join("asr")
            .join("models")
            .join(self.settings.selected_whisper_model_tier.model_file_name());
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let outcome = tokio::task::spawn_blocking(move || {
                let (hit, diagnostics) = probe_whisper_cli_candidates(
                    &candidates,
                    probe_timeout,
                    Some(cancel_flag.as_ref()),
                );
                let Some(bin_path) = hit else {
                    let detail = if diagnostics.is_empty() {
                        "无可用候选路径".to_owned()
                    } else {
                        diagnostics.join("；")
                    };
                    return (
                        None,
                        None,
                        format!(
                            "未检测到可用的 Homebrew whisper-cli（{detail}）。请先运行 `brew install whisper-cpp` 安装，再重试检测或手动填写路径。"
                        ),
                    );
                };

                if is_cancelled(&cancel_flag) {
                    return (None, None, "已取消 Homebrew whisper-cli 检测。".to_owned());
                }

                let managed_model_exists = selected_tier_model.is_file();
                let mut written_model: Option<PathBuf> = None;
                let mut kept_existing_model = false;

                let patch_res = english_ai::update_config_toml(&config_path, |root| {
                    let mut ai = root
                        .get("ai")
                        .and_then(toml::Value::as_table)
                        .cloned()
                        .unwrap_or_default();
                    ai.insert(
                        "whisper_cpp_bin".to_owned(),
                        toml::Value::String(bin_path.to_string_lossy().into_owned()),
                    );
                    let has_non_empty_model = ai
                        .get("whisper_cpp_model")
                        .and_then(toml::Value::as_str)
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty());
                    if has_non_empty_model {
                        kept_existing_model = true;
                    } else if managed_model_exists {
                        ai.insert(
                            "whisper_cpp_model".to_owned(),
                            toml::Value::String(
                                selected_tier_model.to_string_lossy().into_owned(),
                            ),
                        );
                        written_model = Some(selected_tier_model.clone());
                    }
                    root.insert("ai".to_owned(), toml::Value::Table(ai));
                    Ok(())
                });

                match patch_res {
                    Ok(()) => {
                        let msg = if let Some(ref m) = written_model {
                            format!(
                                "已检测到 whisper-cli（{}），并自动关联已安装的托管模型 {}。",
                                bin_path.display(),
                                m.file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            )
                        } else if kept_existing_model {
                            format!(
                                "已检测到 whisper-cli（{}）并写入 config.toml，原有模型路径已保留。",
                                bin_path.display()
                            )
                        } else {
                            format!(
                                "已检测到 whisper-cli（{}）并写入 config.toml；当前尚未配置离线模型，请点击上方按钮下载所选档位模型。",
                                bin_path.display()
                            )
                        };
                        (Some(bin_path), written_model, msg)
                    }
                    Err(e) => (
                        None,
                        None,
                        format!(
                            "已检测到 whisper-cli（{}），但写入 config.toml 失败：{e}",
                            bin_path.display()
                        ),
                    ),
                }
            })
            .await;

            let ev = match outcome {
                Ok((bin_path, model_path, message)) => {
                    AppEvent::Settings(SettingsEvent::HomebrewWhisperDetectFinished {
                        bin_path,
                        model_path,
                        message,
                    })
                }
                Err(e) => AppEvent::Settings(SettingsEvent::HomebrewWhisperDetectFinished {
                    bin_path: None,
                    model_path: None,
                    message: format!("检测 Homebrew whisper-cli 任务异常：{e}"),
                }),
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Explicitly writes `whisper_timeout_secs = 300` into `config.toml` ONLY when the current
    /// timeout comes from the built-in default (`ConfigValueSource::Default`) and is `< 300`.
    /// Never overwrites user-configured file (`File`) or environment (`Env`) timeouts.
    pub fn apply_whisper_timeout_suggestion_300(&mut self) {
        if self.settings.ai_config_sources.whisper_timeout_secs != ConfigValueSource::Default
            || self.settings.ai_config.whisper_timeout_secs >= SMALL_TIER_RECOMMENDED_TIMEOUT_SECS
        {
            return;
        }
        let config_path = self.paths.config_path.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let mut applied = false;
                english_ai::update_config_toml(&config_path, |root| {
                    let mut ai = root
                        .get("ai")
                        .and_then(toml::Value::as_table)
                        .cloned()
                        .unwrap_or_default();
                    let already_configured = ai
                        .get("whisper_timeout_secs")
                        .and_then(toml::Value::as_integer)
                        .is_some_and(|v| v > 0);
                    if !already_configured {
                        ai.insert(
                            "whisper_timeout_secs".to_owned(),
                            toml::Value::Integer(SMALL_TIER_RECOMMENDED_TIMEOUT_SECS as i64),
                        );
                        root.insert("ai".to_owned(), toml::Value::Table(ai));
                        applied = true;
                    }
                    Ok(())
                })
                .map_err(|e| format!("写入本地转写超时失败：{e}"))?;
                let (config, sources) = AiConfig::load_with_sources(Some(&config_path));
                Ok((config, sources, applied))
            })
            .await;

            match res {
                Ok(Ok((config, sources, applied))) => {
                    let _ = tx.send(AppEvent::Settings(
                        SettingsEvent::WhisperTimeoutSuggestedApplied {
                            config: Box::new(config),
                            sources: Box::new(sources),
                            applied,
                        },
                    ));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Settings,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Settings,
                        message: format!("更新本地转写超时任务异常：{e}"),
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
