use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use english_ai::{AiClient, AiConfig};
use rune::TextEdit;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::state::{AppState, now_utc_ms};

pub const DEFAULT_ECDICT_DOWNLOAD_URL: &str =
    "https://github.com/skywind3000/ECDICT/releases/download/1.0.28/ecdict-sqlite-28.zip";
pub const MIRROR_ECDICT_DOWNLOAD_URL: &str =
    "https://gh-proxy.com/https://github.com/skywind3000/ECDICT/releases/download/1.0.28/ecdict-sqlite-28.zip";

impl AppState {
    // ─── Backup Export, Restore & Cache Maintenance ───────────────────────

    pub fn export_user_data_to_path(&mut self, out_path: PathBuf) {
        self.export_status = AsyncStatus::Loading("正在导出个人数据备份...".to_owned());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                let json = {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.export_user_data_json(now_utc_ms())
                        .map_err(|e| e.to_string())?
                };
                if let Some(parent) = out_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&out_path, json).map_err(|e| e.to_string())?;
                Ok(out_path)
            })
            .await;

            match res {
                Ok(Ok(path)) => {
                    let _ = tx.send(AppEvent::DataExported(path));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Stats,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Stats,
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

    pub fn clear_tts_cache(&mut self) {
        match self.paths.clear_tts_cache() {
            Ok((0, _)) => {
                self.toast_keyed(
                    "tts-cache-clear",
                    antd_rune::prelude::NoticeKind::Info,
                    "TTS 缓存目录当前为空",
                );
            }
            Ok((removed, bytes)) => {
                let size_label = if bytes >= 1024 * 1024 {
                    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
                } else {
                    format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
                };
                self.toast_keyed(
                    "tts-cache-clear",
                    antd_rune::prelude::NoticeKind::Success,
                    format!("已清理 {removed} 个 TTS 缓存文件（释放 {size_label}）"),
                );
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

    pub fn import_backup_from_path(&mut self, path: PathBuf) {
        self.import_status = AsyncStatus::Loading("正在校验并恢复 JSON 备份...".to_owned());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let raw = std::fs::read_to_string(&path)
                    .map_err(|e| format!("读取备份文件失败 {}: {e}", path.display()))?;
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.import_backup_json(&raw).map_err(|e| e.to_string())
            })
            .await;

            match res {
                Ok(Ok(report)) => {
                    let _ = tx.send(AppEvent::BackupImported(report));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Settings,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Settings,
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

    // ─── Settings: External ECDICT & AI Config Save + Test ────────────────

    pub fn attach_external_ecdict_path(&mut self, path: PathBuf) {
        let storage = Arc::clone(&self.storage);
        let mut profile = self.profile.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let path_str = path.to_string_lossy().into_owned();
            let res = tokio::task::spawn_blocking(move || -> Result<(String, Option<usize>), String> {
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
                    let _ = tx.send(AppEvent::EcdictStatusChanged {
                        attached: true,
                        path: Some(p.clone()),
                        entry_count,
                        message: format!("已挂载外部词典{count_suffix}：{p}"),
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::EcdictStatusChanged {
                        attached: false,
                        path: None,
                        entry_count: None,
                        message: format!("挂载失败：{message}"),
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::EcdictStatusChanged {
                        attached: false,
                        path: None,
                        entry_count: None,
                        message: format!("挂载失败：{e}"),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn cancel_ecdict_download(&mut self) {
        if let Some(flag) = self.ecdict_cancel_flag.as_ref() {
            flag.store(true, Ordering::SeqCst);
            self.settings_draft.ecdict_download_stage = Some("正在取消下载...".to_owned());
        }
    }

    pub fn download_and_attach_ecdict(&mut self) {
        let raw = self.settings_draft.ecdict_url_edit.text.trim().to_owned();
        let url = if raw.is_empty() {
            DEFAULT_ECDICT_DOWNLOAD_URL.to_owned()
        } else {
            raw
        };
        self.download_and_attach_ecdict_from_url(url);
    }

    pub fn download_and_attach_ecdict_from_url(&mut self, url: String) {
        if self.settings_draft.ecdict_downloading {
            return;
        }
        let trimmed = url.trim().to_owned();
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            self.settings_draft.ecdict_notice =
                Some((false, "请输入有效的 http:// 或 https:// 下载地址。".to_owned()));
            return;
        }

        let prev_attached = self.ecdict_attached;
        let prev_path = self.profile.external_ecdict_path.clone();
        let prev_count = self.ecdict_entry_count;

        self.settings_draft.ecdict_downloading = true;
        self.settings_draft.ecdict_download_pct = 0.0;
        self.settings_draft.ecdict_download_stage = Some("正在连接下载源...".to_owned());
        self.settings_draft.ecdict_notice = None;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.ecdict_cancel_flag = Some(Arc::clone(&cancel_flag));

        let storage = Arc::clone(&self.storage);
        let mut profile = self.profile.clone();
        let dict_dir = self.paths.dict_dir.clone();
        let dest = self.paths.default_ecdict_path();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let zip_tmp = dict_dir.join("ecdict.download.tmp");
            let sqlite_tmp = dict_dir.join("ecdict.sqlite.tmp");
            const CANCELLED: &str = "__CANCELLED__";

            let run = async {
                use tokio::io::AsyncWriteExt as _;

                tokio::fs::create_dir_all(&dict_dir)
                    .await
                    .map_err(|e| format!("创建词典目录失败：{e}"))?;

                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(600))
                    .build()
                    .map_err(|e| format!("初始化下载客户端失败：{e}"))?;

                let mut resp = client
                    .get(&trimmed)
                    .send()
                    .await
                    .map_err(|e| format!("请求下载失败：{e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("下载源返回错误状态 HTTP {}", resp.status().as_u16()));
                }

                let total_bytes = resp.content_length();
                let mut file = tokio::fs::File::create(&zip_tmp)
                    .await
                    .map_err(|e| format!("创建临时下载文件失败：{e}"))?;

                let mut downloaded: u64 = 0;
                let mut last_notified: u64 = 0;
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| format!("读取下载流失败：{e}"))?
                {
                    if cancel_flag.load(Ordering::SeqCst) {
                        return Err(CANCELLED.to_owned());
                    }
                    file.write_all(&chunk)
                        .await
                        .map_err(|e| format!("写入下载文件失败：{e}"))?;
                    downloaded = downloaded.saturating_add(chunk.len() as u64);
                    if downloaded.saturating_sub(last_notified) >= 512 * 1024
                        || total_bytes.is_some_and(|t| downloaded >= t)
                    {
                        last_notified = downloaded;
                        let mb_done = downloaded as f64 / (1024.0 * 1024.0);
                        let stage = match total_bytes {
                            Some(total) if total > 0 => {
                                let mb_total = total as f64 / (1024.0 * 1024.0);
                                format!("正在下载 {mb_done:.1} / {mb_total:.1} MB...")
                            }
                            _ => format!("正在下载 {mb_done:.1} MB..."),
                        };
                        let _ = tx.send(AppEvent::EcdictDownloadProgress {
                            downloaded_bytes: downloaded,
                            total_bytes,
                            stage,
                        });
                        if let Some(w) = &waker {
                            w();
                        }
                    }
                }
                file.flush()
                    .await
                    .map_err(|e| format!("刷新下载文件失败：{e}"))?;
                drop(file);

                let _ = tx.send(AppEvent::EcdictDownloadProgress {
                    downloaded_bytes: 92,
                    total_bytes: Some(100),
                    stage: "正在解压 SQLite 词典文件...".to_owned(),
                });
                if let Some(w) = &waker {
                    w();
                }

                let zip_tmp_c = zip_tmp.clone();
                let sqlite_tmp_c = sqlite_tmp.clone();
                let dest_c = dest.clone();
                let tx_c = tx.clone();
                let waker_c = waker.clone();
                let cancel_flag_c = Arc::clone(&cancel_flag);
                let res = tokio::task::spawn_blocking(
                    move || -> Result<(String, Option<usize>), String> {
                        if cancel_flag_c.load(Ordering::SeqCst) {
                            return Err(CANCELLED.to_owned());
                        }
                        let zfile = std::fs::File::open(&zip_tmp_c)
                            .map_err(|e| format!("打开下载压缩包失败：{e}"))?;
                        let mut archive = zip::ZipArchive::new(zfile)
                            .map_err(|e| format!("解析 ZIP 压缩包失败：{e}"))?;
                        let mut db_idx = None;
                        for i in 0..archive.len() {
                            let entry = archive
                                .by_index(i)
                                .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
                            if entry.is_dir() {
                                continue;
                            }
                            let lower = entry.name().to_ascii_lowercase();
                            if lower.contains("__macosx/") {
                                continue;
                            }
                            if lower.ends_with(".db") || lower.ends_with(".sqlite") {
                                db_idx = Some(i);
                                break;
                            }
                        }
                        let Some(idx) = db_idx else {
                            return Err(
                                "压缩包中未找到 .db 或 .sqlite 词典文件".to_owned(),
                            );
                        };
                        {
                            let mut entry = archive
                                .by_index(idx)
                                .map_err(|e| format!("读取词典条目失败：{e}"))?;
                            let mut out = std::fs::File::create(&sqlite_tmp_c)
                                .map_err(|e| format!("创建临时词典文件失败：{e}"))?;
                            std::io::copy(&mut entry, &mut out)
                                .map_err(|e| format!("解压词典文件失败：{e}"))?;
                        }
                        drop(archive);
                        let _ = std::fs::remove_file(&zip_tmp_c);

                        let _ = tx_c.send(AppEvent::EcdictDownloadProgress {
                            downloaded_bytes: 98,
                            total_bytes: Some(100),
                            stage: "正在校验并挂载词典...".to_owned(),
                        });
                        if let Some(w) = &waker_c {
                            w();
                        }

                        if cancel_flag_c.load(Ordering::SeqCst) {
                            return Err(CANCELLED.to_owned());
                        }
                        let mut st = storage.lock().map_err(|e| e.to_string())?;
                        // Detach before replacing on Windows so SQLite releases the file handle.
                        st.detach_external_ecdict();
                        if dest_c.exists() {
                            let _ = std::fs::remove_file(&dest_c);
                        }
                        std::fs::rename(&sqlite_tmp_c, &dest_c)
                            .map_err(|e| format!("保存词典文件失败：{e}"))?;
                        if let Err(e) = st.attach_external_ecdict(&dest_c) {
                            let _ = std::fs::remove_file(&dest_c);
                            return Err(format!("词典结构校验失败：{e}"));
                        }
                        let dest_str = dest_c.to_string_lossy().into_owned();
                        profile.external_ecdict_path = Some(dest_str.clone());
                        profile.updated_at = now_utc_ms();
                        st.upsert_learner_profile(&profile)
                            .map_err(|e| e.to_string())?;
                        Ok((dest_str, st.external_ecdict_count()))
                    },
                )
                .await
                .map_err(|e| format!("解压任务异常：{e}"))?;
                res
            }
            .await;

            match run {
                Ok((p, entry_count)) => {
                    let count_suffix = entry_count
                        .map(|c| format!("（{c} 词条）"))
                        .unwrap_or_default();
                    let _ = tx.send(AppEvent::EcdictStatusChanged {
                        attached: true,
                        path: Some(p.clone()),
                        entry_count,
                        message: format!("已下载并挂载完整 ECDICT{count_suffix}：{p}"),
                    });
                }
                Err(message) => {
                    let _ = std::fs::remove_file(&zip_tmp);
                    let _ = std::fs::remove_file(&sqlite_tmp);
                    let display_msg = if message == CANCELLED {
                        "已取消完整 ECDICT 下载，继续使用内置离线词典。".to_owned()
                    } else {
                        format!("下载或挂载失败：{message}")
                    };
                    let _ = tx.send(AppEvent::EcdictStatusChanged {
                        attached: prev_attached,
                        path: prev_path,
                        entry_count: prev_count,
                        message: display_msg,
                    });
                }
            }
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
            let _ = tx.send(AppEvent::EcdictStatusChanged {
                attached: false,
                path: None,
                entry_count: None,
                message: "已卸载外部词典，继续使用内置离线词典。".to_owned(),
            });
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn apply_ai_preset(&mut self, preset: &english_ai::ProviderPreset) {
        self.settings_draft.base_url_edit = TextEdit::new(preset.base_url);
        self.settings_draft.chat_path_edit = TextEdit::new(preset.chat_path);
        self.settings_draft.model_edit = TextEdit::new(preset.model);
        if let Some(key) = preset.default_api_key_placeholder
            && self.settings_draft.api_key_edit.text.trim().is_empty()
        {
            self.settings_draft.api_key_edit = TextEdit::new(key);
        }
        self.settings_draft.test_status = AsyncStatus::Idle;
    }

    pub fn save_and_test_ai_config(&mut self, run_test: bool) {
        let timeout_secs = self
            .settings_draft
            .timeout_secs_edit
            .text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(30);
        let bin_str = self.settings_draft.whisper_cpp_bin_edit.text.trim();
        let model_path_str = self.settings_draft.whisper_cpp_model_edit.text.trim();

        let file_cfg = AiConfig {
            base_url: self
                .settings_draft
                .base_url_edit
                .text
                .trim()
                .trim_end_matches('/')
                .to_owned(),
            chat_path: self.settings_draft.chat_path_edit.text.trim().to_owned(),
            api_key: self.settings_draft.api_key_edit.text.trim().to_owned(),
            model: self.settings_draft.model_edit.text.trim().to_owned(),
            whisper_model: self.settings_draft.whisper_model_edit.text.trim().to_owned(),
            whisper_cpp_bin: (!bin_str.is_empty()).then(|| PathBuf::from(bin_str)),
            whisper_cpp_model: (!model_path_str.is_empty()).then(|| PathBuf::from(model_path_str)),
            timeout_secs,
        };

        if let Err(e) = file_cfg.save_to_file(&self.paths.config_path) {
            self.settings_draft.test_status = AsyncStatus::Error {
                message: format!("写入 config.toml 失败：{e}"),
                retryable: false,
            };
            return;
        }

        let (effective_cfg, sources) = AiConfig::load_with_sources(Some(&self.paths.config_path));
        if let Ok(client) = AiClient::from_config(effective_cfg.clone()) {
            self.ai = Arc::new(client);
        }
        let _ = self.event_tx.send(AppEvent::AiConfigSaved {
            config: effective_cfg,
            sources,
        });

        if !run_test {
            return;
        }

        self.settings_draft.test_status = AsyncStatus::Loading("正在测试 AI 连接...".to_owned());
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.test_connection().await {
                Ok(res) => {
                    let _ = tx.send(AppEvent::AiConnectionTested(res));
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Settings,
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
