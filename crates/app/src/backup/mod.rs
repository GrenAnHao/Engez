use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use english_storage::ImportBackupReport;

use crate::events::{AppEvent, AsyncStatus, DeletionSummary, ErrorScope};
use crate::state::{AppState, now_utc_ms};

/// Domain-owned events for JSON/ZIP backup export/restore, transfer progress/cancellation,
/// and user-record deletion outcomes.
#[derive(Debug, Clone)]
pub enum BackupEvent {
    DataExported(PathBuf),
    BackupImported(ImportBackupReport),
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
    TransferProgress {
        is_import: bool,
        message: String,
    },
    TransferCancelled {
        is_import: bool,
    },
    UserRecordsDeleted(DeletionSummary),
    UserRecordDeleteFailed {
        scope: ErrorScope,
        message: String,
        retryable: bool,
    },
}

/// Domain-owned state for JSON/ZIP backups, restore confirmation gate, and pending record deletions.
#[derive(Debug, Clone)]
pub struct BackupDomainState {
    pub export_status: AsyncStatus<PathBuf>,
    pub import_status: AsyncStatus<ImportBackupReport>,
    pub pending_restore_path: Option<PathBuf>,
    /// Session-only toggle for bundling referenced external audio copies into ZIP backups.
    /// Defaults to `false` on every launch and is never persisted to config.toml or SQLite.
    pub include_external_audio_in_zip: bool,
    pub(crate) cancel_flag: Option<Arc<AtomicBool>>,
    pub pending_deletions: usize,
}

impl Default for BackupDomainState {
    fn default() -> Self {
        Self {
            export_status: AsyncStatus::Idle,
            import_status: AsyncStatus::Idle,
            pending_restore_path: None,
            include_external_audio_in_zip: false,
            cancel_flag: None,
            pending_deletions: 0,
        }
    }
}

impl BackupDomainState {
    pub fn is_transfer_busy(&self) -> bool {
        self.import_status.is_loading() || self.export_status.is_loading()
    }
}

impl AppState {
    pub(crate) fn handle_backup_event(&mut self, ev: BackupEvent) {
        match ev {
            BackupEvent::DataExported(path) => {
                self.backup.cancel_flag = None;
                self.logger
                    .info(&format!("JSON backup exported to {}", path.display()));
                self.backup.export_status = AsyncStatus::Ready(path.clone());
                self.messages
                    .success(format!("数据已导出至 {}", path.display()));
            }
            BackupEvent::BackupImported(report) => {
                self.backup.cancel_flag = None;
                let summary = report.summary_zh();
                self.logger
                    .info(&format!("JSON backup imported: {summary}"));
                self.backup.import_status = AsyncStatus::Ready(report);
                self.messages.success(format!("备份恢复完成：{summary}"));
                self.refresh_all();
            }
            BackupEvent::ZipBackupExported {
                path,
                audio_files,
                external_audio_files,
                skipped_external_audio_files,
                include_external_audio,
            } => {
                self.backup.cancel_flag = None;
                self.logger.info(&format!(
                    "ZIP backup exported (audio={audio_files}, external_audio={external_audio_files}, skipped_external={skipped_external_audio_files}, include_external={include_external_audio}) to {}",
                    path.display()
                ));
                self.backup.export_status = AsyncStatus::Ready(path);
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
            BackupEvent::ZipBackupImported {
                report,
                extracted_audio,
                skipped_audio,
                extracted_external_audio,
                skipped_external_audio,
            } => {
                self.backup.cancel_flag = None;
                self.logger.info(&format!(
                    "ZIP backup imported: extracted_audio={extracted_audio}, skipped_audio={skipped_audio}, extracted_external_audio={extracted_external_audio}, skipped_external_audio={skipped_external_audio}, records={}",
                    report.summary_zh()
                ));
                self.backup.import_status = AsyncStatus::Ready(report);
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
            BackupEvent::TransferProgress { is_import, message } => {
                if is_import {
                    if self.backup.import_status.is_loading() {
                        self.backup.import_status = AsyncStatus::Loading(message);
                    }
                } else if self.backup.export_status.is_loading() {
                    self.backup.export_status = AsyncStatus::Loading(message);
                }
            }
            BackupEvent::TransferCancelled { is_import } => {
                self.backup.cancel_flag = None;
                if is_import {
                    self.backup.import_status = AsyncStatus::Idle;
                    self.messages.info("已取消备份恢复");
                } else {
                    self.backup.export_status = AsyncStatus::Idle;
                    self.messages.info("已取消备份导出");
                }
            }
            BackupEvent::UserRecordsDeleted(summary) => {
                self.apply_user_records_deleted(summary);
            }
            BackupEvent::UserRecordDeleteFailed {
                scope,
                message,
                retryable,
            } => {
                self.logger.warn(&format!(
                    "User record deletion failed ({scope:?}, retryable={retryable}): {message}"
                ));
                self.apply_user_record_delete_failed(scope, message, retryable);
            }
        }
    }

    pub(crate) fn handle_backup_error(
        &mut self,
        scope: ErrorScope,
        message: &str,
        retryable: bool,
    ) {
        match scope {
            ErrorScope::Export => {
                self.backup.cancel_flag = None;
                self.backup.export_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
            ErrorScope::Import => {
                self.backup.cancel_flag = None;
                self.backup.import_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
            ErrorScope::Stats => {
                self.backup.export_status = AsyncStatus::Error {
                    message: message.to_owned(),
                    retryable,
                };
            }
            _ => {}
        }
    }

    // ─── Backup Export, Restore & Confirmation Gate ───────────────────────

    pub fn export_all_data_to_path(&mut self, out_path: PathBuf) {
        if self.backup.is_transfer_busy() {
            self.messages
                .warning("当前有导入或导出正在进行，请稍后再导出");
            return;
        }
        self.backup.export_status = AsyncStatus::Loading("正在导出全部数据...".to_owned());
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
                    let _ = tx.send(AppEvent::Backup(BackupEvent::DataExported(path)));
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

    pub fn export_user_data_to_path(&mut self, out_path: PathBuf) {
        if self.backup.is_transfer_busy() {
            self.messages
                .warning("当前有导入或导出正在进行，请稍后再导出");
            return;
        }
        self.backup.export_status = AsyncStatus::Loading("正在导出个人数据备份...".to_owned());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
                let export = {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.export_user_data(now_utc_ms())
                        .map_err(|e| e.to_string())?
                };
                english_storage::write_database_export_json_to_path(&export, &out_path)
                    .map_err(|e| e.to_string())?;
                Ok(out_path)
            })
            .await;

            match res {
                Ok(Ok(path)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::DataExported(path)));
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

    pub fn import_backup_from_path(&mut self, path: PathBuf) {
        if self.backup.is_transfer_busy() {
            self.messages.warning("正在导入或导出备份，请勿重复触发");
            return;
        }
        self.backup.import_status = AsyncStatus::Loading("正在校验并恢复 JSON 备份...".to_owned());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let meta = std::fs::metadata(&path)
                    .map_err(|e| format!("读取备份文件信息失败 {}: {e}", path.display()))?;
                let limit = english_storage::DEFAULT_JSON_IMPORT_MAX_BYTES;
                if meta.len() > limit {
                    return Err(format!(
                        "JSON 备份文件大小 {} 字节超过上限 {} 字节，已拒绝导入",
                        meta.len(),
                        limit
                    ));
                }
                let file = std::fs::File::open(&path)
                    .map_err(|e| format!("打开备份文件失败 {}: {e}", path.display()))?;
                // Stream-parse and validate JSON completely outside `storage.lock()`.
                let export = english_storage::parse_backup_json_from_reader(file, limit)
                    .map_err(|e| e.to_string())?;
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.import_backup_export(&export).map_err(|e| e.to_string())
            })
            .await;

            match res {
                Ok(Ok(report)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::BackupImported(report)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Import,
                        message,
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Import,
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

    /// Requests cooperative cancellation of an in-flight ZIP export or ZIP import staging job.
    pub fn cancel_backup_transfer(&mut self) {
        if let Some(ref flag) = self.backup.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn export_user_data_zip_to_path(&mut self, out_path: PathBuf) {
        if self.backup.is_transfer_busy() {
            self.messages
                .warning("当前有导入或导出正在进行，请稍后再导出");
            return;
        }
        let include_external = self.backup.include_external_audio_in_zip;
        self.backup.export_status = AsyncStatus::Loading(if include_external {
            "正在导出完整 ZIP 备份（含个人音频与外部音频副本）...".to_owned()
        } else {
            "正在导出完整 ZIP 备份（含个人音频）...".to_owned()
        });
        let cancel = Arc::new(AtomicBool::new(false));
        self.backup.cancel_flag = Some(Arc::clone(&cancel));
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let out_for_worker = out_path.clone();
            let tx_prog = tx.clone();
            let waker_prog = waker.clone();
            let res = tokio::task::spawn_blocking(
                move || -> Result<english_storage::ZipExportReport, english_storage::StorageError> {
                    // Phase 1 (short lock): snapshot personal database records (and raw external
                    // audio refs when enabled) without doing filesystem IO under the mutex.
                    let (export, user_dir, external_refs) = {
                        let st = storage.lock().map_err(|e| {
                            english_storage::StorageError::InvalidBackup(format!(
                                "获取数据库锁失败：{e}"
                            ))
                        })?;
                        let (export, ext_refs) =
                            st.export_user_data_with_external_refs(now_utc_ms(), include_external)?;
                        (export, st.user_dir().to_path_buf(), ext_refs)
                    };
                    // Phase 2 (lock-free): stream JSON + audio (+ optional external copies) into
                    // temp ZIP and replace atomically.
                    let mut last_emit = std::time::Instant::now()
                        .checked_sub(std::time::Duration::from_secs(1))
                        .unwrap_or_else(std::time::Instant::now);
                    let mut last_files_done = usize::MAX;
                    english_storage::write_user_data_zip_from_export_with_options(
                        &export,
                        &user_dir,
                        &out_for_worker,
                        &external_refs,
                        &english_storage::ZipBackupLimits::default(),
                        Some(&cancel),
                        |prog| {
                            let now = std::time::Instant::now();
                            if prog.files_done != last_files_done
                                || now.duration_since(last_emit)
                                    >= std::time::Duration::from_millis(100)
                            {
                                last_emit = now;
                                last_files_done = prog.files_done;
                                let msg = format_zip_transfer_progress("打包音频", prog);
                                let _ = tx_prog.send(AppEvent::Backup(
                                    BackupEvent::TransferProgress {
                                        is_import: false,
                                        message: msg,
                                    },
                                ));
                                if let Some(ref w) = waker_prog {
                                    w();
                                }
                            }
                        },
                    )
                },
            )
            .await;
            match res {
                Ok(Ok(rep)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::ZipBackupExported {
                        path: out_path,
                        audio_files: rep.audio_files,
                        external_audio_files: rep.external_audio_files,
                        skipped_external_audio_files: rep.skipped_external_audio_files,
                        include_external_audio: include_external,
                    }));
                }
                Ok(Err(english_storage::StorageError::Cancelled)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::TransferCancelled {
                        is_import: false,
                    }));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Export,
                        message: e.to_string(),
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

    pub fn import_backup_zip_from_path(&mut self, path: PathBuf) {
        if self.backup.is_transfer_busy() {
            self.messages.warning("正在导入或导出备份，请勿重复触发");
            return;
        }
        self.backup.import_status = AsyncStatus::Loading("正在校验并恢复 ZIP 备份...".to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        self.backup.cancel_flag = Some(Arc::clone(&cancel));
        let storage = Arc::clone(&self.storage);
        let user_dir = self.paths.user_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let tx_prog = tx.clone();
            let waker_prog = waker.clone();
            let res = tokio::task::spawn_blocking(
                move || -> Result<english_storage::ZipImportReport, english_storage::StorageError> {
                    // Phase 1 (lock-free): validate archive, stream-parse JSON, stage new audio.
                    let mut last_emit = std::time::Instant::now()
                        .checked_sub(std::time::Duration::from_secs(1))
                        .unwrap_or_else(std::time::Instant::now);
                    let mut last_files_done = usize::MAX;
                    let prepared = english_storage::prepare_backup_zip_import(
                        &path,
                        &user_dir,
                        &english_storage::ZipBackupLimits::default(),
                        Some(&cancel),
                        |prog| {
                            let now = std::time::Instant::now();
                            if prog.files_done != last_files_done
                                || now.duration_since(last_emit)
                                    >= std::time::Duration::from_millis(100)
                            {
                                last_emit = now;
                                last_files_done = prog.files_done;
                                let msg = format_zip_transfer_progress("解压音频", prog);
                                let _ = tx_prog.send(AppEvent::Backup(
                                    BackupEvent::TransferProgress {
                                        is_import: true,
                                        message: msg,
                                    },
                                ));
                                if let Some(ref w) = waker_prog {
                                    w();
                                }
                            }
                        },
                    )?;
                    if cancel.load(Ordering::Relaxed) {
                        return Err(english_storage::StorageError::Cancelled);
                    }
                    // Phase 2 (short lock): pre-import snapshot + atomic promote + DB tx commit
                    // with compensating rollback of newly promoted audio on failure.
                    let st = storage.lock().map_err(|e| {
                        english_storage::StorageError::InvalidBackup(format!(
                            "获取数据库锁失败：{e}"
                        ))
                    })?;
                    st.commit_prepared_zip_import(prepared)
                },
            )
            .await;
            match res {
                Ok(Ok(rep)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::ZipBackupImported {
                        report: rep.records,
                        extracted_audio: rep.extracted_audio_files,
                        skipped_audio: rep.skipped_existing_audio_files,
                        extracted_external_audio: rep.extracted_external_audio_files,
                        skipped_external_audio: rep.skipped_existing_external_audio_files,
                    }));
                }
                Ok(Err(english_storage::StorageError::Cancelled)) => {
                    let _ = tx.send(AppEvent::Backup(BackupEvent::TransferCancelled {
                        is_import: true,
                    }));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Import,
                        message: e.to_string(),
                        retryable: false,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Import,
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

    // ─── Restore confirmation & anti-concurrency gate ─────────────────────

    /// Called when the user picks or drops a backup file in settings. Does NOT start import yet:
    /// stores the pending path so the UI can show a merge-semantics confirmation banner first.
    pub fn request_backup_restore(&mut self, path: PathBuf) {
        if self.backup.import_status.is_loading() {
            self.messages.warning("正在恢复备份，请稍候再选择文件");
            return;
        }
        if self.backup.export_status.is_loading() {
            self.messages.warning("正在导出备份，请稍后再恢复");
            return;
        }
        if !path.is_file() {
            self.messages
                .warning("所选备份文件不存在或不是普通文件，请重新选择");
            return;
        }
        self.backup.pending_restore_path = Some(path);
    }

    pub fn cancel_pending_backup_restore(&mut self) {
        self.backup.pending_restore_path = None;
    }

    /// Dispatches the user-confirmed pending restore (ZIP vs JSON decided by extension), guarded
    /// against concurrent imports/exports overwriting `.pre-import.bak` or clobbering state.
    pub fn confirm_pending_backup_restore(&mut self) {
        let Some(path) = self.backup.pending_restore_path.clone() else {
            return;
        };
        if self.backup.is_transfer_busy() {
            self.messages
                .warning("当前有导入或导出正在进行，请完成后再确认恢复");
            return;
        }
        self.backup.pending_restore_path = None;
        let is_zip = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if is_zip {
            self.import_backup_zip_from_path(path);
        } else {
            self.import_backup_from_path(path);
        }
    }
}

fn format_zip_transfer_progress(verb: &str, prog: english_storage::ZipTransferProgress) -> String {
    if prog.files_total == 0 {
        return format!("正在{verb}备份数据...");
    }
    let done_mb = prog.bytes_done as f64 / (1024.0 * 1024.0);
    let total_mb = prog.bytes_total as f64 / (1024.0 * 1024.0);
    if prog.bytes_total >= 1024 * 1024 {
        format!(
            "正在{verb} {}/{}（{done_mb:.1} / {total_mb:.1} MB）...",
            prog.files_done, prog.files_total
        )
    } else {
        let done_kb = (prog.bytes_done as f64 / 1024.0).round();
        let total_kb = (prog.bytes_total as f64 / 1024.0).max(1.0).round();
        format!(
            "正在{verb} {}/{}（{done_kb:.0} / {total_kb:.0} KB）...",
            prog.files_done, prog.files_total
        )
    }
}
