//! Safe validation and atomic installation of downloaded ECDICT SQLite archives.
//!
//! Extraction and candidate validation run WITHOUT holding `Storage` and WITHOUT touching the
//! currently attached dictionary. Only after a candidate passes size/hash/schema/row-count checks
//! does `Storage::install_validated_ecdict_candidate` swap files under a short `Storage` lock,
//! keeping a `.prev` backup for rollback on any failure.

use std::fmt::Write as _;
use std::io::{BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Result, Storage, StorageError};

/// Measured SHA-256 of official ECDICT 1.0.28 `ecdict-sqlite-28.zip`.
/// Verified byte-identical from both the GitHub release URL and the built-in `gh-proxy.com` mirror.
pub const ECDICT_OFFICIAL_ZIP_SHA256: &str =
    "ea01f76a3b3351021ce47077e89234465cc9441c8793054495320d06c0c3f3f6";
/// Exact byte size of official ECDICT 1.0.28 `ecdict-sqlite-28.zip` from GitHub release metadata.
pub const ECDICT_OFFICIAL_ZIP_BYTES: u64 = 216_765_132;

pub const ECDICT_MAX_ZIP_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
pub const ECDICT_MAX_UNCOMPRESSED_BYTES: u64 = 1_500_000_000; // ~1.40 GiB (official uncompressed is ~851 MB)
pub const ECDICT_MIN_ENTRIES: usize = 1_000_000; // official has 3,402,564 rows

#[derive(Debug, Clone)]
pub struct EcdictInstallOptions {
    pub expected_sha256: Option<String>,
    pub expected_zip_bytes: Option<u64>,
    pub max_zip_bytes: u64,
    pub max_uncompressed_bytes: u64,
    pub min_entries: usize,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

impl EcdictInstallOptions {
    pub fn official() -> Self {
        Self {
            expected_sha256: Some(ECDICT_OFFICIAL_ZIP_SHA256.to_owned()),
            expected_zip_bytes: Some(ECDICT_OFFICIAL_ZIP_BYTES),
            max_zip_bytes: ECDICT_MAX_ZIP_BYTES,
            max_uncompressed_bytes: ECDICT_MAX_UNCOMPRESSED_BYTES,
            min_entries: ECDICT_MIN_ENTRIES,
            cancel_flag: None,
        }
    }

    pub fn with_cancel_flag(mut self, flag: Option<Arc<AtomicBool>>) -> Self {
        self.cancel_flag = flag;
        self
    }
}

impl Default for EcdictInstallOptions {
    fn default() -> Self {
        Self {
            expected_sha256: None,
            expected_zip_bytes: None,
            max_zip_bytes: ECDICT_MAX_ZIP_BYTES,
            max_uncompressed_bytes: ECDICT_MAX_UNCOMPRESSED_BYTES,
            min_entries: ECDICT_MIN_ENTRIES,
            cancel_flag: None,
        }
    }
}

/// Validated candidate SQLite temp file. Deletes the temp file on drop unless installed.
#[derive(Debug)]
pub struct EcdictCandidate {
    pub temp_path: PathBuf,
    pub entry_count: usize,
    consumed: bool,
}

impl Drop for EcdictCandidate {
    fn drop(&mut self) {
        if !self.consumed {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

fn cancelled(opts: &EcdictInstallOptions) -> Result<()> {
    if opts
        .cancel_flag
        .as_ref()
        .is_some_and(|f| f.load(Ordering::SeqCst))
    {
        return Err(StorageError::Cancelled);
    }
    Ok(())
}

/// Extracts a `.db`/`.sqlite` entry to a unique temp file beside `dest_sqlite` and validates its
/// `stardict` schema and row count without touching `self` or `dest_sqlite`.
pub fn prepare_ecdict_candidate_from_zip(
    zip_path: &Path,
    dest_sqlite: &Path,
    opts: &EcdictInstallOptions,
) -> Result<EcdictCandidate> {
    cancelled(opts)?;
    if !zip_path.is_file() {
        return Err(StorageError::InvalidExternalDict(format!(
            "下载压缩包不存在：{}",
            zip_path.display()
        )));
    }
    let zip_len = std::fs::metadata(zip_path)?.len();
    if zip_len > opts.max_zip_bytes {
        return Err(StorageError::InvalidExternalDict(format!(
            "下载包大小 {zip_len} 字节超过上限 {} 字节",
            opts.max_zip_bytes
        )));
    }
    if let Some(expected_len) = opts.expected_zip_bytes
        && zip_len != expected_len
    {
        return Err(StorageError::InvalidExternalDict(format!(
            "下载包字节数不匹配：期望 {expected_len}，实际 {zip_len}"
        )));
    }

    if let Some(expected_hex) = opts
        .expected_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cancelled(opts)?;
        let actual_hex = sha256_file_hex(zip_path)?;
        if !actual_hex.eq_ignore_ascii_case(expected_hex) {
            return Err(StorageError::InvalidExternalDict(format!(
                "下载包 SHA-256 校验失败（来源可能被篡改或文件损坏）：期望 {expected_hex}，实际 {actual_hex}"
            )));
        }
    }

    cancelled(opts)?;
    let zfile = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(zfile)
        .map_err(|e| StorageError::InvalidExternalDict(format!("解析 ZIP 压缩包失败：{e}")))?;

    let mut chosen_idx = None;
    let mut entry_size = 0u64;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| StorageError::InvalidExternalDict(format!("读取压缩包条目失败：{e}")))?;
        if entry.is_dir() {
            continue;
        }
        let lower = entry
            .name()
            .map_err(|e| StorageError::InvalidExternalDict(format!("读取压缩包条目名失败：{e}")))?
            .to_ascii_lowercase();
        if lower.contains("__macosx/") {
            continue;
        }
        if lower.ends_with(".db") || lower.ends_with(".sqlite") {
            chosen_idx = Some(i);
            entry_size = entry.size();
            break;
        }
    }

    let Some(idx) = chosen_idx else {
        return Err(StorageError::InvalidExternalDict(
            "压缩包中未找到 .db 或 .sqlite 词典文件".to_owned(),
        ));
    };
    if entry_size == 0 || entry_size > opts.max_uncompressed_bytes {
        return Err(StorageError::InvalidExternalDict(format!(
            "词典解压后大小 {} 字节不合法或超过上限 {} 字节",
            entry_size, opts.max_uncompressed_bytes
        )));
    }

    let parent = dest_sqlite
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)?;
    let temp_path = parent.join(format!("ecdict.candidate-{}.sqlite.tmp", Uuid::new_v4()));

    let copied_res = (|| -> Result<u64> {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| StorageError::InvalidExternalDict(format!("读取词典条目失败：{e}")))?;
        let mut out = std::fs::File::create(&temp_path)?;
        let mut limited = (&mut entry).take(opts.max_uncompressed_bytes.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out)?;
        std::io::Write::flush(&mut out)?;
        drop(out);
        Ok(copied)
    })();

    let copied = match copied_res {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };
    if copied != entry_size || copied > opts.max_uncompressed_bytes {
        let _ = std::fs::remove_file(&temp_path);
        return Err(StorageError::InvalidExternalDict(format!(
            "词典解压字节数异常（声明 {entry_size}，实际 {copied}）"
        )));
    }
    if let Err(e) = cancelled(opts) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }

    let entry_count = match validate_stardict_file(&temp_path, opts.min_entries) {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    };

    Ok(EcdictCandidate {
        temp_path,
        entry_count,
        consumed: false,
    })
}

pub fn validate_stardict_file(path: &Path, min_entries: usize) -> Result<usize> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| StorageError::InvalidExternalDict(format!("候选文件不是有效 SQLite：{e}")))?;
    conn.query_row(
        "SELECT word, phonetic, translation, definition, pos, frq FROM stardict LIMIT 1",
        [],
        |_| Ok(()),
    )
    .map_err(|e| {
        StorageError::InvalidExternalDict(format!("候选文件缺少有效 stardict 表结构：{e}"))
    })?;
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM stardict", [], |row| row.get(0))
        .map_err(|e| StorageError::InvalidExternalDict(format!("读取词条数失败：{e}")))?;
    if count < min_entries as i64 {
        return Err(StorageError::InvalidExternalDict(format!(
            "候选词典词条数 {count} 低于最低要求 {min_entries}（词典可能不完整）"
        )));
    }
    Ok(count.max(0) as usize)
}

impl Storage {
    /// Atomically swaps a pre-validated candidate into `dest_sqlite`, rolling back from `.prev`
    /// on any failure so the previous file and attachment are never lost. Caller holds `Storage`.
    pub fn install_validated_ecdict_candidate(
        &mut self,
        cand: &mut EcdictCandidate,
        dest_sqlite: &Path,
    ) -> Result<usize> {
        if !cand.temp_path.is_file() {
            return Err(StorageError::InvalidExternalDict(
                "候选词典临时文件已不存在".to_owned(),
            ));
        }

        self.detach_external_ecdict();

        let prev_path = prev_dict_path(dest_sqlite);
        if prev_path.exists() {
            let _ = std::fs::remove_file(&prev_path);
        }

        if dest_sqlite.exists()
            && let Err(e) = std::fs::rename(dest_sqlite, &prev_path)
        {
            // Old file still at original path; re-attach it so attachment state stays truthful.
            let _ = self.attach_external_ecdict(dest_sqlite);
            return Err(StorageError::Io(e));
        }

        if let Err(e) = std::fs::rename(&cand.temp_path, dest_sqlite) {
            if prev_path.is_file() {
                let _ = std::fs::rename(&prev_path, dest_sqlite);
            }
            let _ = self.attach_external_ecdict(dest_sqlite);
            return Err(StorageError::Io(e));
        }

        match self.attach_external_ecdict(dest_sqlite) {
            Ok(()) => {
                cand.consumed = true;
                if prev_path.exists() {
                    let _ = std::fs::remove_file(&prev_path);
                }
                Ok(self.external_ecdict_count().unwrap_or(cand.entry_count))
            }
            Err(err) => {
                // Roll back to `.prev` and restore old attachment.
                let _ = std::fs::remove_file(dest_sqlite);
                if prev_path.is_file() {
                    let _ = std::fs::rename(&prev_path, dest_sqlite);
                    let _ = self.attach_external_ecdict(dest_sqlite);
                }
                Err(err)
            }
        }
    }
}

fn prev_dict_path(dest_sqlite: &Path) -> PathBuf {
    let mut name = dest_sqlite
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".prev");
    dest_sqlite.with_file_name(name)
}

fn sha256_file_hex(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}
