//! Non-blocking user-initiated deletion for materials, vocabulary items/cards, and shadowing
//! attempts, plus strict file-reclamation rules for personal audio under `user_dir/audio`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use english_storage::{Storage, StorageError};
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, DeletionSummary, ErrorScope};
use crate::state::AppState;

/// Grace period before an unreferenced app-generated `<uuid>.<ext>` file inside `<user_dir>/audio`
/// is eligible for background orphan sweeping. Protects active recordings, recent offline replays,
/// and recordings awaiting retry/save.
pub const ORPHAN_RECORDING_GRACE_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// Startup delay before launching the low-priority orphan personal-recording sweep so initial UI
/// boot and `refresh_all` never compete with directory scanning.
pub const ORPHAN_SWEEP_STARTUP_DELAY: Duration = Duration::from_secs(15);

/// Summary returned by [`sweep_orphan_personal_recordings`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OrphanAudioSweepReport {
    pub scanned_files: usize,
    pub removed_files: usize,
    pub bytes_reclaimed: u64,
    pub skipped_recent: usize,
    pub skipped_referenced: usize,
    pub skipped_protected: usize,
}

/// Scans `audio_dir` for abandoned app-generated `<uuid>.<ext>` files that:
/// 1. Pass the strict [`reclaimable_owned_audio_path`] whitelist (non-symlink regular file
///    directly inside `audio_dir` with an exact 36-char UUID stem),
/// 2. Are older than `min_age` (based on `mtime`; missing or future mtimes are skipped),
/// 3. Are not listed in `exclude_paths` (active in-memory recording/playback slots), and
/// 4. Are confirmed unreferenced across all SQLite tables (`!st.is_audio_path_referenced`).
///
/// Directory traversal and file unlinking happen completely outside `storage.lock()`; the database
/// lock is acquired briefly only when at least one eligible candidate exists.
pub fn sweep_orphan_personal_recordings(
    storage: &Arc<Mutex<Storage>>,
    audio_dir: &Path,
    min_age: Duration,
    exclude_paths: &HashSet<PathBuf>,
) -> OrphanAudioSweepReport {
    let mut report = OrphanAudioSweepReport::default();
    let Ok(entries) = std::fs::read_dir(audio_dir) else {
        return report;
    };
    let excluded_canon: HashSet<PathBuf> = exclude_paths
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let now = SystemTime::now();
    let mut candidates: Vec<(PathBuf, String, u64)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            report.skipped_protected += 1;
            continue;
        };
        if !ft.is_file() {
            // Directories and symlinks are never swept here (stale staging dirs are handled by
            // `cleanup_stale_temp_files`).
            report.skipped_protected += 1;
            continue;
        }
        report.scanned_files += 1;
        let raw_str = path.to_string_lossy().into_owned();
        let Some(canon) = reclaimable_owned_audio_path(audio_dir, &raw_str) else {
            report.skipped_protected += 1;
            continue;
        };
        if excluded_canon.contains(&canon) || exclude_paths.contains(&path) {
            report.skipped_recent += 1;
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            report.skipped_recent += 1;
            continue;
        };
        let is_old_enough = meta
            .modified()
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .is_some_and(|age| age >= min_age);
        if !is_old_enough {
            report.skipped_recent += 1;
            continue;
        }
        candidates.push((canon, raw_str, meta.len()));
    }

    if candidates.is_empty() {
        return report;
    }

    // Short-lock batched reference check only for eligible candidates.
    let unreferenced: Vec<(PathBuf, u64)> = {
        let Ok(st) = storage.lock() else {
            report.skipped_referenced += candidates.len();
            return report;
        };
        let raw_list: Vec<String> = candidates.iter().map(|(_, raw, _)| raw.clone()).collect();
        match st.filter_unreferenced_audio_paths(&raw_list) {
            Ok(unref_raw) => {
                let unref_set: HashSet<String> = unref_raw.into_iter().collect();
                let mut out = Vec::new();
                for (canon, raw_str, len) in candidates {
                    if unref_set.contains(&raw_str) {
                        out.push((canon, len));
                    } else {
                        report.skipped_referenced += 1;
                    }
                }
                out
            }
            Err(_) => {
                report.skipped_referenced += candidates.len();
                Vec::new()
            }
        }
    };

    for (canon, len) in unreferenced {
        if std::fs::remove_file(&canon).is_ok() {
            report.removed_files += 1;
            report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(len);
        }
    }
    report
}

/// Returns the canonical path iff it is a non-symlink regular file directly inside `audio_dir`
/// with a plain canonical UUID filename stem (`<uuid>.<ext>`).
///
/// Anything else (external originals, files nested in subdirectories, symlinks escaping the
/// directory, human-named files dropped into `audio/`) is refused so deletion never destroys
/// user-owned files we did not generate.
pub(crate) fn reclaimable_owned_audio_path(audio_dir: &Path, raw_path: &str) -> Option<PathBuf> {
    if raw_path.trim().is_empty() {
        return None;
    }
    let raw = Path::new(raw_path);
    let meta = std::fs::symlink_metadata(raw).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let dir_canon = audio_dir.canonicalize().ok()?;
    let file_canon = raw.canonicalize().ok()?;
    if file_canon.parent()? != dir_canon {
        return None;
    }
    let stem = file_canon.file_stem()?.to_str()?;
    if stem.len() != 36 || Uuid::parse_str(stem).is_err() {
        return None;
    }
    Some(file_canon)
}

fn ignore_not_found(res: english_storage::Result<()>) -> english_storage::Result<()> {
    match res {
        Ok(()) | Err(StorageError::NotFound { .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

fn unreferenced_candidates(
    st: &Storage,
    candidates: Vec<String>,
) -> english_storage::Result<Vec<String>> {
    st.filter_unreferenced_audio_paths(&candidates)
}

impl AppState {
    /// Collects personal recording/audio paths currently held by active business UI slots
    /// (excluding the audio player's sticky `current_path()`). Used by
    /// [`Self::reclaim_unreferenced_owned_recordings`] so recordings that were replayed once can
    /// still be unloaded via `unload_if_matches` and reclaimed when superseded.
    pub(crate) fn collect_active_ui_slot_audio_paths(&self) -> HashSet<PathBuf> {
        let mut set = HashSet::new();
        for opt in [
            self.speaking_last_audio_path.as_ref(),
            self.pending_speaking_retry.as_ref().map(|r| &r.audio_path),
            self.review_last_recording_path.as_ref(),
            self.review_recall.voice_audio_path.as_ref(),
            self.roleplay.last_audio_path.as_ref(),
            self.shadowing.last_user_audio_path.as_ref(),
            self.guided
                .as_ref()
                .and_then(|g| g.warmup_voice_audio_path.as_ref()),
            self.guided
                .as_ref()
                .and_then(|g| g.speaking_last_audio_path.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            set.insert(opt.clone());
        }
        set
    }

    /// Collects all personal recording/audio paths currently held by in-memory UI slots OR the
    /// active audio player so the delayed background orphan sweep never unlinks an audio file
    /// currently loaded for playback.
    pub(crate) fn collect_active_in_memory_audio_paths(&self) -> HashSet<PathBuf> {
        let mut set = self.collect_active_ui_slot_audio_paths();
        if let Ok(hybrid) = self.hybrid_audio.lock()
            && let Some(cur) = hybrid.audio().current_path()
        {
            set.insert(cur.to_path_buf());
        }
        set
    }

    /// Detaches any in-memory UI recording slot that currently references `path` (e.g. after a
    /// microphone interruption or aborted recording) and schedules safe unreferenced reclamation.
    pub(crate) fn detach_and_reclaim_abandoned_recording(&mut self, path: PathBuf) {
        if self.speaking_last_audio_path.as_ref() == Some(&path) {
            self.speaking_last_audio_path = None;
        }
        if self.pending_speaking_retry.as_ref().map(|r| &r.audio_path) == Some(&path) {
            self.pending_speaking_retry = None;
        }
        if self.review_last_recording_path.as_ref() == Some(&path) {
            self.review_last_recording_path = None;
        }
        if self.review_recall.voice_audio_path.as_ref() == Some(&path) {
            self.review_recall.voice_audio_path = None;
        }
        if self.roleplay.last_audio_path.as_ref() == Some(&path) {
            self.roleplay.last_audio_path = None;
        }
        if self.shadowing.last_user_audio_path.as_ref() == Some(&path) {
            self.shadowing.last_user_audio_path = None;
        }
        if let Some(gs) = self.guided.as_mut() {
            if gs.warmup_voice_audio_path.as_ref() == Some(&path) {
                gs.warmup_voice_audio_path = None;
            }
            if gs.speaking_last_audio_path.as_ref() == Some(&path) {
                gs.speaking_last_audio_path = None;
            }
        }
        self.reclaim_unreferenced_owned_recordings([path]);
    }

    /// Best-effort non-blocking reclamation of superseded/abandoned personal recordings.
    /// Each candidate must NOT be held by any active business UI slot, must pass
    /// [`reclaimable_owned_audio_path`], AND must be confirmed unreferenced in SQLite before
    /// removal; persisted recordings (such as saved `SpeakingSession` / `ShadowingAttempt` files)
    /// are always preserved. Any matching handle held by the audio player is unloaded first so
    /// Windows does not reject unlinking a previously replayed file.
    pub(crate) fn reclaim_unreferenced_owned_recordings(
        &self,
        candidates: impl IntoIterator<Item = PathBuf>,
    ) {
        let active_slots = self.collect_active_ui_slot_audio_paths();
        let mut dedup: Vec<PathBuf> = Vec::new();
        for p in candidates {
            if p.as_os_str().is_empty() || active_slots.contains(&p) || dedup.contains(&p) {
                continue;
            }
            dedup.push(p);
        }
        if dedup.is_empty() {
            return;
        }
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            for p in &dedup {
                hybrid.audio_mut().unload_if_matches(p);
            }
        }
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        self.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let mut whitelisted: Vec<(PathBuf, String)> = Vec::new();
                for path in dedup {
                    let raw = path.to_string_lossy().into_owned();
                    if let Some(canon) = reclaimable_owned_audio_path(&audio_dir, &raw) {
                        whitelisted.push((canon, raw));
                    }
                }
                if whitelisted.is_empty() {
                    return;
                }
                let to_delete: Vec<PathBuf> = {
                    let Ok(st) = storage.lock() else {
                        return;
                    };
                    let raw_list: Vec<String> =
                        whitelisted.iter().map(|(_, raw)| raw.clone()).collect();
                    let Ok(unref_raw) = st.filter_unreferenced_audio_paths(&raw_list) else {
                        return;
                    };
                    let unref_set: HashSet<String> = unref_raw.into_iter().collect();
                    whitelisted
                        .into_iter()
                        .filter_map(|(canon, raw)| unref_set.contains(&raw).then_some(canon))
                        .collect()
                };
                for canon in to_delete {
                    let _ = std::fs::remove_file(&canon);
                }
            })
            .await;
        });
    }

    /// Schedules a delayed, low-priority background sweep of abandoned personal recordings under
    /// `<user_dir>/audio` older than `min_age`.
    pub fn schedule_orphan_recording_sweep_in_background(
        &self,
        delay: Duration,
        min_age: Duration,
    ) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        let logger = self.logger.clone();
        let exclude = self.collect_active_in_memory_audio_paths();
        self.runtime.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let res = tokio::task::spawn_blocking(move || {
                sweep_orphan_personal_recordings(&storage, &audio_dir, min_age, &exclude)
            })
            .await;
            if let Ok(report) = res
                && report.removed_files > 0
            {
                logger.info(&format!(
                    "background orphan audio sweep removed {} unreferenced file(s), reclaimed {} bytes (scanned={}, kept_ref={}, kept_recent={})",
                    report.removed_files,
                    report.bytes_reclaimed,
                    report.scanned_files,
                    report.skipped_referenced,
                    report.skipped_recent
                ));
            }
        });
    }

    pub fn request_delete_material(&mut self, material_id: Uuid) {
        // Release audio handle first so Windows can unlink a playing/copied MP3.
        if self.listening_material_id == Some(material_id) {
            self.stop_local_tts();
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.stop_and_unload_all();
                self.listening_is_playing = false;
            }
        }
        self.pending_deletions = self.pending_deletions.saturating_add(1);
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                run_delete(storage, &audio_dir, DeleteKind::Material(material_id))
            })
            .await;
            send_delete_event(res, DeleteOutcomeIds::Material(material_id), tx, waker);
        });
    }

    pub fn request_delete_vocab_item(&mut self, item_id: Uuid) {
        self.pending_deletions = self.pending_deletions.saturating_add(1);
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                run_delete(storage, &audio_dir, DeleteKind::VocabItem(item_id))
            })
            .await;
            send_delete_event(res, DeleteOutcomeIds::VocabItem(item_id), tx, waker);
        });
    }

    pub fn request_delete_card(&mut self, card_id: Uuid) {
        self.pending_deletions = self.pending_deletions.saturating_add(1);
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                run_delete(storage, &audio_dir, DeleteKind::Card(card_id))
            })
            .await;
            send_delete_event(res, DeleteOutcomeIds::Card(card_id), tx, waker);
        });
    }

    pub fn request_delete_shadowing_attempt(&mut self, attempt_id: Uuid) {
        if self.shadowing.last_user_audio_path.is_some() {
            self.stop_local_tts();
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                hybrid.stop_and_unload_all();
                self.listening_is_playing = false;
            }
        }
        self.pending_deletions = self.pending_deletions.saturating_add(1);
        let storage = Arc::clone(&self.storage);
        let audio_dir = self.paths.audio_dir.clone();
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                run_delete(storage, &audio_dir, DeleteKind::Shadowing(attempt_id))
            })
            .await;
            send_delete_event(res, DeleteOutcomeIds::Shadowing(attempt_id), tx, waker);
        });
    }

    pub(crate) fn apply_user_records_deleted(&mut self, summary: DeletionSummary) {
        self.pending_deletions = self.pending_deletions.saturating_sub(1);

        let mat_set: HashSet<Uuid> = summary.material_ids.iter().copied().collect();
        let item_set: HashSet<Uuid> = summary.item_ids.iter().copied().collect();
        let card_set: HashSet<Uuid> = summary.card_ids.iter().copied().collect();
        let sh_set: HashSet<Uuid> = summary.shadowing_ids.iter().copied().collect();

        if !mat_set.is_empty() {
            self.materials.retain(|m| !mat_set.contains(&m.id));
            for mid in &summary.material_ids {
                self.segments_by_material.remove(mid);
            }
            self.rebuild_ordered_segments_cache();
            self.listening_segments
                .retain(|seg| !mat_set.contains(&seg.material_id));

            if self
                .active_material_id
                .is_some_and(|id| mat_set.contains(&id))
            {
                self.active_material_id = self
                    .materials
                    .iter()
                    .find(|m| m.raw_text.is_some())
                    .map(|m| m.id);
            }
            self.selection_popover_open = false;
            self.reader_lookup_popover = None;

            if self
                .listening_material_id
                .is_some_and(|id| mat_set.contains(&id))
            {
                let next_id = self
                    .materials
                    .iter()
                    .find(|m| {
                        m.audio_path.is_some()
                            || self
                                .segments_by_material
                                .get(&m.id)
                                .is_some_and(|segs| !segs.is_empty())
                    })
                    .map(|m| m.id);
                self.listening_material_id = next_id;
                if let Some(nid) = next_id {
                    self.select_listening_material(nid);
                } else {
                    self.listening_segments.clear();
                    self.listening_active_segment_id = None;
                    self.listening_dictating_segment_id = None;
                    self.listening_position_ms = 0;
                    self.listening_duration_ms = 0;
                    self.listening_is_playing = false;
                    self.listening_segment_status.clear();
                }
            }
        }

        if !item_set.is_empty() {
            self.items.retain(|i| !item_set.contains(&i.id));
            for iid in &summary.item_ids {
                self.card_counts_by_item.remove(iid);
            }
            if self
                .selected_vocab_item_id
                .is_some_and(|id| item_set.contains(&id))
            {
                self.selected_vocab_item_id = None;
            }
            if self
                .speaking_selected_item_id
                .is_some_and(|id| item_set.contains(&id))
            {
                self.speaking_selected_item_id = None;
            }
        }

        if !item_set.is_empty() || !card_set.is_empty() {
            self.cards
                .retain(|c| !item_set.contains(&c.item_id) && !card_set.contains(&c.id));
            self.review_queue
                .retain(|c| !item_set.contains(&c.item_id) && !card_set.contains(&c.id));
            if self
                .current_review
                .as_ref()
                .is_some_and(|c| item_set.contains(&c.item_id) || card_set.contains(&c.id))
            {
                if let Some(next) = self.review_queue.first().cloned() {
                    self.current_review = Some(next);
                    self.review_answer_shown = false;
                    self.refresh_review_challenge();
                } else {
                    self.current_review = None;
                    self.review_recall.challenge = None;
                    self.review_answer_shown = false;
                }
            }
        }

        if !sh_set.is_empty() {
            self.shadowing_attempts.retain(|a| !sh_set.contains(&a.id));
            self.shadowing
                .recent_attempts
                .retain(|a| !sh_set.contains(&a.id));
        }

        let mut msg = format!(
            "已删除记录（回收 {} 个无引用个人音频文件）",
            summary.removed_files
        );
        if summary.kept_files > 0 {
            msg.push_str(&format!(
                "，保留 {} 个外部或仍被引用的文件",
                summary.kept_files
            ));
        }
        self.messages.success(msg);
        self.refresh_all();
    }

    pub(crate) fn apply_user_record_delete_failed(
        &mut self,
        scope: ErrorScope,
        message: String,
        retryable: bool,
    ) {
        self.pending_deletions = self.pending_deletions.saturating_sub(1);
        self.last_error = Some((scope, message.clone(), retryable));
        self.messages.error(format!("删除失败：{message}"));
    }

    pub(crate) fn apply_asr_cancelled(&mut self, scope: ErrorScope, seq: u64) {
        match scope {
            ErrorScope::Speaking => {
                if self.asr_speaking.is_current(seq) && self.speaking_status.is_loading() {
                    self.speaking_status = AsyncStatus::Idle;
                }
            }
            ErrorScope::Guided => {
                if self.asr_guided.is_current(seq)
                    && let Some(gs) = self.guided.as_mut()
                {
                    if gs.speaking_asr_status.is_loading() {
                        gs.speaking_asr_status = AsyncStatus::Idle;
                    }
                    if gs.warmup_voice_status.is_loading() {
                        gs.warmup_voice_status = AsyncStatus::Idle;
                    }
                }
            }
            ErrorScope::Review => {
                if self.asr_review.is_current(seq) && self.review_recall.voice_status.is_loading() {
                    self.review_recall.voice_status = AsyncStatus::Idle;
                }
            }
            ErrorScope::Roleplay
                if self.asr_roleplay.is_current(seq) && self.roleplay.reply_status.is_loading() =>
            {
                self.roleplay.reply_status = AsyncStatus::Idle;
            }
            _ => {}
        }
    }
}

enum DeleteKind {
    Material(Uuid),
    VocabItem(Uuid),
    Card(Uuid),
    Shadowing(Uuid),
}

enum DeleteOutcomeIds {
    Material(Uuid),
    VocabItem(Uuid),
    Card(Uuid),
    Shadowing(Uuid),
}

fn run_delete(
    storage: Arc<std::sync::Mutex<Storage>>,
    audio_dir: &Path,
    kind: DeleteKind,
) -> Result<(usize, usize), String> {
    let to_remove = {
        let st = storage.lock().map_err(|e| e.to_string())?;
        match &kind {
            DeleteKind::Material(id) => {
                let candidates = st
                    .audio_candidates_for_material(*id)
                    .map_err(|e| e.to_string())?;
                ignore_not_found(st.delete_material(*id)).map_err(|e| e.to_string())?;
                unreferenced_candidates(&st, candidates).map_err(|e| e.to_string())?
            }
            DeleteKind::VocabItem(id) => {
                let candidates = st
                    .audio_candidates_for_item(*id)
                    .map_err(|e| e.to_string())?;
                ignore_not_found(st.delete_item(*id)).map_err(|e| e.to_string())?;
                unreferenced_candidates(&st, candidates).map_err(|e| e.to_string())?
            }
            DeleteKind::Card(id) => {
                let candidates = st
                    .audio_candidates_for_card(*id)
                    .map_err(|e| e.to_string())?;
                ignore_not_found(st.delete_card(*id)).map_err(|e| e.to_string())?;
                unreferenced_candidates(&st, candidates).map_err(|e| e.to_string())?
            }
            DeleteKind::Shadowing(id) => {
                let candidates: Vec<String> = st
                    .user_audio_candidate_for_shadowing_attempt(*id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .collect();
                ignore_not_found(st.delete_shadowing_attempt(*id)).map_err(|e| e.to_string())?;
                unreferenced_candidates(&st, candidates).map_err(|e| e.to_string())?
            }
        }
    }; // release Storage lock before touching filesystem

    let mut removed_files = 0usize;
    let mut kept_files = 0usize;
    for raw in to_remove {
        if !Path::new(&raw).exists() {
            continue;
        }
        match reclaimable_owned_audio_path(audio_dir, &raw) {
            Some(safe_path) => match std::fs::remove_file(&safe_path) {
                Ok(()) => removed_files += 1,
                Err(_) => kept_files += 1,
            },
            None => kept_files += 1,
        }
    }
    Ok((removed_files, kept_files))
}

fn send_delete_event(
    res: Result<Result<(usize, usize), String>, tokio::task::JoinError>,
    ids: DeleteOutcomeIds,
    tx: std::sync::mpsc::Sender<AppEvent>,
    waker: Option<rune::Waker>,
) {
    let ev = match res {
        Ok(Ok((removed_files, kept_files))) => {
            let mut summary = DeletionSummary {
                removed_files,
                kept_files,
                ..DeletionSummary::default()
            };
            match ids {
                DeleteOutcomeIds::Material(id) => summary.material_ids.push(id),
                DeleteOutcomeIds::VocabItem(id) => summary.item_ids.push(id),
                DeleteOutcomeIds::Card(id) => summary.card_ids.push(id),
                DeleteOutcomeIds::Shadowing(id) => summary.shadowing_ids.push(id),
            }
            AppEvent::UserRecordsDeleted(summary)
        }
        Ok(Err(message)) => AppEvent::UserRecordDeleteFailed {
            scope: match &ids {
                DeleteOutcomeIds::Material(_) => ErrorScope::Listening,
                DeleteOutcomeIds::VocabItem(_) | DeleteOutcomeIds::Card(_) => {
                    ErrorScope::Vocabulary
                }
                DeleteOutcomeIds::Shadowing(_) => ErrorScope::Speaking,
            },
            message,
            retryable: true,
        },
        Err(e) => AppEvent::UserRecordDeleteFailed {
            scope: ErrorScope::Global,
            message: format!("后台删除任务异常：{e}"),
            retryable: true,
        },
    };
    let _ = tx.send(ev);
    if let Some(w) = waker {
        w();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn reclaim_whitelist_accepts_only_direct_uuid_files_inside_audio_dir() {
        let dir = tempdir().unwrap();
        let audio_dir = dir.path().join("audio");
        std::fs::create_dir_all(&audio_dir).unwrap();
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir_all(&outside_dir).unwrap();

        let uuid_name = format!("{}.wav", Uuid::new_v4());
        let good = audio_dir.join(&uuid_name);
        std::fs::write(&good, b"RIFF").unwrap();
        assert_eq!(
            reclaimable_owned_audio_path(&audio_dir, &good.to_string_lossy()),
            Some(good.canonicalize().unwrap())
        );

        // Non-UUID filename inside audio_dir is not reclaimed automatically.
        let human = audio_dir.join("my-voice.wav");
        std::fs::write(&human, b"RIFF").unwrap();
        assert!(reclaimable_owned_audio_path(&audio_dir, &human.to_string_lossy()).is_none());

        // UUID-named file OUTSIDE audio_dir is refused.
        let outside = outside_dir.join(&uuid_name);
        std::fs::write(&outside, b"RIFF").unwrap();
        assert!(reclaimable_owned_audio_path(&audio_dir, &outside.to_string_lossy()).is_none());

        // Nested subdirectory file is refused.
        let nested_dir = audio_dir.join("sub");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let nested = nested_dir.join(&uuid_name);
        std::fs::write(&nested, b"RIFF").unwrap();
        assert!(reclaimable_owned_audio_path(&audio_dir, &nested.to_string_lossy()).is_none());

        // Non-existent file refused.
        assert!(
            reclaimable_owned_audio_path(
                &audio_dir,
                &audio_dir
                    .join(format!("{}.wav", Uuid::new_v4()))
                    .to_string_lossy()
            )
            .is_none()
        );

        // Symlink pointing outside audio_dir is refused.
        #[cfg(unix)]
        {
            let link = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(reclaimable_owned_audio_path(&audio_dir, &link.to_string_lossy()).is_none());
        }
    }
}
