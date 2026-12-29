use std::time::Duration;

use english_ai::{AiClient, AiConfig, AiError, resolve_api_root, resolve_chat_url};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn test_client(base_url: String, chat_path: &str, api_key: &str) -> AiClient {
    AiClient::from_config(AiConfig {
        base_url,
        chat_path: chat_path.to_owned(),
        api_key: api_key.to_owned(),
        model: "test-model".to_owned(),
        whisper_model: "whisper-1".to_owned(),
        whisper_cpp_bin: None,
        whisper_cpp_model: None,
        timeout_secs: 5,
        ..AiConfig::default()
    })
    .unwrap()
}

async fn spawn_one_shot_server(status: &str, body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let status = status.to_owned();
    let body_bytes = body.as_bytes().to_vec();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }

            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body_bytes.len()
            );
            if socket.write_all(head.as_bytes()).await.is_ok() {
                let _ = socket.write_all(&body_bytes).await;
            }
            let _ = socket.shutdown().await;
        }
    });

    format!("http://{addr}")
}

#[test]
fn resolve_chat_url_azure_query_custom_proxy_and_precedence() {
    assert_eq!(
        resolve_chat_url(
            "https://xxx.openai.azure.com/openai/deployments/ds?api-version=2024-06-01",
            "/chat/completions"
        ),
        "https://xxx.openai.azure.com/openai/deployments/ds/chat/completions?api-version=2024-06-01"
    );
    assert_eq!(
        resolve_chat_url(
            "https://xxx.openai.azure.com/openai/deployments/ds/?api-version=2024-06-01",
            ""
        ),
        "https://xxx.openai.azure.com/openai/deployments/ds/chat/completions?api-version=2024-06-01"
    );
    assert_eq!(
        resolve_chat_url(
            "https://xxx.openai.azure.com/openai/deployments/ds?api-key=querysecret123456&api-version=2024-06-01",
            "/chat/completions"
        ),
        "https://xxx.openai.azure.com/openai/deployments/ds/chat/completions?api-key=querysecret123456&api-version=2024-06-01"
    );
    // AiClient::from_config must also preserve the query when building chat requests.
    let client = test_client(
        "https://xxx.openai.azure.com/openai/deployments/ds?api-version=2024-06-01".to_owned(),
        "/chat/completions",
        "test-key",
    );
    assert_eq!(
        client.chat_endpoint_url(),
        "https://xxx.openai.azure.com/openai/deployments/ds/chat/completions?api-version=2024-06-01"
    );

    assert_eq!(
        resolve_chat_url("https://proxy.example.com/prefix/", "/chat/completions"),
        "https://proxy.example.com/prefix/chat/completions"
    );
    assert_eq!(
        resolve_chat_url(
            "https://proxy.example.com/prefix?api-version=1",
            "/api/v2/chat"
        ),
        "https://proxy.example.com/prefix/api/v2/chat?api-version=1"
    );
    assert_eq!(
        resolve_chat_url("https://proxy.example.com/prefix/", "/api/v2/chat/"),
        "https://proxy.example.com/prefix/api/v2/chat/"
    );
    assert_eq!(
        resolve_chat_url("https://proxy.example.com/api/v2/chat?x=1", "/api/v2/chat"),
        "https://proxy.example.com/api/v2/chat?x=1"
    );
    // Documented precedence: an explicit `?query` on `chat_path` overrides the base query.
    assert_eq!(
        resolve_chat_url(
            "https://proxy.example.com/v1?api-version=1",
            "/api/v2/chat?api-version=2"
        ),
        "https://proxy.example.com/v1/api/v2/chat?api-version=2"
    );
    assert_eq!(
        resolve_chat_url("https://ignored.example/v1", "HTTPS://full.example/v9/chat"),
        "HTTPS://full.example/v9/chat"
    );
    assert_eq!(
        resolve_api_root("https://my.proxy/v1/chat/completions?api-version=1"),
        "https://my.proxy/v1"
    );
}

#[test]
fn resolve_chat_url_non_ascii_and_invalid_urls_never_panic() {
    let non_ascii = resolve_chat_url("https://proxy.example.com/v1?api-version=1", "中文路径");
    let parsed = reqwest::Url::parse(&non_ascii).unwrap();
    assert!(parsed.path().starts_with("/v1/"));
    assert_eq!(parsed.query(), Some("api-version=1"));

    let mixed_scheme = resolve_chat_url("https://proxy.example.com/v1", "ab中文http://example.com");
    assert!(reqwest::Url::parse(&mixed_scheme).is_ok());
    assert!(mixed_scheme.starts_with("https://proxy.example.com/v1/ab"));

    assert!(reqwest::Url::parse(&resolve_chat_url("http://127.0.0.1:8080", "中")).is_ok());

    assert_eq!(
        resolve_chat_url("http://[::1", "/chat/completions"),
        "http://[::1/chat/completions"
    );
    assert_eq!(
        resolve_chat_url("weird base?api-version=9", "/chat/completions"),
        "weird base/chat/completions?api-version=9"
    );
    assert_eq!(
        resolve_chat_url("", "/chat/completions"),
        "https://api.deepseek.com/v1/chat/completions"
    );
}

fn assert_body_secrets_redacted(body: &str, secrets: &[&str]) {
    assert!(body.contains("***REDACTED***"), "expected marker in {body}");
    for secret in secrets {
        assert!(!body.contains(secret), "{secret} leaked in {body}");
    }
    assert!(body.chars().count() <= 515, "body not bounded: {body}");
}

#[tokio::test]
async fn http_status_bodies_and_json_raw_are_redacted() {
    let google_key = format!("AIza{}", "Z9_-a".repeat(7));
    let secret_body = format!(
        "{{\"error\":\"api-key=abcdef123456789 token=tok_abcdef123456 access_token=acc_tok_987654 \
         sk-abcdef123456789 Bearer bearersecret987 {google_key}\"}} {}",
        "尾".repeat(120)
    );
    let secrets = [
        "abcdef123456789",
        "tok_abcdef123456",
        "acc_tok_987654",
        "bearersecret987",
        google_key.as_str(),
    ];

    for status in ["401 Unauthorized", "500 Internal Server Error"] {
        let base = spawn_one_shot_server(status, &secret_body).await;
        let client = test_client(base, "/chat/completions", "sk-testkey123456");
        let err = tokio::time::timeout(
            Duration::from_secs(10),
            client.explain_word("bank", "river bank"),
        )
        .await
        .expect("chat request completes")
        .unwrap_err();
        match err {
            AiError::HttpStatus { status: code, body } => {
                assert_eq!(code, status[..3].parse::<u16>().unwrap());
                assert_body_secrets_redacted(&body, &secrets);
            }
            other => panic!("expected HttpStatus for {status}, got {other:?}"),
        }
    }

    // TTS HttpStatus path.
    let base = spawn_one_shot_server("500 Internal Server Error", &secret_body).await;
    let tts_client = test_client(base, "/chat/completions", "sk-testkey123456");
    let tts_err = tokio::time::timeout(
        Duration::from_secs(10),
        tts_client.synthesize_speech_openai("hello", None, None, 1.0),
    )
    .await
    .expect("tts request completes")
    .unwrap_err();
    match tts_err {
        AiError::HttpStatus { status: 500, body } => assert_body_secrets_redacted(&body, &secrets),
        other => panic!("expected TTS HttpStatus, got {other:?}"),
    }

    // Remote Whisper HttpStatus path.
    let base = spawn_one_shot_server("500 Internal Server Error", &secret_body).await;
    let asr_client = test_client(base, "/chat/completions", "sk-testkey123456");
    let dir = tempdir().unwrap();
    let audio = dir.path().join("sample.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let asr_err = tokio::time::timeout(Duration::from_secs(10), asr_client.transcribe(&audio))
        .await
        .expect("asr request completes")
        .unwrap_err();
    match asr_err {
        AiError::HttpStatus { status: 500, body } => assert_body_secrets_redacted(&body, &secrets),
        other => panic!("expected ASR HttpStatus, got {other:?}"),
    }

    // Malformed 200 chat envelope puts body through truncate_body for JsonParse::raw.
    let malformed = format!("not-json api-key=abcdef123456789 sk-abcdef123456789 {google_key}");
    let base = spawn_one_shot_server("200 OK", &malformed).await;
    let client = test_client(base, "/chat/completions", "sk-testkey123456");
    let json_err = tokio::time::timeout(
        Duration::from_secs(10),
        client.explain_word("bank", "river bank"),
    )
    .await
    .expect("chat request completes")
    .unwrap_err();
    match json_err {
        AiError::JsonParse { raw, .. } => {
            assert!(raw.contains("***REDACTED***"), "got {raw}");
            for secret in &secrets {
                assert!(!raw.contains(secret), "{secret} leaked in {raw}");
            }
        }
        other => panic!("expected JsonParse, got {other:?}"),
    }
}

#[tokio::test]
async fn network_error_omits_url_query_secrets() {
    let client = test_client(
        "http://127.0.0.1:9/v1?api-key=supersecret123456&token=networktok123456".to_owned(),
        "/chat/completions",
        "sk-testkey123456",
    );
    let endpoint = client.chat_endpoint_url();
    assert!(endpoint.contains("api-key=supersecret123456"));

    let err = tokio::time::timeout(
        Duration::from_secs(10),
        client.explain_word("bank", "river bank"),
    )
    .await
    .expect("connection failure returns promptly")
    .unwrap_err();
    match err {
        AiError::Network(msg) => {
            let lower = msg.to_ascii_lowercase();
            assert!(!msg.contains("supersecret123456"), "leaked secret in {msg}");
            assert!(!msg.contains("networktok123456"), "leaked token in {msg}");
            assert!(!lower.contains("api-key"), "query key echoed in {msg}");
            assert!(!lower.contains("token"), "query key echoed in {msg}");
            assert!(!lower.contains("for url"), "URL still attached in {msg}");
        }
        other => panic!("expected Network error, got {other:?}"),
    }
}
