use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use uuid::Uuid;

pub const APP_DIR_NAME: &str = "english-studio";
/// Legacy database filename kept for automatic migration into `<user_dir>/user-data.db`.
pub const DB_FILE_NAME: &str = "english-studio.db";
pub const USER_DIR_NAME: &str = "user";
pub const USER_DB_FILE_NAME: &str = "user-data.db";
pub const BACKUPS_DIR_NAME: &str = "backups";
pub const AUDIO_DIR_NAME: &str = "audio";
pub const CACHE_DIR_NAME: &str = "cache";
pub const TTS_CACHE_DIR_NAME: &str = "tts";
pub const LEGACY_TTS_CACHE_DIR_NAME: &str = "tts_cache";
pub const ASSETS_DIR_NAME: &str = "assets";
pub const DICT_DIR_NAME: &str = "dict";
pub const ECDICT_DB_FILE_NAME: &str = "ecdict.sqlite";
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// Age threshold before an app-owned `.tmp`/staging leftover is considered abandoned by a
/// crashed or killed process.
pub const STALE_TEMP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Soft disk budget for cached neural TTS audio (`cache/tts/`). Excess oldest files are pruned
/// lazily during background startup cleanup without blocking playback.
pub const TTS_CACHE_MAX_BYTES: u64 = 300 * 1024 * 1024;

/// Summary returned by [`AppPaths::clear_tts_cache_tolerant`] and
/// [`AppPaths::prune_tts_cache_to_budget`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TtsCacheClearReport {
    pub removed_files: usize,
    pub reclaimed_bytes: u64,
    pub skipped_files: usize,
}

/// Atomically writes cached neural TTS bytes via a sibling `.tts-<uuid>.tmp` file + `sync_all` +
/// `rename`, preventing truncated/half-written MP3 files on crash or concurrent writes.
///
/// Always replaces any pre-existing `cache_path` atomically (Unix `rename` / Windows
/// `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`) so bad-cache self-healing and zero-byte recovery
/// overwrite broken files cleanly instead of discarding freshly synthesized bytes.
pub fn write_tts_cache_atomic(cache_path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty TTS audio payload",
        ));
    }
    let parent = cache_path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(".tts-{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    match std::fs::rename(&tmp_path, cache_path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Result of the startup stale-temp cleanup pass (best-effort; failures are skipped).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StaleTempCleanupReport {
    pub files_removed: usize,
    pub dirs_removed: usize,
    pub bytes_reclaimed: u64,
    pub migration_backups_removed: usize,
}

/// Returns whether a file name is an app-owned temporary file that may be cleaned once stale.
/// Preserved rollback copies (`.foo.prev-<uuid>.tmp`) are deliberately excluded: they only exist
/// after an extreme Windows replace failure and hold a valid previous backup.
fn is_stale_temp_entry_file_name(name: &str) -> bool {
    if name.contains(".prev-") {
        return false;
    }
    if (name.starts_with("ecdict-") && name.ends_with(".download.tmp"))
        || (name.starts_with("ecdict.candidate-") && name.ends_with(".sqlite.tmp"))
    {
        return true;
    }
    name.starts_with('.') && (name.ends_with(".tmp") || name.contains(".tmp-"))
}

fn is_stale_staging_dir_name(name: &str) -> bool {
    name.starts_with(".asr-staging-") || name.starts_with(".zip-import-")
}

/// Newest modification time among the files inside a staging dir (falling back to the dir's own
/// mtime when empty). File-based so a crashed partial install is recognized on every platform,
/// including Windows where std cannot set a directory's mtime.
fn staging_dir_newest_mtime(dir: &Path) -> Option<std::time::SystemTime> {
    fn walk(dir: &Path, newest: &mut Option<std::time::SystemTime>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&entry.path(), newest);
            } else if file_type.is_file()
                && let Ok(modified) = entry.metadata().and_then(|m| m.modified())
                && newest.is_none_or(|n| modified > n)
            {
                *newest = Some(modified);
            }
        }
    }
    let mut newest = None;
    walk(dir, &mut newest);
    newest.or_else(|| std::fs::metadata(dir).ok().and_then(|m| m.modified().ok()))
}

static DATA_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();
static USER_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Overrides the application root directory for this process (used by `--data-dir`).
pub fn set_data_dir_override(path: PathBuf) {
    let _ = DATA_DIR_OVERRIDE.set(path);
}

/// Overrides the personal user-data directory for this process (used by `--user-dir`).
pub fn set_user_dir_override(path: PathBuf) {
    let _ = USER_DIR_OVERRIDE.set(path);
}

/// Separated filesystem layout distinguishing personal user data (`user/`),
/// disposable caches (`cache/`), downloadable static assets (`assets/`),
/// and local credentials/configuration (`config.toml`).
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub user_dir: PathBuf,
    pub db_path: PathBuf,
    pub audio_dir: PathBuf,
    pub backup_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub tts_cache_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub dict_dir: PathBuf,
    pub phonetics_audio_dir: PathBuf,
    pub config_path: PathBuf,
}

impl AppPaths {
    pub fn from_roots(data_dir: PathBuf, user_dir: PathBuf) -> Self {
        let db_path = user_dir.join(USER_DB_FILE_NAME);
        let audio_dir = user_dir.join(AUDIO_DIR_NAME);
        let backup_dir = user_dir.join(BACKUPS_DIR_NAME);
        let cache_dir = data_dir.join(CACHE_DIR_NAME);
        let tts_cache_dir = cache_dir.join(TTS_CACHE_DIR_NAME);
        let assets_dir = data_dir.join(ASSETS_DIR_NAME);
        let dict_dir = assets_dir.join(DICT_DIR_NAME);
        let phonetics_audio_dir = assets_dir.join("phonetics").join("audio");
        let config_path = data_dir.join(CONFIG_FILE_NAME);
        Self {
            data_dir,
            user_dir,
            db_path,
            audio_dir,
            backup_dir,
            cache_dir,
            tts_cache_dir,
            assets_dir,
            dict_dir,
            phonetics_audio_dir,
            config_path,
        }
    }

    pub fn from_root(data_dir: PathBuf) -> Self {
        let user_dir = data_dir.join(USER_DIR_NAME);
        Self::from_roots(data_dir, user_dir)
    }

    pub fn default_ecdict_path(&self) -> PathBuf {
        self.dict_dir.join(ECDICT_DB_FILE_NAME)
    }

    pub fn legacy_ecdict_path(&self) -> PathBuf {
        self.data_dir.join(DICT_DIR_NAME).join(ECDICT_DB_FILE_NAME)
    }

    /// Resolves `<data_local_dir>/english-studio/` (or `--data-dir` / `--user-dir` /
    /// `ENGLISH_STUDIO_USER_DIR`) so personal data never mixes with static assets or caches.
    pub fn default_app_dirs() -> Self {
        let data_dir = if let Some(root) = DATA_DIR_OVERRIDE.get() {
            root.clone()
        } else {
            let base = dirs::data_local_dir()
                .or_else(dirs::data_dir)
                .unwrap_or_else(std::env::temp_dir);
            base.join(APP_DIR_NAME)
        };
        let user_dir = if let Some(override_dir) = USER_DIR_OVERRIDE.get() {
            override_dir.clone()
        } else if let Some(env_dir) = std::env::var_os("ENGLISH_STUDIO_USER_DIR")
            && !env_dir.is_empty()
        {
            PathBuf::from(env_dir)
        } else {
            data_dir.join(USER_DIR_NAME)
        };
        Self::from_roots(data_dir, user_dir)
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.user_dir)?;
        std::fs::create_dir_all(&self.audio_dir)?;
        std::fs::create_dir_all(&self.backup_dir)?;
        std::fs::create_dir_all(&self.cache_dir)?;
        std::fs::create_dir_all(&self.tts_cache_dir)?;
        std::fs::create_dir_all(&self.assets_dir)?;
        std::fs::create_dir_all(&self.dict_dir)?;
        std::fs::create_dir_all(&self.phonetics_audio_dir)?;
        Ok(())
    }

    /// Migrates pre-separation files into the separated layout without moving legacy
    /// user recordings (so absolute `.wav`/`.mp3` paths recorded in SQLite stay playable).
    pub fn migrate_legacy_layout_if_needed(&self) -> io::Result<()> {
        self.ensure_dirs()?;

        // 1. Legacy SQLite DB + sidecars (`english-studio.db` -> `<user_dir>/user-data.db`).
        let legacy_db = self.data_dir.join(DB_FILE_NAME);
        if !self.db_path.exists() && legacy_db.is_file() && legacy_db != self.db_path {
            move_file_with_fallback(&legacy_db, &self.db_path)?;
            for suffix in ["-wal", "-shm", ".v1.bak"] {
                let src = self.data_dir.join(format!("{DB_FILE_NAME}{suffix}"));
                let dst = self.user_dir.join(format!("{USER_DB_FILE_NAME}{suffix}"));
                if src.is_file() && !dst.exists() {
                    let _ = move_file_with_fallback(&src, &dst);
                }
            }
        }

        // 2. Legacy TTS cache (`<data_dir>/audio/tts_cache` -> `<data_dir>/cache/tts`).
        let legacy_tts = self
            .data_dir
            .join(AUDIO_DIR_NAME)
            .join(LEGACY_TTS_CACHE_DIR_NAME);
        if legacy_tts.is_dir() && legacy_tts != self.tts_cache_dir {
            for entry in std::fs::read_dir(&legacy_tts)? {
                let entry = entry?;
                let src = entry.path();
                if !src.is_file() {
                    continue;
                }
                let dst = self.tts_cache_dir.join(entry.file_name());
                if !dst.exists() {
                    let _ = move_file_with_fallback(&src, &dst);
                }
            }
            let _ = std::fs::remove_dir(&legacy_tts);
        }

        // 3. Legacy downloaded ECDICT (`<data_dir>/dict/ecdict.sqlite` -> `<data_dir>/assets/dict/ecdict.sqlite`).
        let legacy_dict = self.legacy_ecdict_path();
        let new_dict = self.default_ecdict_path();
        if !new_dict.exists() && legacy_dict.is_file() && legacy_dict != new_dict {
            move_file_with_fallback(&legacy_dict, &new_dict)?;
        }

        Ok(())
    }

    /// Removes cached TTS audio files under `cache/tts/` without touching personal data.
    /// Tolerates locked/in-use files (skipping them instead of aborting the whole cleanup) and
    /// returns `(removed_files, reclaimed_bytes)`.
    pub fn clear_tts_cache(&self) -> io::Result<(usize, u64)> {
        let rep = self.clear_tts_cache_tolerant()?;
        Ok((rep.removed_files, rep.reclaimed_bytes))
    }

    /// Removes cached TTS audio files under `cache/tts/`, continuing past individual locked or
    /// busy files so one open handle never aborts clearing the rest of the directory.
    pub fn clear_tts_cache_tolerant(&self) -> io::Result<TtsCacheClearReport> {
        if !self.tts_cache_dir.is_dir() {
            return Ok(TtsCacheClearReport::default());
        }
        let mut report = TtsCacheClearReport::default();
        for entry in std::fs::read_dir(&self.tts_cache_dir)? {
            let Ok(entry) = entry else {
                report.skipped_files += 1;
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                report.skipped_files += 1;
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let path = entry.path();
            let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    report.removed_files += 1;
                    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(bytes);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => {
                    report.skipped_files += 1;
                }
            }
        }
        Ok(report)
    }

    /// Enforces a soft total size cap on `cache/tts/` by evicting oldest-modified non-temp files
    /// first. Locked files are skipped without aborting.
    pub fn prune_tts_cache_to_budget(&self, max_bytes: u64) -> TtsCacheClearReport {
        let mut report = TtsCacheClearReport::default();
        let Ok(entries) = std::fs::read_dir(&self.tts_cache_dir) else {
            return report;
        };
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
        let mut total_bytes = 0u64;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_stale_temp_entry_file_name(&name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            files.push((mtime, len, entry.path()));
        }
        if total_bytes <= max_bytes {
            return report;
        }
        files.sort_by_key(|(mtime, _, _)| *mtime);
        for (_, len, path) in files {
            if total_bytes <= max_bytes {
                break;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    total_bytes = total_bytes.saturating_sub(len);
                    report.removed_files += 1;
                    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(len);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    total_bytes = total_bytes.saturating_sub(len);
                }
                Err(_) => {
                    report.skipped_files += 1;
                }
            }
        }
        report
    }

    /// Best-effort cleanup of abandoned temp files / staging dirs left behind by interrupted
    /// downloads, exports, imports or offline-ASR installs. Only app-owned temp naming patterns
    /// inside app-managed directories older than `max_age` are removed; preserved rollback copies
    /// and non-temp user data are never touched. Intended to run on a background blocking task.
    pub fn cleanup_stale_temp_files(&self, max_age: std::time::Duration) -> StaleTempCleanupReport {
        let mut report = StaleTempCleanupReport::default();
        let asr_root = self.assets_dir.join("asr");
        let asr_models = asr_root.join("models");
        let dirs: [PathBuf; 7] = [
            self.user_dir.clone(),
            self.audio_dir.clone(),
            self.backup_dir.clone(),
            self.dict_dir.clone(),
            asr_root,
            asr_models,
            self.tts_cache_dir.clone(),
        ];
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if file_type.is_file() {
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    let Ok(modified) = meta.modified() else {
                        continue;
                    };
                    let Ok(age) = std::time::SystemTime::now().duration_since(modified) else {
                        continue;
                    };
                    if age >= max_age
                        && is_stale_temp_entry_file_name(&name)
                        && std::fs::remove_file(&path).is_ok()
                    {
                        report.files_removed += 1;
                        report.bytes_reclaimed = report.bytes_reclaimed.saturating_add(meta.len());
                    }
                } else if file_type.is_dir() && is_stale_staging_dir_name(&name) {
                    let Some(newest) = staging_dir_newest_mtime(&path) else {
                        continue;
                    };
                    let Ok(age) = std::time::SystemTime::now().duration_since(newest) else {
                        continue;
                    };
                    if age >= max_age && std::fs::remove_dir_all(&path).is_ok() {
                        report.dirs_removed += 1;
                    }
                }
            }
        }
        if let Ok(pruned) = english_storage::prune_old_migration_backups(
            &self.db_path,
            english_storage::MAX_RETAINED_MIGRATION_BACKUPS,
        ) {
            report.migration_backups_removed = pruned;
        }
        report
    }

    /// Copies an external audio file into `<audio_dir>/<uuid>.<ext>` and returns the destination path.
    pub fn copy_audio_into_app_dir(&self, src: &Path) -> io::Result<PathBuf> {
        self.ensure_dirs()?;
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "wav".to_owned());
        let dest = self.audio_dir.join(format!("{}.{ext}", Uuid::new_v4()));
        std::fs::copy(src, &dest)?;
        Ok(dest)
    }

    /// Allocates a unique WAV recording path under `<audio_dir>/<uuid>.wav`.
    pub fn next_recording_path(&self) -> PathBuf {
        self.audio_dir.join(format!("{}.wav", Uuid::new_v4()))
    }
}

fn move_file_with_fallback(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            std::fs::remove_file(src)?;
            Ok(())
        }
    }
}

/// Parses a standard RIFF/WAVE file header to compute duration in milliseconds.
/// Returns `None` on missing, truncated, or non-WAV files without panicking.
pub fn wav_duration_ms(path: &Path) -> Option<i64> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }

    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u64> = None;
    let mut chunk_hdr = [0u8; 8];

    loop {
        if file.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let id = &chunk_hdr[0..4];
        let size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let padded_skip = u64::from(size) + u64::from(size % 2);

        if id == b"fmt " && size >= 16 {
            let mut fmt_buf = [0u8; 16];
            file.read_exact(&mut fmt_buf).ok()?;
            byte_rate = Some(u32::from_le_bytes([
                fmt_buf[8],
                fmt_buf[9],
                fmt_buf[10],
                fmt_buf[11],
            ]));
            let rem = padded_skip.saturating_sub(16);
            if rem > 0 {
                file.seek(SeekFrom::Current(rem as i64)).ok()?;
            }
        } else if id == b"data" {
            data_size = Some(u64::from(size));
            if padded_skip > 0 {
                let _ = file.seek(SeekFrom::Current(padded_skip as i64));
            }
        } else if padded_skip > 0 {
            file.seek(SeekFrom::Current(padded_skip as i64)).ok()?;
        }

        if let (Some(br), Some(ds)) = (byte_rate, data_size)
            && br > 0
        {
            return Some(((ds.saturating_mul(1000)) / u64::from(br)) as i64);
        }
    }

    let (br, ds) = (byte_rate?, data_size?);
    (br > 0).then(|| ((ds.saturating_mul(1000)) / u64::from(br)) as i64)
}

/// Loads the machine-local preferred microphone device ID from `[audio].input_device_id`
/// in `config.toml` (never stored in SQLite or backups).
pub fn load_input_device_id(config_path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(config_path).ok()?;
    let table: toml::Value = toml::from_str(&raw).ok()?;
    table
        .get("audio")
        .and_then(|v| v.as_table())
        .and_then(|t| t.get("input_device_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Persists (or clears) `[audio].input_device_id` in `config.toml` while preserving `[ai]`
/// and all unrelated TOML sections.
pub fn save_input_device_id(config_path: &Path, device_id: Option<&str>) -> io::Result<()> {
    english_ai::update_config_toml(config_path, |root| {
        let trimmed = device_id.map(str::trim).filter(|s| !s.is_empty());
        let mut audio = root
            .remove("audio")
            .and_then(|v| match v {
                toml::Value::Table(tbl) => Some(tbl),
                _ => None,
            })
            .unwrap_or_default();

        match trimmed {
            Some(id) => {
                audio.insert(
                    "input_device_id".to_owned(),
                    toml::Value::String(id.to_owned()),
                );
                root.insert("audio".to_owned(), toml::Value::Table(audio));
            }
            None => {
                audio.remove("input_device_id");
                if !audio.is_empty() {
                    root.insert("audio".to_owned(), toml::Value::Table(audio));
                }
            }
        }
        Ok(())
    })
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("解析失败") {
            io::Error::new(io::ErrorKind::InvalidData, msg)
        } else {
            io::Error::other(msg)
        }
    })
}
