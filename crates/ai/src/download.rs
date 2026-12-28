//! Streaming HTTP file download with SHA-256 hashing, byte budget, progress callback, and cancellation.
//!
//! Lives in `english-ai` so UI crates (`english-app`) never depend on `reqwest` directly. Partial
//! files are always removed when the download fails, is cancelled, or exceeds `max_bytes`.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt as _;

use crate::error::{AiError, Result};

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub dest_path: PathBuf,
    pub max_bytes: u64,
    pub timeout_secs: u64,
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
    let result = download_inner(req, on_progress).await;
    if result.is_err() {
        // Partial file cleanup: never leave a truncated .tmp that could be mistaken for complete.
        let _ = tokio::fs::remove_file(&dest).await;
    }
    result
}

async fn download_inner<F>(req: DownloadRequest, on_progress: F) -> Result<DownloadOutcome>
where
    F: Fn(u64, Option<u64>) + Send + 'static,
{
    let trimmed_url = req.url.trim();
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

    if let Some(parent) = req.dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| AiError::Io(format!("failed to create download dir: {e}")))?;
    }

    let timeout_secs = req.timeout_secs.max(1);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("Engez-English-Studio")
        .build()
        .map_err(|e| AiError::Network(e.to_string()))?;

    let mut resp = client
        .get(trimmed_url)
        .send()
        .await
        .map_err(|e| map_reqwest_error(e, timeout_secs))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(AiError::HttpStatus {
            status: status.as_u16(),
            body: "download endpoint returned non-success status".to_owned(),
        });
    }

    let total = resp.content_length();
    if let Some(t) = total
        && t > req.max_bytes
    {
        return Err(AiError::InvalidInput(format!(
            "下载文件大小 {t} 字节超过允许上限 {} 字节",
            req.max_bytes
        )));
    }

    let mut file = tokio::fs::File::create(&req.dest_path)
        .await
        .map_err(|e| AiError::Io(format!("failed to create temp download file: {e}")))?;

    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut last_notified: u64 = 0;

    loop {
        if is_cancelled(&req.cancel_flag) {
            return Err(AiError::Cancelled);
        }
        let next = resp
            .chunk()
            .await
            .map_err(|e| map_reqwest_error(e, timeout_secs))?;
        let Some(chunk) = next else { break };

        if is_cancelled(&req.cancel_flag) {
            return Err(AiError::Cancelled);
        }
        let new_written = written.saturating_add(chunk.len() as u64);
        if new_written > req.max_bytes {
            return Err(AiError::InvalidInput(format!(
                "下载字节数超过允许上限 {} 字节（无 Content-Length 或超限传输已中止）",
                req.max_bytes
            )));
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| AiError::Io(format!("failed to write download chunk: {e}")))?;
        written = new_written;

        if last_notified == 0
            || written.saturating_sub(last_notified) >= 512 * 1024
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

fn is_cancelled(flag: &Option<Arc<AtomicBool>>) -> bool {
    flag.as_ref().is_some_and(|f| f.load(Ordering::SeqCst))
}

fn map_reqwest_error(err: reqwest::Error, timeout_secs: u64) -> AiError {
    if err.is_timeout() {
        AiError::Timeout { timeout_secs }
    } else {
        AiError::Network(err.to_string())
    }
}
