use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use english_ai::{AiError, DownloadRequest, download_to_file_with_progress};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 37 + 11) % 251) as u8).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

async fn read_head(socket: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let n = match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

struct TestServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    async fn spawn<F, Fut>(handler: F) -> Self
    where
        F: Fn(usize, TcpStream, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_bg = Arc::clone(&requests);
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut socket, _)) = listener.accept().await {
                let Some(head) = read_head(&mut socket).await else {
                    continue;
                };
                let i = idx;
                idx += 1;
                requests_bg.lock().unwrap().push(head.clone());
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    h(i, socket, head).await;
                });
            }
        });
        Self { addr, requests }
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn request(&self, i: usize) -> String {
        self.requests.lock().unwrap()[i].clone()
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

fn request(
    url: String,
    dest: &std::path::Path,
    stall_timeout_secs: Option<u64>,
) -> DownloadRequest {
    DownloadRequest {
        url,
        dest_path: dest.to_path_buf(),
        max_bytes: 10 * 1024 * 1024,
        stall_timeout_secs,
        cancel_flag: None,
    }
}

#[tokio::test]
async fn resumes_partial_download_with_range_after_dropped_connection() {
    let full = payload(256 * 1024);
    let split = 100 * 1024;
    let expected_sha = sha256_hex(&full);
    let full_s = full.clone();
    let server = TestServer::spawn(move |idx, mut socket, _head| {
        let full = full_s.clone();
        async move {
            if idx == 0 {
                // First attempt: announce the full body, send only part, then drop the connection.
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    full.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&full[..split]).await;
                let _ = socket.shutdown().await;
            } else {
                // Retry: honor Range and serve only the remaining bytes.
                let rest = &full[split..];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    split,
                    full.len() - 1,
                    full.len(),
                    rest.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(rest).await;
                let _ = socket.shutdown().await;
            }
        }
    })
    .await;

    let dir = tempdir().unwrap();
    let dest = dir.path().join("resume.bin");
    let out = download_to_file_with_progress(request(server.base(), &dest, None), |_, _| {})
        .await
        .unwrap();
    assert_eq!(out.bytes_written, full.len() as u64);
    assert_eq!(out.sha256_hex, expected_sha);
    assert_eq!(std::fs::read(&dest).unwrap(), full);
    assert_eq!(
        server.count(),
        2,
        "one dropped attempt + one resumed attempt"
    );
    assert!(
        server.request(0).to_ascii_lowercase().contains("get /"),
        "first request should be a plain GET: {}",
        server.request(0)
    );
    assert!(
        !server.request(0).to_ascii_lowercase().contains("range:"),
        "first request must not send Range: {}",
        server.request(0)
    );
    assert!(
        server
            .request(1)
            .to_ascii_lowercase()
            .contains(&format!("range: bytes={split}-")),
        "retry must resume from the partial offset: {}",
        server.request(1)
    );
}

#[tokio::test]
async fn restarts_from_zero_when_server_ignores_range() {
    let full = payload(128 * 1024);
    let split = 48 * 1024;
    let expected_sha = sha256_hex(&full);
    let full_s = full.clone();
    let server = TestServer::spawn(move |idx, mut socket, _head| {
        let full = full_s.clone();
        async move {
            if idx == 0 {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    full.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&full[..split]).await;
                let _ = socket.shutdown().await;
            } else {
                // Ignore Range and send the whole body again with 200.
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    full.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&full).await;
                let _ = socket.shutdown().await;
            }
        }
    })
    .await;

    let dir = tempdir().unwrap();
    let dest = dir.path().join("restart.bin");
    let out = download_to_file_with_progress(request(server.base(), &dest, None), |_, _| {})
        .await
        .unwrap();
    assert_eq!(out.bytes_written, full.len() as u64);
    assert_eq!(out.sha256_hex, expected_sha);
    assert_eq!(std::fs::read(&dest).unwrap(), full);
    assert_eq!(server.count(), 2);
    assert!(
        server.request(1).to_ascii_lowercase().contains("range:"),
        "client should ask for Range first: {}",
        server.request(1)
    );
}

#[tokio::test]
async fn retries_transient_503_then_succeeds() {
    let body = payload(32 * 1024);
    let expected_sha = sha256_hex(&body);
    let body_s = body.clone();
    let server = TestServer::spawn(move |idx, mut socket, _head| {
        let body = body_s.clone();
        async move {
            let resp = if idx == 0 {
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy"
                    .to_vec()
            } else {
                let mut r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                r.extend_from_slice(&body);
                r
            };
            let _ = socket.write_all(&resp).await;
            let _ = socket.shutdown().await;
        }
    })
    .await;

    let dir = tempdir().unwrap();
    let dest = dir.path().join("retry.bin");
    let out = download_to_file_with_progress(request(server.base(), &dest, None), |_, _| {})
        .await
        .unwrap();
    assert_eq!(out.sha256_hex, expected_sha);
    assert_eq!(server.count(), 2);
    assert_eq!(std::fs::read(&dest).unwrap(), body);
}

#[tokio::test]
async fn stalled_read_times_out_and_resumes_from_last_good_byte() {
    let full = payload(64 * 1024);
    let first_chunk = 16 * 1024;
    let expected_sha = sha256_hex(&full);
    let full_s = full.clone();
    let server = TestServer::spawn(move |idx, mut socket, _head| {
        let full = full_s.clone();
        async move {
            if idx == 0 {
                // Stall after the first chunk: the client's 1s stall timeout must abort this attempt.
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    full.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&full[..first_chunk]).await;
                tokio::time::sleep(Duration::from_secs(6)).await;
                let _ = socket.shutdown().await;
            } else {
                let rest = &full[first_chunk..];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    first_chunk,
                    full.len() - 1,
                    full.len(),
                    rest.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(rest).await;
                let _ = socket.shutdown().await;
            }
        }
    })
    .await;

    let dir = tempdir().unwrap();
    let dest = dir.path().join("stall.bin");
    let started = Instant::now();
    let out = download_to_file_with_progress(request(server.base(), &dest, Some(1)), |_, _| {})
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(out.bytes_written, full.len() as u64);
    assert_eq!(out.sha256_hex, expected_sha);
    assert_eq!(std::fs::read(&dest).unwrap(), full);
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(5),
        "stall timeout + backoff + resume should finish in ~1.5-2s, took {elapsed:?}"
    );
    assert_eq!(server.count(), 2);
    assert!(
        server
            .request(1)
            .to_ascii_lowercase()
            .contains(&format!("range: bytes={first_chunk}-")),
        "retry must resume from the flushed partial bytes: {}",
        server.request(1)
    );
}

#[tokio::test]
async fn final_failure_after_retries_removes_partial_file() {
    let full = payload(64 * 1024);
    let first_chunk = 16 * 1024;
    let server = TestServer::spawn(move |idx, mut socket, _head| {
        let full = full.clone();
        async move {
            if idx == 0 {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    full.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&full[..first_chunk]).await;
                let _ = socket.shutdown().await;
            } else {
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy",
                    )
                    .await;
                let _ = socket.shutdown().await;
            }
        }
    })
    .await;

    let dir = tempdir().unwrap();
    let dest = dir.path().join("fail.bin");
    let err = download_to_file_with_progress(request(server.base(), &dest, None), |_, _| {})
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 503, .. }));
    assert!(err.is_retryable());
    assert!(
        !dest.exists(),
        "partial file must be removed after retry exhaustion"
    );
    assert_eq!(server.count(), 3, "1 partial attempt + 2 failed retries");
}
