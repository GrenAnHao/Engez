use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use english_ai::{AiClient, AiConfig, AiError};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockReply {
    status: &'static str,
    body: String,
    delay: Duration,
}

async fn spawn_mock_server(reply: MockReply) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);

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

            if let Some(end) = header_end {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body = String::from_utf8_lossy(&buf[end..]).into_owned();
                captured_bg.lock().unwrap().push((head, body));
            }

            if !reply.delay.is_zero() {
                tokio::time::sleep(reply.delay).await;
            }

            let resp = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.status,
                reply.body.len(),
                reply.body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    (format!("http://{addr}"), captured)
}

fn chat_ok(content: &str) -> MockReply {
    let wrapped = serde_json::json!({
        "choices": [{
            "message": { "content": content }
        }]
    });
    MockReply {
        status: "200 OK",
        body: wrapped.to_string(),
        delay: Duration::ZERO,
    }
}

fn test_client(base_url: String, api_key: &str, timeout_secs: u64) -> AiClient {
    AiClient::from_config(AiConfig {
        base_url,
        api_key: api_key.to_owned(),
        model: "test-model".to_owned(),
        whisper_model: "whisper-1".to_owned(),
        whisper_cpp_bin: None,
        whisper_cpp_model: None,
        timeout_secs,
        ..AiConfig::default()
    })
    .unwrap()
}

#[tokio::test]
async fn missing_api_key_returns_config_missing_error() {
    let client = test_client("http://127.0.0.1:9".to_owned(), "", 5);
    let err = client
        .explain_word("bank", "We sat on the bank of the river.")
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::ConfigMissing(_)));
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn explain_word_requires_context_and_parses_fenced_json() {
    let content = "```json\n{\"word\":\"bank\",\"phonetic\":\"/bæŋk/\",\"meanings\":[\"河岸\"],\"examples\":[\"river bank\"],\"collocations\":[\"grassy bank\"]}\n```";
    let (base, captured) = spawn_mock_server(chat_ok(content)).await;
    let client = test_client(base, "sk-test", 5);

    assert!(matches!(
        client.explain_word("bank", "   ").await.unwrap_err(),
        AiError::InvalidInput(_)
    ));

    let ctx = "We sat on the grassy bank of the river.";
    let res = client.explain_word("bank", ctx).await.unwrap();
    assert_eq!(res.word, "bank");
    assert_eq!(res.phonetic.as_deref(), Some("/bæŋk/"));
    assert_eq!(res.meanings, vec!["河岸"]);
    assert_eq!(res.collocations, vec!["grassy bank"]);

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].1.contains(ctx));
}

#[tokio::test]
async fn split_sentence_correct_speaking_and_translate_segment() {
    let split_json = r#"{"original":"Although it rained, we walked.","clauses":[{"text":"Although it rained","role":"subordinate","explanation":"concession"},{"text":"we walked","role":"main","explanation":"core action"}],"key_vocab":["walked"],"translation":"虽然下雨了，我们还是走了。"}"#;
    let (base, _) = spawn_mock_server(chat_ok(split_json)).await;
    let analysis = test_client(base, "sk-test", 5)
        .split_sentence("Although it rained, we walked.")
        .await
        .unwrap();
    assert_eq!(analysis.clauses.len(), 2);
    assert_eq!(analysis.key_vocab, vec!["walked"]);

    let speak_json = r#"{"transcript":"He go home","issues":[{"original":"He go","corrected":"He goes","error_type":"grammar","explanation":"third-person singular"}],"overall_comment":"Good effort."}"#;
    let (base, captured) = spawn_mock_server(chat_ok(speak_json)).await;
    let fb = test_client(base, "sk-test", 5)
        .correct_speaking("He goes home.", "He go home")
        .await
        .unwrap();
    assert_eq!(fb.issues.len(), 1);
    assert_eq!(fb.issues[0].error_type, "grammar");
    let req_body = captured.lock().unwrap()[0].1.clone();
    assert!(
        req_body
            .to_ascii_lowercase()
            .contains("do not perform phoneme-level")
    );

    let (base, _) = spawn_mock_server(chat_ok(r#"{"translation":"早上好。"}"#)).await;
    let tr = test_client(base, "sk-test", 5)
        .translate_segment("Good morning.")
        .await
        .unwrap();
    assert_eq!(tr, "早上好。");
}

#[tokio::test]
async fn http_error_malformed_json_and_timeout_are_structured() {
    let (base, _) = spawn_mock_server(MockReply {
        status: "500 Internal Server Error",
        body: "boom".to_owned(),
        delay: Duration::ZERO,
    })
    .await;
    let err = test_client(base, "sk-test", 5)
        .translate_segment("hi")
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 500, .. }));
    assert!(err.is_retryable());

    let (base, _) = spawn_mock_server(chat_ok("not valid json")).await;
    let err = test_client(base, "sk-test", 5)
        .translate_segment("hi")
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::JsonParse { .. }));
    assert!(!err.is_retryable());

    let (base, _) = spawn_mock_server(MockReply {
        status: "200 OK",
        body: r#"{"choices":[{"message":{"content":"{\"translation\":\"ok\"}"}}]}"#.to_owned(),
        delay: Duration::from_secs(3),
    })
    .await;
    let err = test_client(base, "sk-test", 1)
        .translate_segment("hi")
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::Timeout { timeout_secs: 1 }));
    assert!(err.is_retryable());
}

#[tokio::test]
async fn transcribe_supports_multipart_api_missing_file_and_local_whisper_cli() {
    let dir = tempdir().unwrap();
    let audio_path = dir.path().join("sample.wav");
    std::fs::write(&audio_path, b"RIFFfakewav").unwrap();

    // Missing file fails before calling upstream.
    let err = test_client("http://127.0.0.1:9".to_owned(), "sk-test", 5)
        .transcribe(&dir.path().join("missing.wav"))
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::Io(_)));

    // Remote Whisper multipart upload.
    let (base, captured) = spawn_mock_server(MockReply {
        status: "200 OK",
        body: r#"{"text":"hello from whisper api"}"#.to_owned(),
        delay: Duration::ZERO,
    })
    .await;
    let text = test_client(base, "sk-test", 5)
        .transcribe(&audio_path)
        .await
        .unwrap();
    assert_eq!(text, "hello from whisper api");
    {
        let reqs = captured.lock().unwrap();
        assert!(reqs[0].0.contains("/audio/transcriptions"));
        assert!(reqs[0].0.contains("multipart/form-data"));
        assert!(reqs[0].0.contains("Bearer sk-test"));
    }

    // Local whisper.cpp CLI success and failure.
    let (ok_bin, fail_bin) = make_mock_whisper_scripts(dir.path());
    let local_ok = AiClient::from_config(AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        api_key: String::new(),
        whisper_cpp_bin: Some(ok_bin),
        ..AiConfig::default()
    })
    .unwrap();
    let local_text = local_ok.transcribe(&audio_path).await.unwrap();
    assert_eq!(local_text, "hello from local whisper");

    let local_fail = AiClient::from_config(AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        api_key: String::new(),
        whisper_cpp_bin: Some(fail_bin),
        ..AiConfig::default()
    })
    .unwrap();
    let err = local_fail.transcribe(&audio_path).await.unwrap_err();
    assert!(matches!(err, AiError::ProcessFailed { code: Some(2), .. }));
}

#[cfg(windows)]
fn make_mock_whisper_scripts(dir: &std::path::Path) -> (PathBuf, PathBuf) {
    let ok = dir.join("mock_whisper_ok.cmd");
    std::fs::write(&ok, "@echo off\r\necho hello from local whisper\r\n").unwrap();
    let fail = dir.join("mock_whisper_fail.cmd");
    std::fs::write(&fail, "@echo off\r\necho bad model 1>&2\r\nexit /b 2\r\n").unwrap();
    (ok, fail)
}

#[cfg(not(windows))]
fn make_mock_whisper_scripts(dir: &std::path::Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let ok = dir.join("mock_whisper_ok.sh");
    std::fs::write(&ok, "#!/bin/sh\necho 'hello from local whisper'\n").unwrap();
    std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fail = dir.join("mock_whisper_fail.sh");
    std::fs::write(&fail, "#!/bin/sh\necho 'bad model' >&2\nexit 2\n").unwrap();
    std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o755)).unwrap();
    (ok, fail)
}

fn write_mock_whisper(
    dir: &std::path::Path,
    name: &str,
    unix_body: &str,
    win_body: &str,
) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = unix_body;
        let p = dir.join(format!("{name}.cmd"));
        std::fs::write(&p, format!("@echo off\r\n{win_body}\r\n")).unwrap();
        p
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = win_body;
        let p = dir.join(format!("{name}.sh"));
        std::fs::write(&p, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

#[tokio::test]
async fn local_whisper_timeout_kills_child_despite_longer_http_timeout() {
    let dir = tempdir().unwrap();
    let audio = dir.path().join("a.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let bin = write_mock_whisper(
        dir.path(),
        "hang_on_timeout",
        "exec sleep 6",
        "ping -n 6 127.0.0.1 >nul",
    );
    let client = AiClient::from_config(AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        whisper_cpp_bin: Some(bin),
        timeout_secs: 30,        // HTTP timeout is 30s...
        whisper_timeout_secs: 1, // ...but local whisper budget is 1s and must win.
        ..AiConfig::default()
    })
    .unwrap();

    let err = tokio::time::timeout(Duration::from_secs(5), client.transcribe(&audio))
        .await
        .expect("local whisper timeout must fire long before the 6s sleep")
        .unwrap_err();
    assert!(
        matches!(err, AiError::Timeout { timeout_secs: 1 }),
        "unexpected err: {err}"
    );
    assert!(err.is_retryable());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn local_whisper_cancel_flag_kills_and_reaps_child_and_pre_cancel_short_circuits() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempdir().unwrap();
    let audio = dir.path().join("a.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let pid_file = dir.path().join("child.pid");
    let bin = write_mock_whisper(
        dir.path(),
        "hang_on_cancel",
        &format!("echo $$ > '{}'\nexec sleep 30", pid_file.display()),
        "unused on linux",
    );
    let client = AiClient::from_config(AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        whisper_cpp_bin: Some(bin),
        whisper_timeout_secs: 30,
        ..AiConfig::default()
    })
    .unwrap();

    let client = Arc::new(client);
    let cancel = Arc::new(AtomicBool::new(false));
    let client_bg = Arc::clone(&client);
    let audio_bg = audio.clone();
    let flag_bg = Arc::clone(&cancel);
    let handle = tokio::spawn(async move {
        client_bg
            .transcribe_with_cancel(&audio_bg, Some(flag_bg))
            .await
    });

    // Wait until the child process has written a parseable PID (up to 10s under CI load).
    let mut pid_str = String::new();
    for _ in 0..500 {
        if let Ok(s) = std::fs::read_to_string(&pid_file) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && trimmed.parse::<u32>().is_ok() {
                pid_str = trimmed.to_owned();
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pid: u32 = pid_str
        .parse()
        .expect("child wrote a parseable u32 pid file within 10s");
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());

    cancel.store(true, Ordering::SeqCst);
    let res = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("cancel returns promptly")
        .unwrap();
    let err = res.unwrap_err();
    assert!(matches!(err, AiError::Cancelled));
    assert!(!err.is_retryable());
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "child pid {pid} was killed and reaped (no zombie /proc entry)"
    );

    // Pre-set cancel flag short-circuits without spawning anything.
    cancel.store(true, Ordering::SeqCst);
    let err2 = client
        .transcribe_with_cancel(&audio, Some(cancel))
        .await
        .unwrap_err();
    assert!(matches!(err2, AiError::Cancelled));
}

#[tokio::test]
async fn local_whisper_large_stderr_does_not_deadlock_pipes() {
    let dir = tempdir().unwrap();
    let audio = dir.path().join("a.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let bin = write_mock_whisper(
        dir.path(),
        "verbose_stderr",
        "awk 'BEGIN { for (i=0; i<4000; i++) printf \"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\\n\" }' 1>&2\necho 'clean words'",
        "for /l %%i in (1,1,2500) do echo eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee 1>&2\necho clean words",
    );
    let client = AiClient::from_config(AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        whisper_cpp_bin: Some(bin),
        whisper_timeout_secs: 10,
        ..AiConfig::default()
    })
    .unwrap();
    // Outer safety timeout (15s) stays above the inner whisper budget (10s) so a real hang
    // reports AiError::Timeout instead of an outer Elapsed panic on a loaded CI runner.
    let text = tokio::time::timeout(Duration::from_secs(15), client.transcribe(&audio))
        .await
        .expect("verbose stderr must not deadlock stdout/pipe within whisper budget")
        .unwrap();
    assert_eq!(text, "clean words");
}

#[tokio::test]
async fn remote_whisper_cancel_aborts_pending_http_request() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            tokio::time::sleep(Duration::from_secs(20)).await;
            drop(socket);
        }
    });

    let dir = tempdir().unwrap();
    let audio = dir.path().join("a.wav");
    std::fs::write(&audio, b"RIFFfakewav").unwrap();
    let client = AiClient::from_config(AiConfig {
        base_url: format!("http://{addr}/v1"),
        api_key: "sk-test".to_owned(),
        timeout_secs: 30,
        ..AiConfig::default()
    })
    .unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let flag_bg = Arc::clone(&cancel);
    let audio_bg = audio.clone();
    let handle = tokio::spawn(async move {
        client
            .transcribe_with_cancel(&audio_bg, Some(flag_bg))
            .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    cancel.store(true, Ordering::SeqCst);
    let res = tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("remote cancel returns in <2s instead of waiting for 30s timeout")
        .unwrap();
    assert!(matches!(res.unwrap_err(), AiError::Cancelled));
    server.abort();
}
