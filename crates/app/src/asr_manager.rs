use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use english_ai::{AiError, DownloadRequest, download_to_file_with_progress};
use english_storage::{
    AsrBundleFormat, AsrBundleLimits, StorageError, WHISPER_MODEL_BYTES, WHISPER_MODEL_FILENAME,
    WHISPER_MODEL_SHA256, WHISPER_MODEL_URL, commit_prepared_whisper_bin,
    install_verified_whisper_model, official_bin_bundle_for_current_platform,
    prepare_whisper_bundle_from_archive,
};
use uuid::Uuid;

use crate::events::AppEvent;
use crate::state::AppState;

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
}

impl OfflineAsrInstallOptions {
    /// Built-in official options for the current desktop platform (`None` where upstream
    /// publishes no prebuilt CLI archive, e.g. macOS).
    pub fn official(asr_root: PathBuf) -> Option<Self> {
        let (bin_url, format, sha, bytes) = official_bin_bundle_for_current_platform()?;
        Some(Self {
            bin_url: bin_url.to_owned(),
            model_url: WHISPER_MODEL_URL.to_owned(),
            format,
            bin_sha256: Some(sha.to_owned()),
            bin_bytes: Some(bytes),
            model_sha256: Some(WHISPER_MODEL_SHA256.to_owned()),
            model_bytes: Some(WHISPER_MODEL_BYTES),
            model_file_name: WHISPER_MODEL_FILENAME.to_owned(),
            asr_root,
            limits: AsrBundleLimits::default(),
        })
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
    pub fn download_and_install_offline_asr(&mut self) {
        let asr_root = self.paths.assets_dir.join("asr");
        match OfflineAsrInstallOptions::official(asr_root) {
            Some(opts) => self.download_and_install_offline_asr_with_options(opts),
            None => {
                self.asr_install_notice = Some((
                    false,
                    "当前平台暂无官方预编译 whisper.cpp 命令行包（macOS 请通过 Homebrew 安装 whisper-cpp 后在上方手动填写二进制与模型路径）。".to_owned(),
                ));
            }
        }
    }

    pub fn cancel_offline_asr_install(&mut self) {
        if let Some(flag) = &self.asr_cancel_flag {
            flag.store(true, Ordering::SeqCst);
            self.asr_install_stage = Some("正在取消离线转写下载...".to_owned());
        }
    }

    pub fn download_and_install_offline_asr_with_options(
        &mut self,
        opts: OfflineAsrInstallOptions,
    ) {
        if self.asr_installing {
            return;
        }
        let bin_url = opts.bin_url.trim().to_owned();
        let model_url = opts.model_url.trim().to_owned();
        let valid_http = |u: &str| u.starts_with("http://") || u.starts_with("https://");
        if !valid_http(&bin_url) || !valid_http(&model_url) {
            self.asr_install_notice = Some((
                false,
                "离线转写下载地址必须是 http:// 或 https:// 开头。".to_owned(),
            ));
            return;
        }

        let asr_root = opts.asr_root.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.asr_cancel_flag = Some(Arc::clone(&cancel_flag));
        self.asr_installing = true;
        self.asr_install_pct = 0.0;
        self.asr_install_stage = Some("正在连接离线转写下载源...".to_owned());
        self.asr_install_notice = None;

        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let config_path = self.paths.config_path.clone();

        self.runtime.spawn(async move {
            let bin_dl_tmp = asr_root.join(format!(".bin-download-{}.tmp", Uuid::new_v4()));
            let model_dl_tmp = asr_root.join(format!(".model-download-{}.tmp", Uuid::new_v4()));
            let mut opts_clean = opts.clone();
            opts_clean.bin_url = bin_url;
            opts_clean.model_url = model_url;

            let run: std::result::Result<(PathBuf, PathBuf), (bool, String)> = async {
                if let Err(e) = tokio::fs::create_dir_all(&asr_root).await {
                    return Err((false, format!("创建 assets/asr 目录失败：{e}")));
                }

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
                                (p, format!("正在下载 whisper.cpp 程序包（1/2）：{mb:.1}/{tmb:.1} MB..."))
                            }
                            _ => (3.0, format!("正在下载 whisper.cpp 程序包（1/2）：{mb:.1} MB...")),
                        };
                        let _ = tx_b.send(AppEvent::AsrInstallProgress { percent: pct, stage });
                        if let Some(w) = &w_b {
                            w();
                        }
                    },
                )
                .await;
                if let Err(e) = dl_bin {
                    if is_cancelled(&cancel_flag) || matches!(e, AiError::Cancelled) {
                        return Err((true, "已取消离线转写组件下载，未修改现有配置。".to_owned()));
                    }
                    return Err((false, format!("程序包下载失败：{e}")));
                }
                if is_cancelled(&cancel_flag) {
                    return Err((true, "已取消离线转写组件下载，未修改现有配置。".to_owned()));
                }

                // 2. Prepare candidate staging without touching existing bin/.
                let _ = tx.send(AppEvent::AsrInstallProgress {
                    percent: 39.0,
                    stage: "正在解压并校验程序包（旧版本保持可用）...".to_owned(),
                });
                let a_root_p = asr_root.clone();
                let bin_tmp_p = bin_dl_tmp.clone();
                let fmt = opts_clean.format;
                let b_sha = opts_clean.bin_sha256.clone();
                let b_bytes = opts_clean.bin_bytes;
                let limits1 = opts_clean.limits;
                let cf1 = Some(Arc::clone(&cancel_flag));
                let prep_res = tokio::task::spawn_blocking(move || {
                    prepare_whisper_bundle_from_archive(
                        &bin_tmp_p, &a_root_p, fmt, b_sha.as_deref(), b_bytes, &limits1, cf1,
                    )
                })
                .await;
                let mut prepared = flatten_bg(prep_res)?;
                if is_cancelled(&cancel_flag) {
                    return Err((true, "已取消离线转写组件安装，未替换原程序。".to_owned()));
                }

                // 3. Atomic swap bin directory.
                let _ = tx.send(AppEvent::AsrInstallProgress {
                    percent: 44.0,
                    stage: "正在原子切换 whisper.cpp 程序目录...".to_owned(),
                });
                let a_root_c = asr_root.clone();
                let commit_res = tokio::task::spawn_blocking(move || {
                    commit_prepared_whisper_bin(&a_root_c, &mut prepared)
                })
                .await;
                let installed_bin = flatten_bg(commit_res)?;
                let _ = tokio::fs::remove_file(&bin_dl_tmp).await;

                if is_cancelled(&cancel_flag) {
                    return Err((true, "已取消离线转写模型下载，配置路径未更新。".to_owned()));
                }

                // 4. Download ggml model (45% -> 95% overall).
                let tx_m = tx.clone();
                let w_m = waker.clone();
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
                        let (pct, stage) = match total {
                            Some(t) if t > 0 => {
                                let tmb = t as f64 / (1024.0 * 1024.0);
                                let p = (45.0 + downloaded as f32 / t as f32 * 50.0).clamp(45.0, 94.5);
                                (p, format!("正在下载 ggml 语音模型（2/2）：{mb:.1}/{tmb:.1} MB..."))
                            }
                            _ => (50.0, format!("正在下载 ggml 语音模型（2/2）：{mb:.1} MB...")),
                        };
                        let _ = tx_m.send(AppEvent::AsrInstallProgress { percent: pct, stage });
                        if let Some(w) = &w_m {
                            w();
                        }
                    },
                )
                .await;
                if let Err(e) = dl_model {
                    if is_cancelled(&cancel_flag) || matches!(e, AiError::Cancelled) {
                        return Err((true, "已取消离线转写模型下载，未更新配置路径。".to_owned()));
                    }
                    return Err((false, format!("模型下载失败：{e}")));
                }

                // 5. Verify and atomically install model.
                let _ = tx.send(AppEvent::AsrInstallProgress {
                    percent: 96.0,
                    stage: "正在校验模型 SHA-256 与 GGML 文件头...".to_owned(),
                });
                let a_root_m = asr_root.clone();
                let model_tmp_m = model_dl_tmp.clone();
                let m_name = opts_clean.model_file_name.clone();
                let m_sha = opts_clean.model_sha256.clone();
                let m_bytes = opts_clean.model_bytes;
                let limits2 = opts_clean.limits;
                let cf2 = Some(Arc::clone(&cancel_flag));
                let inst_model_res = tokio::task::spawn_blocking(move || {
                    install_verified_whisper_model(
                        &model_tmp_m, &a_root_m, &m_name, m_sha.as_deref(), m_bytes, &limits2, cf2,
                    )
                })
                .await;
                let installed_model = flatten_bg(inst_model_res)?;
                let _ = tokio::fs::remove_file(&model_dl_tmp).await;

                // 6. Patch ONLY whisper paths in config.toml (preserving api_key and other sections).
                let _ = tx.send(AppEvent::AsrInstallProgress {
                    percent: 99.0,
                    stage: "正在写入本地 config.toml 并启用离线转写...".to_owned(),
                });
                let cfg_p = config_path.clone();
                let bin_for_cfg = installed_bin.clone();
                let model_for_cfg = installed_model.clone();
                let cfg_res = tokio::task::spawn_blocking(move || {
                    english_ai::patch_whisper_paths_in_config(&cfg_p, &bin_for_cfg, &model_for_cfg)
                        .map_err(|e| e.to_string())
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
                Ok((bin, model)) => AppEvent::AsrInstallFinished {
                    ok: true,
                    cancelled: false,
                    message: format!(
                        "离线语音转写已就绪：{}（模型已校验并启用，离线转写无需 API Key；路径仅保存在 config.toml）",
                        model.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                    ),
                    bin_path: Some(bin),
                    model_path: Some(model),
                },
                Err((cancelled, msg)) => AppEvent::AsrInstallFinished {
                    ok: false,
                    cancelled,
                    message: msg,
                    bin_path: None,
                    model_path: None,
                },
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }
}
