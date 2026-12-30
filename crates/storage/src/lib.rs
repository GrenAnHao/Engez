#![forbid(unsafe_code)]

pub mod asr_install;
pub mod backup;
pub mod ecdict;
pub mod error;
pub mod mistakes_v4;
pub mod phonetics;
pub mod schema;
pub mod seeds;
pub mod study_time;
pub mod v2;

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use english_core::{
    Card, CardType, CurriculumUnit, DayBoundary, DialogueSession, DialogueTurn, Item, ItemKind,
    LearnerProfile, LexiconEntry, ListeningCardFront, Material, MaterialSourceType, Mistake,
    MistakeSource, PhonemeConfusionStat, PhonemeProgress, PhoneticsDiagnosticRecord, Rating,
    Review, ReviewOutcome, ReviewStatsAggregate, Segment, ShadowingAttempt, SpeakingSession,
    StudyActiveDay, UnitProgress, UserWordState, Wordbook,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use asr_install::{
    AsrBundleFormat, AsrBundleLimits, GGML_FILE_MAGIC, HOMEBREW_PROBE_TIMEOUT,
    HOMEBREW_WHISPER_CANDIDATES, PreparedWhisperBundle, WHISPER_HF_COMMIT,
    WHISPER_LINUX_X64_TAR_GZ_BYTES, WHISPER_LINUX_X64_TAR_GZ_SHA256, WHISPER_LINUX_X64_TAR_GZ_URL,
    WHISPER_MODEL_BYTES, WHISPER_MODEL_FILENAME, WHISPER_MODEL_SHA256, WHISPER_MODEL_URL,
    WHISPER_OFFICIAL_RELEASE, WHISPER_SMALL_EN_BYTES, WHISPER_SMALL_EN_FILENAME,
    WHISPER_SMALL_EN_SHA256, WHISPER_SMALL_EN_URL, WHISPER_TINY_EN_BYTES, WHISPER_TINY_EN_FILENAME,
    WHISPER_TINY_EN_SHA256, WHISPER_TINY_EN_URL, WHISPER_WIN_X64_ZIP_BYTES,
    WHISPER_WIN_X64_ZIP_SHA256, WHISPER_WIN_X64_ZIP_URL, WhisperModelTier,
    commit_prepared_whisper_bin, install_verified_whisper_model,
    official_bin_bundle_for_current_platform, prepare_whisper_bundle_from_archive,
    probe_whisper_cli_candidates,
};
pub use backup::{
    EXTERNAL_AUDIO_MANIFEST_VERSION, ExternalAudioBundleEntry, ExternalAudioManifest,
    ExternalAudioRef, ExternalAudioRefField, PreparedZipImport, RawExternalAudioRef,
    ZipBackupLimits, ZipExportReport, ZipImportReport, ZipTransferProgress,
    parse_backup_json_from_reader, prepare_backup_zip_import, write_user_data_zip_from_export,
    write_user_data_zip_from_export_with_options,
};
pub use ecdict::{
    ECDICT_MAX_UNCOMPRESSED_BYTES, ECDICT_MAX_ZIP_BYTES, ECDICT_MIN_ENTRIES,
    ECDICT_OFFICIAL_ZIP_BYTES, ECDICT_OFFICIAL_ZIP_SHA256, EcdictCandidate, EcdictInstallOptions,
    prepare_ecdict_candidate_from_zip,
};
pub use error::{Result, StorageError};
pub use schema::SCHEMA_VERSION;
pub use v2::{
    ExamWordbookScopeReconcileItem, ImportBackupReport, SeedReport, WordbookProgress, WordbookWord,
};

/// Default maximum accepted JSON backup size (512 MiB). Bounds memory use while comfortably
/// fitting large personal study histories; oversized files are rejected before JSON parsing.
pub const DEFAULT_JSON_IMPORT_MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum number of historical schema-migration snapshots (`<db>.v<N>.bak`) kept next to the
/// live SQLite file. Older snapshots are pruned after migration and during background startup
/// cleanup; `<db>.pre-import.bak` is never affected.
pub const MAX_RETAINED_MIGRATION_BACKUPS: usize = 2;

const EXPECTED_SECONDARY_INDEX_COUNT: i64 = 10;
const SECONDARY_INDEX_COUNT_SQL: &str =
    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN (
    'idx_items_kind_text',
    'idx_cards_item_id',
    'idx_cards_reps_created_at',
    'idx_reviews_card_id',
    'idx_reviews_reviewed_at',
    'idx_speaking_sessions_item_id',
    'idx_materials_audio_path',
    'idx_speaking_sessions_audio_path',
    'idx_shadowing_attempts_user_audio_path',
    'idx_dialogue_turns_audio_path'
)";

/// Prunes older `<db>.v<N>.bak` schema-migration backup files beside `db_path`, keeping the
/// `keep_latest` highest-version snapshots (and never touching `.pre-import.bak` or live WAL/SHM).
/// Returns the number of backup files removed.
pub fn prune_old_migration_backups(db_path: &Path, keep_latest: usize) -> Result<usize> {
    let Some(parent) = db_path.parent() else {
        return Ok(0);
    };
    let Some(db_name) = db_path.file_name().and_then(|n| n.to_str()) else {
        return Ok(0);
    };
    let prefix = format!("{db_name}.v");
    let entries = match std::fs::read_dir(parent) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(StorageError::Io(err)),
    };
    let mut versioned: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(rest) = name_str.strip_prefix(&prefix)
            && let Some(ver_str) = rest.strip_suffix(".bak")
            && !ver_str.is_empty()
            && ver_str.bytes().all(|b| b.is_ascii_digit())
            && let Ok(ver) = ver_str.parse::<u32>()
            && entry.file_type().is_ok_and(|ft| ft.is_file())
        {
            versioned.push((ver, entry.path()));
        }
    }
    if versioned.len() <= keep_latest {
        return Ok(0);
    }
    versioned.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut removed = 0usize;
    for (_, path) in versioned.into_iter().skip(keep_latest) {
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Atomically replaces `target` with an already-written sibling temporary file `tmp`.
///
/// - Syncs `tmp` to disk before renaming (`sync_all`), and never truncates or `remove_file`s `target` first.
/// - Unix: uses a single atomic `rename(tmp, target)` and fsyncs the parent directory best-effort.
/// - Windows: tries direct `rename` first; if Windows refuses to overwrite a momentarily locked target,
///   moves the old `target` aside to a unique hidden sibling and retries, rolling it back immediately
///   on failure so a valid previous copy is never lost. Only after a successful replacement is the
///   moved-aside old copy deleted.
/// - On failure `target` is left as a complete valid file; `tmp` is cleaned up when safe.
pub fn atomic_replace_file(tmp: &Path, target: &Path) -> Result<()> {
    if !tmp.is_file() {
        return Err(StorageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("原子替换的临时文件不存在：{}", tmp.display()),
        )));
    }
    // Flush temp file data to disk before replacing target. On Windows `FlushFileBuffers`
    // requires a write-capable handle (`sync_all` on a read-only handle fails with
    // `ERROR_ACCESS_DENIED`), so open with `write(true)` (create(false) keeps it existing-only).
    std::fs::OpenOptions::new()
        .write(true)
        .open(tmp)?
        .sync_all()?;

    let res = atomic_rename_platform(tmp, target);
    if res.is_err() && target.is_file() {
        // Safe to remove tmp only when target is present (original or rolled back intact).
        let _ = std::fs::remove_file(tmp);
    }
    res
}

#[cfg(unix)]
fn atomic_rename_platform(tmp: &Path, target: &Path) -> Result<()> {
    std::fs::rename(tmp, target)?;
    if let Some(parent) = target.parent()
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(windows)]
fn atomic_rename_platform(tmp: &Path, target: &Path) -> Result<()> {
    match std::fs::rename(tmp, target) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if !target.exists() {
                return Err(first_err.into());
            }
            // Windows refused direct overwrite (e.g. transient AV / sync client share lock).
            // Move old target aside without deleting it; restore on any failure.
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            let fname = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "backup".to_owned());
            let old_copy = parent.join(format!(".{fname}.prev-{}.tmp", Uuid::new_v4()));
            std::fs::rename(target, &old_copy)?;
            match std::fs::rename(tmp, target) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&old_copy);
                    Ok(())
                }
                Err(second_err) => {
                    if let Err(rollback_err) = std::fs::rename(&old_copy, target) {
                        return Err(StorageError::Io(std::io::Error::other(format!(
                            "Windows 原子替换失败且回滚原文件失败，旧副本保留在 {}：{second_err}（回滚错误：{rollback_err}）",
                            old_copy.display()
                        ))));
                    }
                    Err(first_err.into())
                }
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn atomic_rename_platform(tmp: &Path, target: &Path) -> Result<()> {
    std::fs::rename(tmp, target)?;
    Ok(())
}

/// Serializes a prepared `DatabaseExport` as pretty JSON into a sibling temp file via `BufWriter`,
/// then atomically replaces `out_path` (safe to call outside the storage mutex once exported).
pub fn write_database_export_json_to_path(export: &DatabaseExport, out_path: &Path) -> Result<u64> {
    write_json_value_atomic(export, out_path)
}

fn write_json_value_atomic<T: Serialize>(value: &T, out_path: &Path) -> Result<u64> {
    let parent = out_path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".json-backup-{}.tmp", Uuid::new_v4()));
    let res = (|| -> Result<u64> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, value)?;
        writer.flush()?;
        drop(writer);
        atomic_replace_file(&tmp, out_path)?;
        Ok(std::fs::metadata(out_path)?.len())
    })();
    if res.is_err() && out_path.is_file() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupScope {
    #[default]
    Full,
    UserData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabaseExport {
    pub schema_version: u32,
    pub exported_at_ms: i64,
    #[serde(default)]
    pub backup_scope: BackupScope,
    pub materials: Vec<Material>,
    pub segments: Vec<Segment>,
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub reviews: Vec<Review>,
    pub mistakes: Vec<Mistake>,
    pub speaking_sessions: Vec<SpeakingSession>,
    #[serde(default)]
    pub learner_profile: Option<LearnerProfile>,
    #[serde(default)]
    pub lexicon_entries: Vec<LexiconEntry>,
    #[serde(default)]
    pub user_word_states: Vec<UserWordState>,
    #[serde(default)]
    pub wordbooks: Vec<Wordbook>,
    #[serde(default)]
    pub wordbook_words: Vec<WordbookWord>,
    #[serde(default)]
    pub curriculum_units: Vec<CurriculumUnit>,
    #[serde(default)]
    pub unit_progress: Vec<UnitProgress>,
    #[serde(default)]
    pub dialogue_sessions: Vec<DialogueSession>,
    #[serde(default)]
    pub dialogue_turns: Vec<DialogueTurn>,
    #[serde(default)]
    pub phoneme_progress: Vec<PhonemeProgress>,
    #[serde(default)]
    pub phoneme_confusion_stats: Vec<PhonemeConfusionStat>,
    #[serde(default)]
    pub phonetics_diagnostics: Vec<PhoneticsDiagnosticRecord>,
    #[serde(default)]
    pub shadowing_attempts: Vec<ShadowingAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_audio: Option<ExternalAudioManifest>,
    #[serde(default)]
    pub study_active_days: Vec<StudyActiveDay>,
}

/// Synchronous SQLite repository. Callers on async UI runtimes wrap calls in `spawn_blocking`.
pub struct Storage {
    conn: Connection,
    db_path: Option<PathBuf>,
    user_dir: PathBuf,
    external_ecdict: Option<Connection>,
    external_ecdict_count: Option<usize>,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        let user_dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::open_with_user_dir(path, &user_dir)
    }

    pub fn open_with_user_dir(path: &Path, user_dir: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        if conn.is_readonly(rusqlite::MAIN_DB)? {
            return Err(StorageError::InvalidDatabase(format!(
                "数据库文件为只读，无法写入：{}",
                path.display()
            )));
        }
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;",
        )?;
        Ok(Self {
            conn,
            db_path: Some(path.to_path_buf()),
            user_dir: user_dir.to_path_buf(),
            external_ecdict: None,
            external_ecdict_count: None,
        })
    }

    /// Opens an isolated, unmigrated in-memory SQLite handle used strictly as an inert placeholder
    /// when disk startup fails and the UI stays on the fatal startup error screen.
    pub fn open_in_memory_placeholder(user_dir: &Path) -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Ok(Self {
            conn,
            db_path: None,
            user_dir: user_dir.to_path_buf(),
            external_ecdict: None,
            external_ecdict_count: None,
        })
    }

    /// Runs `f` inside a transaction on this connection, or joins the caller's open
    /// transaction when already inside one (never emits a nested `BEGIN`).
    /// Returning `Err` from `f` rolls back the transaction when this call opened it.
    pub fn with_transaction<T>(
        &self,
        f: impl FnOnce(&Self) -> crate::Result<T>,
    ) -> crate::Result<T> {
        if self.conn.is_autocommit() {
            let tx = self.conn.unchecked_transaction()?;
            let out = f(self)?;
            tx.commit()?;
            Ok(out)
        } else {
            f(self)
        }
    }

    pub fn schema_version(&self) -> Result<u32> {
        let ver: u32 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(ver)
    }

    fn create_migration_backup_if_missing(&self, backup_path: &Path) -> Result<()> {
        if backup_path.exists() {
            return Ok(());
        }
        self.vacuum_into_atomic(
            backup_path,
            ".migrate-bak",
            "迁移前快照文件为空，已中止迁移",
        )
    }

    /// Cheap read-only B-tree range probe checking whether any indexed audio column still stores
    /// an absolute path inside `<user_dir>/audio/` instead of a portable `audio/<name>` key.
    fn has_indexed_legacy_audio_path(&self) -> Result<bool> {
        let audio_root = crate::backup::normalize_lexical(&self.user_dir).join("audio");
        let root_str = audio_root.to_string_lossy();
        if root_str.is_empty() {
            return Ok(false);
        }
        let slash_root = root_str.replace('\\', "/");
        let fwd_lo = format!("{slash_root}/");
        let fwd_hi = format!("{slash_root}0");
        let bslash_root = root_str.replace('/', "\\");
        let bwd_lo = format!("{bslash_root}\\");
        let bwd_hi = format!("{bslash_root}]");

        const PROBES: [&str; 4] = [
            "SELECT EXISTS(SELECT 1 FROM materials WHERE audio_path >= ?1 AND audio_path < ?2)",
            "SELECT EXISTS(SELECT 1 FROM speaking_sessions WHERE audio_path >= ?1 AND audio_path < ?2)",
            "SELECT EXISTS(SELECT 1 FROM shadowing_attempts WHERE user_audio_path >= ?1 AND user_audio_path < ?2)",
            "SELECT EXISTS(SELECT 1 FROM dialogue_turns WHERE audio_path >= ?1 AND audio_path < ?2)",
        ];
        for sql in PROBES {
            let mut stmt = self.conn.prepare_cached(sql)?;
            if stmt.query_row(params![&fwd_lo, &fwd_hi], |r| r.get::<_, bool>(0))? {
                return Ok(true);
            }
            if bwd_lo != fwd_lo
                && stmt.query_row(params![&bwd_lo, &bwd_hi], |r| r.get::<_, bool>(0))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Fast read-only check when `PRAGMA user_version` already equals `SCHEMA_VERSION`.
    /// Avoids opening a write transaction, re-running DDL batches, and full-table path scans on
    /// every startup while still catching pre-index v6 databases and legacy absolute audio rows.
    fn is_up_to_date_without_migration(&self, current_ver: u32) -> Result<bool> {
        if current_ver != SCHEMA_VERSION {
            return Ok(false);
        }
        let has_study_active_days: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'study_active_days')",
            [],
            |r| r.get(0),
        )?;
        if !has_study_active_days {
            return Ok(false);
        }
        let index_count: i64 = self
            .conn
            .query_row(SECONDARY_INDEX_COUNT_SQL, [], |r| r.get(0))?;
        if index_count < EXPECTED_SECONDARY_INDEX_COUNT {
            return Ok(false);
        }
        let has_legacy_edge_tts: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM learner_profile WHERE tts_mode = 'edge')",
            [],
            |r| r.get(0),
        )?;
        if has_legacy_edge_tts {
            return Ok(false);
        }
        if self.has_indexed_legacy_audio_path()? {
            return Ok(false);
        }
        Ok(true)
    }

    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    pub fn migrate(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let current_ver = self.schema_version()?;
        if current_ver > SCHEMA_VERSION {
            return Err(StorageError::InvalidDatabase(format!(
                "数据库版本（v{current_ver}）高于当前应用支持的版本（v{SCHEMA_VERSION}），请升级应用后再打开，已中止迁移以免损坏数据"
            )));
        }
        if self.is_up_to_date_without_migration(current_ver)? {
            return Ok(());
        }

        let has_v1_materials: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'materials')",
            [],
            |row| row.get(0),
        )?;
        let has_v2_profile: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'learner_profile')",
            [],
            |row| row.get(0),
        )?;
        let has_v3_phonetics: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'phoneme_progress')",
            [],
            |row| row.get(0),
        )?;

        if current_ver < 2
            && has_v1_materials
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v1_path(db_path))?;
        }
        if current_ver == 2
            && has_v2_profile
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v2_path(db_path))?;
        }
        if current_ver == 3
            && has_v3_phonetics
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v3_path(db_path))?;
        }
        if current_ver == 4
            && has_v2_profile
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v4_path(db_path))?;
        }
        if current_ver == 5
            && has_v2_profile
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v5_path(db_path))?;
        }
        if current_ver == 6
            && has_v2_profile
            && let Some(ref db_path) = self.db_path
            && db_path.is_file()
        {
            self.create_migration_backup_if_missing(&backup_v6_path(db_path))?;
        }

        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(schema::MIGRATION_SQL_V1)?;
        tx.execute_batch(schema::MIGRATION_SQL_V2)?;
        let has_phonetics_col: bool = {
            let mut stmt = tx.prepare("PRAGMA table_info(learner_profile)")?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            cols.iter().any(|c| c == "phonetics_onboarding_done")
        };
        if !has_phonetics_col {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN phonetics_onboarding_done INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        tx.execute_batch(schema::MIGRATION_SQL_V3)?;
        let needs_mistakes_rebuild: bool = {
            let create_sql: Option<String> = tx
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'mistakes'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let has_pron_check = create_sql
                .as_deref()
                .is_some_and(|sql| sql.contains("'pronunciation'"));
            let mut stmt = tx.prepare("PRAGMA table_info(mistakes)")?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let has_occ_col = cols.iter().any(|c| c == "occurrence_count");
            !(has_pron_check && has_occ_col)
        };
        if needs_mistakes_rebuild {
            tx.execute_batch(schema::MISTAKES_REBUILD_SQL_V4)?;
        } else {
            tx.execute_batch(schema::MISTAKES_INDEXES_SQL_V4)?;
        }
        tx.execute_batch(schema::MIGRATION_SQL_V4)?;
        tx.execute_batch(schema::MIGRATION_SQL_SECONDARY_INDEXES)?;
        let profile_cols: Vec<String> = {
            let mut stmt = tx.prepare("PRAGMA table_info(learner_profile)")?;

            stmt.query_map([], |row| row.get::<_, String>(1))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        if !profile_cols.iter().any(|c| c == "openai_tts_voice") {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN openai_tts_voice TEXT NOT NULL DEFAULT 'alloy';",
            )?;
        }
        if !profile_cols.iter().any(|c| c == "openai_tts_model") {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN openai_tts_model TEXT NOT NULL DEFAULT 'tts-1';",
            )?;
        }
        if !profile_cols.iter().any(|c| c == "desired_retention") {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN desired_retention REAL NOT NULL DEFAULT 0.90;",
            )?;
        }
        if !profile_cols.iter().any(|c| c == "day_rollover_hour") {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN day_rollover_hour INTEGER NOT NULL DEFAULT 4;",
            )?;
        }
        if !profile_cols.iter().any(|c| c == "listening_material_rate") {
            tx.execute_batch(
                "ALTER TABLE learner_profile ADD COLUMN listening_material_rate REAL NOT NULL DEFAULT 1.0;",
            )?;
        }
        tx.execute(
            "UPDATE learner_profile SET tts_mode = 'local' WHERE tts_mode = 'edge'",
            [],
        )?;
        crate::backup::normalize_paths_in_tx(&tx, &self.user_dir)?;
        tx.execute_batch(schema::MIGRATION_SQL_V7)?;
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        if let Some(ref db_path) = self.db_path {
            let _ = prune_old_migration_backups(db_path, MAX_RETAINED_MIGRATION_BACKUPS);
        }
        Ok(())
    }

    pub fn insert_material(&self, m: &Material) -> Result<()> {
        self.conn.execute(
            "INSERT INTO materials (id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                m.id.to_string(),
                m.title,
                m.source_type.as_str(),
                m.source_uri,
                m.raw_text,
                m.audio_path.as_deref().map(|p| self.to_stored_audio(p)),
                m.duration_ms,
                m.created_at,
                m.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_material(&self, id: Uuid) -> Result<Option<Material>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
             FROM materials WHERE id = ?1",
        )?;
        stmt.query_row(params![id.to_string()], |row| Ok(map_material_raw(row)))
            .optional()?
            .map(parse_material)
            .transpose()
            .map(|opt| opt.map(|m| self.display_material(m)))
    }

    pub fn list_materials(&self) -> Result<Vec<Material>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
             FROM materials ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_material_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_material)
            .map(|r| r.map(|m| self.display_material(m)))
            .collect()
    }

    pub fn delete_material(&self, id: Uuid) -> Result<()> {
        let affected = self.conn.execute(
            "DELETE FROM materials WHERE id = ?1",
            params![id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "material",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn replace_segments(&self, material_id: Uuid, segs: &[Segment]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM segments WHERE material_id = ?1",
            params![material_id.to_string()],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO segments (id, material_id, idx, start_ms, end_ms, text, translation)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for seg in segs {
                stmt.execute(params![
                    seg.id.to_string(),
                    material_id.to_string(),
                    seg.idx,
                    seg.start_ms,
                    seg.end_ms,
                    seg.text,
                    seg.translation,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn segments_by_material(&self, id: Uuid) -> Result<Vec<Segment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, material_id, idx, start_ms, end_ms, text, translation
             FROM segments WHERE material_id = ?1 ORDER BY idx ASC",
        )?;
        let rows = stmt
            .query_map(params![id.to_string()], |row| Ok(map_segment_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_segment).collect()
    }

    /// Loads all segments across all materials in a single query ordered by `(material_id, idx)`,
    /// avoiding N+1 per-material queries during snapshot refresh.
    pub fn list_all_segments(&self) -> Result<Vec<Segment>> {
        query_all_segments(&self.conn)
    }

    pub fn insert_item(&self, item: &Item) -> Result<()> {
        self.conn.execute(
            "INSERT INTO items (id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                item.id.to_string(),
                item.kind.as_str(),
                item.text,
                item.translation,
                item.note,
                item.source_material_id.map(|u| u.to_string()),
                item.source_segment_id.map(|u| u.to_string()),
                item.tags,
                item.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn find_item_by_text(&self, kind: ItemKind, text: &str) -> Result<Option<Item>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
             FROM items WHERE kind = ?1 AND text = ?2 LIMIT 1",
        )?;
        stmt.query_row(params![kind.as_str(), text], |row| Ok(map_item_raw(row)))
            .optional()?
            .map(parse_item)
            .transpose()
    }

    pub fn list_items(
        &self,
        kind: Option<ItemKind>,
        tag_filter: Option<&str>,
    ) -> Result<Vec<Item>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
             FROM items
             WHERE (?1 IS NULL OR kind = ?1)
             ORDER BY created_at DESC, id ASC",
        )?;
        let kind_param = kind.map(|k| k.as_str().to_owned());
        let rows = stmt
            .query_map(params![kind_param], |row| Ok(map_item_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let items: Vec<Item> = rows
            .into_iter()
            .map(parse_item)
            .collect::<Result<Vec<_>>>()?;

        let needle = tag_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(needle) = needle {
            Ok(items
                .into_iter()
                .filter(|item| {
                    item.tags
                        .as_deref()
                        .is_some_and(|tags| tags.to_ascii_lowercase().contains(&needle))
                })
                .collect())
        } else {
            Ok(items)
        }
    }

    pub fn update_item_annotation(
        &self,
        id: Uuid,
        translation: Option<&str>,
        note: Option<&str>,
    ) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE items SET translation = ?1, note = ?2 WHERE id = ?3",
            params![translation, note, id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn delete_item(&self, id: Uuid) -> Result<()> {
        let affected = self
            .conn
            .execute("DELETE FROM items WHERE id = ?1", params![id.to_string()])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn delete_card(&self, id: Uuid) -> Result<()> {
        let affected = self
            .conn
            .execute("DELETE FROM cards WHERE id = ?1", params![id.to_string()])?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "card",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    /// Candidate user-audio paths owned solely by a material row (not cards/items, which survive).
    pub fn audio_candidates_for_material(&self, id: Uuid) -> Result<Vec<String>> {
        let p: Option<String> = self
            .conn
            .query_row(
                "SELECT audio_path FROM materials WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(p.filter(|s| !s.trim().is_empty())
            .into_iter()
            .map(|s| self.display_audio(&s))
            .collect())
    }

    /// Candidate user-audio paths referenced by an item's cards and speaking sessions that
    /// are cascade-deleted together with the item.
    pub fn audio_candidates_for_item(&self, id: Uuid) -> Result<Vec<String>> {
        let id_str = id.to_string();
        let mut out = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT audio_path FROM speaking_sessions WHERE item_id = ?1 AND audio_path IS NOT NULL AND audio_path != ''",
            )?;
            let rows = stmt.query_map(params![&id_str], |r| r.get::<_, String>(0))?;
            for p in rows {
                out.push(self.display_audio(&p?));
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare("SELECT front FROM cards WHERE item_id = ?1")?;
            let rows = stmt.query_map(params![&id_str], |r| r.get::<_, String>(0))?;
            for f in rows {
                self.push_front_audio_candidate(&f?, &mut out);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    pub fn audio_candidates_for_card(&self, id: Uuid) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let front: Option<String> = self
            .conn
            .query_row(
                "SELECT front FROM cards WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(front) = front {
            self.push_front_audio_candidate(&front, &mut out);
        }
        Ok(out)
    }

    /// Returns only the learner's own recording (`user_audio_path`), never `ref_audio_path`.
    pub fn user_audio_candidate_for_shadowing_attempt(&self, id: Uuid) -> Result<Option<String>> {
        let p: Option<String> = self
            .conn
            .query_row(
                "SELECT user_audio_path FROM shadowing_attempts WHERE id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(p.filter(|s| !s.trim().is_empty())
            .map(|s| self.display_audio(&s)))
    }

    /// Returns `true` if any live row or listening-card front reference still uses `path`.
    pub fn is_audio_path_referenced(&self, path: &str) -> Result<bool> {
        let path = path.trim();
        if path.is_empty() {
            return Ok(true);
        }
        let stored = self.to_stored_audio(path);
        let checks = [
            "SELECT EXISTS(SELECT 1 FROM materials WHERE audio_path = ?1 OR audio_path = ?2)",
            "SELECT EXISTS(SELECT 1 FROM speaking_sessions WHERE audio_path = ?1 OR audio_path = ?2)",
            "SELECT EXISTS(SELECT 1 FROM shadowing_attempts WHERE user_audio_path = ?1 OR user_audio_path = ?2)",
            "SELECT EXISTS(SELECT 1 FROM dialogue_turns WHERE audio_path = ?1 OR audio_path = ?2)",
            "SELECT EXISTS(SELECT 1 FROM cards WHERE instr(front, ?1) > 0 OR instr(front, ?2) > 0)",
        ];
        for sql in checks {
            let exists: bool = self
                .conn
                .query_row(sql, params![path, stored.as_str()], |r| r.get(0))?;
            if exists {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Batched version of [`Self::is_audio_path_referenced`]: returns the subset of `candidates`
    /// (deduplicated, preserving first-seen order, skipping empty strings) that are not referenced
    /// by any live row or listening-card front.
    ///
    /// Queries each indexed audio column in batched `IN (...)` chunks instead of `5 * K` per-path
    /// lookups, and scans `cards.front` at most once even when deleting many items/materials.
    pub fn filter_unreferenced_audio_paths(&self, candidates: &[String]) -> Result<Vec<String>> {
        let mut deduped: Vec<(String, String)> = Vec::new();
        let mut seen = HashSet::new();
        for raw in candidates {
            let trimmed = raw.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
                continue;
            }
            let stored = self.to_stored_audio(trimmed);
            deduped.push((trimmed.to_owned(), stored));
        }
        if deduped.is_empty() {
            return Ok(Vec::new());
        }

        let mut lookup_keys: Vec<&str> = Vec::with_capacity(deduped.len() * 2);
        let mut key_seen = HashSet::new();
        for (disp, stored) in &deduped {
            if key_seen.insert(disp.as_str()) {
                lookup_keys.push(disp.as_str());
            }
            if key_seen.insert(stored.as_str()) {
                lookup_keys.push(stored.as_str());
            }
        }

        let mut referenced_keys: HashSet<String> = HashSet::new();
        const INDEXED_TABLES: [(&str, &str); 4] = [
            ("materials", "audio_path"),
            ("speaking_sessions", "audio_path"),
            ("shadowing_attempts", "user_audio_path"),
            ("dialogue_turns", "audio_path"),
        ];
        const CHUNK_SIZE: usize = 400;
        for (table, col) in INDEXED_TABLES {
            for chunk in lookup_keys.chunks(CHUNK_SIZE) {
                let placeholders = (1..=chunk.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql =
                    format!("SELECT DISTINCT {col} FROM {table} WHERE {col} IN ({placeholders})");
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                        r.get::<_, String>(0)
                    })?;
                for row in rows {
                    referenced_keys.insert(row?);
                }
            }
        }

        let mut remaining: Vec<(String, String)> = deduped
            .into_iter()
            .filter(|(disp, stored)| {
                !referenced_keys.contains(disp.as_str())
                    && !referenced_keys.contains(stored.as_str())
            })
            .collect();
        if remaining.is_empty() {
            return Ok(Vec::new());
        }

        // Single pass over cards for any still-unreferenced candidates. Listening cards store
        // structured JSON with `audio_path` (checked via HashSet in O(1)); non-JSON fronts fall
        // back to substring matching so behavior stays identical to `is_audio_path_referenced`.
        let mut card_audio_keys: HashSet<String> = HashSet::new();
        let mut matched_idx = vec![false; remaining.len()];
        {
            let mut stmt = self.conn.prepare("SELECT front FROM cards")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                let front = row?;
                if front.starts_with('{')
                    && let Ok(slice) = ListeningCardFront::from_json(&front)
                    && !slice.audio_path.trim().is_empty()
                {
                    let trimmed = slice.audio_path.trim();
                    card_audio_keys.insert(trimmed.to_owned());
                    card_audio_keys.insert(self.to_stored_audio(trimmed));
                    continue;
                }
                if front.contains('/') || front.contains('\\') || front.contains('.') {
                    for (i, (disp, stored)) in remaining.iter().enumerate() {
                        if !matched_idx[i]
                            && (front.contains(disp.as_str()) || front.contains(stored.as_str()))
                        {
                            matched_idx[i] = true;
                        }
                    }
                }
            }
        }

        let mut out = Vec::new();
        for (i, (disp, stored)) in remaining.drain(..).enumerate() {
            if !matched_idx[i]
                && !card_audio_keys.contains(disp.as_str())
                && !card_audio_keys.contains(stored.as_str())
            {
                out.push(disp);
            }
        }
        Ok(out)
    }

    pub fn insert_card(&self, card: &Card) -> Result<()> {
        self.conn.execute(
            "INSERT INTO cards (id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                card.id.to_string(),
                card.item_id.to_string(),
                card.card_type.as_str(),
                self.to_stored_front(&card.front),
                card.back,
                card.due,
                card.stability,
                card.difficulty,
                card.reps,
                card.lapses,
                card.last_review,
                card.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn due_cards(&self, now_ms: i64, limit: usize) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE due <= ?1 ORDER BY due ASC, created_at ASC, id ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![now_ms, limit as i64], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_card)
            .map(|r| r.map(|c| self.display_card(c)))
            .collect()
    }

    pub fn new_cards(&self, limit: usize) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE reps = 0 ORDER BY created_at ASC, id ASC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_card)
            .map(|r| r.map(|c| self.display_card(c)))
            .collect()
    }

    pub fn list_cards(&self) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_card)
            .map(|r| r.map(|c| self.display_card(c)))
            .collect()
    }

    pub fn list_cards_by_item(&self, item_id: Uuid) -> Result<Vec<Card>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
             FROM cards WHERE item_id = ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![item_id.to_string()], |row| Ok(map_card_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_card)
            .map(|r| r.map(|c| self.display_card(c)))
            .collect()
    }

    pub fn count_cards_by_item(&self, item_id: Uuid) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM cards WHERE item_id = ?1",
            params![item_id.to_string()],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn update_card_schedule(
        &self,
        card_id: Uuid,
        due: i64,
        stability: f64,
        difficulty: f64,
        reps: i32,
    ) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE cards SET due = ?1, stability = ?2, difficulty = ?3, reps = ?4 WHERE id = ?5",
            params![due, stability, difficulty, reps, card_id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "card",
                id: card_id.to_string(),
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_card_schedule_full(
        &self,
        card_id: Uuid,
        due: i64,
        stability: f64,
        difficulty: f64,
        reps: i32,
        lapses: i32,
        last_review: i64,
    ) -> Result<()> {
        update_card_schedule_full_on(
            &self.conn,
            card_id,
            due,
            stability,
            difficulty,
            reps,
            lapses,
            last_review,
        )
    }

    pub fn insert_review(&self, r: &Review) -> Result<()> {
        insert_review_on(&self.conn, r)
    }

    /// Atomically updates the card's FSRS schedule and inserts its review log row.
    pub fn record_card_review_tx(
        &self,
        outcome: &ReviewOutcome,
        review: &Review,
    ) -> crate::Result<()> {
        if review.card_id != outcome.card_id {
            return Err(StorageError::Core(english_core::CoreError::SchedulerError(
                format!(
                    "review card_id {} does not match outcome card_id {}",
                    review.card_id, outcome.card_id
                ),
            )));
        }
        self.with_transaction(|st| {
            update_card_schedule_full_on(
                &st.conn,
                outcome.card_id,
                outcome.next_due_ms,
                outcome.stability,
                outcome.difficulty,
                outcome.reps,
                outcome.lapses,
                outcome.last_review,
            )?;
            insert_review_on(&st.conn, review)?;
            Ok(())
        })
    }

    pub fn list_reviews_since(&self, since_ms: i64) -> Result<Vec<Review>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, rating, reviewed_at, elapsed_ms
             FROM reviews WHERE reviewed_at >= ?1 ORDER BY reviewed_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![since_ms], |row| Ok(map_review_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_review).collect()
    }

    pub fn list_all_reviews(&self) -> Result<Vec<Review>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, card_id, rating, reviewed_at, elapsed_ms
             FROM reviews ORDER BY reviewed_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_review_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_review).collect()
    }

    /// Aggregates review counts and distinct active study dates directly in SQLite so hot refresh
    /// paths do not materialize the entire historical `reviews` table in memory.
    ///
    /// Matches [`english_core::compute_study_stats_with_boundary`] for `reviews_today`,
    /// `reviews_this_week`, `reviews_by_card_type`, and review-contributed active dates.
    pub fn review_stats_aggregate(
        &self,
        now_ms: i64,
        boundary: DayBoundary,
    ) -> Result<ReviewStatsAggregate> {
        let (today_start, tomorrow_start, week_start) = boundary.stats_window_bounds_ms(now_ms);
        let (reviews_today, reviews_this_week): (i64, i64) = self.conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN reviewed_at >= ?2 THEN 1 ELSE 0 END), 0),
                COUNT(*)
             FROM reviews
             WHERE reviewed_at >= ?1 AND reviewed_at < ?3",
            params![week_start, today_start, tomorrow_start],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let mut reviews_by_card_type = BTreeMap::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT c.card_type, COUNT(*)
                 FROM reviews r
                 INNER JOIN cards c ON c.id = r.card_id
                 GROUP BY c.card_type",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (raw_type, cnt) = row?;
                if let Ok(ct) = CardType::from_str(&raw_type) {
                    reviews_by_card_type.insert(ct, cnt.max(0) as usize);
                }
            }
        }

        let shift_ms = boundary.shift_ms();
        let mut active_review_dates = HashSet::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT DISTINCT
                    CASE
                        WHEN (reviewed_at + ?1) >= 0 THEN (reviewed_at + ?1) / 86400000
                        ELSE ((reviewed_at + ?1) - 86399999) / 86400000
                    END
                 FROM reviews",
            )?;
            let rows = stmt.query_map(params![shift_ms], |row| row.get::<_, i64>(0))?;
            for row in rows {
                if let Some(date) = DayBoundary::date_from_epoch_day(row?) {
                    active_review_dates.insert(date);
                }
            }
        }

        Ok(ReviewStatsAggregate {
            reviews_today: reviews_today.max(0) as usize,
            reviews_this_week: reviews_this_week.max(0) as usize,
            reviews_by_card_type,
            active_review_dates,
            unresolved_mistakes_by_error_type: BTreeMap::new(),
        })
    }

    /// Returns unresolved mistake counts grouped by normalized `error_type` (identical to
    /// [`english_core::count_unresolved_mistakes_by_error_type`]) without materializing every row.
    pub fn unresolved_mistake_counts_by_error_type(&self) -> Result<BTreeMap<String, usize>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT error_type, COUNT(*) FROM mistakes WHERE resolved = 0 GROUP BY error_type",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let (raw_type, cnt) = row?;
            let key = raw_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unspecified")
                .to_owned();
            *counts.entry(key).or_insert(0) += cnt.max(0) as usize;
        }
        Ok(counts)
    }

    pub fn insert_mistake(&self, m: &Mistake) -> Result<()> {
        let updated_at = if m.updated_at > 0 {
            m.updated_at
        } else {
            m.created_at
        };
        let occurrence_count = m.occurrence_count.max(1);
        self.conn.execute(
            "INSERT INTO mistakes (
                id, original, corrected, error_type, source, material_id, created_at, resolved,
                error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                last_practiced_day, last_drill_kind, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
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
                occurrence_count as i64,
                m.correct_streak as i64,
                m.last_practiced_day,
                m.last_drill_kind,
                updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn unresolved_mistakes(&self) -> Result<Vec<Mistake>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved,
                    error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                    last_practiced_day, last_drill_kind, updated_at
             FROM mistakes WHERE resolved = 0 ORDER BY updated_at DESC, created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_mistake_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_mistake).collect()
    }

    pub fn list_mistakes(&self) -> Result<Vec<Mistake>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved,
                    error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                    last_practiced_day, last_drill_kind, updated_at
             FROM mistakes ORDER BY updated_at DESC, created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_mistake_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().map(parse_mistake).collect()
    }

    pub fn resolve_mistake(&self, id: Uuid) -> Result<()> {
        let affected = self.conn.execute(
            "UPDATE mistakes SET resolved = 1 WHERE id = ?1",
            params![id.to_string()],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound {
                entity: "mistake",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn insert_speaking_session(&self, s: &SpeakingSession) -> Result<()> {
        self.conn.execute(
            "INSERT INTO speaking_sessions (id, item_id, audio_path, transcript, feedback_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                s.id.to_string(),
                s.item_id.to_string(),
                self.to_stored_audio(&s.audio_path),
                s.transcript,
                s.feedback_json,
                s.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_speaking_sessions_since(&self, since_ms: i64) -> Result<Vec<SpeakingSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
             FROM speaking_sessions WHERE created_at >= ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![since_ms], |row| Ok(map_speaking_session_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_speaking_session)
            .map(|r| r.map(|s| self.display_speaking(s)))
            .collect()
    }

    pub fn list_speaking_sessions(&self) -> Result<Vec<SpeakingSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
             FROM speaking_sessions ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok(map_speaking_session_raw(row)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(parse_speaking_session)
            .map(|r| r.map(|s| self.display_speaking(s)))
            .collect()
    }

    pub fn export_all(&self, exported_at_ms: i64) -> Result<DatabaseExport> {
        let tx = self.conn.unchecked_transaction()?;
        let materials = query_materials(&tx)?;
        let segments = query_all_segments(&tx)?;
        let items = query_all_items(&tx)?;
        let cards = query_all_cards(&tx)?;
        let reviews = query_all_reviews(&tx)?;
        let mistakes = query_all_mistakes(&tx)?;
        let speaking_sessions = query_all_speaking_sessions(&tx)?;
        let learner_profile = v2::query_learner_profile(&tx)?;
        let lexicon_entries = v2::query_all_lexicon_entries(&tx)?;
        let user_word_states = v2::query_all_word_states(&tx)?;
        let wordbooks = v2::query_all_wordbooks(&tx)?;
        let wordbook_words = v2::query_all_wordbook_words(&tx)?;
        let curriculum_units = v2::query_all_curriculum_units(&tx)?;
        let unit_progress = v2::query_all_unit_progress(&tx)?;
        let dialogue_sessions = v2::query_all_dialogue_sessions(&tx)?;
        let dialogue_turns = v2::query_all_dialogue_turns(&tx)?;
        let phoneme_progress = phonetics::query_all_phoneme_progress(&tx)?;
        let phoneme_confusion_stats = phonetics::query_all_phoneme_confusions(&tx)?;
        let phonetics_diagnostics = phonetics::query_all_phonetics_diagnostics(&tx)?;
        let shadowing_attempts = mistakes_v4::query_all_shadowing_attempts(&tx)?;
        let study_active_days = study_time::query_all_study_active_days(&tx)?;
        tx.commit()?;

        Ok(DatabaseExport {
            schema_version: SCHEMA_VERSION,
            exported_at_ms,
            backup_scope: BackupScope::Full,
            materials,
            segments,
            items,
            cards,
            reviews,
            mistakes,
            speaking_sessions,
            learner_profile,
            lexicon_entries,
            user_word_states,
            wordbooks,
            wordbook_words,
            curriculum_units,
            unit_progress,
            dialogue_sessions,
            dialogue_turns,
            phoneme_progress,
            phoneme_confusion_stats,
            phonetics_diagnostics,
            shadowing_attempts,
            external_audio: None,
            study_active_days,
        })
    }

    pub fn export_all_json(&self, exported_at_ms: i64) -> Result<String> {
        let export = self.export_all(exported_at_ms)?;
        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Exports only personal user-owned records (`BackupScope::UserData`), excluding
    /// static built-in lexicon/wordbooks/units and machine-local filesystem paths.
    pub fn export_user_data(&self, exported_at_ms: i64) -> Result<DatabaseExport> {
        self.export_user_data_with_external_refs(exported_at_ms, false)
            .map(|(export, _)| export)
    }

    /// Atomically snapshots personal user-owned records and (when `include_external_audio` is
    /// `true`) extracts raw external audio references from the **same** SQLite read transaction
    /// before path sanitization, guaranteeing canonical lowercase UUID target IDs and snapshot
    /// consistency with `backup.json`.
    pub fn export_user_data_with_external_refs(
        &self,
        exported_at_ms: i64,
        include_external_audio: bool,
    ) -> Result<(DatabaseExport, Vec<RawExternalAudioRef>)> {
        let tx = self.conn.unchecked_transaction()?;
        let materials = query_materials(&tx)?;
        let segments = query_all_segments(&tx)?;
        let items = query_all_items(&tx)?;
        let cards = query_all_cards(&tx)?;
        let reviews = query_all_reviews(&tx)?;
        let mistakes = query_all_mistakes(&tx)?;
        let speaking_sessions = query_all_speaking_sessions(&tx)?;
        let mut learner_profile = v2::query_learner_profile(&tx)?;
        if let Some(ref mut p) = learner_profile {
            p.external_ecdict_path = None;
        }
        let user_word_states = v2::query_all_word_states(&tx)?;
        let curriculum_units = v2::query_ai_generated_curriculum_units(&tx)?;
        let unit_progress = v2::query_all_unit_progress(&tx)?;
        let dialogue_sessions = v2::query_all_dialogue_sessions(&tx)?;
        let dialogue_turns = v2::query_all_dialogue_turns(&tx)?;
        let phoneme_progress = phonetics::query_all_phoneme_progress(&tx)?;
        let phoneme_confusion_stats = phonetics::query_all_phoneme_confusions(&tx)?;
        let phonetics_diagnostics = phonetics::query_all_phonetics_diagnostics(&tx)?;
        let shadowing_attempts = mistakes_v4::query_all_shadowing_attempts(&tx)?;
        let study_active_days = study_time::query_all_study_active_days(&tx)?;
        tx.commit()?;

        let raw_export = DatabaseExport {
            schema_version: SCHEMA_VERSION,
            exported_at_ms,
            backup_scope: BackupScope::UserData,
            materials,
            segments,
            items,
            cards,
            reviews,
            mistakes,
            speaking_sessions,
            learner_profile,
            lexicon_entries: Vec::new(),
            user_word_states,
            wordbooks: Vec::new(),
            wordbook_words: Vec::new(),
            curriculum_units,
            unit_progress,
            dialogue_sessions,
            dialogue_turns,
            phoneme_progress,
            phoneme_confusion_stats,
            phonetics_diagnostics,
            shadowing_attempts,
            external_audio: None,
            study_active_days,
        };
        let external_refs = if include_external_audio {
            crate::backup::extract_raw_external_audio_refs_from_export(&self.user_dir, &raw_export)
        } else {
            Vec::new()
        };
        let sanitized = crate::backup::sanitize_user_export(&self.user_dir, raw_export);
        Ok((sanitized, external_refs))
    }

    pub fn export_user_data_json(&self, exported_at_ms: i64) -> Result<String> {
        let export = self.export_user_data(exported_at_ms)?;
        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Streams a pretty-printed personal JSON backup to a sibling temp file and atomically
    /// replaces `out_path`. Returns written byte size; a failed write never corrupts an existing backup.
    pub fn write_user_data_json_to_path(
        &self,
        out_path: &Path,
        exported_at_ms: i64,
    ) -> Result<u64> {
        let export = self.export_user_data(exported_at_ms)?;
        write_database_export_json_to_path(&export, out_path)
    }

    /// Streams a full-database JSON backup to a sibling temp file and atomically replaces `out_path`.
    pub fn write_all_json_to_path(&self, out_path: &Path, exported_at_ms: i64) -> Result<u64> {
        let export = self.export_all(exported_at_ms)?;
        write_database_export_json_to_path(&export, out_path)
    }

    /// Bounded streaming JSON backup import: validates UTF-8 and enforces `max_bytes` while
    /// deserializing directly from `reader` without buffering the whole payload in a `Vec<u8>`.
    /// Rejects oversized/invalid inputs before touching SQLite or creating snapshots.
    pub fn import_backup_json_from_reader<R: Read>(
        &self,
        reader: R,
        max_bytes: u64,
    ) -> Result<ImportBackupReport> {
        let export = crate::backup::parse_backup_json_from_reader(reader, max_bytes)?;
        self.import_backup_export(&export)
    }

    /// Validates and merges a v1/v2 JSON backup inside a single SQLite transaction.
    /// Uses `ON CONFLICT DO UPDATE` / `INSERT OR IGNORE` rather than `INSERT OR REPLACE`
    /// so foreign-key children (`unit_progress`, `dialogue_turns`, `reviews`, etc.) are never cascade-deleted.
    pub fn import_backup_json(&self, raw_json: &str) -> Result<ImportBackupReport> {
        let export: DatabaseExport = serde_json::from_str(raw_json)?;
        crate::backup::validate_export_version(&export)?;
        self.create_pre_import_backup()?;
        let mut report = ImportBackupReport::default();
        let tx = self.conn.unchecked_transaction()?;
        crate::backup::import_rows_in_tx(&tx, &self.user_dir, &export, &mut report)?;
        tx.commit()?;
        Ok(report)
    }
}

fn backup_v1_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v1.bak");
    db_path.with_file_name(name)
}

fn backup_v2_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v2.bak");
    db_path.with_file_name(name)
}

fn backup_v3_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v3.bak");
    db_path.with_file_name(name)
}

fn backup_v4_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v4.bak");
    db_path.with_file_name(name)
}

fn backup_v5_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v5.bak");
    db_path.with_file_name(name)
}

fn backup_v6_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".v6.bak");
    db_path.with_file_name(name)
}

pub(crate) fn parse_uuid(column: &'static str, raw: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| StorageError::InvalidUuid {
        column,
        value: raw.to_owned(),
    })
}

fn parse_opt_uuid(column: &'static str, raw: Option<String>) -> Result<Option<Uuid>> {
    raw.map(|s| parse_uuid(column, &s)).transpose()
}

type MaterialRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    i64,
    i64,
);
type SegmentRaw = (String, String, i32, i64, i64, String, Option<String>);
type ItemRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);
type CardRaw = (
    String,
    String,
    String,
    String,
    String,
    i64,
    f64,
    f64,
    i32,
    i32,
    Option<i64>,
    i64,
);
type ReviewRaw = (String, String, i32, i64, Option<i64>);
type MistakeRaw = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i32,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    Option<String>,
    Option<String>,
    i64,
);
type SpeakingSessionRaw = (String, String, String, Option<String>, Option<String>, i64);

fn map_material_raw(row: &Row<'_>) -> MaterialRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or_default(),
        row.get(8).unwrap_or_default(),
    )
}

fn parse_material(r: MaterialRaw) -> Result<Material> {
    Ok(Material {
        id: parse_uuid("materials.id", &r.0)?,
        title: r.1,
        source_type: MaterialSourceType::from_str(&r.2)?,
        source_uri: r.3,
        raw_text: r.4,
        audio_path: r.5,
        duration_ms: r.6,
        created_at: r.7,
        updated_at: r.8,
    })
}

fn map_segment_raw(row: &Row<'_>) -> SegmentRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or(None),
    )
}

fn parse_segment(r: SegmentRaw) -> Result<Segment> {
    Ok(Segment {
        id: parse_uuid("segments.id", &r.0)?,
        material_id: parse_uuid("segments.material_id", &r.1)?,
        idx: r.2,
        start_ms: r.3,
        end_ms: r.4,
        text: r.5,
        translation: r.6,
    })
}

fn map_item_raw(row: &Row<'_>) -> ItemRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or(None),
        row.get(7).unwrap_or(None),
        row.get(8).unwrap_or_default(),
    )
}

fn parse_item(r: ItemRaw) -> Result<Item> {
    Ok(Item {
        id: parse_uuid("items.id", &r.0)?,
        kind: ItemKind::from_str(&r.1)?,
        text: r.2,
        translation: r.3,
        note: r.4,
        source_material_id: parse_opt_uuid("items.source_material_id", r.5)?,
        source_segment_id: parse_opt_uuid("items.source_segment_id", r.6)?,
        tags: r.7,
        created_at: r.8,
    })
}

fn map_card_raw(row: &Row<'_>) -> CardRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or_default(),
        row.get(5).unwrap_or_default(),
        row.get(6).unwrap_or_default(),
        row.get(7).unwrap_or_default(),
        row.get(8).unwrap_or_default(),
        row.get(9).unwrap_or_default(),
        row.get(10).unwrap_or(None),
        row.get(11).unwrap_or_default(),
    )
}

fn parse_card(r: CardRaw) -> Result<Card> {
    Ok(Card {
        id: parse_uuid("cards.id", &r.0)?,
        item_id: parse_uuid("cards.item_id", &r.1)?,
        card_type: CardType::from_str(&r.2)?,
        front: r.3,
        back: r.4,
        due: r.5,
        stability: r.6,
        difficulty: r.7,
        reps: r.8,
        lapses: r.9,
        last_review: r.10,
        created_at: r.11,
    })
}

fn map_review_raw(row: &Row<'_>) -> ReviewRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or_default(),
        row.get(4).unwrap_or(None),
    )
}

fn parse_review(r: ReviewRaw) -> Result<Review> {
    Ok(Review {
        id: parse_uuid("reviews.id", &r.0)?,
        card_id: parse_uuid("reviews.card_id", &r.1)?,
        rating: Rating::try_from(r.2)?,
        reviewed_at: r.3,
        elapsed_ms: r.4,
    })
}

pub(crate) fn map_mistake_raw(row: &Row<'_>) -> MistakeRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or(None),
        row.get(6).unwrap_or_default(),
        row.get(7).unwrap_or_default(),
        row.get(8).unwrap_or(None),
        row.get(9).unwrap_or(None),
        row.get(10).unwrap_or(None),
        row.get(11).unwrap_or(1),
        row.get(12).unwrap_or(0),
        row.get(13).unwrap_or(None),
        row.get(14).unwrap_or(None),
        row.get(15).unwrap_or(0),
    )
}

pub(crate) fn parse_mistake(r: MistakeRaw) -> Result<Mistake> {
    let created_at = r.6;
    Ok(Mistake {
        id: parse_uuid("mistakes.id", &r.0)?,
        original: r.1,
        corrected: r.2,
        error_type: r.3,
        source: r.4.map(|s| MistakeSource::from_str(&s)).transpose()?,
        material_id: parse_opt_uuid("mistakes.material_id", r.5)?,
        created_at,
        resolved: r.7 != 0,
        error_tag: r.8,
        phoneme_pair_key: r.9,
        detail_json: r.10,
        occurrence_count: r.11.max(1) as u32,
        correct_streak: r.12.max(0) as u32,
        last_practiced_day: r.13,
        last_drill_kind: r.14,
        updated_at: if r.15 > 0 { r.15 } else { created_at },
    })
}

fn map_speaking_session_raw(row: &Row<'_>) -> SpeakingSessionRaw {
    (
        row.get(0).unwrap_or_default(),
        row.get(1).unwrap_or_default(),
        row.get(2).unwrap_or_default(),
        row.get(3).unwrap_or(None),
        row.get(4).unwrap_or(None),
        row.get(5).unwrap_or_default(),
    )
}

fn parse_speaking_session(r: SpeakingSessionRaw) -> Result<SpeakingSession> {
    Ok(SpeakingSession {
        id: parse_uuid("speaking_sessions.id", &r.0)?,
        item_id: parse_uuid("speaking_sessions.item_id", &r.1)?,
        audio_path: r.2,
        transcript: r.3,
        feedback_json: r.4,
        created_at: r.5,
    })
}

fn query_materials(conn: &Connection) -> Result<Vec<Material>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, source_type, source_uri, raw_text, audio_path, duration_ms, created_at, updated_at
         FROM materials ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_material_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_material).collect()
}

fn query_all_segments(conn: &Connection) -> Result<Vec<Segment>> {
    let mut stmt = conn.prepare(
        "SELECT id, material_id, idx, start_ms, end_ms, text, translation
         FROM segments ORDER BY material_id ASC, idx ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_segment_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_segment).collect()
}

fn query_all_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
         FROM items ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_item_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_item).collect()
}

fn query_all_cards(conn: &Connection) -> Result<Vec<Card>> {
    let mut stmt = conn.prepare(
        "SELECT id, item_id, card_type, front, back, due, stability, difficulty, reps, lapses, last_review, created_at
         FROM cards ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_card_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_card).collect()
}

fn query_all_reviews(conn: &Connection) -> Result<Vec<Review>> {
    let mut stmt = conn.prepare(
        "SELECT id, card_id, rating, reviewed_at, elapsed_ms
         FROM reviews ORDER BY reviewed_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_review_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_review).collect()
}

#[allow(clippy::too_many_arguments)]
fn update_card_schedule_full_on(
    conn: &Connection,
    card_id: Uuid,
    due: i64,
    stability: f64,
    difficulty: f64,
    reps: i32,
    lapses: i32,
    last_review: i64,
) -> Result<()> {
    let affected = conn.execute(
        "UPDATE cards
         SET due = ?1, stability = ?2, difficulty = ?3, reps = ?4, lapses = ?5, last_review = ?6
         WHERE id = ?7",
        params![
            due,
            stability,
            difficulty,
            reps,
            lapses,
            last_review,
            card_id.to_string()
        ],
    )?;
    if affected == 0 {
        return Err(StorageError::NotFound {
            entity: "card",
            id: card_id.to_string(),
        });
    }
    Ok(())
}

fn insert_review_on(conn: &Connection, r: &Review) -> Result<()> {
    conn.execute(
        "INSERT INTO reviews (id, card_id, rating, reviewed_at, elapsed_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            r.id.to_string(),
            r.card_id.to_string(),
            r.rating.as_i32(),
            r.reviewed_at,
            r.elapsed_ms,
        ],
    )?;
    Ok(())
}

fn query_all_mistakes(conn: &Connection) -> Result<Vec<Mistake>> {
    let mut stmt = conn.prepare(
        "SELECT id, original, corrected, error_type, source, material_id, created_at, resolved,
                error_tag, phoneme_pair_key, detail_json, occurrence_count, correct_streak,
                last_practiced_day, last_drill_kind, updated_at
         FROM mistakes ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_mistake_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_mistake).collect()
}

fn query_all_speaking_sessions(conn: &Connection) -> Result<Vec<SpeakingSession>> {
    let mut stmt = conn.prepare(
        "SELECT id, item_id, audio_path, transcript, feedback_json, created_at
         FROM speaking_sessions ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([], |row| Ok(map_speaking_session_raw(row)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    rows.into_iter().map(parse_speaking_session).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_sets_synchronous_normal_on_storage_connection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("user-data.db");
        let st = Storage::open(&db_path).expect("open storage");
        let sync_mode: i64 = st
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .expect("query synchronous pragma");
        assert_eq!(sync_mode, 1, "PRAGMA synchronous must be NORMAL (1)");
        drop(st);

        let reopened = Storage::open(&db_path).expect("reopen storage");
        let sync_mode_reopened: i64 = reopened
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .expect("query synchronous pragma after reopen");
        assert_eq!(sync_mode_reopened, 1);
    }

    #[test]
    fn migrate_rejects_future_schema_version_without_downgrading() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("user-data.db");
        {
            let st = Storage::open(&db_path).expect("open storage");
            st.migrate().expect("initial migrate");
            st.conn
                .execute_batch("PRAGMA user_version = 999;")
                .expect("set future schema version");
        }
        let reopened = Storage::open(&db_path).expect("reopen future db");
        let err = reopened
            .migrate()
            .expect_err("future schema must fail migration");
        assert!(
            err.to_string().contains("v999"),
            "error should report future schema version: {err}"
        );
        assert_eq!(
            reopened.schema_version().expect("schema version"),
            999,
            "future schema version must not be downgraded on failed migration"
        );
    }

    #[test]
    fn open_in_memory_placeholder_is_isolated_from_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let st = Storage::open_in_memory_placeholder(dir.path()).expect("placeholder");
        assert_eq!(st.schema_version().expect("version"), 0);
        assert!(!dir.path().join("user-data.db").exists());
    }

    #[cfg(unix)]
    #[test]
    fn open_with_user_dir_rejects_readonly_database_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("user-data.db");
        {
            let st = Storage::open_with_user_dir(&db_path, dir.path()).expect("open");
            st.migrate().expect("migrate");
        }
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444))
            .expect("chmod 0444");
        let res = Storage::open_with_user_dir(&db_path, dir.path());
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644))
            .expect("restore perms");
        // Skip assertion only when running as root (CAP_DAC_OVERRIDE bypasses 0444).
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&db_path)
            .is_ok()
        {
            // Restore already happened; check whether 0444 actually blocked writes via a temp check.
            std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444)).unwrap();
            let can_write_readonly = std::fs::OpenOptions::new()
                .write(true)
                .open(&db_path)
                .is_ok();
            std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            if !can_write_readonly {
                assert!(
                    res.is_err(),
                    "opening a 0444 read-only database must fail fast instead of degrading silently"
                );
            }
        }
    }
}
