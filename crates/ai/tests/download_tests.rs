use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type ProgressLog = Arc<Mutex<Vec<(u64, Option<u64>)>>>;
use std::time::Duration;

use english_ai::{AiError, DownloadRequest, download_to_file_with_progress};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn accept_and_read_headers(listener: &TcpListener) -> Option<TcpStream> {
    let (mut socket, _) = listener.accept().await.ok()?;
    let mut buf = [0u8; 2048];
    let _ = socket.read(&mut buf).await.ok()?;
    Some(socket)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[tokio::test]
async fn streaming_download_hashes_bytes_and_reports_progress() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let mut payload = Vec::with_capacity(3 * 1024 * 1024);
    for i in 0..(3 * 1024 * 1024) {
        payload.push(((i * 31) % 251) as u8);
    }
    let expected_sha = sha256_hex(&payload);

    let server = tokio::spawn(async move {
        if let Some(mut socket) = accept_and_read_headers(&listener).await {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            for chunk in payload.chunks(64 * 1024) {
                if socket.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let _ = socket.flush().await;
        }
    });

    let dir = tempdir().unwrap();
    let dest = dir.path().join("dl.zip");
    let progress: ProgressLog = Arc::new(Mutex::new(Vec::new()));
    let progress_bg = Arc::clone(&progress);

    let out = download_to_file_with_progress(
        DownloadRequest {
            url: format!("http://{addr}/ecdict.zip"),
            dest_path: dest.clone(),
            max_bytes: 10 * 1024 * 1024,
            timeout_secs: 10,
            cancel_flag: None,
        },
        move |done, total| {
            progress_bg.lock().unwrap().push((done, total));
        },
    )
    .await
    .unwrap();

    server.await.unwrap();
    assert_eq!(out.bytes_written, 3 * 1024 * 1024);
    assert_eq!(out.sha256_hex, expected_sha);
    assert_eq!(std::fs::read(&dest).unwrap().len(), 3 * 1024 * 1024);
    let p = progress.lock().unwrap();
    assert!(
        p.len() >= 2,
        "expected multiple progress callbacks, got {}",
        p.len()
    );
    assert!(p.last().unwrap().0 == 3 * 1024 * 1024);
}

#[tokio::test]
async fn cancel_from_progress_callback_removes_partial_file_immediately() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        if let Some(mut socket) = accept_and_read_headers(&listener).await {
            let header = "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: 10485760\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(header.as_bytes()).await;
            let first = vec![7u8; 64 * 1024];
            let _ = socket.write_all(&first).await;
            // Hold connection open without sending more; client must cancel promptly.
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });

    let dir = tempdir().unwrap();
    let dest = dir.path().join("partial.zip");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);

    let start = std::time::Instant::now();
    let err = tokio::time::timeout(
        Duration::from_secs(3),
        download_to_file_with_progress(
            DownloadRequest {
                url: format!("http://{addr}/slow.zip"),
                dest_path: dest.clone(),
                max_bytes: 50 * 1024 * 1024,
                timeout_secs: 30,
                cancel_flag: Some(cancel_bg),
            },
            move |_, _| {
                // User cancels as soon as download starts arriving.
                cancel.store(true, Ordering::SeqCst);
            },
        ),
    )
    .await
    .expect("cancellation must interrupt download immediately")
    .unwrap_err();

    assert!(matches!(err, AiError::Cancelled));
    assert!(!err.is_retryable());
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(
        !dest.exists(),
        "partial download file must be removed on cancel"
    );
    server.abort();
}

#[tokio::test]
async fn oversize_content_length_and_streamed_cap_abort_cleanly() {
    // 1) Content-Length exceeds max_bytes -> rejected before creating file body.
    let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a1 = l1.local_addr().unwrap();
    tokio::spawn(async move {
        if let Some(mut socket) = accept_and_read_headers(&l1).await {
            let header = "HTTP/1.1 200 OK\r\nContent-Length: 50000000\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(header.as_bytes()).await;
        }
    });
    let dir = tempdir().unwrap();
    let dest1 = dir.path().join("cap1.zip");
    let err1 = download_to_file_with_progress(
        DownloadRequest {
            url: format!("http://{a1}/big.zip"),
            dest_path: dest1.clone(),
            max_bytes: 1024,
            timeout_secs: 5,
            cancel_flag: None,
        },
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err1, AiError::InvalidInput(_)));
    assert!(!dest1.exists());

    // 2) Chunked (no Content-Length) stream exceeding max_bytes -> aborted and removed.
    let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a2 = l2.local_addr().unwrap();
    tokio::spawn(async move {
        if let Some(mut socket) = accept_and_read_headers(&l2).await {
            let mut resp =
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    .to_vec();
            for _ in 0..8 {
                let chunk = vec![b'a'; 1024];
                resp.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                resp.extend_from_slice(&chunk);
                resp.extend_from_slice(b"\r\n");
            }
            resp.extend_from_slice(b"0\r\n\r\n");
            let _ = socket.write_all(&resp).await;
        }
    });
    let dest2 = dir.path().join("cap2.zip");
    let err2 = download_to_file_with_progress(
        DownloadRequest {
            url: format!("http://{a2}/stream.zip"),
            dest_path: dest2.clone(),
            max_bytes: 2048,
            timeout_secs: 5,
            cancel_flag: None,
        },
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err2, AiError::InvalidInput(_)));
    assert!(!dest2.exists(), "oversize partial file must be deleted");
}

#[tokio::test]
async fn http_error_status_returns_retryable_error_without_file() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Some(mut socket) = accept_and_read_headers(&listener).await {
            let resp =
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad";
            let _ = socket.write_all(resp).await;
        }
    });
    let dir = tempdir().unwrap();
    let dest = dir.path().join("err.zip");
    let err = download_to_file_with_progress(
        DownloadRequest {
            url: format!("http://{addr}/x.zip"),
            dest_path: dest.clone(),
            max_bytes: 1024,
            timeout_secs: 5,
            cancel_flag: None,
        },
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 502, .. }));
    assert!(err.is_retryable());
    assert!(!dest.exists());
}
