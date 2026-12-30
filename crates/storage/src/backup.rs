//! Portable audio path encoding, sanitized user export, safe backup merge with pre-import
//! snapshot, and streaming ZIP backup/restore including personal audio files.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use english_core::{
    Card, DialogueTurn, ListeningCardFront, Material, ShadowingAttempt, SpeakingSession,
};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::write::SimpleFileOptions;

use crate::{
    DatabaseExport, ImportBackupReport, SCHEMA_VERSION, Storage, StorageError, mistakes_v4,
    phonetics, v2,
};

pub const EXTERNAL_AUDIO_MANIFEST_VERSION: u32 = 1;

/// Personal audio reference column targeted by an `ExternalAudioManifest` binding.
/// Intentionally matches the exact 5 columns checked by `is_audio_path_referenced`
/// (excluding `shadowing_attempts.ref_audio_path` and `materials.source_uri`) so restored
/// UUID-owned audio files obey reference-counted deletion reclamation without orphans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalAudioRefField {
    MaterialAudio,
    SpeakingSessionAudio,
    DialogueTurnAudio,
    ShadowingUserAudio,
    CardFrontAudio,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ExternalAudioRef {
    pub field: ExternalAudioRefField,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalAudioBundleEntry {
    pub entry: String,
    pub refs: Vec<ExternalAudioRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalAudioManifest {
    pub version: u32,
    pub files: Vec<ExternalAudioBundleEntry>,
}

/// Unsanitized external audio reference collected during Phase 1 (short SQLite read) for
/// lock-free Phase 2 ZIP bundling. Never serialized into backups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawExternalAudioRef {
    pub raw_path: String,
    pub target: ExternalAudioRef,
}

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
    export.external_audio = None;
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

    /// Collects unsanitized absolute external audio references from the 5 user-owned personal
    /// audio columns (excluding `<user_dir>/audio` managed files, relative keys, and `ref_audio_path`).
    /// Runs inside a single SQLite read transaction with canonical lowercase UUID target IDs.
    pub fn collect_raw_external_audio_refs(&self) -> crate::Result<Vec<RawExternalAudioRef>> {
        let tx = self.conn.unchecked_transaction()?;
        let audio_root = normalize_lexical(&self.user_dir).join("audio");
        let mut out = Vec::new();

        let mut push_if_external = |raw: &str, field: ExternalAudioRefField, raw_id: String| {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || is_safe_relative_audio_key(trimmed)
                || !is_filesystem_absolute_path(trimmed)
            {
                return;
            }
            if is_direct_child_of_audio_dir(Path::new(trimmed), &audio_root) {
                return;
            }
            let id = Uuid::parse_str(&raw_id)
                .map(|u| u.to_string())
                .unwrap_or(raw_id);
            out.push(RawExternalAudioRef {
                raw_path: trimmed.to_owned(),
                target: ExternalAudioRef { field, id },
            });
        };

        {
            let mut stmt =
                tx.prepare("SELECT id, audio_path FROM materials WHERE audio_path IS NOT NULL")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                push_if_external(&raw, ExternalAudioRefField::MaterialAudio, id);
            }
        }
        {
            let mut stmt = tx.prepare("SELECT id, audio_path FROM speaking_sessions")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                push_if_external(&raw, ExternalAudioRefField::SpeakingSessionAudio, id);
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT id, audio_path FROM dialogue_turns WHERE audio_path IS NOT NULL",
            )?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                push_if_external(&raw, ExternalAudioRefField::DialogueTurnAudio, id);
            }
        }
        {
            let mut stmt = tx.prepare("SELECT id, user_audio_path FROM shadowing_attempts")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, raw) = row?;
                push_if_external(&raw, ExternalAudioRefField::ShadowingUserAudio, id);
            }
        }
        {
            let mut stmt = tx.prepare("SELECT id, front FROM cards")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, front) = row?;
                if let Ok(slice) = ListeningCardFront::from_json(&front) {
                    push_if_external(&slice.audio_path, ExternalAudioRefField::CardFrontAudio, id);
                }
            }
        }
        tx.commit()?;

        Ok(out)
    }

    pub fn export_user_data_zip(
        &self,
        zip_out: &Path,
        exported_at_ms: i64,
    ) -> crate::Result<ZipExportReport> {
        self.export_user_data_zip_with_options(
            zip_out,
            exported_at_ms,
            false,
            &ZipBackupLimits::default(),
        )
    }

    pub fn export_user_data_zip_with_options(
        &self,
        zip_out: &Path,
        exported_at_ms: i64,
        include_external_audio: bool,
        limits: &ZipBackupLimits,
    ) -> crate::Result<ZipExportReport> {
        let (export, external_refs) =
            self.export_user_data_with_external_refs(exported_at_ms, include_external_audio)?;
        write_user_data_zip_from_export_with_options(
            &export,
            &self.user_dir,
            zip_out,
            &external_refs,
            limits,
            None,
            |_| {},
        )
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
    /// 2. Promotes newly staged audio and external audio files into `<user_dir>/audio/`
    ///    (never overwriting any existing file or symlink).
    /// 3. Pre-maps manifest-bound external audio references into `audio/<uuid>.<ext>` and merges
    ///    database rows in a single SQLite transaction.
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
        if !prepared.staged_files.is_empty() || !prepared.staged_external_files.is_empty() {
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

        let mut extracted_external = 0usize;
        let mut skipped_existing_external = 0usize;
        let mut external_stored_map: HashMap<String, String> =
            HashMap::with_capacity(prepared.staged_external_files.len());

        for ext_item in prepared.staged_external_files.drain(..) {
            let target = audio_dir.join(&ext_item.preferred_name);
            let final_name = match std::fs::symlink_metadata(&target) {
                Ok(meta)
                    if !meta.file_type().is_symlink()
                        && meta.file_type().is_file()
                        && meta.len() == ext_item.declared_size =>
                {
                    let _ = std::fs::remove_file(&ext_item.staged_path);
                    skipped_existing_external += 1;
                    ext_item.preferred_name
                }
                Ok(_) => {
                    // Existing file has different size or is a symlink/non-regular file:
                    // never overwrite and never bind to a suspicious path; allocate fresh UUID.
                    let mut fallback_name = format!("{}.{}", Uuid::new_v4(), ext_item.ext);
                    while std::fs::symlink_metadata(audio_dir.join(&fallback_name)).is_ok() {
                        fallback_name = format!("{}.{}", Uuid::new_v4(), ext_item.ext);
                    }
                    let fallback_target = audio_dir.join(&fallback_name);
                    std::fs::rename(&ext_item.staged_path, &fallback_target)?;
                    rollback.track(fallback_target);
                    extracted_external += 1;
                    fallback_name
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    std::fs::rename(&ext_item.staged_path, &target)?;
                    rollback.track(target);
                    extracted_external += 1;
                    ext_item.preferred_name
                }
                Err(e) => return Err(e.into()),
            };
            external_stored_map.insert(ext_item.entry_name, format!("audio/{final_name}"));
        }

        let export_for_tx: Cow<'_, DatabaseExport> = if !external_stored_map.is_empty() {
            let mut mapped = prepared.export.clone();
            apply_external_audio_mapping(&mut mapped, &external_stored_map)?;
            Cow::Owned(mapped)
        } else {
            Cow::Borrowed(&prepared.export)
        };

        let mut report = ImportBackupReport::default();
        let tx = self.conn.unchecked_transaction()?;
        import_rows_in_tx(&tx, &self.user_dir, &export_for_tx, &mut report)?;
        tx.commit()?;

        // DB commit succeeded: keep newly promoted audio files and remove the empty staging dir.
        rollback.commit();
        prepared.cleanup_now();

        Ok(ZipImportReport {
            records: report,
            extracted_audio_files: extracted_new,
            skipped_existing_audio_files: skipped_existing,
            extracted_external_audio_files: extracted_external,
            skipped_existing_external_audio_files: skipped_existing_external,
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

struct StagedExternalAudio {
    entry_name: String,
    preferred_name: String,
    ext: String,
    declared_size: u64,
    staged_path: PathBuf,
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
    staged_external_files: Vec<StagedExternalAudio>,
    skipped_existing: usize,
}

impl PreparedZipImport {
    pub fn staged_audio_count(&self) -> usize {
        self.staged_files.len()
    }

    pub fn staged_external_audio_count(&self) -> usize {
        self.staged_external_files.len()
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

fn copy_with_cancel_and_hash<R: Read, W: Write, F: FnMut(u64)>(
    reader: &mut R,
    writer: &mut W,
    mut hasher: Option<&mut Sha256>,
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
        if let Some(h) = hasher.as_deref_mut() {
            h.update(&buf[..n]);
        }
        writer.write_all(&buf[..n])?;
        total = total.saturating_add(n as u64);
        on_chunk(n as u64);
    }
    Ok(total)
}

fn copy_with_cancel<R: Read, W: Write, F: FnMut(u64)>(
    reader: &mut R,
    writer: &mut W,
    cancel: Option<&AtomicBool>,
    on_chunk: F,
) -> crate::Result<u64> {
    copy_with_cancel_and_hash(reader, writer, None, cancel, on_chunk)
}

fn is_direct_child_of_audio_dir(path: &Path, normalized_audio_root: &Path) -> bool {
    let p = normalize_lexical(path);
    p.strip_prefix(normalized_audio_root)
        .is_ok_and(|rel| rel.components().count() == 1)
}

fn sanitize_audio_extension(path: &Path) -> String {
    if let Some(ext) = path.extension() {
        let lower = ext.to_string_lossy().to_ascii_lowercase();
        if (1..=8).contains(&lower.len()) && lower.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return lower;
        }
    }
    "audio".to_owned()
}

pub(crate) fn sanitize_external_audio_filename(seq_1based: usize, path: &Path) -> String {
    let raw_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stripped = raw_stem.trim_start_matches('.');
    let mut cleaned = String::with_capacity(stripped.len().min(40));
    let mut prev_underscore = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            cleaned.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            cleaned.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = cleaned.trim_matches('_');
    let stem = if trimmed.is_empty() {
        "audio"
    } else if trimmed.len() > 40 {
        &trimmed[..40]
    } else {
        trimmed
    };
    let ext = sanitize_audio_extension(path);
    format!("{seq_1based:04}-{stem}.{ext}")
}

fn derive_content_uuid(digest: &[u8]) -> Uuid {
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Uuid::from_bytes(b)
}

#[derive(Debug, Clone)]
struct ResolvedExternalCandidate {
    canonical_path: PathBuf,
    size: u64,
    refs: Vec<ExternalAudioRef>,
}

fn resolve_external_audio_candidates(
    user_dir: &Path,
    raw_refs: &[RawExternalAudioRef],
) -> (Vec<ResolvedExternalCandidate>, usize) {
    let lexical_audio_root = normalize_lexical(user_dir).join("audio");
    let canonical_audio_dir = std::fs::canonicalize(user_dir.join("audio")).ok();

    let mut grouped: BTreeMap<PathBuf, (u64, Vec<ExternalAudioRef>)> = BTreeMap::new();
    let mut skipped_paths: HashSet<PathBuf> = HashSet::new();

    for item in raw_refs {
        let trimmed = item.raw_path.trim();
        if trimmed.is_empty()
            || is_safe_relative_audio_key(trimmed)
            || !is_filesystem_absolute_path(trimmed)
        {
            continue;
        }
        let path = Path::new(trimmed);
        if !path.is_absolute() || is_direct_child_of_audio_dir(path, &lexical_audio_root) {
            continue;
        }
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(_) => {
                skipped_paths.insert(normalize_lexical(path));
                continue;
            }
        };
        let ft = meta.file_type();
        if ft.is_symlink() || !ft.is_file() {
            skipped_paths.insert(normalize_lexical(path));
            continue;
        }
        let canon = match std::fs::canonicalize(path) {
            Ok(c) => c,
            Err(_) => {
                skipped_paths.insert(normalize_lexical(path));
                continue;
            }
        };
        if canonical_audio_dir
            .as_ref()
            .is_some_and(|ad| canon.parent() == Some(ad.as_path()))
        {
            continue;
        }
        let size = match std::fs::File::open(&canon).and_then(|f| f.metadata()) {
            Ok(m) if m.is_file() => m.len(),
            _ => {
                skipped_paths.insert(normalize_lexical(path));
                continue;
            }
        };
        grouped
            .entry(canon)
            .and_modify(|(_, refs)| refs.push(item.target.clone()))
            .or_insert_with(|| (size, vec![item.target.clone()]));
    }

    let candidates = grouped
        .into_iter()
        .map(|(canonical_path, (size, mut refs))| {
            refs.sort();
            refs.dedup();
            ResolvedExternalCandidate {
                canonical_path,
                size,
                refs,
            }
        })
        .collect();

    (candidates, skipped_paths.len())
}

/// Extracts raw external audio references from an unsanitized `DatabaseExport` snapshot read
/// within a single SQLite transaction, guaranteeing canonical lowercase UUID target IDs and
/// exact snapshot consistency with `backup.json`.
pub(crate) fn extract_raw_external_audio_refs_from_export(
    user_dir: &Path,
    raw_export: &DatabaseExport,
) -> Vec<RawExternalAudioRef> {
    let audio_root = normalize_lexical(user_dir).join("audio");
    let mut out = Vec::new();

    let mut push_if_external = |raw: &str, field: ExternalAudioRefField, id: Uuid| {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || is_safe_relative_audio_key(trimmed)
            || !is_filesystem_absolute_path(trimmed)
        {
            return;
        }
        if is_direct_child_of_audio_dir(Path::new(trimmed), &audio_root) {
            return;
        }
        out.push(RawExternalAudioRef {
            raw_path: trimmed.to_owned(),
            target: ExternalAudioRef {
                field,
                id: id.to_string(),
            },
        });
    };

    for m in &raw_export.materials {
        if let Some(ref raw) = m.audio_path {
            push_if_external(raw, ExternalAudioRefField::MaterialAudio, m.id);
        }
    }
    for s in &raw_export.speaking_sessions {
        push_if_external(
            &s.audio_path,
            ExternalAudioRefField::SpeakingSessionAudio,
            s.id,
        );
    }
    for t in &raw_export.dialogue_turns {
        if let Some(ref raw) = t.audio_path {
            push_if_external(raw, ExternalAudioRefField::DialogueTurnAudio, t.id);
        }
    }
    for a in &raw_export.shadowing_attempts {
        push_if_external(
            &a.user_audio_path,
            ExternalAudioRefField::ShadowingUserAudio,
            a.id,
        );
    }
    for c in &raw_export.cards {
        if let Ok(slice) = ListeningCardFront::from_json(&c.front) {
            push_if_external(
                &slice.audio_path,
                ExternalAudioRefField::CardFrontAudio,
                c.id,
            );
        }
    }

    out
}

fn collect_valid_external_targets(
    export: &DatabaseExport,
) -> HashSet<(ExternalAudioRefField, String)> {
    let mut valid_targets: HashSet<(ExternalAudioRefField, String)> = HashSet::new();
    for m in &export.materials {
        valid_targets.insert((ExternalAudioRefField::MaterialAudio, m.id.to_string()));
    }
    for s in &export.speaking_sessions {
        valid_targets.insert((
            ExternalAudioRefField::SpeakingSessionAudio,
            s.id.to_string(),
        ));
    }
    for t in &export.dialogue_turns {
        valid_targets.insert((ExternalAudioRefField::DialogueTurnAudio, t.id.to_string()));
    }
    for a in &export.shadowing_attempts {
        valid_targets.insert((ExternalAudioRefField::ShadowingUserAudio, a.id.to_string()));
    }
    for c in &export.cards {
        if ListeningCardFront::from_json(&c.front).is_ok() {
            valid_targets.insert((ExternalAudioRefField::CardFrontAudio, c.id.to_string()));
        }
    }
    valid_targets
}

fn validate_external_manifest(
    export: &DatabaseExport,
    external_indices: &[(usize, String, String, u64)],
    limits: &ZipBackupLimits,
) -> crate::Result<()> {
    if external_indices.is_empty() {
        if export.external_audio.is_some() {
            return Err(StorageError::InvalidBackup(
                "backup.json 包含 external_audio 清单，但 ZIP 中没有对应的 external_audio/ 条目"
                    .to_owned(),
            ));
        }
        return Ok(());
    }

    let Some(manifest) = export.external_audio.as_ref() else {
        return Err(StorageError::InvalidBackup(
            "ZIP 包含 external_audio/ 条目，但 backup.json 缺少 external_audio 对照清单".to_owned(),
        ));
    };
    if manifest.version != EXTERNAL_AUDIO_MANIFEST_VERSION {
        return Err(StorageError::InvalidBackup(format!(
            "不支持的 external_audio 清单版本：{}（仅支持 {}）",
            manifest.version, EXTERNAL_AUDIO_MANIFEST_VERSION
        )));
    }
    if manifest.files.len() > limits.max_external_audio_files {
        return Err(StorageError::InvalidBackup(
            "external_audio 清单条目数量超过上限".to_owned(),
        ));
    }
    if manifest.files.len() != external_indices.len() {
        return Err(StorageError::InvalidBackup(format!(
            "external_audio 清单条目数（{}）与 ZIP 内实际外部音频条目数（{}）不一致",
            manifest.files.len(),
            external_indices.len()
        )));
    }

    let zip_entries: HashSet<&str> = external_indices
        .iter()
        .map(|(_, full_name, _, _)| full_name.as_str())
        .collect();

    let valid_targets = collect_valid_external_targets(export);

    let mut seen_entries: HashSet<&str> = HashSet::with_capacity(manifest.files.len());
    let mut seen_refs: HashSet<(ExternalAudioRefField, &str)> = HashSet::new();

    for bundle in &manifest.files {
        if !seen_entries.insert(bundle.entry.as_str()) {
            return Err(StorageError::InvalidBackup(format!(
                "external_audio 清单存在重复条目：{}",
                bundle.entry
            )));
        }
        if !zip_entries.contains(bundle.entry.as_str()) {
            return Err(StorageError::InvalidBackup(format!(
                "external_audio 清单引用了 ZIP 中不存在的条目：{}",
                bundle.entry
            )));
        }
        if bundle.refs.is_empty() {
            return Err(StorageError::InvalidBackup(format!(
                "external_audio 清单条目 {} 的 refs 列表为空",
                bundle.entry
            )));
        }
        for r in &bundle.refs {
            if !seen_refs.insert((r.field, r.id.as_str())) {
                return Err(StorageError::InvalidBackup(format!(
                    "external_audio 清单存在重复目标引用：{:?}/{}",
                    r.field, r.id
                )));
            }
            if !valid_targets.contains(&(r.field, r.id.clone())) {
                return Err(StorageError::InvalidBackup(format!(
                    "external_audio 清单引用了 backup.json 中不存在或不可映射的记录：{:?}/{}",
                    r.field, r.id
                )));
            }
        }
    }

    if seen_entries.len() != zip_entries.len() {
        return Err(StorageError::InvalidBackup(
            "ZIP 中存在未在 external_audio 清单声明的外部音频条目".to_owned(),
        ));
    }
    Ok(())
}

fn apply_external_audio_mapping(
    export: &mut DatabaseExport,
    stored_map: &HashMap<String, String>,
) -> crate::Result<()> {
    let Some(manifest) = export.external_audio.as_ref() else {
        return Ok(());
    };
    let mut mat_map: HashMap<String, String> = HashMap::new();
    let mut spk_map: HashMap<String, String> = HashMap::new();
    let mut dlg_map: HashMap<String, String> = HashMap::new();
    let mut shd_map: HashMap<String, String> = HashMap::new();
    let mut card_map: HashMap<String, String> = HashMap::new();

    for bundle in &manifest.files {
        let Some(rel_key) = stored_map.get(&bundle.entry) else {
            return Err(StorageError::InvalidBackup(format!(
                "缺少外部音频落盘映射：{}",
                bundle.entry
            )));
        };
        for r in &bundle.refs {
            match r.field {
                ExternalAudioRefField::MaterialAudio => {
                    mat_map.insert(r.id.clone(), rel_key.clone());
                }
                ExternalAudioRefField::SpeakingSessionAudio => {
                    spk_map.insert(r.id.clone(), rel_key.clone());
                }
                ExternalAudioRefField::DialogueTurnAudio => {
                    dlg_map.insert(r.id.clone(), rel_key.clone());
                }
                ExternalAudioRefField::ShadowingUserAudio => {
                    shd_map.insert(r.id.clone(), rel_key.clone());
                }
                ExternalAudioRefField::CardFrontAudio => {
                    card_map.insert(r.id.clone(), rel_key.clone());
                }
            }
        }
    }

    for m in &mut export.materials {
        if let Some(rel) = mat_map.get(&m.id.to_string()) {
            m.audio_path = Some(rel.clone());
        }
    }
    for s in &mut export.speaking_sessions {
        if let Some(rel) = spk_map.get(&s.id.to_string()) {
            s.audio_path = rel.clone();
        }
    }
    for t in &mut export.dialogue_turns {
        if let Some(rel) = dlg_map.get(&t.id.to_string()) {
            t.audio_path = Some(rel.clone());
        }
    }
    for a in &mut export.shadowing_attempts {
        if let Some(rel) = shd_map.get(&a.id.to_string()) {
            a.user_audio_path = rel.clone();
        }
    }
    for c in &mut export.cards {
        if let Some(rel) = card_map.get(&c.id.to_string()) {
            let mut slice = ListeningCardFront::from_json(&c.front).map_err(|e| {
                StorageError::InvalidBackup(format!("映射听力卡音频路径失败（{}）：{e}", c.id))
            })?;
            slice.audio_path = rel.clone();
            c.front = slice.to_json().map_err(|e| {
                StorageError::InvalidBackup(format!("序列化听力卡音频路径失败（{}）：{e}", c.id))
            })?;
        }
    }
    Ok(())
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
    on_progress: F,
) -> crate::Result<ZipExportReport>
where
    F: FnMut(ZipTransferProgress),
{
    write_user_data_zip_from_export_with_options(
        export,
        user_dir,
        zip_out,
        &[],
        &ZipBackupLimits::default(),
        cancel,
        on_progress,
    )
}

/// Phase 2 (lock-free) ZIP backup writer with optional external audio bundling and explicit budgets.
/// When `raw_external_refs` is empty (default-off), produces the exact legacy ZIP layout and
/// `backup.json` shape (no `external_audio/` entries, no `external_audio` JSON key).
pub fn write_user_data_zip_from_export_with_options<F>(
    export: &DatabaseExport,
    user_dir: &Path,
    zip_out: &Path,
    raw_external_refs: &[RawExternalAudioRef],
    limits: &ZipBackupLimits,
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
    let mut audio_bytes_planned = 0u64;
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
            audio_bytes_planned = audio_bytes_planned.saturating_add(len);
            audio_entries.push((fname, entry.path(), len));
        }
    }

    let mut accepted_external: Vec<(String, String, PathBuf, u64)> = Vec::new();
    let mut manifest_files: Vec<ExternalAudioBundleEntry> = Vec::new();
    let mut ext_bytes_planned = 0u64;
    let mut skipped_external_audio_files = 0usize;

    if !raw_external_refs.is_empty() {
        let valid_targets = collect_valid_external_targets(export);
        let mut seen_targets: HashSet<(ExternalAudioRefField, String)> = HashSet::new();
        let filtered_refs: Vec<RawExternalAudioRef> = raw_external_refs
            .iter()
            .filter_map(|item| {
                let canonical_id = Uuid::parse_str(&item.target.id)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| item.target.id.clone());
                let key = (item.target.field, canonical_id.clone());
                if valid_targets.contains(&key) && seen_targets.insert(key) {
                    Some(RawExternalAudioRef {
                        raw_path: item.raw_path.clone(),
                        target: ExternalAudioRef {
                            field: item.target.field,
                            id: canonical_id,
                        },
                    })
                } else {
                    None
                }
            })
            .collect();
        let (candidates, pre_skipped) = resolve_external_audio_candidates(user_dir, &filtered_refs);
        skipped_external_audio_files = skipped_external_audio_files.saturating_add(pre_skipped);
        let single_cap = limits
            .max_single_external_audio_bytes
            .min(limits.max_single_audio_bytes);

        for cand in candidates {
            let count_ok = accepted_external.len() < limits.max_external_audio_files;
            let single_ok = cand.size <= single_cap;
            let ext_total_ok = ext_bytes_planned
                .checked_add(cand.size)
                .is_some_and(|sum| sum <= limits.max_total_external_audio_bytes);
            let combined_total_ok = audio_bytes_planned
                .checked_add(ext_bytes_planned)
                .and_then(|sum| sum.checked_add(cand.size))
                .is_some_and(|sum| sum <= limits.max_total_audio_bytes);

            if count_ok && single_ok && ext_total_ok && combined_total_ok {
                let seq = accepted_external.len() + 1;
                let file_part = sanitize_external_audio_filename(seq, &cand.canonical_path);
                let full_entry = format!("external_audio/{file_part}");
                ext_bytes_planned = ext_bytes_planned.saturating_add(cand.size);
                manifest_files.push(ExternalAudioBundleEntry {
                    entry: full_entry.clone(),
                    refs: cand.refs,
                });
                accepted_external.push((full_entry, file_part, cand.canonical_path, cand.size));
            } else {
                skipped_external_audio_files = skipped_external_audio_files.saturating_add(1);
            }
        }
    }

    let export_to_write: Cow<'_, DatabaseExport> = if manifest_files.is_empty() {
        if export.external_audio.is_some() {
            let mut clean = export.clone();
            clean.external_audio = None;
            Cow::Owned(clean)
        } else {
            Cow::Borrowed(export)
        }
    } else {
        let mut with_manifest = export.clone();
        with_manifest.external_audio = Some(ExternalAudioManifest {
            version: EXTERNAL_AUDIO_MANIFEST_VERSION,
            files: manifest_files,
        });
        Cow::Owned(with_manifest)
    };

    let files_total = audio_entries.len().saturating_add(accepted_external.len());
    let bytes_total = audio_bytes_planned.saturating_add(ext_bytes_planned);

    let deflated_opts =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let file = std::fs::File::create(&tmp_zip)?;
    let mut zw = zip::ZipWriter::new(file);
    zw.start_file("backup.json", deflated_opts)
        .map_err(zip_to_storage_err)?;
    serde_json::to_writer(&mut zw, export_to_write.as_ref())?;

    let mut audio_files = 0usize;
    let mut audio_bytes = 0u64;
    let mut files_done = 0usize;
    let mut bytes_done = 0u64;
    on_progress(ZipTransferProgress {
        files_done: 0,
        files_total,
        bytes_done: 0,
        bytes_total,
    });

    const ZIP64_THRESHOLD_BYTES: u64 = u32::MAX as u64 - 1024 * 1024;

    for (fname, path, declared_len) in audio_entries {
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        let entry_name = format!("audio/{fname}");
        let entry_opts = SimpleFileOptions::default()
            .compression_method(compression_method_for_audio(&fname))
            .large_file(declared_len >= ZIP64_THRESHOLD_BYTES);
        zw.start_file(entry_name, entry_opts)
            .map_err(zip_to_storage_err)?;
        let mut f = std::fs::File::open(&path)?;
        let copied = copy_with_cancel(&mut f, &mut zw, cancel, |chunk_bytes| {
            bytes_done = bytes_done.saturating_add(chunk_bytes);
            on_progress(ZipTransferProgress {
                files_done,
                files_total,
                bytes_done,
                bytes_total,
            });
        })?;
        audio_bytes = audio_bytes.saturating_add(copied);
        audio_files += 1;
        files_done += 1;
        on_progress(ZipTransferProgress {
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        });
    }

    let mut external_audio_files = 0usize;
    let mut external_audio_bytes = 0u64;
    for (full_entry, file_part, src_path, declared_size) in accepted_external {
        if is_cancelled(cancel) {
            return Err(StorageError::Cancelled);
        }
        let src_meta = std::fs::symlink_metadata(&src_path)?;
        if src_meta.file_type().is_symlink() || !src_meta.file_type().is_file() {
            return Err(StorageError::InvalidBackup(
                "外部音频在导出期间已变为符号链接或非常规文件，已中止本次导出".to_owned(),
            ));
        }
        let entry_opts = SimpleFileOptions::default()
            .compression_method(compression_method_for_audio(&file_part))
            .large_file(declared_size >= ZIP64_THRESHOLD_BYTES);
        zw.start_file(&full_entry, entry_opts)
            .map_err(zip_to_storage_err)?;
        let f = std::fs::File::open(&src_path)?;
        let mut limited = f.take(declared_size.saturating_add(1));
        let copied = copy_with_cancel(&mut limited, &mut zw, cancel, |chunk_bytes| {
            bytes_done = bytes_done.saturating_add(chunk_bytes);
            on_progress(ZipTransferProgress {
                files_done,
                files_total,
                bytes_done,
                bytes_total,
            });
        })?;
        if copied != declared_size {
            return Err(StorageError::InvalidBackup(format!(
                "外部音频在导出期间大小发生变化（预期 {declared_size} 字节，实际读取 {copied} 字节），已中止本次导出"
            )));
        }
        external_audio_bytes = external_audio_bytes.saturating_add(copied);
        external_audio_files += 1;
        files_done += 1;
        on_progress(ZipTransferProgress {
            files_done,
            files_total,
            bytes_done,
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
        external_audio_files,
        external_audio_bytes,
        skipped_external_audio_files,
    })
}

/// Phase 1 (lock-free) ZIP backup preparation: validates every entry (symlinks, ZipSlip, size
/// limits, unexpected files, external audio manifest bidirectional consistency), streams & parses
/// `backup.json`, and extracts only non-existing `audio/` files plus `external_audio/` files into
/// `<user_dir>/audio/.zip-import-<uuid>/`.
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
    let mut external_indices: Vec<(usize, String, String, u64)> = Vec::new();
    let mut seen_external_names: HashSet<String> = HashSet::new();
    let mut total_audio_bytes: u64 = 0;
    let mut total_external_audio_bytes: u64 = 0;
    let single_external_cap = limits
        .max_single_external_audio_bytes
        .min(limits.max_single_audio_bytes);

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
        let raw_name = entry.name().map_err(zip_to_storage_err)?.into_owned();
        if raw_name.contains('\0')
            || entry.enclosed_name().is_none()
            || raw_name.contains('\\')
            || raw_name.contains(':')
            || raw_name.starts_with('/')
        {
            return Err(StorageError::InvalidBackup(format!(
                "ZIP 包含不安全或绝对路径条目：{raw_name}"
            )));
        }
        if entry.is_dir() {
            let trimmed_dir = raw_name.trim_end_matches('/');
            if trimmed_dir == "external_audio" || trimmed_dir.starts_with("external_audio/") {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 外部音频命名空间不允许目录条目：{raw_name}"
                )));
            }
            continue;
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
            total_audio_bytes = total_audio_bytes
                .checked_add(sz)
                .filter(|&sum| sum <= limits.max_total_audio_bytes)
                .ok_or_else(|| {
                    StorageError::InvalidBackup("ZIP 音频总解压字节超过预算上限".to_owned())
                })?;
            audio_indices.push((i, file_part.to_owned(), sz));
        } else if let Some(file_part) = raw_name.strip_prefix("external_audio/") {
            if file_part.is_empty()
                || file_part.contains('/')
                || file_part == "."
                || file_part == ".."
                || file_part.starts_with('.')
                || file_part.starts_with(".import-")
                || file_part.starts_with(".zip-import-")
            {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 外部音频条目路径不合法：{raw_name}"
                )));
            }
            if !seen_external_names.insert(raw_name.clone()) {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 包含重复的外部音频条目：{raw_name}"
                )));
            }
            if external_indices.len() >= limits.max_external_audio_files {
                return Err(StorageError::InvalidBackup(
                    "ZIP 外部音频条目数量超过预算上限".to_owned(),
                ));
            }
            let sz = entry.size();
            if sz > single_external_cap {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 外部音频条目 {file_part} 超过单文件大小上限"
                )));
            }
            total_external_audio_bytes = total_external_audio_bytes
                .checked_add(sz)
                .filter(|&sum| sum <= limits.max_total_external_audio_bytes)
                .ok_or_else(|| {
                    StorageError::InvalidBackup("ZIP 外部音频总解压字节超过预算上限".to_owned())
                })?;
            total_audio_bytes = total_audio_bytes
                .checked_add(sz)
                .filter(|&sum| sum <= limits.max_total_audio_bytes)
                .ok_or_else(|| {
                    StorageError::InvalidBackup("ZIP 音频总解压字节超过预算上限".to_owned())
                })?;
            let file_part_owned = file_part.to_owned();
            external_indices.push((i, raw_name, file_part_owned, sz));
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
    validate_external_manifest(&export, &external_indices, limits)?;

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
    for (_, _, _, declared_size) in &external_indices {
        extract_bytes_total = extract_bytes_total.saturating_add(*declared_size);
    }

    let files_total = to_extract.len().saturating_add(external_indices.len());
    let mut prepared = PreparedZipImport {
        export,
        staging_dir: None,
        staged_files: Vec::with_capacity(to_extract.len()),
        staged_external_files: Vec::with_capacity(external_indices.len()),
        skipped_existing,
    };

    on_progress(ZipTransferProgress {
        files_done: 0,
        files_total,
        bytes_done: 0,
        bytes_total: extract_bytes_total,
    });

    if !to_extract.is_empty() || !external_indices.is_empty() {
        std::fs::create_dir_all(&audio_dir)?;
        let staging_dir = audio_dir.join(format!(".zip-import-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&staging_dir)?;
        prepared.staging_dir = Some(staging_dir.clone());

        let mut files_done = 0usize;
        let mut bytes_done = 0u64;
        for (idx, fname, declared_size) in to_extract {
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
            files_done += 1;
            on_progress(ZipTransferProgress {
                files_done,
                files_total,
                bytes_done,
                bytes_total: extract_bytes_total,
            });
        }

        for (ext_seq, (idx, full_entry, file_part, declared_size)) in
            external_indices.into_iter().enumerate()
        {
            if is_cancelled(cancel) {
                return Err(StorageError::Cancelled);
            }
            let staged_path = staging_dir.join(format!("ext-{ext_seq:04}-{}.tmp", Uuid::new_v4()));
            let mut hasher = Sha256::new();
            let copied = {
                let entry = archive.by_index(idx).map_err(zip_to_storage_err)?;
                let mut limited = entry.take(declared_size.saturating_add(1));
                let mut out = std::fs::File::create(&staged_path)?;
                let copied = copy_with_cancel_and_hash(
                    &mut limited,
                    &mut out,
                    Some(&mut hasher),
                    cancel,
                    |chunk_bytes| {
                        bytes_done = bytes_done.saturating_add(chunk_bytes);
                        on_progress(ZipTransferProgress {
                            files_done,
                            files_total,
                            bytes_done,
                            bytes_total: extract_bytes_total,
                        });
                    },
                )?;
                Write::flush(&mut out)?;
                copied
            };
            if copied != declared_size || copied > single_external_cap {
                return Err(StorageError::InvalidBackup(format!(
                    "ZIP 外部音频 {file_part} 解压字节不符（声明 {declared_size}，实际 {copied}）"
                )));
            }
            let digest = hasher.finalize();
            let uuid = derive_content_uuid(&digest);
            let ext = sanitize_audio_extension(Path::new(&file_part));
            let preferred_name = format!("{uuid}.{ext}");
            prepared.staged_external_files.push(StagedExternalAudio {
                entry_name: full_entry,
                preferred_name,
                ext,
                declared_size,
                staged_path,
            });
            files_done += 1;
            on_progress(ZipTransferProgress {
                files_done,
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
    pub max_external_audio_files: usize,
    pub max_single_external_audio_bytes: u64,
    pub max_total_external_audio_bytes: u64,
}

impl Default for ZipBackupLimits {
    fn default() -> Self {
        Self {
            max_json_bytes: 256 * 1024 * 1024,
            max_single_audio_bytes: 4 * 1024 * 1024 * 1024,
            max_total_audio_bytes: 50 * 1024 * 1024 * 1024,
            max_external_audio_files: 512,
            max_single_external_audio_bytes: 4 * 1024 * 1024 * 1024,
            max_total_external_audio_bytes: 20 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipExportReport {
    pub zip_bytes: u64,
    pub audio_files: usize,
    pub audio_bytes: u64,
    pub external_audio_files: usize,
    pub external_audio_bytes: u64,
    pub skipped_external_audio_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipImportReport {
    pub records: ImportBackupReport,
    pub extracted_audio_files: usize,
    pub skipped_existing_audio_files: usize,
    pub extracted_external_audio_files: usize,
    pub skipped_existing_external_audio_files: usize,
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
    crate::study_time::upsert_study_active_backup_rows(tx, &export.study_active_days, report)?;

    Ok(())
}

#[cfg(test)]
mod external_audio_unit_tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn database_export_external_audio_serde_default_and_skip_none() {
        let dir = tempdir().unwrap();
        let st = Storage::open(&dir.path().join("u.db")).unwrap();
        st.migrate().unwrap();

        let export = st.export_user_data(1_000).unwrap();
        assert!(export.external_audio.is_none());
        let json = st.export_user_data_json(1_000).unwrap();
        assert!(
            !json.contains("external_audio"),
            "None external_audio must be omitted from JSON"
        );
        let parsed: DatabaseExport = serde_json::from_str(&json).unwrap();
        assert!(parsed.external_audio.is_none());
    }

    #[test]
    fn external_candidate_filter_dedups_canonical_and_sanitizes_names() {
        let dir = tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let audio_dir = user_dir.join("audio");
        let ext_dir = dir.path().join("external");
        std::fs::create_dir_all(&audio_dir).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();

        let f_cn = ext_dir.join("听力 课 (1) [a..b].MP3");
        std::fs::write(&f_cn, b"CN-AUDIO").unwrap();
        let quote_sanitized =
            sanitize_external_audio_filename(9, Path::new("听力 课 (1) \"a..b\".MP3"));
        assert!(quote_sanitized.is_ascii());
        assert!(quote_sanitized.starts_with("0009-"));
        assert!(quote_sanitized.ends_with(".mp3"));
        assert!(!quote_sanitized.contains(".."));
        assert!(!quote_sanitized.contains('"'));
        let f_dots = ext_dir.join("...weird..name.wav");
        std::fs::write(&f_dots, b"DOTS-AUDIO").unwrap();
        let f_managed = audio_dir.join("already.wav");
        std::fs::write(&f_managed, b"MANAGED").unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut raw_refs = vec![
            RawExternalAudioRef {
                raw_path: f_cn.to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::MaterialAudio,
                    id: "mat-1".to_owned(),
                },
            },
            RawExternalAudioRef {
                raw_path: f_cn.to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::CardFrontAudio,
                    id: "card-1".to_owned(),
                },
            },
            RawExternalAudioRef {
                raw_path: f_dots.to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::SpeakingSessionAudio,
                    id: "spk-1".to_owned(),
                },
            },
            RawExternalAudioRef {
                raw_path: f_managed.to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::DialogueTurnAudio,
                    id: "turn-1".to_owned(),
                },
            },
            RawExternalAudioRef {
                raw_path: ext_dir.join("missing.mp3").to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::ShadowingUserAudio,
                    id: "shd-missing".to_owned(),
                },
            },
        ];

        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let sym_path = ext_dir.join("link.mp3");
            std::os::unix::fs::symlink(&f_cn, &sym_path).unwrap();
            raw_refs.push(RawExternalAudioRef {
                raw_path: sym_path.to_string_lossy().into_owned(),
                target: ExternalAudioRef {
                    field: ExternalAudioRefField::MaterialAudio,
                    id: "mat-sym".to_owned(),
                },
            });

            // Non-UTF-8 filename must still sanitize to pure ASCII safe entry name.
            let bad_utf8 = OsStr::from_bytes(b"\xff\xfe..bad name.mp3");
            let bad_path = ext_dir.join(bad_utf8);
            let sanitized = sanitize_external_audio_filename(7, &bad_path);
            assert!(sanitized.is_ascii());
            assert!(sanitized.starts_with("0007-"));
            assert!(sanitized.ends_with(".mp3"));
            assert!(!sanitized.contains(".."));
            assert!(!sanitized.contains('/'));
        }

        let (cands, skipped) = resolve_external_audio_candidates(&user_dir, &raw_refs);
        assert_eq!(cands.len(), 2, "two unique real external files");
        #[cfg(unix)]
        assert_eq!(skipped, 2, "missing file + symlink skipped");
        #[cfg(not(unix))]
        assert_eq!(skipped, 1, "missing file skipped");

        let cn_canon = std::fs::canonicalize(&f_cn).unwrap();
        let cn_cand = cands.iter().find(|c| c.canonical_path == cn_canon).unwrap();
        assert_eq!(cn_cand.refs.len(), 2, "merged material + card refs");
        let sanitized_cn = sanitize_external_audio_filename(1, &cn_cand.canonical_path);
        assert!(sanitized_cn.is_ascii());
        assert!(sanitized_cn.starts_with("0001-"));
        assert!(sanitized_cn.ends_with(".mp3"));
        assert!(!sanitized_cn.contains(".."));
        assert!(!sanitized_cn.contains(' '));
        assert!(!sanitized_cn.contains('"'));

        let dots_canon = std::fs::canonicalize(&f_dots).unwrap();
        let dots_cand = cands
            .iter()
            .find(|c| c.canonical_path == dots_canon)
            .unwrap();
        let sanitized_dots = sanitize_external_audio_filename(2, &dots_cand.canonical_path);
        assert!(sanitized_dots.is_ascii());
        assert_eq!(sanitized_dots, "0002-weird_name.wav");
    }
}
