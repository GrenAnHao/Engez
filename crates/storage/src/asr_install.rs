//! Verified offline whisper.cpp binary bundle and ggml model installation under `<data_dir>/assets/asr/`.
//!
//! Pure blocking file/archive functions (callers run inside `tokio::task::spawn_blocking`):
//! - Downloads are performed by `english-ai`; this module never performs HTTP and never touches SQLite.
//! - Two-phase design: prepare + hash/schema-like checks run in an isolated staging directory without
//!   modifying existing `bin/` or `models/`; only the short commit phase swaps directories/files.
//! - Cross-platform safe replacement: because `std::fs::rename` does NOT overwrite an existing file or
//!   non-empty directory on Windows, we rename the old target to `.prev` first, then rename staging
//!   into place, rolling back `.prev` on any failure, and delete `.prev` on success.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Result, StorageError};

pub const WHISPER_OFFICIAL_RELEASE: &str = "v1.9.2";

pub const WHISPER_WIN_X64_ZIP_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/v1.9.2/whisper-bin-x64.zip";
pub const WHISPER_WIN_X64_ZIP_SHA256: &str =
    "49dcc16de826f20bd53d44f947a1ae49dfa81f86cad67a64d80820cb192d674a";
pub const WHISPER_WIN_X64_ZIP_BYTES: u64 = 8_194_445;

pub const WHISPER_LINUX_X64_TAR_GZ_URL: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/v1.9.2/whisper-bin-ubuntu-x64.tar.gz";
pub const WHISPER_LINUX_X64_TAR_GZ_SHA256: &str =
    "46811a3ecf584307480a220b9ef5ff81b7b22dc41577cbc274ce3afc61f753b1";
pub const WHISPER_LINUX_X64_TAR_GZ_BYTES: u64 = 9_497_583;

/// Immutable HuggingFace commit in `ggerganov/whisper.cpp` pinning all three English ggml tiers.
pub const WHISPER_HF_COMMIT: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

/// Immutable HuggingFace commit-pinned URL for `ggml-tiny.en.bin` (ggerganov/whisper.cpp).
pub const WHISPER_TINY_EN_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-tiny.en.bin";
pub const WHISPER_TINY_EN_FILENAME: &str = "ggml-tiny.en.bin";
/// Verified both by full download `sha256sum` (`b"lmgg"` magic) and HuggingFace LFS `oid`.
pub const WHISPER_TINY_EN_SHA256: &str =
    "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f";
pub const WHISPER_TINY_EN_BYTES: u64 = 77_704_715;

/// Immutable HuggingFace commit-pinned URL for `ggml-base.en.bin` (ggerganov/whisper.cpp).
pub const WHISPER_MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin";
pub const WHISPER_MODEL_FILENAME: &str = "ggml-base.en.bin";
/// Verified both by streaming download hash and by HuggingFace LFS `oid` metadata.
pub const WHISPER_MODEL_SHA256: &str =
    "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002";
pub const WHISPER_MODEL_BYTES: u64 = 147_964_211;

/// Immutable HuggingFace commit-pinned URL for `ggml-small.en.bin` (ggerganov/whisper.cpp).
pub const WHISPER_SMALL_EN_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.en.bin";
pub const WHISPER_SMALL_EN_FILENAME: &str = "ggml-small.en.bin";
/// Verified both by full download `sha256sum` (`b"lmgg"` magic) and HuggingFace LFS `oid`.
pub const WHISPER_SMALL_EN_SHA256: &str =
    "c6138d6d58ecc8322097e0f987c32f1be8bb0a18532a3f88f734d1bbf9c41e5d";
pub const WHISPER_SMALL_EN_BYTES: u64 = 487_614_201;

/// Official macOS Homebrew candidate locations for `whisper-cli` (Apple Silicon first, then Intel).
pub const HOMEBREW_WHISPER_CANDIDATES: &[&str] = &[
    "/opt/homebrew/bin/whisper-cli",
    "/usr/local/bin/whisper-cli",
];

/// Bounded timeout per Homebrew `whisper-cli --help` probe.
pub const HOMEBREW_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Selectable offline whisper.cpp English ggml model tiers (all pinned to `WHISPER_HF_COMMIT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhisperModelTier {
    Tiny,
    #[default]
    Base,
    Small,
}

impl WhisperModelTier {
    pub const ALL: [Self; 3] = [Self::Tiny, Self::Base, Self::Small];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tiny => "tiny",
            Self::Base => "base",
            Self::Small => "small",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tiny" | "tiny.en" | "ggml-tiny.en.bin" => Self::Tiny,
            "small" | "small.en" | "ggml-small.en.bin" => Self::Small,
            _ => Self::Base,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Tiny => "tiny.en · 极速轻量（约 74 MB，CPU 最快）",
            Self::Base => "base.en · 均衡默认（约 141 MB，速度与准确率均衡）",
            Self::Small => "small.en · 高精度（约 465 MB，准确率更高但 CPU 较慢）",
        }
    }

    pub const fn model_file_name(self) -> &'static str {
        match self {
            Self::Tiny => WHISPER_TINY_EN_FILENAME,
            Self::Base => WHISPER_MODEL_FILENAME,
            Self::Small => WHISPER_SMALL_EN_FILENAME,
        }
    }

    pub const fn model_url(self) -> &'static str {
        match self {
            Self::Tiny => WHISPER_TINY_EN_URL,
            Self::Base => WHISPER_MODEL_URL,
            Self::Small => WHISPER_SMALL_EN_URL,
        }
    }

    pub const fn model_sha256(self) -> &'static str {
        match self {
            Self::Tiny => WHISPER_TINY_EN_SHA256,
            Self::Base => WHISPER_MODEL_SHA256,
            Self::Small => WHISPER_SMALL_EN_SHA256,
        }
    }

    pub const fn model_bytes(self) -> u64 {
        match self {
            Self::Tiny => WHISPER_TINY_EN_BYTES,
            Self::Base => WHISPER_MODEL_BYTES,
            Self::Small => WHISPER_SMALL_EN_BYTES,
        }
    }

    pub fn infer_from_model_path(path: Option<&Path>) -> Self {
        let Some(fname) = path
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
        else {
            return Self::Base;
        };
        if fname == WHISPER_TINY_EN_FILENAME {
            Self::Tiny
        } else if fname == WHISPER_SMALL_EN_FILENAME {
            Self::Small
        } else {
            Self::Base
        }
    }

    /// Returns whether `path` matches one of the three built-in managed model filenames inside
    /// `<asr_root>/models/`.
    pub fn is_managed_model_path(asr_root: &Path, path: &Path) -> bool {
        let models_dir = asr_root.join("models");
        Self::ALL
            .iter()
            .any(|tier| path == models_dir.join(tier.model_file_name()))
    }
}

/// Little-endian GGML file magic on disk (`0x67676d6c` written LE -> bytes `l`, `m`, `g`, `g`).
pub const GGML_FILE_MAGIC: &[u8; 4] = b"lmgg";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrBundleFormat {
    Zip,
    TarGz,
}

impl AsrBundleFormat {
    pub fn for_url(url: &str) -> Self {
        let clean = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
        if clean.ends_with(".tar.gz") || clean.ends_with(".tgz") {
            Self::TarGz
        } else {
            Self::Zip
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsrBundleLimits {
    pub max_archive_bytes: u64,
    pub max_unpacked_bytes: u64,
    pub max_model_bytes: u64,
}

impl Default for AsrBundleLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 128 * 1024 * 1024,
            max_unpacked_bytes: 512 * 1024 * 1024,
            max_model_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// Returns official `(url, format, expected_sha256, expected_bytes)` for supported desktop targets.
/// Returns `None` on unsupported platforms (e.g. macOS, which has no official prebuilt CLI zip in v1.9.2).
pub fn official_bin_bundle_for_current_platform()
-> Option<(&'static str, AsrBundleFormat, &'static str, u64)> {
    if cfg!(windows) {
        Some((
            WHISPER_WIN_X64_ZIP_URL,
            AsrBundleFormat::Zip,
            WHISPER_WIN_X64_ZIP_SHA256,
            WHISPER_WIN_X64_ZIP_BYTES,
        ))
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((
            WHISPER_LINUX_X64_TAR_GZ_URL,
            AsrBundleFormat::TarGz,
            WHISPER_LINUX_X64_TAR_GZ_SHA256,
            WHISPER_LINUX_X64_TAR_GZ_BYTES,
        ))
    } else {
        None
    }
}

fn check_cancel(cancel: Option<&Arc<AtomicBool>>) -> Result<()> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        Err(StorageError::Cancelled)
    } else {
        Ok(())
    }
}

fn is_cancelled(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel.as_ref().is_some_and(|c| c.load(Ordering::SeqCst))
}

fn sha256_file(path: &Path, cancel: &Option<Arc<AtomicBool>>) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        check_cancel(cancel.as_ref())?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(hex)
}

struct TempPathGuard {
    path: PathBuf,
    is_dir: bool,
    active: bool,
}

impl TempPathGuard {
    fn dir(path: PathBuf) -> Self {
        Self {
            path,
            is_dir: true,
            active: true,
        }
    }

    fn file(path: PathBuf) -> Self {
        Self {
            path,
            is_dir: false,
            active: true,
        }
    }

    fn disarm(mut self) {
        self.active = false;
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.active {
            if self.is_dir {
                let _ = std::fs::remove_dir_all(&self.path);
            } else {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

#[derive(Debug)]
pub struct PreparedWhisperBundle {
    pub staging_root: PathBuf,
    pub bin_dir: PathBuf,
    pub exe_file_name: String,
    pub consumed: bool,
}

impl Drop for PreparedWhisperBundle {
    fn drop(&mut self) {
        if !self.consumed {
            let _ = std::fs::remove_dir_all(&self.staging_root);
        }
    }
}

fn is_whitelisted_bundle_member(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower == "whisper-cli"
        || lower == "whisper-cli.exe"
        || lower.ends_with(".dll")
        || (lower.starts_with("lib") && lower.contains(".so"))
}

fn find_exe_in_dir(bin_dir: &Path) -> Result<Option<(String, PathBuf)>> {
    for cand in ["whisper-cli.exe", "whisper-cli"] {
        let p = bin_dir.join(cand);
        if p.is_file() && std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            return Ok(Some((cand.to_owned(), p)));
        }
    }
    Ok(None)
}

fn safe_archive_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains(':')
        && !name.contains('\0')
        && !Path::new(name)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

/// Phase 1: verifies SHA-256/byte size and extracts whitelisted files into a fresh private staging
/// directory under `asr_root` WITHOUT touching an existing installed `bin/`.
pub fn prepare_whisper_bundle_from_archive(
    archive_path: &Path,
    asr_root: &Path,
    format: AsrBundleFormat,
    expected_sha256: Option<&str>,
    expected_bytes: Option<u64>,
    limits: &AsrBundleLimits,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<PreparedWhisperBundle> {
    check_cancel(cancel_flag.as_ref())?;
    let meta = std::fs::metadata(archive_path)?;
    if meta.len() == 0 || meta.len() > limits.max_archive_bytes {
        return Err(StorageError::InvalidAsrBundle(format!(
            "压缩包字节数超出范围（{}，上限 {}）",
            meta.len(),
            limits.max_archive_bytes
        )));
    }
    if let Some(eb) = expected_bytes
        && meta.len() != eb
    {
        return Err(StorageError::InvalidAsrBundle(format!(
            "压缩包字节数不符（期望 {eb}，实际 {}）",
            meta.len()
        )));
    }
    let actual_sha = sha256_file(archive_path, &cancel_flag)?;
    if let Some(exp) = expected_sha256
        && !actual_sha.eq_ignore_ascii_case(exp)
    {
        return Err(StorageError::InvalidAsrBundle(format!(
            "压缩包 SHA-256 校验失败（期望 {exp}，实际 {actual_sha}）"
        )));
    }
    check_cancel(cancel_flag.as_ref())?;

    std::fs::create_dir_all(asr_root)?;
    let staging_root = asr_root.join(format!(".asr-staging-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&staging_root)?;
    let staging_guard = TempPathGuard::dir(staging_root.clone());

    let bin_dir = staging_root.join("bin");
    std::fs::create_dir_all(&bin_dir)?;
    let mut total_unpacked: u64 = 0;

    match format {
        AsrBundleFormat::Zip => {
            let f = File::open(archive_path)?;
            let mut archive = zip::ZipArchive::new(f)
                .map_err(|e| StorageError::InvalidAsrBundle(format!("读取 ZIP 失败：{e}")))?;
            // Pass 1: validate every entry name and sizes BEFORE extracting any file.
            for i in 0..archive.len() {
                let entry = archive.by_index(i).map_err(|e| {
                    StorageError::InvalidAsrBundle(format!("读取 ZIP 条目失败：{e}"))
                })?;
                if entry.is_symlink() {
                    return Err(StorageError::InvalidAsrBundle(
                        "压缩包包含符号链接条目，已拒绝".to_owned(),
                    ));
                }
                let name = entry.name().map_err(|e| {
                    StorageError::InvalidAsrBundle(format!("读取 ZIP 条目名失败：{e}"))
                })?;
                if !safe_archive_name(&name) {
                    return Err(StorageError::InvalidAsrBundle(format!(
                        "压缩包包含不安全路径：{name}"
                    )));
                }
                if !entry.is_dir() {
                    total_unpacked = total_unpacked.saturating_add(entry.size());
                    if total_unpacked > limits.max_unpacked_bytes {
                        return Err(StorageError::InvalidAsrBundle(
                            "压缩包解压总字节超出预算上限".to_owned(),
                        ));
                    }
                }
            }
            // Pass 2: extract only whitelisted regular files flat into staging bin/.
            for i in 0..archive.len() {
                if i % 16 == 0 {
                    check_cancel(cancel_flag.as_ref())?;
                }
                let mut entry = archive.by_index(i).map_err(|e| {
                    StorageError::InvalidAsrBundle(format!("读取 ZIP 条目失败：{e}"))
                })?;
                if entry.is_dir() || entry.is_symlink() {
                    continue;
                }
                let name = entry
                    .name()
                    .map_err(|e| {
                        StorageError::InvalidAsrBundle(format!("读取 ZIP 条目名失败：{e}"))
                    })?
                    .into_owned();
                let fname = Path::new(&name)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !is_whitelisted_bundle_member(&fname) {
                    continue; // skip bench/test/server exes and docs.
                }
                let target = bin_dir.join(&fname);
                if std::fs::symlink_metadata(&target).is_ok() {
                    return Err(StorageError::InvalidAsrBundle(format!(
                        "压缩包包含重名文件条目：{fname}"
                    )));
                }
                let declared = entry.size();
                let mut limited = (&mut entry).take(declared.saturating_add(1));
                let mut out = File::create(&target)?;
                let copied = std::io::copy(&mut limited, &mut out)?;
                out.flush()?;
                drop(out);
                if copied != declared {
                    return Err(StorageError::InvalidAsrBundle(format!(
                        "ZIP 条目 {fname} 解压字节不符"
                    )));
                }
            }
        }
        AsrBundleFormat::TarGz => {
            // Pre-list all entries via system `tar` and validate names before extracting.
            let list_out = Command::new("tar")
                .arg("-tzf")
                .arg(archive_path)
                .output()
                .map_err(|e| {
                    StorageError::InvalidAsrBundle(format!("无法执行 tar 列出条目：{e}"))
                })?;
            if !list_out.status.success() {
                return Err(StorageError::InvalidAsrBundle(
                    "tar.gz 条目列表读取失败".to_owned(),
                ));
            }
            if list_out.stdout.len() as u64 > 16 * 1024 * 1024 {
                return Err(StorageError::InvalidAsrBundle(
                    "tar.gz 条目列表异常过大".to_owned(),
                ));
            }
            let listing = String::from_utf8_lossy(&list_out.stdout);
            for raw_line in listing.lines() {
                let line = raw_line.trim_end_matches('/');
                if line.is_empty() || !safe_archive_name(line) {
                    return Err(StorageError::InvalidAsrBundle(format!(
                        "tar.gz 包含不安全路径：{raw_line}"
                    )));
                }
            }

            let raw_dir = staging_root.join("raw");
            std::fs::create_dir_all(&raw_dir)?;
            let status = Command::new("tar")
                .arg("-xzf")
                .arg(archive_path)
                .arg("-C")
                .arg(&raw_dir)
                .arg("--no-same-owner")
                .status()
                .map_err(|e| StorageError::InvalidAsrBundle(format!("无法执行 tar 解压：{e}")))?;
            if !status.success() {
                return Err(StorageError::InvalidAsrBundle(
                    "tar.gz 解压子进程失败".to_owned(),
                ));
            }

            // Walk raw_dir with symlink_metadata: copy ONLY regular non-symlink whitelisted files flat.
            let mut regular_files: Vec<PathBuf> = Vec::new();
            collect_regular_files(&raw_dir, &mut regular_files)?;
            for src in regular_files {
                check_cancel(cancel_flag.as_ref())?;
                let fname = src
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let is_cli = fname == "whisper-cli";
                let is_lib = fname.starts_with("lib") && fname.contains(".so");
                if !(is_cli || is_lib) {
                    continue;
                }
                let meta = std::fs::metadata(&src)?;
                if !meta.is_file() {
                    continue;
                }
                total_unpacked = total_unpacked.saturating_add(meta.len());
                if total_unpacked > limits.max_unpacked_bytes {
                    return Err(StorageError::InvalidAsrBundle(
                        "tar.gz 提取文件总字节超出预算上限".to_owned(),
                    ));
                }
                let dst = bin_dir.join(&fname);
                if std::fs::symlink_metadata(&dst).is_ok() {
                    continue;
                }
                std::fs::copy(&src, &dst)?;
                set_executable_permissions(&dst)?;
            }

            // Recreate convenience soname symlinks for versioned shared libs when short names are missing.
            #[cfg(unix)]
            ensure_soname_symlinks(&bin_dir);
        }
    }

    let Some((exe_file_name, _)) = find_exe_in_dir(&bin_dir)? else {
        return Err(StorageError::InvalidAsrBundle(
            "解压包中未找到非空的 whisper-cli 主程序".to_owned(),
        ));
    };
    let exe_path = bin_dir.join(&exe_file_name);
    set_executable_permissions(&exe_path)?;

    staging_guard.disarm(); // transfer staging ownership to PreparedWhisperBundle (disarm before drop).
    Ok(PreparedWhisperBundle {
        staging_root,
        bin_dir,
        exe_file_name,
        consumed: false,
    })
}

fn collect_regular_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let ft = entry.file_type()?; // does NOT follow symlinks
        if ft.is_dir() {
            collect_regular_files(&entry.path(), out)?;
        } else if ft.is_file() {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn set_executable_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(windows)]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(unix)]
fn ensure_soname_symlinks(bin_dir: &Path) {
    use std::os::unix::fs::symlink;
    let entries: Vec<(String, String)> = std::fs::read_dir(bin_dir)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<Vec<String>>()
        })
        .unwrap_or_default()
        .into_iter()
        .map(|n| (n.clone(), n))
        .collect();
    for (name, _) in entries {
        let Some(dot_so) = name.find(".so.") else {
            continue;
        };
        let prefix = &name[..dot_so + 3]; // e.g. "libggml.so"
        let rest = &name[dot_so + 4..]; // e.g. "0.18.1"
        let major_only = format!("{}.{}", prefix, rest.split('.').next().unwrap_or(rest));
        for link_name in [prefix.to_owned(), major_only] {
            let link_path = bin_dir.join(&link_name);
            if std::fs::symlink_metadata(&link_path).is_err() {
                let _ = symlink(&name, &link_path);
            }
        }
    }
}

/// Phase 2: short atomic directory swap with `.prev` rollback (never holds `Storage` lock).
pub fn commit_prepared_whisper_bin(
    asr_root: &Path,
    prepared: &mut PreparedWhisperBundle,
) -> Result<PathBuf> {
    let target_bin = asr_root.join("bin");
    let prev_bin = asr_root.join(format!(".bin.prev-{}", Uuid::new_v4()));
    std::fs::create_dir_all(asr_root)?;

    let had_old = target_bin.exists();
    if had_old && let Err(e) = std::fs::rename(&target_bin, &prev_bin) {
        return Err(StorageError::InvalidAsrBundle(format!(
            "备份现有 bin 目录失败，已中止替换：{e}"
        )));
    }

    let rename_res = std::fs::rename(&prepared.bin_dir, &target_bin);
    if let Err(e) = rename_res {
        if had_old {
            let _ = std::fs::rename(&prev_bin, &target_bin);
        }
        return Err(StorageError::InvalidAsrBundle(format!(
            "替换 bin 目录失败，已恢复原目录：{e}"
        )));
    }

    // Verify the new directory's exe is readable & non-empty before committing.
    let new_exe = target_bin.join(&prepared.exe_file_name);
    let exe_ok = new_exe.is_file()
        && std::fs::metadata(&new_exe)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
    if !exe_ok {
        let _ = std::fs::remove_dir_all(&target_bin);
        if had_old {
            let _ = std::fs::rename(&prev_bin, &target_bin);
        }
        return Err(StorageError::InvalidAsrBundle(
            "新 bin 目录校验失败，已回滚原目录".to_owned(),
        ));
    }

    prepared.consumed = true;
    if had_old {
        let _ = std::fs::remove_dir_all(&prev_bin);
    }
    let _ = std::fs::remove_dir_all(&prepared.staging_root);
    Ok(new_exe)
}

fn is_safe_model_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.')
}

/// Verifies model bytes, SHA-256 and GGML magic before atomically replacing the installed model.
/// On any failure the previous model file remains byte-for-byte intact and temp files are removed.
pub fn install_verified_whisper_model(
    downloaded_model_file: &Path,
    asr_root: &Path,
    model_file_name: &str,
    expected_sha256: Option<&str>,
    expected_bytes: Option<u64>,
    limits: &AsrBundleLimits,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<PathBuf> {
    if !is_safe_model_filename(model_file_name) {
        return Err(StorageError::InvalidAsrBundle(
            "模型文件名不合法".to_owned(),
        ));
    }
    check_cancel(cancel_flag.as_ref())?;
    let meta = std::fs::metadata(downloaded_model_file)?;
    if meta.len() < 8 || meta.len() > limits.max_model_bytes {
        return Err(StorageError::InvalidAsrBundle(format!(
            "模型文件大小超出范围（{}）",
            meta.len()
        )));
    }
    if let Some(eb) = expected_bytes
        && meta.len() != eb
    {
        return Err(StorageError::InvalidAsrBundle(format!(
            "模型字节数不符（期望 {eb}，实际 {}）",
            meta.len()
        )));
    }

    {
        let mut f = File::open(downloaded_model_file)?;
        let mut magic = [0u8; 4];
        f.read_exact(&mut magic)
            .map_err(|_| StorageError::InvalidAsrBundle("无法读取模型文件头魔数".to_owned()))?;
        if &magic != GGML_FILE_MAGIC {
            return Err(StorageError::InvalidAsrBundle(
                "模型文件缺少有效的 GGML 魔数（可能下载到了网页或损坏文件）".to_owned(),
            ));
        }
    }

    let actual_sha = sha256_file(downloaded_model_file, &cancel_flag)?;
    if let Some(exp) = expected_sha256
        && !actual_sha.eq_ignore_ascii_case(exp)
    {
        return Err(StorageError::InvalidAsrBundle(format!(
            "模型 SHA-256 校验失败（期望 {exp}，实际 {actual_sha}）"
        )));
    }
    if is_cancelled(&cancel_flag) {
        return Err(StorageError::Cancelled);
    }

    let models_dir = asr_root.join("models");
    std::fs::create_dir_all(&models_dir)?;
    let target_model = models_dir.join(model_file_name);
    let tmp_model = models_dir.join(format!(".model-{}.tmp", Uuid::new_v4()));
    let tmp_guard = TempPathGuard::file(tmp_model.clone());

    {
        let mut src = File::open(downloaded_model_file)?;
        let mut dst = File::create(&tmp_model)?;
        let copied = std::io::copy(&mut src, &mut dst)?;
        dst.flush()?;
        drop(dst);
        if copied != meta.len() {
            return Err(StorageError::InvalidAsrBundle(
                "写入模型临时文件字节不一致".to_owned(),
            ));
        }
    }

    let prev_model = models_dir.join(format!(".model.prev-{}", Uuid::new_v4()));
    let had_old = target_model.exists();
    if had_old {
        std::fs::rename(&target_model, &prev_model).map_err(|e| {
            StorageError::InvalidAsrBundle(format!("备份旧模型失败，已中止替换：{e}"))
        })?;
    }

    if let Err(e) = std::fs::rename(&tmp_model, &target_model) {
        if had_old {
            let _ = std::fs::rename(&prev_model, &target_model);
        }
        return Err(StorageError::InvalidAsrBundle(format!(
            "原子替换模型失败，已恢复原模型：{e}"
        )));
    }

    let final_ok = std::fs::metadata(&target_model)
        .map(|m| m.len() == meta.len())
        .unwrap_or(false);
    if !final_ok {
        let _ = std::fs::remove_file(&target_model);
        if had_old {
            let _ = std::fs::rename(&prev_model, &target_model);
        }
        return Err(StorageError::InvalidAsrBundle(
            "新模型落盘后校验大小不符，已回滚".to_owned(),
        ));
    }

    tmp_guard.disarm();
    if had_old {
        let _ = std::fs::remove_file(&prev_model);
    }
    Ok(target_model)
}

/// Probes a bounded list of candidate `whisper-cli` binaries (e.g. Homebrew stable symlink paths
/// `/opt/homebrew/bin/whisper-cli` and `/usr/local/bin/whisper-cli`), following symlinks when
/// checking file type/permissions while returning the **original stable candidate path** on hit.
///
/// Each candidate is verified to be an executable regular file (post-symlink) whose `--help`
/// invocation exits with code 0 within `probe_timeout`. Hanging or cancelled children are killed
/// and reaped before returning.
pub fn probe_whisper_cli_candidates(
    candidates: &[PathBuf],
    probe_timeout: Duration,
    cancel_flag: Option<&AtomicBool>,
) -> (Option<PathBuf>, Vec<String>) {
    let mut diagnostics = Vec::new();
    let timeout = if probe_timeout.is_zero() {
        Duration::from_millis(50)
    } else {
        probe_timeout
    };

    for candidate in candidates {
        if cancel_flag.is_some_and(|c| c.load(Ordering::SeqCst)) {
            diagnostics.push("已取消检测".to_owned());
            return (None, diagnostics);
        }

        let meta = match std::fs::metadata(candidate) {
            Ok(m) => m,
            Err(e) => {
                diagnostics.push(format!("{}：不存在或不可访问（{e}）", candidate.display()));
                continue;
            }
        };
        if !meta.is_file() {
            diagnostics.push(format!("{}：不是普通可执行文件", candidate.display()));
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                diagnostics.push(format!("{}：缺少可执行权限", candidate.display()));
                continue;
            }
        }

        let mut child = match Command::new(candidate)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                diagnostics.push(format!("{}：无法启动进程（{e}）", candidate.display()));
                continue;
            }
        };

        let deadline = Instant::now() + timeout;
        loop {
            if cancel_flag.is_some_and(|c| c.load(Ordering::SeqCst)) {
                let _ = child.kill();
                let _ = child.wait();
                diagnostics.push(format!("{}：检测已取消", candidate.display()));
                return (None, diagnostics);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        diagnostics.push(format!(
                            "{}：探测通过（--help 退出码 0）",
                            candidate.display()
                        ));
                        return (Some(candidate.clone()), diagnostics);
                    }
                    diagnostics.push(format!(
                        "{}：--help 返回非零状态（{status}）",
                        candidate.display()
                    ));
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        diagnostics.push(format!(
                            "{}：--help 探测超时（>{}ms）已终止",
                            candidate.display(),
                            timeout.as_millis()
                        ));
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    diagnostics.push(format!("{}：等待进程失败（{e}）", candidate.display()));
                    break;
                }
            }
        }
    }

    (None, diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_model_tiers_constants_are_pinned_and_consistent() {
        let limits = AsrBundleLimits::default();
        let expected_suffix_prefix = format!("/resolve/{WHISPER_HF_COMMIT}/");
        let mut seen_names = std::collections::HashSet::new();
        let mut seen_shas = std::collections::HashSet::new();

        for tier in WhisperModelTier::ALL {
            let fname = tier.model_file_name();
            let url = tier.model_url();
            let sha = tier.model_sha256();
            let bytes = tier.model_bytes();

            assert!(
                url.ends_with(&format!("{expected_suffix_prefix}{fname}")),
                "tier {:?} URL must pin immutable HF commit: {url}",
                tier
            );
            assert_eq!(sha.len(), 64, "tier {:?} sha256 length must be 64", tier);
            assert!(
                sha.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "tier {:?} sha256 must be lowercase hex",
                tier
            );
            assert!(
                sha.bytes().any(|b| b != b'0'),
                "tier {:?} sha256 must not be placeholder zeros",
                tier
            );
            assert!(bytes > 8 && bytes <= limits.max_model_bytes);
            assert!(seen_names.insert(fname));
            assert!(seen_shas.insert(sha));
        }

        // Base tier must match legacy WHISPER_MODEL_* constants verbatim.
        assert_eq!(WhisperModelTier::default(), WhisperModelTier::Base);
        assert_eq!(WhisperModelTier::Base.model_url(), WHISPER_MODEL_URL);
        assert_eq!(
            WhisperModelTier::Base.model_file_name(),
            WHISPER_MODEL_FILENAME
        );
        assert_eq!(WhisperModelTier::Base.model_sha256(), WHISPER_MODEL_SHA256);
        assert_eq!(WhisperModelTier::Base.model_bytes(), WHISPER_MODEL_BYTES);
        assert_eq!(WhisperModelTier::Tiny.model_bytes(), 77_704_715);
        assert_eq!(WhisperModelTier::Small.model_bytes(), 487_614_201);

        assert_eq!(
            WhisperModelTier::infer_from_model_path(Some(Path::new("/a/ggml-tiny.en.bin"))),
            WhisperModelTier::Tiny
        );
        assert_eq!(
            WhisperModelTier::infer_from_model_path(Some(Path::new("/a/ggml-small.en.bin"))),
            WhisperModelTier::Small
        );
        assert_eq!(
            WhisperModelTier::infer_from_model_path(Some(Path::new("/a/custom.bin"))),
            WhisperModelTier::Base
        );
        assert_eq!(
            WhisperModelTier::infer_from_model_path(None),
            WhisperModelTier::Base
        );
    }

    #[test]
    fn safe_archive_name_rejects_traversal_and_absolute_paths() {
        assert!(safe_archive_name("Release/whisper-cli.exe"));
        assert!(safe_archive_name("whisper-bin/whisper-cli"));
        assert!(!safe_archive_name("../evil.dll"));
        assert!(!safe_archive_name("a/../../evil.dll"));
        assert!(!safe_archive_name("/abs/path.dll"));
        assert!(!safe_archive_name("C:/evil.dll"));
        assert!(!safe_archive_name("a\\b.dll"));
        assert!(!safe_archive_name(""));
    }

    #[test]
    fn format_detection_from_url_handles_query_strings() {
        assert_eq!(
            AsrBundleFormat::for_url("https://example.com/a.zip"),
            AsrBundleFormat::Zip
        );
        assert_eq!(
            AsrBundleFormat::for_url("https://example.com/a.tar.gz?token=1"),
            AsrBundleFormat::TarGz
        );
        assert_eq!(
            AsrBundleFormat::for_url("https://example.com/a.tgz"),
            AsrBundleFormat::TarGz
        );
    }
}
