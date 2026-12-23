use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use english_ai::{
    AiClient, AiConfig, AiError, ConfigValueSource, DEFAULT_BASE_URL, DEFAULT_CHAT_PATH,
    DEFAULT_MODEL, RoleplayContext, RoleplayTurnInput, provider_supports_remote_audio,
    resolve_api_root, resolve_chat_url, tts_cache_key, tts_cache_path,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
struct MockReply {
    status: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    delay: Duration,
}

async fn spawn_mock_server(reply: MockReply) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);

    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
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

            let header = format!(
                "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.status,
                reply.content_type,
                reply.body.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&reply.body).await;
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
        content_type: "application/json",
        body: wrapped.to_string().into_bytes(),
        delay: Duration::ZERO,
    }
}

fn test_client(base_url: String, api_key: &str, timeout_secs: u64) -> AiClient {
    AiClient::from_config(AiConfig {
        base_url,
        chat_path: DEFAULT_CHAT_PATH.to_owned(),
        api_key: api_key.to_owned(),
        model: "gpt-4o-mini".to_owned(),
        whisper_model: "whisper-1".to_owned(),
        whisper_cpp_bin: None,
        whisper_cpp_model: None,
        timeout_secs,
    })
    .unwrap()
}

#[test]
fn tts_cache_key_is_deterministic_and_normalizes_whitespace_and_case() {
    let k1 = tts_cache_key("OpenAI", "Alloy", 1.0, "Hello   world!");
    let k2 = tts_cache_key("openai", "alloy", 1.00, "Hello world!");
    let k3 = tts_cache_key("openai", "nova", 1.0, "Hello world!");
    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
    assert_eq!(k1.len(), 64);

    let path = tts_cache_path(std::path::Path::new("cache"), &k1);
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("mp3"));
}

#[tokio::test]
async fn synthesize_speech_openai_returns_mp3_and_edge_respects_feature_flag() {
    let mp3_bytes = b"ID3\x04\x00fake-mp3-audio-payload".to_vec();
    let (base, captured) = spawn_mock_server(MockReply {
        status: "200 OK",
        content_type: "audio/mpeg",
        body: mp3_bytes.clone(),
        delay: Duration::ZERO,
    })
    .await;
    let client = test_client(base, "sk-tts", 5);
    let out = client
        .synthesize_speech_openai("Good morning.", Some("nova"), None, 0.85)
        .await
        .unwrap();
    assert_eq!(out, mp3_bytes);
    let reqs = captured.lock().unwrap();
    assert!(reqs[0].0.contains("/audio/speech"));
    assert!(reqs[0].1.contains("\"voice\":\"nova\""));
    assert!(reqs[0].1.contains("\"response_format\":\"mp3\""));
    drop(reqs);

    // Structured error on HTTP 429.
    let (base, _) = spawn_mock_server(MockReply {
        status: "429 Too Many Requests",
        content_type: "text/plain",
        body: b"rate limited".to_vec(),
        delay: Duration::ZERO,
    })
    .await;
    let err = test_client(base, "sk-tts", 5)
        .synthesize_speech_openai("Hi", None, None, 1.0)
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 429, .. }));
    assert!(err.is_retryable());

    // Timeout error.
    let (base, _) = spawn_mock_server(MockReply {
        status: "200 OK",
        content_type: "audio/mpeg",
        body: mp3_bytes,
        delay: Duration::from_secs(2),
    })
    .await;
    let err = test_client(base, "sk-tts", 1)
        .synthesize_speech_openai("Hi", None, None, 1.0)
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::Timeout { timeout_secs: 1 }));

    // Edge TTS returns FeatureDisabled cleanly.
    let edge_err = client
        .synthesize_speech_edge("Hi", None, 1.0)
        .await
        .unwrap_err();
    assert!(matches!(edge_err, AiError::FeatureDisabled(_)));
    assert!(!edge_err.is_retryable());
}

#[tokio::test]
async fn generate_custom_unit_injects_context_and_parses_fenced_json() {
    let fenced = "```json\n{\"title\":\"API Rollout Standup\",\"summary\":\"Discuss latency fix\",\"est_minutes\":10,\"lines\":[{\"speaker\":\"Alex\",\"text\":\"We cut p95 latency by half.\",\"translation\":\"我们将 P95 延迟降低了一半。\"}],\"key_vocab\":[{\"lemma\":\"latency\",\"phrase\":\"p95 latency\",\"meaning\":\"延迟\",\"note\":null}],\"exercises\":[{\"id\":\"ex1\",\"kind\":\"dictation\",\"prompt\":\"Listen and type\",\"audio_text\":\"We cut p95 latency by half.\",\"options\":[],\"answer\":\"We cut p95 latency by half.\",\"explanation\":null}],\"speaking_prompts\":[{\"prompt_zh\":\"汇报优化结果\",\"prompt_en\":\"Share the improvement\",\"template_a1\":\"We made it faster.\",\"keywords_a2\":[\"latency\"],\"hint_b1\":\"State metric and impact.\"}]}\n```";
    let (base, captured) = spawn_mock_server(chat_ok(fenced)).await;
    let client = test_client(base, "sk-unit", 5);

    let known = vec!["deploy".to_owned(), "metric".to_owned()];
    let mistakes = vec!["It work well -> It works well".to_owned()];
    let unit = client
        .generate_custom_unit("standup update", "B2", "career", &known, &mistakes)
        .await
        .unwrap();
    assert_eq!(unit.title, "API Rollout Standup");
    assert_eq!(unit.lines.len(), 1);
    assert_eq!(unit.exercises.len(), 1);

    let body = &captured.lock().unwrap()[0].1;
    assert!(body.contains("B2"));
    assert!(body.contains("deploy"));
    assert!(body.contains("It work well"));
}

#[tokio::test]
async fn roleplay_caps_issues_forbids_phoneme_scoring_and_test_connection_works() {
    let raw = r#"{"reply":"Sure, would you like it iced or hot?","translation":"好的，您要冰的还是热的？","natural_rewrite":"Could I have an oat latte, please?","issues":[{"original":"i want","corrected":"could I have","error_type":"politeness","explanation":"more natural"},{"original":"a late","corrected":"a latte","error_type":"spelling","explanation":"coffee spelling"},{"original":"please give","corrected":"please","error_type":"redundancy","explanation":"simpler"},{"original":"extra","corrected":"trim","error_type":"style","explanation":"should be capped"}],"next_turn_hints":["Hot, please.","Iced with light ice."]}"#;
    let (base, captured) = spawn_mock_server(chat_ok(raw)).await;
    let client = test_client(base, "sk-role", 5);

    let ctx = RoleplayContext {
        scenario_title: "Cafe Order".to_owned(),
        setting: "Morning coffee shop".to_owned(),
        ai_role: "Barista".to_owned(),
        user_role: "Customer".to_owned(),
        cefr: "A2".to_owned(),
        target_words: vec!["latte".to_owned()],
        recent_mistakes: vec![],
    };
    let history = vec![RoleplayTurnInput {
        role: "assistant".to_owned(),
        text: "Welcome in! What can I get started for you?".to_owned(),
    }];
    let reply = client
        .reply_roleplay(&ctx, &history, "I want a latte")
        .await
        .unwrap();
    assert_eq!(reply.issues.len(), 3, "issues must be capped to 3");
    assert_eq!(reply.next_turn_hints.len(), 2);
    let body = &captured.lock().unwrap()[0].1;
    assert!(body.to_ascii_lowercase().contains("do not perform phoneme-level"));

    // Connection test OK.
    let (base, _) = spawn_mock_server(chat_ok(r#"{"ok":true}"#)).await;
    let res = test_client(base, "sk-role", 5).test_connection().await.unwrap();
    assert_eq!(res.model, "gpt-4o-mini");

    // Invalid JSON rejected.
    let (base, _) = spawn_mock_server(chat_ok("not json")).await;
    let err = test_client(base, "sk-role", 5)
        .test_connection()
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::JsonParse { .. }));

    // HTTP 500 rejected as retryable.
    let (base, _) = spawn_mock_server(MockReply {
        status: "500 Internal Server Error",
        content_type: "application/json",
        body: b"{}".to_vec(),
        delay: Duration::ZERO,
    })
    .await;
    let err = test_client(base, "sk-role", 5)
        .test_connection()
        .await
        .unwrap_err();
    assert!(matches!(err, AiError::HttpStatus { status: 500, .. }));
    assert!(err.is_retryable());
}

#[test]
fn config_round_trip_preserves_unrelated_sections_and_detects_env_overrides() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        "[app]\ntheme = \"light\"\n\n[ai]\nbase_url = \"https://old.example/v1\"\n",
    )
    .unwrap();

    let cfg = AiConfig {
        base_url: "https://api.example.com/v1/".to_owned(),
        chat_path: "/custom/chat".to_owned(),
        api_key: "sk-file-key".to_owned(),
        model: "gpt-4.1-mini".to_owned(),
        whisper_model: "whisper-1".to_owned(),
        whisper_cpp_bin: Some(PathBuf::from("C:/tools/whisper.exe")),
        whisper_cpp_model: None,
        timeout_secs: 45,
    };
    cfg.save_to_file(&cfg_path).unwrap();

    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(raw.contains("[app]"), "unrelated [app] section must remain");
    assert!(raw.contains("theme = \"light\""));

    let (loaded, src) = AiConfig::load_with_lookup(Some(&cfg_path), |_| None);
    assert_eq!(loaded.base_url, "https://api.example.com/v1");
    assert_eq!(loaded.chat_path, "/custom/chat");
    assert_eq!(loaded.api_key, "sk-file-key");
    assert_eq!(loaded.timeout_secs, 45);
    assert_eq!(src.base_url, ConfigValueSource::File);
    assert_eq!(src.chat_path, ConfigValueSource::File);
    assert_eq!(src.api_key, ConfigValueSource::File);
    assert_eq!(src.whisper_cpp_bin, ConfigValueSource::File);
    assert_eq!(src.whisper_cpp_model, ConfigValueSource::Default);

    // Env overrides file and reports ConfigValueSource::Env.
    let (overridden, ov_src) = AiConfig::load_with_lookup(Some(&cfg_path), |key| match key {
        "ENGLISH_STUDIO_AI_API_KEY" => Some("sk-env-key".to_owned()),
        "ENGLISH_STUDIO_AI_MODEL" => Some("custom-model".to_owned()),
        "ENGLISH_STUDIO_AI_CHAT_PATH" => Some("/v2/completions".to_owned()),
        _ => None,
    });
    assert_eq!(overridden.api_key, "sk-env-key");
    assert_eq!(overridden.model, "custom-model");
    assert_eq!(overridden.chat_path, "/v2/completions");
    assert_eq!(ov_src.api_key, ConfigValueSource::Env);
    assert_eq!(ov_src.model, ConfigValueSource::Env);
    assert_eq!(ov_src.chat_path, ConfigValueSource::Env);
    assert_eq!(ov_src.base_url, ConfigValueSource::File);
}

#[test]
fn default_config_is_deepseek_and_env_supports_deepseek_key() {
    let cfg = AiConfig::default();
    assert_eq!(cfg.base_url, "https://api.deepseek.com/v1");
    assert_eq!(cfg.chat_path, "/chat/completions");
    assert_eq!(cfg.model, "deepseek-chat");
    assert_eq!(DEFAULT_BASE_URL, "https://api.deepseek.com/v1");
    assert_eq!(DEFAULT_MODEL, "deepseek-chat");

    let (loaded, src) = AiConfig::load_with_lookup(None, |key| match key {
        "DEEPSEEK_API_KEY" => Some("sk-deepseek-env".to_owned()),
        "DEEPSEEK_BASE_URL" => Some("https://ds.proxy.example/v1".to_owned()),
        "DEEPSEEK_MODEL" => Some("deepseek-reasoner".to_owned()),
        _ => None,
    });
    assert_eq!(loaded.api_key, "sk-deepseek-env");
    assert_eq!(loaded.base_url, "https://ds.proxy.example/v1");
    assert_eq!(loaded.model, "deepseek-reasoner");
    assert_eq!(src.api_key, ConfigValueSource::Env);
    assert_eq!(src.base_url, ConfigValueSource::Env);
    assert_eq!(src.model, ConfigValueSource::Env);
}

#[test]
fn resolve_chat_url_handles_base_full_url_custom_path_and_azure_query() {
    assert_eq!(
        resolve_chat_url("https://api.deepseek.com/v1", "/chat/completions"),
        "https://api.deepseek.com/v1/chat/completions"
    );
    assert_eq!(
        resolve_chat_url("https://api.deepseek.com", ""),
        "https://api.deepseek.com/chat/completions"
    );
    assert_eq!(
        resolve_chat_url("https://my.proxy/v1/chat/completions", "/chat/completions"),
        "https://my.proxy/v1/chat/completions"
    );
    assert_eq!(
        resolve_chat_url(
            "https://my-res.openai.azure.com/openai/deployments/ds/chat/completions?api-version=2024-06-01",
            "/chat/completions"
        ),
        "https://my-res.openai.azure.com/openai/deployments/ds/chat/completions?api-version=2024-06-01"
    );
    assert_eq!(
        resolve_chat_url("https://api.custom.dev", "/api/v2/chat"),
        "https://api.custom.dev/api/v2/chat"
    );
    assert_eq!(
        resolve_chat_url("https://ignored.example/v1", "https://full.example/v9/chat"),
        "https://full.example/v9/chat"
    );
    assert_eq!(
        resolve_api_root("https://my.proxy/v1/chat/completions?api-version=1"),
        "https://my.proxy/v1"
    );
}

#[tokio::test]
async fn chat_json_falls_back_when_response_format_unsupported_and_strips_think_tags() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let captured_bg = Arc::clone(&captured);

    tokio::spawn(async move {
        for idx in 0..2 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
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
            let (status, body) = if idx == 0 {
                (
                    "400 Bad Request",
                    r#"{"error":{"message":"response_format json_object is not supported"}}"#
                        .to_owned(),
                )
            } else {
                let wrapped = serde_json::json!({
                    "choices": [{
                        "message": {
                            "content": "<think>checking connection...</think>\n```json\n{\"ok\":true}\n```"
                        }
                    }]
                });
                ("200 OK", wrapped.to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let client = AiClient::from_config(AiConfig {
        base_url: format!("http://{addr}/v1"),
        chat_path: "/custom/chat".to_owned(),
        api_key: "sk-ds".to_owned(),
        model: "deepseek-reasoner".to_owned(),
        timeout_secs: 5,
        ..AiConfig::default()
    })
    .unwrap();
    let res = client.test_connection().await.unwrap();
    assert_eq!(res.model, "deepseek-reasoner");

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 2, "must retry once without response_format");
    assert!(reqs[0].0.contains("POST /v1/custom/chat "));
    assert!(reqs[0].1.contains("\"response_format\""));
    assert!(!reqs[1].1.contains("\"response_format\""));
}

#[tokio::test]
async fn chat_only_providers_disable_remote_asr_and_fast_fail_transcribe() {
    assert!(!provider_supports_remote_audio("https://api.deepseek.com/v1"));
    assert!(!provider_supports_remote_audio("https://openrouter.ai/api/v1"));
    assert!(!provider_supports_remote_audio("http://127.0.0.1:11434/v1"));
    assert!(!provider_supports_remote_audio("http://localhost:11434/v1"));
    assert!(provider_supports_remote_audio("https://api.openai.com/v1"));
    assert!(provider_supports_remote_audio("https://api.siliconflow.cn/v1"));
    assert!(provider_supports_remote_audio("http://127.0.0.1:54321"));

    let ds_client = test_client("https://api.deepseek.com/v1".to_owned(), "sk-ds", 5);
    assert!(!ds_client.supports_remote_asr());
    assert!(!ds_client.has_asr_backend());

    let tmp = tempdir().unwrap();
    let wav = tmp.path().join("sample.wav");
    std::fs::write(&wav, b"RIFF0000WAVE").unwrap();
    let err = ds_client.transcribe(&wav).await.unwrap_err();
    assert!(
        matches!(err, AiError::FeatureDisabled(_)),
        "expected FeatureDisabled for DeepSeek remote transcribe, got {err:?}"
    );

    let ds_local = AiClient::from_config(AiConfig {
        base_url: "https://api.deepseek.com/v1".to_owned(),
        api_key: "sk-ds".to_owned(),
        whisper_cpp_bin: Some(PathBuf::from("whisper-cli")),
        ..AiConfig::default()
    })
    .unwrap();
    assert!(!ds_local.supports_remote_asr());
    assert!(ds_local.has_asr_backend());

    let openai_client = test_client("https://api.openai.com/v1".to_owned(), "sk-oa", 5);
    assert!(openai_client.supports_remote_asr());
    assert!(openai_client.has_asr_backend());
}
