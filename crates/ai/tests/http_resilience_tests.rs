use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use english_ai::{AiClient, AiConfig, AiError};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
struct Reply {
    status: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    delay: Duration,
    extra_headers: Vec<(&'static str, &'static str)>,
}

impl Reply {
    fn json(status: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
            delay: Duration::ZERO,
            extra_headers: Vec::new(),
        }
    }

    fn ok_chat(content: &str) -> Self {
        let wrapped = serde_json::json!({
            "choices": [{ "message": { "content": content } }]
        });
        Self::json("200 OK", wrapped.to_string())
    }

    fn ok_asr(text: &str) -> Self {
        Self::json("200 OK", serde_json::json!({ "text": text }).to_string())
    }

    fn ok_tts(bytes: &[u8]) -> Self {
        Self {
            status: "200 OK",
            content_type: "audio/mpeg",
            body: bytes.to_vec(),
            delay: Duration::ZERO,
            extra_headers: Vec::new(),
        }
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    fn with_header(mut self, name: &'static str, value: &'static str) -> Self {
        self.extra_headers.push((name, value));
        self
    }
}

async fn read_full_request(socket: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    let mut chunked = false;
    loop {
        let n = match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let headers = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            for line in headers.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim() == "content-length" {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                    if k.trim() == "transfer-encoding" && v.contains("chunked") {
                        chunked = true;
                    }
                }
            }
        }
        if let Some(end) = header_end {
            if chunked {
                if buf[end..].windows(5).any(|w| w == b"0\r\n\r\n") {
                    break;
                }
            } else if buf.len() >= end + content_len {
                break;
            }
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Serves `replies` in order; requests beyond the list keep receiving the last reply.
async fn spawn_sequence_server(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = Arc::clone(&requests);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(raw) = read_full_request(&mut socket).await else {
                continue;
            };
            let idx = {
                let mut reqs = requests_bg.lock().unwrap();
                reqs.push(raw);
                reqs.len() - 1
            };
            let reply = replies
                .get(idx)
                .or_else(|| replies.last())
                .cloned()
                .unwrap_or_else(|| Reply::json("500 Internal Server Error", "no reply"));
            if !reply.delay.is_zero() {
                tokio::time::sleep(reply.delay).await;
            }
            let mut head = format!(
                "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                reply.status,
                reply.content_type,
                reply.body.len()
            );
            for (k, v) in &reply.extra_headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("\r\n");
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&reply.body).await;
            let _ = socket.shutdown().await;
        }
    });
    (format!("http://{addr}"), requests)
}

fn test_client(base_url: String, timeout_secs: u64, whisper_timeout_secs: u64) -> AiClient {
    AiClient::from_config(AiConfig {
        base_url,
        chat_path: "/chat/completions".to_owned(),
        api_key: "sk-test".to_owned(),
        model: "test-model".to_owned(),
        whisper_model: "whisper-1".to_owned(),
        whisper_cpp_bin: None,
        whisper_cpp_model: None,
        timeout_secs,
        whisper_timeout_secs,
    })
    .unwrap()
}

#[tokio::test]
async fn chat_retries_429_and_503_then_succeeds() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::json("429 Too Many Requests", "slow down").with_header("Retry-After", "0"),
        Reply::json("503 Service Unavailable", "busy"),
        Reply::ok_chat("{\"translation\":\"你好\"}"),
    ])
    .await;
    let client = test_client(base, 5, 5);
    let out = client.translate_segment("hello").await.unwrap();
    assert_eq!(out, "你好");
    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 3, "expected 2 retries + 1 success");
    assert!(reqs[0].contains("POST /chat/completions"));
    assert!(reqs[2].contains("POST /chat/completions"));
}

#[tokio::test]
async fn chat_retry_after_header_is_honored() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::json("429 Too Many Requests", "slow down").with_header("Retry-After", "1"),
        Reply::ok_chat("{\"translation\":\"好\"}"),
    ])
    .await;
    let client = test_client(base, 5, 5);
    let started = Instant::now();
    let out = client.translate_segment("ok").await.unwrap();
    let elapsed = started.elapsed();
    assert_eq!(out, "好");
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(
        elapsed >= Duration::from_millis(850),
        "Retry-After: 1 should delay the retry by ~1s (elapsed {elapsed:?})"
    );
}

#[tokio::test]
async fn chat_retry_exhaustion_returns_last_retryable_error_after_three_attempts() {
    let (base, requests) =
        spawn_sequence_server(vec![Reply::json("500 Internal Server Error", "boom")]).await;
    let client = test_client(base, 5, 5);
    let err = client.translate_segment("hi").await.unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 500, .. }));
    assert!(err.is_retryable());
    assert_eq!(requests.lock().unwrap().len(), 3, "1 initial + 2 retries");
}

#[tokio::test]
async fn json_parse_failure_is_retried_once_then_succeeds() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::ok_chat("not valid json"),
        Reply::ok_chat("{\"translation\":\"重试成功\"}"),
    ])
    .await;
    let client = test_client(base, 5, 5);
    let out = client.translate_segment("retry me").await.unwrap();
    assert_eq!(out, "重试成功");
    assert_eq!(requests.lock().unwrap().len(), 2, "one JSON-parse retry");
}

#[tokio::test]
async fn json_parse_failure_twice_returns_non_retryable_error() {
    let (base, requests) = spawn_sequence_server(vec![Reply::ok_chat("not valid json")]).await;
    let client = test_client(base, 5, 5);
    let err = client.translate_segment("bad json").await.unwrap_err();
    assert!(matches!(err, AiError::JsonParse { .. }));
    assert!(!err.is_retryable());
    assert_eq!(
        requests.lock().unwrap().len(),
        2,
        "exactly one JSON-parse retry"
    );
}

#[tokio::test]
async fn tts_retries_transient_503_then_succeeds() {
    let mp3 = b"ID3fake-mp3-payload".to_vec();
    let (base, requests) = spawn_sequence_server(vec![
        Reply::json("503 Service Unavailable", "busy"),
        Reply::ok_tts(&mp3),
    ])
    .await;
    let client = test_client(base, 5, 5);
    let out = client
        .synthesize_speech_openai("Good morning.", None, None, 1.0)
        .await
        .unwrap();
    assert_eq!(out, mp3);
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn tts_auth_failure_is_not_retried() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::json("401 Unauthorized", "invalid key"),
        Reply::ok_tts(b"should-not-be-used"),
    ])
    .await;
    let client = test_client(base, 5, 5);
    let err = client
        .synthesize_speech_openai("Good morning.", None, None, 1.0)
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 401, .. }));
    assert!(!err.is_retryable());
    assert_eq!(requests.lock().unwrap().len(), 1, "401 must not be retried");
}

#[tokio::test]
async fn remote_transcription_uses_whisper_budget_not_chat_timeout() {
    // Chat timeout is 1s, but remote transcription must get the 5s whisper budget.
    let (base, requests) = spawn_sequence_server(vec![
        Reply::ok_asr("slow but fine").with_delay(Duration::from_millis(1_600)),
    ])
    .await;
    let dir = tempdir().unwrap();
    let audio = dir.path().join("clip.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let client = test_client(base, 1, 5);
    let text = client.transcribe(&audio).await.unwrap();
    assert_eq!(text, "slow but fine");
    assert_eq!(requests.lock().unwrap().len(), 1);
}

/// Regression for the reqwest `read_timeout` trap: reqwest 0.12's `read_timeout` also caps the
/// wait for response *headers*, so a shared 30s read_timeout used to kill remote transcription
/// whose server-side inference takes >30s (and neutralized `timeout_secs > 30`). Response headers
/// delayed by 31s with `timeout_secs=1` and a 35s whisper budget must succeed on the first try.
#[tokio::test]
async fn remote_transcription_tolerates_response_headers_delayed_beyond_30s() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::ok_asr("headers arrived late").with_delay(Duration::from_millis(31_000)),
    ])
    .await;
    let dir = tempdir().unwrap();
    let audio = dir.path().join("clip.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let client = test_client(base, 1, 35);
    let text = tokio::time::timeout(Duration::from_secs(38), client.transcribe(&audio))
        .await
        .expect("31s header wait must finish well inside the 35s whisper budget")
        .expect("header wait beyond 30s must not be cut by a read timeout");
    assert_eq!(text, "headers arrived late");
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "the single attempt must succeed without retrying"
    );
}

#[tokio::test]
async fn remote_transcription_retries_503_within_whisper_budget() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::json("503 Service Unavailable", "busy"),
        Reply::ok_asr("recovered"),
    ])
    .await;
    let dir = tempdir().unwrap();
    let audio = dir.path().join("clip.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let client = test_client(base, 1, 5);
    let text = client.transcribe(&audio).await.unwrap();
    assert_eq!(text, "recovered");
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn remote_transcription_timeout_uses_whisper_budget_without_retrying_past_it() {
    let (base, requests) = spawn_sequence_server(vec![
        Reply::ok_asr("too late").with_delay(Duration::from_secs(5)),
    ])
    .await;
    let dir = tempdir().unwrap();
    let audio = dir.path().join("clip.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let client = test_client(base, 30, 1);
    let started = Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(4), client.transcribe(&audio))
        .await
        .expect("whisper budget should fire well before 4s")
        .unwrap_err();
    assert!(
        matches!(err, AiError::Timeout { timeout_secs: 1 }),
        "expected whisper-budget timeout, got {err:?}"
    );
    assert!(started.elapsed() < Duration::from_millis(2_500));
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "no retry when the whisper budget is exhausted"
    );
}
