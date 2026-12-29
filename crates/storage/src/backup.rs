//! Portable audio path encoding, sanitized user export, safe backup merge with pre-import
//! snapshot, and streaming ZIP backup/restore including personal audio files.

use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use english_core::{
    Card, DialogueTurn, ListeningCardFront, Material, ShadowingAttempt, SpeakingSession,
};
use rusqlite::{Connection, OptionalExtension as _, params};
use uuid::Uuid;
use zip::write::SimpleFileOptions;

use crate::{
    DatabaseExport, ImportBackupReport, SCHEMA_VERSION, Storage, StorageError, mistakes_v4,
    phonetics, v2,
};

pub(crate) fn is_safe_relative_audio_key(raw: &str) -> bool {
    let norm = raw.replace('\\', "/");
    let Some(rest) = norm.strip_prefix("audio/") else {
        return false;
    };
    !rest.is_empty()
        && !rest.contains('/')
        && rest != "."
        && rest != ".."
        && !rest.starts_with(".import-")
        && !rest.starts_with(".zip-import-")
        && !rest.contains('\0')
}

pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn is_filesystem_absolute_path(s: &str) -> bool {
    let t = s.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return false;
    }
    if t.starts_with('/') || t.starts_with("\\\\") {
        return true;
    }
    let bytes = t.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

pub fn to_stored_user_audio_path(user_dir: &Path, raw: &str) -> String {
    if is_safe_relative_audio_key(raw) {
        return raw.replace('\\', "/");
    }
    let ud = normalize_lexical(user_dir);
    let audio_root = ud.join("audio");
    let p = normalize_lexical(Path::new(raw));
    if let Ok(rel) = p.strip_prefix(&audio_root)
        && rel.components().count() == 1
        && let Some(fname) = rel.file_name()
    {
        let name = fname.to_string_lossy().replace('\\', "/");
        if !name.is_empty()
            && name != "."
            && name != ".."
            && !name.starts_with(".import-")
            && !name.starts_with(".zip-import-")
        {
            return format!("audio/{name}");
        }
    }
    raw.to_owned()
}

pub fn resolve_user_audio_path(user_dir: &Path, raw: &str) -> PathBuf {
    if is_safe_relative_audio_key(raw) {
        let norm = raw.replace('\\', "/");
        if let Some(name) = norm.strip_prefix("audio/") {
            return user_dir.join("audio").join(name);
        }
    }
    PathBuf::from(raw)
}

fn to_stored_front(user_dir: &Path, front: &str) -> String {
    if let Ok(mut slice) = ListeningCardFront::from_json(front)
        && !slice.audio_path.trim().is_empty()
    {
        let next = to_stored_user_audio_path(user_dir, &slice.audio_path);
        if next != slice.audio_path {
            slice.audio_path = next;
            return slice.to_json().unwrap_or_else(|_| front.to_owned());
        }
    }
    front.to_owned()
}

fn to_display_front(user_dir: &Path, front: &str) -> String {
    if let Ok(mut slice) = ListeningCardFront::from_json(front)
        && is_safe_relative_audio_key(&slice.audio_path)
    {
        slice.audio_path = resolve_user_audio_path(user_dir, &slice.audio_path)
            .to_string_lossy()
            .into_owned();
        return slice.to_json().unwrap_or_else(|_| front.to_owned());
    }
    front.to_owned()
}

fn to_export_front(user_dir: &Path, front: &str) -> String {
    if let Ok(mut slice) = ListeningCardFront::from_json(front) {
        let next = export_audio_opt(user_dir, Some(&slice.audio_path)).unwrap_or_default();
        if next != slice.audio_path {
            slice.audio_path = next;
            return slice.to_json().unwrap_or_else(|_| front.to_owned());
        }
    }
    front.to_owned()
}

fn export_audio_opt(user_dir: &Path, raw_opt: Option<&str>) -> Option<String> {
    let raw = raw_opt?.trim();
    if raw.is_empty() {
        return None;
    }
    let stored = to_stored_user_audio_path(user_dir, raw);
    if is_safe_relative_audio_key(&stored) {
        Some(stored)
    } else {
        None
    }
}

/// Maps an incoming backup audio reference to its candidate stored representation.
/// - Relative `"audio/<name>"` keys are kept as relative strings.
/// - Absolute paths under current `<user_dir>/audio` become relative.
/// - Other absolute paths are kept ONLY if they exist on this machine; dead machine paths become None.
pub(crate) fn normalize_incoming_opt(user_dir: &Path, raw_opt: Option<&str>) -> Option<String> {
    let raw = raw_opt?.trim();
    if raw.is_empty() {
        return None;
    }
    if is_safe_relative_audio_key(raw) {
        return Some(raw.replace('\\', "/"));
    }
    let stored = to_stored_user_audio_path(user_dir, raw);
    if is_safe_relative_audio_key(&stored) {
        return Some(stored);
    }
    if Path::new(raw).is_file() {
        Some(raw.to_owned())
    } else {
        None
    }
}

/// Chooses the merged stored audio path: never replace a local file that exists on disk with a
/// candidate whose resolved file does not exist locally.
pub(crate) fn merge_audio_path(
    user_dir: &Path,
    local_stored: Option<&str>,
    incoming_stored: Option<&str>,
) -> Option<String> {
    let local_clean = local_stored.filter(|s| !s.trim().is_empty());
    let inc_clean = incoming_stored.filter(|s| !s.trim().is_empty());
    let local_file_ok = local_clean
        .map(|s| resolve_user_audio_path(user_dir, s).is_file())
        .unwrap_or(false);
    let inc_file_ok = inc_clean
        .map(|s| resolve_user_audio_path(user_dir, s).is_file())
        .unwrap_or(false);

    if local_file_ok && !inc_file_ok {
        return local_clean.map(str::to_owned);
    }
    if let Some(inc) = inc_clean {
        return Some(inc.to_owned());
    }
    local_clean.map(str::to_owned)
}

pub(crate) fn sanitize_user_export(user_dir: &Path, mut export: DatabaseExport) -> DatabaseExport {
    for m in &mut export.materials {
        m.audio_path = export_audio_opt(user_dir, m.audio_path.take().as_deref());
        m.source_uri = m
            .source_uri
            .take()
            .filter(|s| !is_filesystem_absolute_path(s));
    }
    for s in &mut export.speaking_sessions {
        s.audio_path = export_audio_opt(user_dir, Some(&s.audio_path)).unwrap_or_default();
    }
    for c in &mut export.cards {
        c.front = to_export_front(user_dir, &c.front);
    }
    for t in &mut export.dialogue_turns {
        t.audio_path = export_audio_opt(user_dir, t.audio_path.as_deref());
    }
    for a in &mut export.shadowing_attempts {
        a.user_audio_path =
            export_audio_opt(user_dir, Some(&a.user_audio_path)).unwrap_or_default();
        a.ref_audio_path = export_audio_opt(user_dir, a.ref_audio_path.as_deref());
    }
    if let Some(p) = export.learner_profile.as_mut() {
        p.external_ecdict_path = None;
    }
    export
}

pub(crate) fn normalize_paths_in_tx(tx: &Connection, user_dir: &Path) -> crate::Result<()> {
    for (table, col) in [
        ("materials", "audio_path"),
        ("speaking_sessions", "audio_path"),
        ("shadowing_attempts", "user_audio_path"),
        ("shadowing_attempts", "ref_audio_path"),
        ("dialogue_turns", "audio_path"),
    ] {
        let select_sql =
            format!("SELECT id, {col} FROM {table} WHERE {col} IS NOT NULL AND {col} != ''");
        let mut updates: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = tx.prepare(&select_sql)?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for r in rows {
                let (id, val) = r?;
                let next = to_stored_user_audio_path(user_dir, &val);
                if next != val {
                    updates.push((id, next));
                }
            }
        }
        if !updates.is_empty() {
            let update_sql = format!("UPDATE {table} SET {col} = ?1 WHERE id = ?2");
            let mut ust = tx.prepare(&update_sql)?;
            for (id, val) in updates {
                ust.execute(params![val, id])?;
            }
        }
    }

    let mut front_updates: Vec<(String, String)> = Vec::new();
    {
        let mut stmt =
            tx.prepare("SELECT id, front FROM cards WHERE instr(front, '\"audio_path\"') > 0")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in rows {
            let (id, front) = r?;
            let next = to_stored_front(user_dir, &front);
            if next != front {
                front_updates.push((id, next));
            }
        }
    }
    if !front_updates.is_empty() {
        let mut ust = tx.prepare("UPDATE cards SET front = ?1 WHERE id = ?2")?;
        for (id, front) in front_updates {
            ust.execute(params![front, id])?;
        }
    }
    Ok(())
}

impl Storage {
    pub(crate) fn to_stored_audio(&self, raw: &str) -> String {
        to_stored_user_audio_path(&self.user_dir, raw)
    }

    pub(crate) fn display_audio(&self, raw: &str) -> String {
        resolve_user_audio_path(&self.user_dir, raw)
            .to_string_lossy()
            .into_owned()
    }

    pub(crate) fn to_stored_front(&self, front: &str) -> String {
        to_stored_front(&self.user_dir, front)
    }

    pub(crate) fn display_material(&self, mut m: Material) -> Material {
        m.audio_path = m.audio_path.take().map(|s| self.display_audio(&s));
        m
    }

    pub(crate) fn display_card(&self, mut c: Card) -> Card {
        c.front = to_display_front(&self.user_dir, &c.front);
        c
    }

    pub(crate) fn display_speaking(&self, mut s: SpeakingSession) -> SpeakingSession {
        s.audio_path = self.display_audio(&s.audio_path);
        s
    }

    pub(crate) fn display_shadowing(&self, mut a: ShadowingAttempt) -> ShadowingAttempt {
        a.user_audio_path = self.display_audio(&a.user_audio_path);
        a.ref_audio_path = a.ref_audio_path.take().map(|s| self.display_audio(&s));
        a
    }

    pub(crate) fn display_dialogue_turn(&self, mut t: DialogueTurn) -> DialogueTurn {
        t.audio_path = t.audio_path.take().map(|s| self.display_audio(&s));
        t
    }

    pub(crate) fn push_front_audio_candidate(&self, front: &str, out: &mut Vec<String>) {
        if let Ok(slice) = ListeningCardFront::from_json(front)
            && !slice.audio_path.trim().is_empty()
        {
            let disp = self.display_audio(&slice.audio_path);
            if !out.contains(&disp) {
                out.push(disp);
            }
        }
    }

    /// Atomically snapshots the live SQLite database (including all committed WAL pages) to
    /// `target` using `VACUUM INTO` into a fresh sibling temp file followed by atomic replace.
    /// Must be called outside any open transaction.
    pub(crate) fn vacuum_into_atomic(
        &self,
        target: &Path,
        tmp_prefix: &str,
        empty_err_msg: &str,
    ) -> crate::Result<()> {
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)?;
        let tmp = parent.join(format!("{tmp_prefix}-{}.tmp", Uuid::new_v4()));
        let tmp_str = tmp.to_string_lossy().into_owned();

        let res = (|| -> crate::Result<()> {
            // Prefer bound parameter; fall back to escaped SQL literal for SQLite builds/grammars
            // that do not accept `?1` in VACUUM INTO.
            let vacuum_res = self
                .conn
                .execute("VACUUM INTO ?1", params![tmp_str.as_str()])
                .map(|_| ());
            match vacuum_res {
                Ok(()) => {}
                Err(first_err) => {
                    let escaped = tmp_str.replace('\'', "''");
                    let sql = format!("VACUUM INTO '{escaped}'");
                    self.conn.execute_batch(&sql).map_err(|_| first_err)?;
                }
            }
            let meta = std::fs::metadata(&tmp)?;
            if meta.len() == 0 {
                return Err(StorageError::InvalidBackup(empty_err_msg.to_owned()));
            }
            crate::atomic_replace_file(&tmp, target)?;
            Ok(())
        })();

        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    /// Writes `<db>.pre-import.bak` via SQLite `VACUUM INTO` to a fresh temp file followed by
    /// atomic replacement. Must be called outside any open transaction. Aborts on failure.
    pub fn create_pre_import_backup(&self) -> crate::Result<Option<PathBuf>> {
        let Some(db_path) = self.db_path.as_deref() else {
            return Ok(None);
        };
        if !db_path.is_file() {
            return Ok(None);
        }
        let target = pre_import_bak_path(db_path);
        self.vacuum_into_atomic(&target, ".pre-import", "预导入快照文件为空，已中止导入")?;
        Ok(Some(target))
    }

    pub fn import_backup_export(
        &self,
        export: &DatabaseExport,
    ) -> crate::Result<ImportBackupReport> {
        validate_export_version(export)?;
        self.create_pre_import_backup()?;
        let mut report = ImportBackupReport::default();
        let tx = self.conn.unchecked_transaction()?;
        import_rows_in_tx(&tx, &self.user_dir, export, &mut report)?;
        tx.commit()?;
        Ok(report)
    }

    pub fn export_user_data_zip(
        &self,
        zip_out: &Path,
        exported_at_ms: i64,
    ) -> crate::Result<ZipExportReport> {
        let export = self.export_user_data(exported_at_ms)?;
        write_user_data_zip_from_export(&export, &self.user_dir, zip_out, None, |_| {})
    }

    pub fn import_backup_zip(&self, zip_path: &Path) -> crate::Result<ZipImportReport> {
        self.import_backup_zip_with_limits(zip_path, &ZipBackupLimits::default())
    }

    pub fn import_backup_zip_with_limits(
        &self,
        zip_path: &Path,
        limits: &ZipBackupLimits,
    ) -> crate::Result<ZipImportReport> {
        let prepared = prepare_backup_zip_import(zip_path, &self.user_dir, limits, None, |_| {})?;
        self.commit_prepared_zip_import(prepared)
    }

    /// Phase 2 (short-lock commit) of two-phase ZIP backup restore:
    /// 1. Creates `<db>.pre-import.bak` via `VACUUM INTO` before any mutation.
    /// 2. Promotes newly staged audio files into `<user_dir>/audio/` (never overwriting any
    ///    existing file or symlink).
    /// 3. Merges database rows in a single SQLite transaction.
    ///
    /// On ANY error during promotion or SQLite commit, every newly promoted audio file from this
    /// import is removed automatically so failed restores never leave orphan audio files behind,
    /// while pre-existing local audio files remain untouched.
    pub fn commit_prepared_zip_import(
        &self,
        mut prepared: PreparedZipImport,
    ) -> crate::Result<ZipImportReport> {
        validate_export_version(&prepared.export)?;
        // One pre-import DB snapshot BEFORE any audio promotion or database write.
        self.create_pre_import_backup()?;

        let audio_dir = self.user_dir.join("audio");
        if !prepared.staged_files.is_empty() {
            std::fs::create_dir_all(&audio_dir)?;
        }

        let mut rollback = PromotedFilesRollbackGuard::default();
        let mut extracted_new = 0usize;
        let mut skipped_existing = prepared.skipped_existing;

        for (fname, staged_path) in prepared.staged_files.drain(..) {
            let target = audio_dir.join(&fname);
            // Re-check right before rename so a file created concurrently is never overwritten.
            if std::fs::symlink_metadata(&target).is_ok() {
                skipped_existing += 1;
                let _ = std::fs::remove_file(&staged_path);
                continue;
            }
            std::fs::rename(&staged_path, &target)?;
            rollback.track(target);
            extracted_new += 1;
        }

        let mut report = ImportBackupReport::default();
        let tx = self.conn.unchecked_transaction()?;
        import_rows_in_tx(&tx, &self.user_dir, &prepared.export, &mut report)?;
        tx.commit()?;

        // DB commit succeeded: keep newly promoted audio files and remove the empty staging dir.
        rollback.commit();
        prepared.cleanup_now();

        Ok(ZipImportReport {
            records: report,
            extracted_audio_files: extracted_new,
            skipped_existing_audio_files: skipped_existing,
        })
    }
}

/// Progress snapshot reported during lock-free ZIP export or ZIP import staging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZipTransferProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Result of Phase 1 (lock-free) ZIP backup preparation: validated JSON payload plus newly
/// extracted audio files staged inside `<user_dir>/audio/.zip-import-<uuid>/`.
///
/// Dropping without committing (or on any Phase 2 failure) automatically removes the staging
/// directory so no orphan audio files leak.
pub struct PreparedZipImport {
    pub export: DatabaseExport,
    staging_dir: Option<PathBuf>,
    staged_files: Vec<(String, PathBuf)>,
    skipped_existing: usize,
}

impl PreparedZipImport {
    pub fn staged_audio_count(&self) -> usize {
        self.staged_files.len()
    }

    pub fn skipped_existing_count(&self) -> usize {
        self.skipped_existing
    }

    pub fn staging_dir(&self) -> Option<&Path> {
        self.staging_dir.as_deref()
    }

    fn cleanup_now(&mut self) {
        if let Some(dir) = self.staging_dir.take() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

impl Drop for PreparedZipImport {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

#[derive(Default)]
struct PromotedFilesRollbackGuard {
    promoted: Vec<PathBuf>,
    committed: bool,
}

impl PromotedFilesRollbackGuard {
    fn track(&mut self, path: PathBuf) {
        self.promoted.push(path);
    }

    fn commit(&mut self) {
        self.committed = true;
        self.promoted.clear();
    }
}

impl Drop for PromotedFilesRollbackGuard {
    fn drop(&mut self) {
        if !self.committed {
            for path in &self.promoted {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Streaming reader enforcing a strict byte limit and incremental UTF-8 validity without
/// buffering the whole stream in memory.
struct BoundedUtf8Reader<R> {
    inner: R,
    bytes_read: u64,
    max_bytes: u64,
    exceeded: bool,
    invalid_utf8: bool,
    pending: [u8; 4],
    pending_len: usize,
}

impl<R: Read> BoundedUtf8Reader<R> {
    fn new(inner: R, max_bytes: u64) -> Self {
        Self {
            inner,
            bytes_read: 0,
            max_bytes,
            exceeded: false,
            invalid_utf8: false,
            pending: [0u8; 4],
            pending_len: 0,
        }
    }

    fn validate_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
        let mut pos = 0usize;
        if self.pending_len > 0 {
            let mut scratch = self.pending;
            let mut scratch_len = self.pending_len;
            while pos < chunk.len() && scratch_len < 4 {
                scratch[scratch_len] = chunk[pos];
                scratch_len += 1;
                pos += 1;
                match std::str::from_utf8(&scratch[..scratch_len]) {
                    Ok(_) => {
                        self.pending_len = 0;
                        break;
                    }
                    Err(e) if e.error_len().is_some() => {
                        self.invalid_utf8 = true;
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid UTF-8 sequence",
                        ));
                    }
                    Err(_) => {
                        // Still incomplete; keep pulling bytes from chunk.
                        self.pending[..scratch_len].copy_from_slice(&scratch[..scratch_len]);
                        self.pending_len = scratch_len;
                    }
                }
            }
            if self.pending_len > 0 {
                return Ok(());
            }
        }

        match std::str::from_utf8(&chunk[pos..]) {
            Ok(_) => Ok(()),
            Err(e) if e.error_len().is_some() => {
                self.invalid_utf8 = true;
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid UTF-8 sequence",
                ))
            }
            Err(e) => {
                let tail = &chunk[pos + e.valid_up_to()..];
                self.pending[..tail.len()].copy_from_slice(tail);
                self.pending_len = tail.len();
                Ok(())
            }
        }
    }
}

impl<R: Read> Read for BoundedUtf8Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.exceeded {
            return Err(io::Error::other("backup size limit exceeded"));
        }
        if self.invalid_utf8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid UTF-8 sequence",
            ));
        }
        let n = self.inner.read(buf)?;
        if n == 0 {
            if self.pending_len > 0 {
                self.invalid_utf8 = true;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated UTF-8 sequence at EOF",
                ));
            }
            return Ok(0);
        }
        self.bytes_read = self.bytes_read.saturating_add(n as u64);
        if self.bytes_read > self.max_bytes {
            self.exceeded = true;
            return Err(io::Error::other("backup size limit exceeded"));
        }
        self.validate_chunk(&buf[..n])?;
        Ok(n)
    }
}

/// Lock-free streaming JSON backup parser: enforces `max_bytes` and valid UTF-8 incrementally
/// while deserializing directly into `DatabaseExport` (avoiding a full-file `Vec<u8>` buffer),
/// and validates `schema_version` before the caller ever acquires `storage.lock()`.
pub fn parse_backup_json_from_reader<R: Read>(
    reader: R,
    max_bytes: u64,
) -> crate::Result<DatabaseExport> {
    let mut bounded = BoundedUtf8Reader::new(reader, max_bytes);
    let parsed: std::result::Result<DatabaseExport, serde_json::Error> = {
        let buf_reader = BufReader::with_capacity(64 * 1024, &mut bounded);
        serde_json::from_reader(buf_reader)
    };
    if bounded.exceeded {
        return Err(StorageError::InvalidBackup(format!(
            "JSON 备份文件超过大小上限（{max_bytes} 字节），已拒绝导入"
        )));
    }
    if bounded.invalid_utf8 {
        return Err(StorageError::InvalidBackup(
            "JSON 备份不是有效 UTF-8".to_owned(),
        ));
    }
    let export = parsed?;
    validate_export_version(&export)?;
    Ok(export)
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn copy_with_cancel<R: Read, W: Write, F: FnMut(u64)>(
    reader: &mut R,
    writer: &mut W,
    cancel: Option<&AtomicBool>,
    mut on_chunk: F,
) -> crate::Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        writer.write_all(&buf[..n])?;
        total = total.saturating_add(n as u64);
        on_chunk(n as u64);
    }
    Ok(total)
}

/// Uses `Stored` (zero re-compression overhead) for already-compressed audio formats and
/// `Deflated` for uncompressed PCM formats such as `.wav`.
fn compression_method_for_audio(file_name: &str) -> zip::CompressionMethod {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("mp3" | "m4a" | "aac" | "ogg" | "opus" | "flac" | "webm" | "mp4") => {
            zip::CompressionMethod::Stored
        }
        _ => zip::CompressionMethod::Deflated,
    }
}

/// Phase 2 (lock-free) ZIP backup writer: packages a previously snapshotted `DatabaseExport` and
/// personal audio files from `<user_dir>/audio` into a sibling temp ZIP and atomically replaces
/// `zip_out`. Checks `cancel` across every 64 KiB chunk and reports progress via `on_progress`.
pub fn write_user_data_zip_from_export<F>(
    export: &DatabaseExport,
    user_dir: &Path,
    zip_out: &Path,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> crate::Result<ZipExportReport>
where
    F: FnMut(ZipTransferProgress),
{
    if is_cancelled(cancel) {
        return Err(StorageError::Cancelled);
    }
    let audio_dir = user_dir.join("audio");
    let parent = zip_out.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = zip_out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "backup.zip".to_owned());
    let tmp_zip = parent.join(format!(".{file_name}.tmp-{}", Uuid::new_v4()));
    let mut tmp_guard = TempFileGuard::new(tmp_zip.clone());

    let mut audio_entries: Vec<(String, PathBuf, u64)> = Vec::new();
    let mut bytes_total = 0u64;
    if audio_dir.is_dir() {
        let mut entries: Vec<std::fs::DirEntry> =
            std::fs::read_dir(&audio_dir)?.collect::<std::result::Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            // DirEntry::file_type does NOT follow symlinks; reject symlinks and non-regular files.
            let ft = entry.file_type()?;
            if !ft.is_file() {
                continue;
            }
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.is_empty()
                || fname.contains('/')
                || fname.contains('\\')
                || fname.starts_with(".import-")
                || fname.starts_with(".zip-import-")
            {
                continue;
            }
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            bytes_total = bytes_total.saturating_add(len);
            audio_entries.push((fname, entry.path(), len));
        }
    }
    let files_total = audio_entries.len();

    let deflated_opts =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let file = std::fs::File::create(&tmp_zip)?;
    let mut zw = zip::ZipWriter::new(file);
    zw.start_file("backup.json", deflated_opts)
        .map_err(zip_to_storage_err)?;
    serde_json::to_writer(&mut zw, export)?;

    let mut audio_files = 0usize;
    let mut audio_bytes = 0u64;
    on_progress(ZipTransferProgress {
        files_done: 0,
        files_total,
        bytes_done: 0,
        bytes_total,
    });

    for (fname, path, _declared_len) in audio_entries {
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        let entry_name = format!("audio/{fname}");
        let entry_opts =
            SimpleFileOptions::default().compression_method(compression_method_for_audio(&fname));
        zw.start_file(entry_name, entry_opts)
            .map_err(zip_to_storage_err)?;
        let mut f = std::fs::File::open(&path)?;
        let copied = copy_with_cancel(&mut f, &mut zw, cancel, |chunk_bytes| {
            audio_bytes = audio_bytes.saturating_add(chunk_bytes);
            on_progress(ZipTransferProgress {
                files_done: audio_files,
                files_total,
                bytes_done: audio_bytes,
                bytes_total,
            });
        })?;
        let _ = copied;
        audio_files += 1;
        on_progress(ZipTransferProgress {
            files_done: audio_files,
            files_total,
            bytes_done: audio_bytes,
            bytes_total,
        });
    }

    if is_cancelled(cancel) {
        return Err(StorageError::Cancelled);
    }
    let mut out_file = zw.finish().map_err(zip_to_storage_err)?;
    Write::flush(&mut out_file)?;
    drop(out_file);
    let zip_bytes = std::fs::metadata(&tmp_zip)?.len();
    if zip_bytes == 0 {
        return Err(StorageError::InvalidBackup(
            "导出的 ZIP 文件为空".to_owned(),
        ));
    }

    if let Err(err) = crate::atomic_replace_file(&tmp_zip, zip_out) {
        if !zip_out.is_file() {
            tmp_guard.active = false;
        }
        return Err(err);
    }
    tmp_guard.active = false;
    Ok(ZipExportReport {
        zip_bytes,
        audio_files,
        audio_bytes,
    })
}

/// Phase 1 (lock-free) ZIP backup preparation: validates every entry (symlinks, ZipSlip, size
/// limits, unexpected files), streams & parses `backup.json`, and extracts only non-existing
/// audio files into `<user_dir>/audio/.zip-import-<uuid>/`.
///
/// Never acquires `storage.lock()` and never modifies `<user_dir>/audio/<file>` directly; any
/// failure or cancellation cleans up the entire staging directory automatically.
pub fn prepare_backup_zip_import<F>(
    zip_path: &Path,
    user_dir: &Path,
    limits: &ZipBackupLimits,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> crate::Result<PreparedZipImport>
where
    F: FnMut(ZipTransferProgress),
{
    if is_cancelled(cancel) {
        return Err(StorageError::Cancelled);
    }
    let zfile = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(zfile).map_err(zip_to_storage_err)?;

    let mut json_idx: Option<usize> = None;
    let mut audio_indices: Vec<(usize, String, u64)> = Vec::new();
    let mut total_audio_bytes: u64 = 0;

    for i in 0..archive.len() {
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        let entry = archive.by_index(i).map_err(zip_to_storage_err)?;
        // Reject symlink entries (S_IFLNK = 0o120000 in S_IFMT 0o170000).
        if entry.is_symlink() {
            return Err(StorageError::InvalidBackup(
                "ZIP 备份包含符号链接条目，已拒绝".to_owned(),
            ));
        }
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().map_err(zip_to_storage_err)?;
        if entry.enclosed_name().is_none()
            || raw_name.contains('\\')
            || raw_name.contains(':')
            || raw_name.starts_with('/')
        {
            return Err(StorageError::InvalidBackup(format!(
                "ZIP 包含不安全或绝对路径条目：{raw_name}"
            )));
        }

        if raw_name == "backup.json" {
            if json_idx.is_some() {
                return Err(StorageError::InvalidBackup(
                    "ZIP 中包含重复的 backup.json".to_owned(),
                ));
            }
            if entry.size() > limits.max_json_bytes {
                return Err(StorageError::InvalidBackup(
                    "ZIP 中 backup.json 超过大小上限".to_owned(),
                ));
            }
            json_idx = Some(i);
        } else if let Some(file_part) = raw_name.strip_prefix("audio/") {
            if file_part.is_empty()
                || file_part.contains('/')
                || file_part == "."
                || file_part == ".."
                || file_part.starts_with(".import-")
                || file_part.starts_with(".zip-import-")
            {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 音频条目路径不合法：{raw_name}"
                )));
            }
            let sz = entry.size();
            if sz > limits.max_single_audio_bytes {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 音频条目 {file_part} 超过单文件大小上限"
                )));
            }
            total_audio_bytes = total_audio_bytes.saturating_add(sz);
            if total_audio_bytes > limits.max_total_audio_bytes {
                return Err(StorageError::InvalidBackup(
                    "ZIP 音频总解压字节超过预算上限".to_owned(),
                ));
            }
            audio_indices.push((i, file_part.to_owned(), sz));
        } else {
            return Err(StorageError::InvalidBackup(format!(
                "ZIP 包含非预期的文件条目：{raw_name}"
            )));
        }
    }

    let Some(j_idx) = json_idx else {
        return Err(StorageError::InvalidBackup(
            "ZIP 备份中缺少 backup.json".to_owned(),
        ));
    };

    if is_cancelled(cancel) {
        return Err(StorageError::Cancelled);
    }
    let export = {
        let entry = archive.by_index(j_idx).map_err(zip_to_storage_err)?;
        parse_backup_json_from_reader(entry, limits.max_json_bytes)?
    };

    let audio_dir = user_dir.join("audio");
    let mut to_extract: Vec<(usize, String, u64)> = Vec::new();
    let mut skipped_existing = 0usize;
    let mut extract_bytes_total = 0u64;
    for (idx, fname, declared_size) in audio_indices {
        let target = audio_dir.join(&fname);
        // Never overwrite an existing file OR symlink on the local machine.
        if std::fs::symlink_metadata(&target).is_ok() {
            skipped_existing += 1;
            continue;
        }
        extract_bytes_total = extract_bytes_total.saturating_add(declared_size);
        to_extract.push((idx, fname, declared_size));
    }

    let files_total = to_extract.len();
    let mut prepared = PreparedZipImport {
        export,
        staging_dir: None,
        staged_files: Vec::with_capacity(files_total),
        skipped_existing,
    };

    on_progress(ZipTransferProgress {
        files_done: 0,
        files_total,
        bytes_done: 0,
        bytes_total: extract_bytes_total,
    });

    if !to_extract.is_empty() {
        std::fs::create_dir_all(&audio_dir)?;
        let staging_dir = audio_dir.join(format!(".zip-import-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&staging_dir)?;
        prepared.staging_dir = Some(staging_dir.clone());

        let mut bytes_done = 0u64;
        for (files_done, (idx, fname, declared_size)) in to_extract.into_iter().enumerate() {
            if is_cancelled(cancel) {
                return Err(StorageError::Cancelled);
            }
            let staged_path = staging_dir.join(&fname);
            let copied = {
                let entry = archive.by_index(idx).map_err(zip_to_storage_err)?;
                let mut limited = entry.take(declared_size.saturating_add(1));
                let mut out = std::fs::File::create(&staged_path)?;
                let copied = copy_with_cancel(&mut limited, &mut out, cancel, |chunk_bytes| {
                    bytes_done = bytes_done.saturating_add(chunk_bytes);
                    on_progress(ZipTransferProgress {
                        files_done,
                        files_total,
                        bytes_done,
                        bytes_total: extract_bytes_total,
                    });
                })?;
                Write::flush(&mut out)?;
                copied
            };
            if copied != declared_size || copied > limits.max_single_audio_bytes {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 音频 {fname} 解压字节不符（声明 {declared_size}，实际 {copied}）"
                )));
            }
            prepared.staged_files.push((fname, staged_path));
            on_progress(ZipTransferProgress {
                files_done: files_done + 1,
                files_total,
                bytes_done,
                bytes_total: extract_bytes_total,
            });
        }
    }

    Ok(prepared)
}

fn pre_import_bak_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".pre-import.bak");
    db_path.with_file_name(name)
}

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn zip_to_storage_err(e: zip::result::ZipError) -> StorageError {
    match e {
        zip::result::ZipError::Io(io_e) => StorageError::Io(io_e),
        other => StorageError::InvalidBackup(format!("ZIP 处理失败：{other}")),
    }
}

pub(crate) fn validate_export_version(export: &DatabaseExport) -> crate::Result<()> {
    if export.schema_version == 0 || export.schema_version > SCHEMA_VERSION {
        return Err(StorageError::InvalidBackup(format!(
            "不支持的备份版本 schema_version={}（当前支持 1..={}）",
            export.schema_version, SCHEMA_VERSION
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipBackupLimits {
    pub max_json_bytes: u64,
    pub max_single_audio_bytes: u64,
    pub max_total_audio_bytes: u64,
}

impl Default for ZipBackupLimits {
    fn default() -> Self {
        Self {
            max_json_bytes: 256 * 1024 * 1024,
            max_single_audio_bytes: 4 * 1024 * 1024 * 1024,
            max_total_audio_bytes: 50 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipExportReport {
    pub zip_bytes: u64,
    pub audio_files: usize,
    pub audio_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipImportReport {
    pub records: ImportBackupReport,
    pub extracted_audio_files: usize,
    pub skipped_existing_audio_files: usize,
}

pub(crate) fn import_rows_in_tx(
    tx: &Connection,
    user_dir: &Path,
    export: &DatabaseExport,
    report: &mut ImportBackupReport,
) -> crate::Result<()> {
    {
        let mut stmt = tx.prepare(
                "INSERT INTO materials
                 (id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    source_type = excluded.source_type,
                    source_uri = excluded.source_uri,
                    raw_text = excluded.raw_text,
                    audio_path = excluded.audio_path,
                    duration_ms = excluded.duration_ms,
                    updated_at = excluded.updated_at
                 WHERE materials.updated_at <= excluded.updated_at",
            )?;
        let mut existing_mat_audio =
            tx.prepare("SELECT audio_path FROM materials WHERE id = ?1")?;
        for m in &export.materials {
            let id_s = m.id.to_string();
            let local_raw: Option<String> = existing_mat_audio
                .query_row(params![&id_s], |r| r.get(0))
                .optional()?
                .flatten();
            let cand_stored = normalize_incoming_opt(user_dir, m.audio_path.as_deref());
            let merged_audio =
                merge_audio_path(user_dir, local_raw.as_deref(), cand_stored.as_deref());
            stmt.execute(params![
                &id_s,
                m.title,
                m.source_type.as_str(),
                m.source_uri,
                m.raw_text,
                merged_audio,
                m.duration_ms,
                m.created_at,
                m.updated_at,
            ])?;
            report.materials += 1;
        }
    }

    {
        let mut exists_mat = tx.prepare("SELECT EXISTS(SELECT 1 FROM materials WHERE id = ?1)")?;
        let mut idx_owner =
            tx.prepare("SELECT id FROM segments WHERE material_id = ?1 AND idx = ?2")?;
        let mut stmt = tx.prepare(
            "INSERT INTO segments
                 (id, material_id, idx, start_ms, end_ms, text, translation)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                    start_ms = excluded.start_ms,
                    end_ms = excluded.end_ms,
                    text = excluded.text,
                    translation = excluded.translation",
        )?;
        for seg in &export.segments {
            let mid = seg.material_id.to_string();
            let sid = seg.id.to_string();
            let mat_ok: bool = exists_mat.query_row(params![mid], |r| r.get(0))?;
            if !mat_ok {
                continue;
            }
            let existing_id: Option<String> = idx_owner
                .query_row(params![mid, seg.idx], |r| r.get(0))
                .optional()?;
            if existing_id.as_deref().is_some_and(|id| id != sid) {
                continue;
            }
            stmt.execute(params![
                sid,
                mid,
                seg.idx,
                seg.start_ms,
                seg.end_ms,
                seg.text,
                seg.translation,
            ])?;
            report.segments += 1;
        }
    }

    {
        let mut exists_mat = tx.prepare("SELECT EXISTS(SELECT 1 FROM materials WHERE id = ?1)")?;
        let mut exists_seg = tx.prepare("SELECT EXISTS(SELECT 1 FROM segments WHERE id = ?1)")?;
        let mut stmt = tx.prepare(
                "INSERT INTO items
                 (id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    kind = excluded.kind,
                    text = excluded.text,
                    translation = excluded.translation,
                    note = excluded.note,
                    source_material_id = excluded.source_material_id,
                    source_segment_id = excluded.source_segment_id,
                    tags = excluded.tags",
            )?;
        for it in &export.items {
            let src_mat = match it.source_material_id {
                Some(id) => {
                    let s = id.to_string();
                    let ok: bool = exists_mat.query_row(params![s], |r| r.get(0))?;
                    ok.then_some(s)
                }
                None => None,
            };
            let src_seg = match it.source_segment_id {
                Some(id) => {
                    let s = id.to_string();
                    let ok: bool = exists_seg.query_row(params![s], |r| r.get(0))?;
                    ok.then_some(s)
                }
                None => None,
            };
            stmt.execute(params![
                it.id.to_string(),
                it.kind.as_str(),
                it.text,
                it.translation,
                it.note,
                src_mat,
                src_seg,
                it.tags,
                it.created_at,
            ])?;
            report.items += 1;
        }
    }

    {
        let mut exists_item = tx.prepare("SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1)")?;
        let mut stmt = tx.prepare(
                "INSERT INTO cards
                 (id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(id) DO UPDATE SET
                    card_type = excluded.card_type,
                    front = excluded.front,
                    back = excluded.back,
                    due = excluded.due,
                    stability = excluded.stability,
                    difficulty = excluded.difficulty,
                    reps = excluded.reps,
                    lapses = excluded.lapses,
                    last_review = excluded.last_review
                 WHERE COALESCE(cards.last_review, cards.created_at) <= COALESCE(excluded.last_review, excluded.created_at)",
            )?;
        for c in &export.cards {
            let iid = c.item_id.to_string();
            let item_ok: bool = exists_item.query_row(params![iid], |r| r.get(0))?;
            if !item_ok {
                continue;
            }
            stmt.execute(params![
                c.id.to_string(),
                iid,
                c.card_type.as_str(),
                to_stored_front(user_dir, &c.front),
                c.back,
                c.due,
                c.stability,
                c.difficulty,
                c.reps,
                c.lapses,
                c.last_review,
                c.created_at,
            ])?;
            report.cards += 1;
        }
    }

    {
        let mut exists_card = tx.prepare("SELECT EXISTS(SELECT 1 FROM cards WHERE id = ?1)")?;
        let mut stmt = tx.prepare(
            "INSERT INTO reviews (id, card_id, rating, reviewed_at, elapsed_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                    rating = excluded.rating,
                    reviewed_at = excluded.reviewed_at,
                    elapsed_ms = excluded.elapsed_ms",
        )?;
        for r in &export.reviews {
            let cid = r.card_id.to_string();
            let card_ok: bool = exists_card.query_row(params![cid], |row| row.get(0))?;
            if !card_ok {
                continue;
            }
            stmt.execute(params![
                r.id.to_string(),
                cid,
                r.rating.as_i32(),
                r.reviewed_at,
                r.elapsed_ms,
            ])?;
            report.reviews += 1;
        }
    }

    {
        let mut stmt = tx.prepare(
            "INSERT INTO mistakes (
                    id, original, corrected, error_type, source, material_id, created_at, resolved,
                    error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                    last_practiced_day, last_drill_kind, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(id) DO UPDATE SET
                    original = excluded.original,
                    corrected = excluded.corrected,
                    error_type = excluded.error_type,
                    source = excluded.source,
                    material_id = excluded.material_id,
                    resolved = excluded.resolved,
                    error_tag = excluded.error_tag,
                    phoneme_pair_key = excluded.phoneme_pair_key,
                    detail_json = excluded.detail_json,
                    occurrence_count = excluded.occurrence_count,
                    correct_streak = excluded.correct_streak,
                    last_practiced_day = excluded.last_practiced_day,
                    last_drill_kind = excluded.last_drill_kind,
                    updated_at = excluded.updated_at
                 WHERE mistakes.updated_at <= excluded.updated_at",
        )?;
        for m in &export.mistakes {
            let occ = m.occurrence_count.max(1);
            let streak = if m.resolved && m.correct_streak == 0 {
                3
            } else {
                m.correct_streak
            };
            let updated_at = if m.updated_at > 0 {
                m.updated_at
            } else {
                m.created_at
            };
            stmt.execute(params![
                m.id.to_string(),
                m.original,
                m.corrected,
                m.error_type,
                m.source.map(|s| s.as_str().to_owned()),
                m.material_id.map(|u| u.to_string()),
                m.created_at,
                i32::from(m.resolved),
                m.error_tag,
                m.phoneme_pair_key,
                m.detail_json,
                occ as i64,
                streak as i64,
                m.last_practiced_day,
                m.last_drill_kind,
                updated_at,
            ])?;
            report.mistakes += 1;
        }
    }

    {
        let mut exists_item = tx.prepare("SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1)")?;
        let mut stmt = tx.prepare(
            "INSERT INTO speaking_sessions
                 (id, item_id, audio_path, transcript, feedback_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                    audio_path = excluded.audio_path,
                    transcript = excluded.transcript,
                    feedback_json = excluded.feedback_json",
        )?;
        let mut existing_ses_audio =
            tx.prepare("SELECT audio_path FROM speaking_sessions WHERE id = ?1")?;
        for s in &export.speaking_sessions {
            let sid_s = s.id.to_string();
            let iid_s = s.item_id.to_string();
            let item_ok: bool = exists_item.query_row(params![&iid_s], |r| r.get(0))?;
            if !item_ok {
                continue;
            }
            let local_raw: Option<String> = existing_ses_audio
                .query_row(params![&sid_s], |r| r.get(0))
                .optional()?;
            let cand_stored = normalize_incoming_opt(user_dir, Some(&s.audio_path));
            let merged_audio =
                merge_audio_path(user_dir, local_raw.as_deref(), cand_stored.as_deref())
                    .unwrap_or_default();
            stmt.execute(params![
                sid_s,
                iid_s,
                merged_audio,
                s.transcript,
                s.feedback_json,
                s.created_at,
            ])?;
            report.speaking_sessions += 1;
        }
    }

    v2::upsert_v2_backup_rows(
        tx,
        user_dir,
        export.learner_profile.as_ref(),
        &export.lexicon_entries,
        &export.user_word_states,
        &export.wordbooks,
        &export.wordbook_words,
        &export.curriculum_units,
        &export.unit_progress,
        &export.dialogue_sessions,
        &export.dialogue_turns,
        report,
    )?;
    phonetics::upsert_phonetics_backup_rows(
        tx,
        &export.phoneme_progress,
        &export.phoneme_confusion_stats,
        &export.phonetics_diagnostics,
        report,
    )?;
    mistakes_v4::upsert_shadowing_backup_rows(tx, user_dir, &export.shadowing_attempts, report)?;

    Ok(())
}
