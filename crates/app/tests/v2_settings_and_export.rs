use std::sync::{Arc, Mutex};
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::{AiConfig, ConfigValueSource, PROVIDER_PRESETS};
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::state_v2::SettingsDraft;
use english_app::views::build_shell;
use english_app::{AppState, GrowthTab, NavRoute};
use english_core::CefrLevel;
use english_storage::DatabaseExport;
use rusqlite::Connection;
use rune::TextEdit;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn wait_for_events(state: &mut AppState, expected_min: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = 0;
    while seen < expected_min && std::time::Instant::now() < deadline {
        seen += state.drain_events();
        if seen < expected_min {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert!(
        seen >= expected_min,
        "expected >= {expected_min} events, got {seen}"
    );
}

async fn spawn_ping_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let paths = Arc::new(Mutex::new(Vec::new()));
    let paths_bg = Arc::clone(&paths);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            if n > 0 {
                let req = String::from_utf8_lossy(&buf[..n]);
                if let Some(first_line) = req.lines().next() {
                    paths_bg.lock().unwrap().push(first_line.to_owned());
                }
            }
            let body = serde_json::json!({
                "choices": [{ "message": { "content": "{\"ok\":true}" } }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });
    (format!("http://{addr}"), paths)
}

#[test]
fn settings_config_persistence_env_badge_ecdict_and_v2_export() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (base_url, hit_paths) = rt.block_on(spawn_ping_server());

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let cfg_path = paths.config_path.clone();

    let (_, sources) = AiConfig::load_with_lookup(Some(&cfg_path), |key| {
        if key == "ENGLISH_STUDIO_AI_API_KEY" {
            Some("sk-env-override".to_owned())
        } else {
            None
        }
    });
    assert_eq!(sources.api_key, ConfigValueSource::Env);

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths_and_sources(
        paths,
        AiConfig::default(),
        sources,
        host,
    );
    state.speaking_seed_attempted = true;
    state.refresh_all();
    wait_for_events(&mut state, 1);

    // 0. Default AI config points to DeepSeek, and presets populate draft fields cleanly.
    let def_cfg = AiConfig::default();
    assert_eq!(def_cfg.base_url, "https://api.deepseek.com/v1");
    assert_eq!(def_cfg.chat_path, "/chat/completions");
    assert_eq!(def_cfg.model, "deepseek-chat");
    let ollama = PROVIDER_PRESETS.iter().find(|p| p.id == "ollama").unwrap();
    state.settings_draft.api_key_edit = TextEdit::new("");
    state.apply_ai_preset(ollama);
    assert_eq!(state.settings_draft.base_url_edit.text, ollama.base_url);
    assert_eq!(state.settings_draft.model_edit.text, ollama.model);
    assert_eq!(state.settings_draft.api_key_edit.text, "ollama");
    let ds = PROVIDER_PRESETS.iter().find(|p| p.id == "deepseek-chat").unwrap();
    state.apply_ai_preset(ds);
    assert_eq!(state.settings_draft.base_url_edit.text, "https://api.deepseek.com/v1");
    assert_eq!(state.settings_draft.chat_path_edit.text, "/chat/completions");
    assert_eq!(state.settings_draft.model_edit.text, "deepseek-chat");

    // 1. CEFR switch persists and updates StageProfile defaults.
    state.switch_cefr_level(CefrLevel::C1);
    wait_for_events(&mut state, 2); // ProfileSaved + SnapshotLoaded
    assert_eq!(state.profile.cefr_level, CefrLevel::C1);
    assert!(state.listening_rate >= 1.1);

    // 2. Save config.toml with custom chat_path & test connection.
    let secret = "sk-settings-test-secret";
    state.settings_draft = SettingsDraft::from_config(&AiConfig::default());
    state.settings_draft.base_url_edit = TextEdit::new(&base_url);
    state.settings_draft.chat_path_edit = TextEdit::new("/custom/chat");
    state.settings_draft.api_key_edit = TextEdit::new(secret);
    state.settings_draft.model_edit = TextEdit::new("deepseek-chat");
    state.save_and_test_ai_config(true);
    wait_for_events(&mut state, 2); // AiConfigSaved + AiConnectionTested
    assert!(cfg_path.is_file());
    let cfg_raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(cfg_raw.contains("chat_path = \"/custom/chat\""));
    assert!(matches!(
        state.settings_draft.test_status,
        AsyncStatus::Ready(_)
    ));
    let req_lines = hit_paths.lock().unwrap();
    assert!(
        req_lines.iter().any(|l| l.contains("POST /custom/chat ")),
        "expected /custom/chat request, got {req_lines:?}"
    );
    drop(req_lines);

    // 3. Attach valid mock ECDICT, reject invalid DB, detach cleanly.
    let good_dict = dir.path().join("ecdict.sqlite");
    {
        let conn = Connection::open(&good_dict).unwrap();
        conn.execute(
            "CREATE TABLE stardict (word TEXT PRIMARY KEY, phonetic TEXT, definition TEXT, translation TEXT, pos TEXT, frq INTEGER)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO stardict VALUES ('ephemeral', 'ɪˈfemərəl', 'short-lived', '短暂的', 'adj', 18000)",
            [],
        )
        .unwrap();
    }
    state.attach_external_ecdict_path(good_dict);
    wait_for_events(&mut state, 1);
    assert!(state.ecdict_attached);
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("ephemeral")
            .unwrap()
            .is_some()
    );

    let bad_dict = dir.path().join("bad.sqlite");
    std::fs::write(&bad_dict, b"not a sqlite db").unwrap();
    state.attach_external_ecdict_path(bad_dict);
    wait_for_events(&mut state, 1);
    assert!(!state.ecdict_attached);

    state.detach_external_ecdict();
    wait_for_events(&mut state, 1);
    assert!(!state.ecdict_attached);

    // 4. Full v2 JSON export excludes secrets.
    let export_path = dir.path().join("v2-export.json");
    state.export_all_data_to_path(export_path.clone());
    wait_for_events(&mut state, 1);
    let raw = std::fs::read_to_string(&export_path).unwrap();
    assert!(!raw.contains(secret), "secret key must never appear in export");
    let decoded: DatabaseExport = serde_json::from_str(&raw).unwrap();
    assert_eq!(decoded.schema_version, 2);
    assert!(decoded.lexicon_entries.len() >= 350);

    // 5. Render Growth & Settings tabs cleanly.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Overview;
    let _ = build_shell(&state, &ui);
    state.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&state, &ui);
}

#[test]
fn tts_slider_drag_does_not_spam_toasts_and_profile_toasts_deduplicate() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state = AppState::new_with_paths(
        paths,
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    state.speaking_seed_attempted = true;
    state.refresh_all();
    wait_for_events(&mut state, 1);

    // Simulating rapid slider drag (on_change) must produce zero toasts and zero DB spam.
    for i in 0..10 {
        state.set_listening_rate(0.5 + i as f32 * 0.05);
    }
    assert!(
        state.messages.items.is_empty(),
        "live slider drag must not emit toast messages"
    );

    // Commit on release persists once and shows a single keyed toast.
    state.commit_tts_rate_preference(0.80);
    wait_for_events(&mut state, 1);
    assert!((state.profile.tts_rate - 0.80).abs() < 1e-4);
    let stored = state.storage.lock().unwrap().get_learner_profile().unwrap().unwrap();
    assert!((stored.tts_rate - 0.80).abs() < 1e-4);
    assert_eq!(state.messages.items.len(), 1);
    assert_eq!(state.messages.items[0].key.as_deref(), Some("profile-saved"));

    // Subsequent commits update the same keyed toast in-place instead of stacking.
    for rate in [0.85f32, 0.90, 0.95] {
        state.commit_tts_rate_preference(rate);
        wait_for_events(&mut state, 1);
    }
    assert_eq!(state.messages.items.len(), 1);
    assert!(
        state.messages.items[0].content.contains("0.95×"),
        "expected updated toast content, got {:?}",
        state.messages.items[0].content
    );

    // Rapid CEFR switches must also never stack duplicate "已保存学习画像" toasts.
    state.switch_cefr_level(CefrLevel::A2);
    state.switch_cefr_level(CefrLevel::B1);
    wait_for_events(&mut state, 4);
    let profile_toasts = state
        .messages
        .items
        .iter()
        .filter(|m| m.key.as_deref() == Some("profile-saved"))
        .count();
    assert_eq!(profile_toasts, 1);
}
