//! Lightweight, bounded, secret-redacting local diagnostic log (`<data_dir>/logs/`).
//!
//! Zero extra crate dependencies: uses `std::fs::File` unbuffered writes to the OS page cache
//! (no `sync_all` fsync on hot paths), size-based rotation with a fixed maximum rotated backup count,
//! a short per-repeat deduplication window, and graceful no-op degradation when the log directory
//! cannot be opened or written. Logging failures never panic or block core app functionality.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppLoggerOptions {
    pub max_file_bytes: u64,
    pub max_rotated_files: usize,
    pub dedup_window_ms: i64,
}

impl Default for AppLoggerOptions {
    fn default() -> Self {
        Self {
            max_file_bytes: 5 * 1024 * 1024,
            max_rotated_files: 3,
            dedup_window_ms: 2_000,
        }
    }
}

struct LoggerInner {
    log_dir: PathBuf,
    path: PathBuf,
    options: AppLoggerOptions,
    file: Option<File>,
    current_bytes: u64,
    last_line_body: Option<String>,
    last_logged_ms: i64,
}

#[derive(Clone)]
pub struct AppLogger {
    inner: Arc<Mutex<LoggerInner>>,
}

impl fmt::Debug for AppLogger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppLogger").finish_non_exhaustive()
    }
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// Masks `sk-...` API keys and `Bearer <token>` credentials while keeping surrounding Chinese/ASCII text intact.
pub fn redact_secrets(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < n {
        let at_boundary = i == 0 || !is_token_char(chars[i - 1]);
        if at_boundary && i + 3 < n && chars[i] == 's' && chars[i + 1] == 'k' && chars[i + 2] == '-'
        {
            let mut j = i + 3;
            while j < n && is_token_char(chars[j]) {
                j += 1;
            }
            if j - (i + 3) >= 8 {
                out.push_str("sk-***REDACTED***");
                i = j;
                continue;
            }
        }
        if at_boundary && i + 7 < n {
            let hdr = &chars[i..i + 7];
            let is_bearer = hdr
                .iter()
                .zip(['b', 'e', 'a', 'r', 'e', 'r', ' '])
                .all(|(a, b)| a.to_ascii_lowercase() == b);
            if is_bearer {
                let mut j = i + 7;
                while j < n && !chars[j].is_whitespace() {
                    j += 1;
                }
                if j > i + 7 {
                    out.push_str("Bearer ***REDACTED***");
                    i = j;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

impl AppLogger {
    /// Opens `<log_dir>/english-studio.log` in append mode. Never panics or returns Err:
    /// if directory creation or open fails, returns a functional no-op logger.
    pub fn new(log_dir: PathBuf, options: AppLoggerOptions) -> Self {
        let path = log_dir.join("english-studio.log");
        let opened = (|| -> std::io::Result<(File, u64)> {
            std::fs::create_dir_all(&log_dir)?;
            let f = OpenOptions::new().create(true).append(true).open(&path)?;
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            Ok((f, len))
        })();
        let (file, current_bytes) = match opened {
            Ok((f, len)) => (Some(f), len),
            Err(_) => (None, 0),
        };
        Self {
            inner: Arc::new(Mutex::new(LoggerInner {
                log_dir,
                path,
                options,
                file,
                current_bytes,
                last_line_body: None,
                last_logged_ms: 0,
            })),
        }
    }

    pub fn open_default(log_dir: PathBuf) -> Self {
        Self::new(log_dir, AppLoggerOptions::default())
    }

    pub fn path(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.path.clone())
            .unwrap_or_else(|_| PathBuf::from("english-studio.log"))
    }

    pub fn log_dir(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.log_dir.clone())
            .unwrap_or_default()
    }

    pub fn info(&self, message: &str) {
        self.write_level("INFO", message);
    }

    pub fn warn(&self, message: &str) {
        self.write_level("WARN", message);
    }

    pub fn error(&self, message: &str) {
        self.write_level("ERROR", message);
    }

    fn write_level(&self, level: &str, message: &str) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.write_at_ms(level, message, now_ms);
    }

    fn write_at_ms(&self, level: &str, message: &str, now_ms: i64) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        let flat: String = message
            .chars()
            .take(1_500)
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let clean = redact_secrets(&flat);
        let body_key = format!("[{level}] {clean}");
        if g.last_line_body.as_deref() == Some(body_key.as_str())
            && g.options.dedup_window_ms > 0
            && now_ms.saturating_sub(g.last_logged_ms) >= 0
            && now_ms.saturating_sub(g.last_logged_ms) < g.options.dedup_window_ms
        {
            return;
        }

        if g.file.is_none() {
            // Degraded no-op mode: still record dedup bookkeeping so behavior is consistent if not reopenable.
            g.last_line_body = Some(body_key);
            g.last_logged_ms = now_ms;
            return;
        }

        let line = format!(
            "[{}] [{level}] {clean}\n",
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now_ms)
                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
                .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned())
        );
        let line_bytes = line.len() as u64;

        if g.current_bytes > 0
            && g.current_bytes.saturating_add(line_bytes) > g.options.max_file_bytes
        {
            rotate_locked(&mut g);
        }

        if let Some(f) = g.file.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                g.current_bytes = g.current_bytes.saturating_add(line_bytes);
            } else {
                // Disable broken file handle silently; subsequent lines become no-ops.
                g.file = None;
                g.current_bytes = 0;
            }
        }
        g.last_line_body = Some(body_key);
        g.last_logged_ms = now_ms;
    }
}

fn rotated_path(log_dir: &Path, base_name: &str, idx: usize) -> PathBuf {
    log_dir.join(format!("{base_name}.{idx}"))
}

fn rotate_locked(g: &mut LoggerInner) {
    g.file = None;
    let base_name = g
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "english-studio.log".to_owned());

    if g.options.max_rotated_files == 0 {
        let _ = std::fs::remove_file(&g.path);
        if let Ok(f) = OpenOptions::new().create(true).append(true).open(&g.path) {
            g.file = Some(f);
            g.current_bytes = 0;
        }
        return;
    }

    // Delete oldest, then shift .(N-1)->.N ... .1->.2, then active -> .1.
    let oldest = rotated_path(&g.log_dir, &base_name, g.options.max_rotated_files);
    let _ = std::fs::remove_file(&oldest);
    for idx in (1..g.options.max_rotated_files).rev() {
        let src = rotated_path(&g.log_dir, &base_name, idx);
        let dst = rotated_path(&g.log_dir, &base_name, idx + 1);
        if src.exists() {
            let _ = std::fs::rename(&src, &dst);
        }
    }
    let first = rotated_path(&g.log_dir, &base_name, 1);
    if g.path.exists() {
        let _ = std::fs::rename(&g.path, &first);
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&g.path) {
        g.file = Some(f);
        g.current_bytes = 0;
    }
}

/// Writes a standalone, non-overwriting (`create_new`) panic report file into `log_dir`
/// with secret redaction applied. Returns the created path on success.
pub fn write_panic_log_to(log_dir: &Path, content: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(log_dir)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S").to_string();
    let clean = redact_secrets(content);
    for attempt in 0..100u32 {
        let name = format!(
            "panic-{stamp}-{}-{}.log",
            nanos + u128::from(attempt),
            attempt
        );
        let path = log_dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(clean.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "unable to allocate unique panic log filename",
    ))
}

/// Pure testable body of the panic hook: records panic diagnostics to `<data_dir>/logs/`.
pub fn handle_panic_event(
    log_dir: &Path,
    payload: &str,
    location: Option<&str>,
    thread_name: Option<&str>,
) -> Option<PathBuf> {
    let content = format!(
        "English Studio panic report (version {})\nThread: {}\nLocation: {}\nPanic: {}\n",
        env!("CARGO_PKG_VERSION"),
        thread_name.unwrap_or("<unnamed>"),
        location.unwrap_or("<unknown>"),
        payload
    );
    write_panic_log_to(log_dir, &content).ok()
}

/// Installs a process-wide panic hook that writes a `panic-*.log` file and then invokes the previous default hook.
pub fn install_panic_hook(log_dir: PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "non-string panic payload"
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let tname = std::thread::current().name().map(str::to_owned);
        handle_panic_event(&log_dir, payload, loc.as_deref(), tname.as_deref());
        default_hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn rotation_keeps_bounded_file_count_and_sizes() {
        let dir = tempdir().unwrap();
        let opts = AppLoggerOptions {
            max_file_bytes: 500,
            max_rotated_files: 3,
            dedup_window_ms: 0,
        };
        let logger = AppLogger::new(dir.path().join("logs"), opts);
        for i in 0..120 {
            logger.write_at_ms(
                "INFO",
                &format!("event {i:04} payload {} {}", "x".repeat(30), i),
                i64::from(i) * 10_000,
            );
        }
        let files: Vec<_> = std::fs::read_dir(dir.path().join("logs"))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(
            files.len() <= 4,
            "at most active + 3 rotated files, got {files:?}"
        );
        assert!(dir.path().join("logs/english-studio.log").is_file());
        for i in 1..=3 {
            let p = dir.path().join(format!("logs/english-studio.log.{i}"));
            assert!(p.is_file(), "expected rotated backup {p:?}");
        }
        assert!(!dir.path().join("logs/english-studio.log.4").exists());
        for f in files {
            let sz = std::fs::metadata(f.path()).unwrap().len();
            assert!(sz <= 700, "rotated file size bounded (got {sz})");
        }
    }

    #[test]
    fn redaction_masks_api_keys_and_bearer_tokens_and_dedupes_within_window() {
        assert_eq!(
            redact_secrets("配置 key=sk-abcdefghijklmnopqrstuv 完成"),
            "配置 key=sk-***REDACTED*** 完成"
        );
        assert_eq!(
            redact_secrets("auth: Bearer secret-token-12345 ok"),
            "auth: Bearer ***REDACTED*** ok"
        );
        assert_eq!(
            redact_secrets("task-list desk-lamp task-master"),
            "task-list desk-lamp task-master"
        );

        let dir = tempdir().unwrap();
        let opts = AppLoggerOptions {
            max_file_bytes: 100_000,
            max_rotated_files: 3,
            dedup_window_ms: 2_000,
        };
        let logger = AppLogger::new(dir.path().to_path_buf(), opts);
        let msg = "失败 sk-abcdefghijklmn123456 与 Bearer tokensecret987";
        logger.write_at_ms("ERROR", msg, 10_000);
        logger.write_at_ms("ERROR", msg, 10_100);
        logger.write_at_ms("ERROR", msg, 12_500); // beyond 2000ms window -> written again

        let text = std::fs::read_to_string(dir.path().join("english-studio.log")).unwrap();
        assert_eq!(
            text.lines().count(),
            2,
            "identical message inside 2s deduped once, emitted again after window"
        );
        assert!(!text.contains("abcdefghijklmn") && !text.contains("tokensecret987"));
        assert!(text.contains("sk-***REDACTED***") && text.contains("Bearer ***REDACTED***"));
    }

    #[test]
    fn unwritable_log_directory_degrades_to_noop() {
        let dir = tempdir().unwrap();
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"regular file").unwrap();
        let logger = AppLogger::new(blocker.join("sublogs"), AppLoggerOptions::default());
        logger.info("still fine");
        logger.warn("no panic");
        logger.error("no error");
        assert!(!logger.path().exists());
    }

    #[test]
    fn panic_event_writes_unique_files_with_payload_and_redacts_secrets() {
        let dir = tempdir().unwrap();
        let p1 = handle_panic_event(
            dir.path(),
            "boom panic payload sk-1234567890abcdefgh",
            Some("src/main.rs:10:2"),
            Some("main"),
        )
        .unwrap();
        let p2 = handle_panic_event(dir.path(), "second crash", None, None).unwrap();
        assert_ne!(p1, p2);
        assert!(
            p1.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("panic-")
        );
        let t1 = std::fs::read_to_string(&p1).unwrap();
        assert!(t1.contains("boom panic payload"));
        assert!(
            !t1.contains("1234567890abcdefgh"),
            "secret in panic payload redacted"
        );
        assert!(t1.contains("src/main.rs:10:2"));
        let t2 = std::fs::read_to_string(&p2).unwrap();
        assert!(t2.contains("second crash"));
    }
}
