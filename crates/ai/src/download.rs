//! Streaming HTTP file download with SHA-256 hashing, byte budget, progress callback, cancellation,
//! automatic retry with `Range` resume, and stall detection.
//!
//! Lives in `english-ai` so UI crates (`english-app`) never depend on `reqwest` directly.
//!
//! Network policy:
//! - No whole-body total timeout (a large model/archive download must be allowed to take as long
//!   as it needs). Instead every attempt uses a 15s connect timeout and a per-read stall timeout
//!   (30s by default; configurable through `DownloadRequest::stall_timeout_secs`). The stall
//!   timeout resets whenever bytes arrive, so only a hung connection is aborted.
//! - Transient failures (429/5xx/timeout/network) are retried up to 2 times with backoff
//!   (500ms → 1.5s, jittered). On retry the already-downloaded partial file is resumed with a
//!   `Range: bytes=<len>-` request; if the server ignores `Range` (200) or returns an invalid
//!   range the download restarts from zero instead of failing.
//! - The partial file at `dest_path` is removed when the download is cancelled, exceeds
//!   `max_bytes`, or ultimately fails after retries; it is kept between attempts so a slow/flaky
//!   connection can resume instead of throwing progress away.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::error::{AiError, Result};

/// Connect timeout for each download attempt.
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default per-read stall timeout (reset on every received chunk).
const DEFAULT_STALL_TIMEOUT_SECS: u64 = 30;
/// Total attempts (1 initial + 2 retries) for retryable failures.
const MAX_DOWNLOAD_ATTEMPTS: usize = 3;
const RETRY_BASE_MS: u64 = 500;
const RETRY_MAX_MS: u64 = 1_500;
const PROGRESS_STEP_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub dest_path: PathBuf,
    pub max_bytes: u64,
    /// Per-read stall timeout in seconds; `None` uses the 30s default. This is NOT a total
    /// download deadline — it only aborts a connection that stops delivering bytes.
    pub stall_timeout_secs: Option<u64>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub bytes_written: u64,
    pub sha256_hex: String,
}

pub async fn download_to_file_with_progress<F>(
    req: DownloadRequest,
    on_progress: F,
) -> Result<DownloadOutcome>
where
    F: Fn(u64, Option<u64>) + Send + 'static,
{
    let dest = req.dest_path.clone();

    let trimmed_url = req.url.trim().to_owned();
    if !trimmed_url.starts_with("http://") && !trimmed_url.starts_with("https://") {
        return Err(AiError::InvalidInput(
            "download url must start with http:// or https://".to_owned(),
        ));
    }
    if req.max_bytes == 0 {
        return Err(AiError::InvalidInput(
            "download max_bytes must be positive".to_owned(),
        ));
    }
    if is_cancelled(&req.cancel_flag) {
        return Err(AiError::Cancelled);
    }
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
    {
        return Err(AiError::Io(format!("failed to create download dir: {e}")));
    }
    // A fresh download always starts from zero; stale bytes at the same path are never trusted.
    let _ = tokio::fs::remove_file(&dest).await;

    let stall_timeout = Duration::from_secs(
        req.stall_timeout_secs
            .unwrap_or(DEFAULT_STALL_TIMEOUT_SECS)
            .max(1),
    );
    let client = reqwest::Client::builder()
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(stall_timeout)
        .user_agent("Engez-English-Studio")
        .build()
        .map_err(|e| AiError::Network(e.to_string()))?;

    let mut attempt = 0usize;
    loop {
        if is_cancelled(&req.cancel_flag) {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(AiError::Cancelled);
        }
        match download_attempt(
            &client,
            &trimmed_url,
            &req,
            attempt,
            stall_timeout,
            &on_progress,
        )
        .await
        {
            Ok(outcome) => return Ok(outcome),
            Err(err) => {
                let retryable = err.is_retryable();
                let delay = retry_delay(attempt);
                let can_retry = retryable && attempt + 1 < MAX_DOWNLOAD_ATTEMPTS;
                if !can_retry {
                    // Final failure / cancellation / invalid input: never leave a truncated file.
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(err);
                }
                if !sleep_with_cancel(delay, &req.cancel_flag).await {
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(AiError::Cancelled);
                }
                attempt += 1;
            }
        }
    }
}

async fn download_attempt<F>(
    client: &reqwest::Client,
    url: &str,
    req: &DownloadRequest,
    attempt: usize,
    stall_timeout: Duration,
    on_progress: &F,
) -> Result<DownloadOutcome>
where
    F: Fn(u64, Option<u64>) + Send + 'static,
{
    if is_cancelled(&req.cancel_flag) {
        return Err(AiError::Cancelled);
    }
    let dest = &req.dest_path;
    // Resume only on retries from an existing partial file; the first attempt always starts fresh.
    let existing = if attempt > 0 {
        tokio::fs::metadata(dest)
            .await
            .map(|m| m.len())
            .unwrap_or(0)
            .min(req.max_bytes)
    } else {
        0
    };
    let want_resume = existing > 0;

    let mut request = client.get(url);
    if want_resume {
        request = request.header(reqwest::header::RANGE, format!("bytes={existing}-"));
    }
    let mut resp = request
        .send()
        .await
        .map_err(|e| map_error(e, stall_timeout.as_secs()))?;

    let status = resp.status();
    let mut resume_offset = existing;
    let total: Option<u64>;

    if want_resume && status == reqwest::StatusCode::PARTIAL_CONTENT {
        let content_range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let Some((start, full_total)) = content_range.as_deref().and_then(parse_content_range)
        else {
            // Invalid/unparsable 206: drop the partial file so the next attempt restarts cleanly.
            let _ = tokio::fs::remove_file(dest).await;
            return Err(AiError::Network(
                "download server returned 206 without a valid Content-Range".to_owned(),
            ));
        };
        if start != existing {
            let _ = tokio::fs::remove_file(dest).await;
            return Err(AiError::Network(format!(
                "download resumed at wrong offset (wanted {existing}, got {start})"
            )));
        }
        if full_total.is_some_and(|t| t > req.max_bytes) {
            return Err(AiError::InvalidInput(format!(
                "下载文件大小 {} 字节超过允许上限 {} 字节",
                full_total.unwrap_or(0),
                req.max_bytes
            )));
        }
        total = full_total.or_else(|| {
            resp.content_length()
                .map(|remaining| existing.saturating_add(remaining))
        });
    } else if want_resume && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        // Local partial is stale/unacceptable to the server: restart from zero on next attempt.
        let _ = tokio::fs::remove_file(dest).await;
        return Err(AiError::Network(
            "download server rejected Range resume; restarting from zero".to_owned(),
        ));
    } else if status == reqwest::StatusCode::OK || (want_resume && status.is_success()) {
        // Server ignored `Range` (or answered a resume with a full 200): restart from zero.
        resume_offset = 0;
        total = resp.content_length();
    } else if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(AiError::HttpStatus {
            status: status.as_u16(),
            body: crate::client::truncate_body(&body),
        });
    } else {
        // Unexpected success status on a fresh request (e.g. 204): treat as empty body.
        resume_offset = 0;
        total = resp.content_length();
    }

    if let Some(t) = total
        && t > req.max_bytes
    {
        return Err(AiError::InvalidInput(format!(
            "下载文件大小 {t} 字节超过允许上限 {} 字节",
            req.max_bytes
        )));
    }

    let mut hasher = if resume_offset > 0 {
        hash_existing_prefix(dest, resume_offset).await?
    } else {
        Sha256::new()
    };
    let mut file = if resume_offset > 0 {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(dest)
            .await
            .map_err(|e| AiError::Io(format!("failed to open partial download file: {e}")))?
    } else {
        tokio::fs::File::create(dest)
            .await
            .map_err(|e| AiError::Io(format!("failed to create temp download file: {e}")))?
    };

    let mut written: u64 = resume_offset;
    let mut last_notified: u64 = resume_offset;
    if resume_offset > 0 {
        on_progress(written, total);
    }

    loop {
        if is_cancelled(&req.cancel_flag) {
            let _ = file.flush().await;
            return Err(AiError::Cancelled);
        }
        let next = match resp.chunk().await {
            Ok(next) => next,
            Err(e) => {
                // Flush what we have so the next attempt can resume from the last good byte.
                let _ = file.flush().await;
                return Err(map_error(e, stall_timeout.as_secs()));
            }
        };
        let Some(chunk) = next else { break };

        if is_cancelled(&req.cancel_flag) {
            let _ = file.flush().await;
            return Err(AiError::Cancelled);
        }
        let new_written = written.saturating_add(chunk.len() as u64);
        if new_written > req.max_bytes {
            let _ = file.flush().await;
            return Err(AiError::InvalidInput(format!(
                "下载字节数超过允许上限 {} 字节（无 Content-Length 或超限传输已中止）",
                req.max_bytes
            )));
        }
        hasher.update(&chunk);
        if let Err(e) = file.write_all(&chunk).await {
            let _ = file.flush().await;
            return Err(AiError::Io(format!("failed to write download chunk: {e}")));
        }
        written = new_written;

        if last_notified == 0
            || written.saturating_sub(last_notified) >= PROGRESS_STEP_BYTES
            || total.is_some_and(|t| written >= t)
        {
            last_notified = written;
            on_progress(written, total);
        }
    }

    file.flush()
        .await
        .map_err(|e| AiError::Io(format!("failed to flush download file: {e}")))?;
    drop(file);

    if is_cancelled(&req.cancel_flag) {
        return Err(AiError::Cancelled);
    }
    on_progress(written, total);

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(DownloadOutcome {
        bytes_written: written,
        sha256_hex: hex,
    })
}

/// Parses `Content-Range: bytes <start>-<end>/<total|*>` into `(start, Some(total))`.
fn parse_content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes")?.trim_start();
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_part, _end_part) = range_part.split_once('-')?;
    let start = start_part.trim().parse::<u64>().ok()?;
    let total = match total_part.trim() {
        "*" => None,
        t => Some(t.parse::<u64>().ok()?),
    };
    Some((start, total))
}

async fn hash_existing_prefix(path: &Path, len: u64) -> Result<Sha256> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| AiError::Io(format!("failed to open partial download file: {e}")))?;
    let mut hasher = Sha256::new();
    let mut remaining = len;
    let mut buf = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = file
            .read(&mut buf[..want])
            .await
            .map_err(|e| AiError::Io(format!("failed to read partial download file: {e}")))?;
        if n == 0 {
            return Err(AiError::Io(
                "partial download file shorter than expected".to_owned(),
            ));
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(hasher)
}

fn retry_delay(attempt: usize) -> Duration {
    let base_ms = if attempt == 0 {
        RETRY_BASE_MS
    } else {
        RETRY_MAX_MS
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let percent = 80 + u64::from(nanos % 41);
    Duration::from_millis((base_ms * percent / 100).max(50))
}

async fn sleep_with_cancel(delay: Duration, cancel: &Option<Arc<AtomicBool>>) -> bool {
    if cancel.is_none() {
        tokio::time::sleep(delay).await;
        return true;
    }
    let deadline = Instant::now() + delay;
    loop {
        if is_cancelled(cancel) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        tokio::time::sleep((deadline - now).min(Duration::from_millis(50))).await;
    }
}

fn is_cancelled(flag: &Option<Arc<AtomicBool>>) -> bool {
    flag.as_ref().is_some_and(|f| f.load(Ordering::SeqCst))
}

fn map_error(err: reqwest::Error, stall_timeout_secs: u64) -> AiError {
    if err.is_timeout() {
        AiError::Timeout {
            timeout_secs: stall_timeout_secs,
        }
    } else {
        AiError::Network(err.without_url().to_string())
    }
}
