use super::common;

use std::rc::Rc;
use std::sync::{Arc, Mutex};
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
use rune::TextEdit;
use rusqlite::Connection;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
    let mut state = AppState::new_with_paths_and_sources(paths, AiConfig::default(), sources, host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    // 0. Default AI config points to DeepSeek, and presets populate draft fields cleanly.
    let def_cfg = AiConfig::default();
    assert_eq!(def_cfg.base_url, "https://api.deepseek.com/v1");
    assert_eq!(def_cfg.chat_path, "/chat/completions");
    assert_eq!(def_cfg.model, "deepseek-chat");
    let ollama = PROVIDER_PRESETS.iter().find(|p| p.id == "ollama").unwrap();
    state.settings.settings_draft.api_key_edit = TextEdit::new("");
    state.apply_ai_preset(ollama);
    assert_eq!(
        state.settings.settings_draft.base_url_edit.text,
        ollama.base_url
    );
    assert_eq!(state.settings.settings_draft.model_edit.text, ollama.model);
    assert_eq!(state.settings.settings_draft.api_key_edit.text, "ollama");
    let ds = PROVIDER_PRESETS
        .iter()
        .find(|p| p.id == "deepseek-chat")
        .unwrap();
    state.apply_ai_preset(ds);
    assert_eq!(
        state.settings.settings_draft.base_url_edit.text,
        "https://api.deepseek.com/v1"
    );
    assert_eq!(
        state.settings.settings_draft.chat_path_edit.text,
        "/chat/completions"
    );
    assert_eq!(
        state.settings.settings_draft.model_edit.text,
        "deepseek-chat"
    );

    // 1. CEFR switch persists and updates StageProfile defaults.
    let before_seq = state.snapshot_seq;
    state.switch_cefr_level(CefrLevel::C1);
    common::wait_until(&mut state, "CEFR switch to C1 persisted", |s| {
        s.snapshot_seq > before_seq && s.profile.cefr_level == CefrLevel::C1
    });
    assert_eq!(state.profile.cefr_level, CefrLevel::C1);
    assert!(state.practice.listening_material_rate >= 1.1);
    assert!(state.profile.tts_rate >= 1.1);

    // 2. Save config.toml with custom chat_path & test connection.
    let secret = "sk-settings-test-secret";
    state.settings.settings_draft = SettingsDraft::from_config(&AiConfig::default());
    state.settings.settings_draft.base_url_edit = TextEdit::new(&base_url);
    state.settings.settings_draft.chat_path_edit = TextEdit::new("/custom/chat");
    state.settings.settings_draft.api_key_edit = TextEdit::new(secret);
    state.settings.settings_draft.model_edit = TextEdit::new("deepseek-chat");
    state.save_and_test_ai_config(true);
    common::wait_until(&mut state, "AI config saved and tested", |s| {
        cfg_path.is_file() && matches!(s.settings.settings_draft.test_status, AsyncStatus::Ready(_))
    });
    assert!(cfg_path.is_file());
    let cfg_raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(cfg_raw.contains("chat_path = \"/custom/chat\""));
    assert!(matches!(
        state.settings.settings_draft.test_status,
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
    common::wait_until(&mut state, "good ECDICT attached", |s| {
        s.settings.ecdict_attached
    });
    assert!(state.settings.ecdict_attached);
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
    common::wait_until(&mut state, "bad ECDICT rejected", |s| {
        !s.settings.ecdict_attached
    });
    assert!(!state.settings.ecdict_attached);

    state.settings.settings_draft.ecdict_notice = None;
    state.detach_external_ecdict();
    common::wait_until(&mut state, "ECDICT detached", |s| {
        s.settings.settings_draft.ecdict_notice.is_some() && !s.settings.ecdict_attached
    });
    assert!(!state.settings.ecdict_attached);

    // 4. Full v2 JSON export excludes secrets.
    let export_path = dir.path().join("v2-export.json");
    state.export_all_data_to_path(export_path.clone());
    common::wait_until(&mut state, "v2 export finished", |s| {
        matches!(&s.backup.export_status, AsyncStatus::Ready(p) if p == &export_path)
            && export_path.is_file()
    });
    let raw = std::fs::read_to_string(&export_path).unwrap();
    assert!(
        !raw.contains(secret),
        "secret key must never appear in export"
    );
    let decoded: DatabaseExport = serde_json::from_str(&raw).unwrap();
    assert_eq!(decoded.schema_version, english_storage::SCHEMA_VERSION);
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
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    // Simulating rapid slider drag (on_change) must produce zero toasts and zero DB spam.
    let material_before = state.practice.listening_material_rate;
    for i in 0..10 {
        state.set_tts_rate(0.5 + i as f32 * 0.05);
    }
    assert!((state.practice.listening_material_rate - material_before).abs() < 1e-6);
    assert!(
        state.messages.items.is_empty(),
        "live slider drag must not emit toast messages"
    );

    // Commit on release persists once and shows a single keyed toast.
    state.commit_tts_rate_preference(0.80);
    common::wait_until(&mut state, "tts rate 0.80 committed", |s| {
        s.messages
            .items
            .iter()
            .any(|m| m.key.as_deref() == Some("profile-saved") && m.content.contains("0.80×"))
            && s.storage
                .lock()
                .unwrap()
                .get_learner_profile()
                .ok()
                .flatten()
                .is_some_and(|p| (p.tts_rate - 0.80).abs() < 1e-4)
    });
    assert!((state.profile.tts_rate - 0.80).abs() < 1e-4);
    let stored = state
        .storage
        .lock()
        .unwrap()
        .get_learner_profile()
        .unwrap()
        .unwrap();
    assert!((stored.tts_rate - 0.80).abs() < 1e-4);
    assert_eq!(state.messages.items.len(), 1);
    assert_eq!(
        state.messages.items[0].key.as_deref(),
        Some("profile-saved")
    );

    // Subsequent commits update the same keyed toast in-place instead of stacking.
    for rate in [0.85f32, 0.90, 0.95] {
        state.commit_tts_rate_preference(rate);
        let rate_label = format!("{rate:.2}×");
        common::wait_until(&mut state, "tts rate commit toast updated", |s| {
            s.messages.items.iter().any(|m| {
                m.key.as_deref() == Some("profile-saved") && m.content.contains(&rate_label)
            }) && s
                .storage
                .lock()
                .unwrap()
                .get_learner_profile()
                .ok()
                .flatten()
                .is_some_and(|p| (p.tts_rate - f64::from(rate)).abs() < 1e-4)
        });
    }
    assert_eq!(state.messages.items.len(), 1);
    assert!(
        state.messages.items[0].content.contains("0.95×"),
        "expected updated toast content, got {:?}",
        state.messages.items[0].content
    );

    // Rapid CEFR switches must also never stack duplicate "已保存学习画像" toasts.
    let before_seq = state.snapshot_seq;
    state.switch_cefr_level(CefrLevel::A2);
    state.switch_cefr_level(CefrLevel::B1);
    common::wait_until(&mut state, "both CEFR switches completed", |s| {
        s.snapshot_seq >= before_seq + 2
    });
    let profile_toasts = state
        .messages
        .items
        .iter()
        .filter(|m| m.key.as_deref() == Some("profile-saved"))
        .count();
    assert_eq!(profile_toasts, 1);
}

#[test]
fn ecdict_one_click_download_extracts_validates_and_attaches() {
    use std::io::Write as _;

    let dir = tempdir().unwrap();
    let src_db = dir.path().join("stardict.db");
    {
        let conn = Connection::open(&src_db).unwrap();
        conn.execute(
            "CREATE TABLE stardict (word TEXT PRIMARY KEY, phonetic TEXT, definition TEXT, translation TEXT, pos TEXT, frq INTEGER)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO stardict VALUES ('quuxlexicon', 'kwʌks', 'synthetic test word', '测试合成词', 'n', 99999)",
            [],
        )
        .unwrap();
    }
    let db_bytes = std::fs::read(&src_db).unwrap();

    let mut zip_buf = std::io::Cursor::new(Vec::<u8>::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("stardict.db", opts).unwrap();
        zw.write_all(&db_bytes).unwrap();
        zw.finish().unwrap();
    }
    let zip_bytes = zip_buf.into_inner();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut req_buf = [0u8; 2048];
                let _ = socket.read(&mut req_buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    zip_bytes.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&zip_bytes).await;
            }
        });
        format!("http://{addr}/ecdict-sqlite-test.zip")
    });

    let app_dir = tempdir().unwrap();
    let paths = AppPaths::from_root(app_dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    assert!(state.lexicon.lexicon_count >= 25_000);
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("quuxlexicon")
            .unwrap()
            .is_none()
    );

    state.download_and_attach_ecdict_with_options(
        url,
        english_storage::EcdictInstallOptions {
            min_entries: 1,
            ..english_storage::EcdictInstallOptions::default()
        },
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while state.settings.settings_draft.ecdict_downloading && std::time::Instant::now() < deadline {
        state.drain_events();
        if state.settings.settings_draft.ecdict_downloading {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    state.drain_events();

    assert!(
        !state.settings.settings_draft.ecdict_downloading,
        "download should finish cleanly"
    );
    assert!(
        state.settings.ecdict_attached,
        "expected ecdict attached, notice={:?}",
        state.settings.settings_draft.ecdict_notice
    );
    assert_eq!(state.settings.ecdict_entry_count, Some(1));
    assert!(state.paths.default_ecdict_path().is_file());
    let found = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("quuxlexicon")
        .unwrap()
        .expect("downloaded stardict should resolve quuxlexicon");
    assert_eq!(found.zh_meaning, "测试合成词");

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&state, &ui);
}

#[test]
fn deepseek_reports_no_remote_asr_and_settings_saves_whisper_cpp_model() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let cfg_path = paths.config_path.clone();
    let mut state = AppState::new_with_paths(
        paths,
        AiConfig {
            base_url: "https://api.deepseek.com/v1".to_owned(),
            api_key: "sk-deepseek-key".to_owned(),
            model: "deepseek-chat".to_owned(),
            ..AiConfig::default()
        },
        Rc::new(antd_rune::NoopHost),
    );
    state.practice.speaking_seed_attempted = true;
    assert!(!state.warmup_asr_available());

    state.settings.settings_draft.whisper_cpp_bin_edit = TextEdit::new("C:/tools/whisper-cli.exe");
    state.settings.settings_draft.whisper_cpp_model_edit =
        TextEdit::new("C:/models/ggml-base.en.bin");
    state.save_and_test_ai_config(false);
    state.drain_events();

    let saved_toml = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(saved_toml.contains("whisper_cpp_bin = \"C:/tools/whisper-cli.exe\""));
    assert!(saved_toml.contains("whisper_cpp_model = \"C:/models/ggml-base.en.bin\""));
    assert!(state.warmup_asr_available());

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&state, &ui);
}

#[test]
fn daily_goals_persist_and_ecdict_download_cancels_cleanly() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    // 1. Daily goal updates persist and clamp.
    state.set_daily_goals(30, 25);
    common::wait_until(&mut state, "daily goals persisted", |s| {
        s.storage
            .lock()
            .unwrap()
            .get_learner_profile()
            .ok()
            .flatten()
            .is_some_and(|p| p.daily_minutes == 30 && p.daily_new_words == 25)
    });
    assert_eq!(state.profile.daily_minutes, 30);
    assert_eq!(state.profile.daily_new_words, 25);
    let stored = state
        .storage
        .lock()
        .unwrap()
        .get_learner_profile()
        .unwrap()
        .unwrap();
    assert_eq!(stored.daily_minutes, 30);
    assert_eq!(stored.daily_new_words, 25);

    // 2. Cancelling an in-flight download stops cleanly and deletes temp files.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = socket.read(&mut req_buf).await;
                let chunk = vec![b'x'; 64 * 1024];
                let total = chunk.len() * 50;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(header.as_bytes()).await;
                for _ in 0..50 {
                    if socket.write_all(&chunk).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            }
        });
        format!("http://{addr}/slow-ecdict.zip")
    });

    state.download_and_attach_ecdict_from_url(url);
    assert!(state.settings.settings_draft.ecdict_downloading);
    std::thread::sleep(Duration::from_millis(60));
    state.cancel_ecdict_download();

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while state.settings.settings_draft.ecdict_downloading && std::time::Instant::now() < deadline {
        state.drain_events();
        if state.settings.settings_draft.ecdict_downloading {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    state.drain_events();
    assert!(!state.settings.settings_draft.ecdict_downloading);
    assert!(!state.settings.ecdict_attached);
    assert!(
        state
            .settings
            .settings_draft
            .ecdict_notice
            .as_ref()
            .is_some_and(|(ok, msg)| !ok && msg.contains("已取消")),
        "expected cancellation notice, got {:?}",
        state.settings.settings_draft.ecdict_notice
    );
    assert!(!state.paths.dict_dir.join("ecdict.download.tmp").exists());
    assert!(!state.paths.dict_dir.join("ecdict.sqlite.tmp").exists());

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&state, &ui);
}

#[test]
fn backup_import_restores_exported_json_into_fresh_app_state() {
    let src_dir = tempdir().unwrap();
    let src_paths = AppPaths::from_root(src_dir.path().to_path_buf());
    let mut src =
        AppState::new_with_paths(src_paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    src.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut src);
    let before_seq = src.snapshot_seq;
    src.switch_cefr_level(CefrLevel::B1);
    common::wait_until(&mut src, "src CEFR switch to B1", |s| {
        s.snapshot_seq > before_seq && s.profile.cefr_level == CefrLevel::B1
    });
    src.add_word_to_review(
        "resilient".to_owned(),
        "有弹性的；能迅速恢复的".to_owned(),
        None,
        Some("test".to_owned()),
    );
    common::wait_until(&mut src, "resilient card enrolled", |s| {
        s.lexicon
            .cards
            .iter()
            .any(|c| c.front.eq_ignore_ascii_case("resilient"))
            && s.storage
                .lock()
                .unwrap()
                .list_cards()
                .unwrap()
                .iter()
                .any(|c| c.front.eq_ignore_ascii_case("resilient"))
    });

    let backup_path = src_dir.path().join("backup-v2.json");
    src.export_all_data_to_path(backup_path.clone());
    common::wait_until(&mut src, "backup-v2.json exported", |s| {
        matches!(&s.backup.export_status, AsyncStatus::Ready(p) if p == &backup_path)
            && backup_path.is_file()
    });
    assert!(backup_path.is_file());

    let dst_dir = tempdir().unwrap();
    let dst_paths = AppPaths::from_root(dst_dir.path().to_path_buf());
    let mut dst =
        AppState::new_with_paths(dst_paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    dst.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut dst);
    assert_eq!(dst.lexicon.cards.len(), 0);

    let before_import = dst.snapshot_seq;
    dst.import_backup_from_path(backup_path);
    common::wait_until(&mut dst, "backup import SnapshotLoaded", |s| {
        s.snapshot_seq > before_import && matches!(s.backup.import_status, AsyncStatus::Ready(_))
    });
    assert!(matches!(dst.backup.import_status, AsyncStatus::Ready(_)));
    assert_eq!(dst.profile.cefr_level, CefrLevel::B1);
    assert!(
        dst.lexicon
            .cards
            .iter()
            .any(|c| c.front.eq_ignore_ascii_case("resilient"))
    );

    let theme = dst.theme();
    let ui = UiCtx::new(
        theme,
        dst.locale.clone(),
        dst.store.clone(),
        Rc::clone(&dst.host),
    );
    dst.route = NavRoute::GrowthSettings;
    dst.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&dst, &ui);
}

#[test]
fn user_data_paths_are_separated_legacy_migrates_and_tts_cache_clears_safely() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let paths = AppPaths::from_root(root.clone());

    assert!(paths.db_path.starts_with(&paths.user_dir));
    assert!(paths.audio_dir.starts_with(&paths.user_dir));
    assert!(paths.backup_dir.starts_with(&paths.user_dir));
    assert!(!paths.tts_cache_dir.starts_with(&paths.user_dir));
    assert!(!paths.tts_cache_dir.starts_with(&paths.audio_dir));
    assert!(!paths.dict_dir.starts_with(&paths.user_dir));
    assert!(!paths.config_path.starts_with(&paths.user_dir));

    // Seed a simulated legacy flat layout.
    std::fs::create_dir_all(root.join("audio").join("tts_cache")).unwrap();
    std::fs::create_dir_all(root.join("dict")).unwrap();
    std::fs::write(root.join("english-studio.db"), b"legacy-db-placeholder").unwrap();
    std::fs::write(
        root.join("audio").join("tts_cache").join("sample.mp3"),
        b"mp3-bytes",
    )
    .unwrap();
    std::fs::write(
        root.join("audio").join("legacy_recording.wav"),
        b"wav-bytes",
    )
    .unwrap();
    std::fs::write(root.join("dict").join("ecdict.sqlite"), b"dict-bytes").unwrap();

    paths.migrate_legacy_layout_if_needed().unwrap();
    assert!(paths.db_path.is_file());
    assert!(!root.join("english-studio.db").exists());
    assert!(paths.tts_cache_dir.join("sample.mp3").is_file());
    assert!(!root.join("audio").join("tts_cache").exists());
    assert!(root.join("audio").join("legacy_recording.wav").is_file());
    assert!(paths.default_ecdict_path().is_file());
    assert!(!root.join("dict").join("ecdict.sqlite").exists());

    // Clearing TTS cache removes only cache/tts/* and never touches personal files.
    std::fs::write(paths.audio_dir.join("my_voice.wav"), b"keep-me").unwrap();
    let (removed, bytes) = paths.clear_tts_cache().unwrap();
    assert_eq!(removed, 1);
    assert_eq!(bytes, 9);
    assert!(!paths.tts_cache_dir.join("sample.mp3").exists());
    assert!(paths.audio_dir.join("my_voice.wav").is_file());
    assert!(paths.db_path.is_file());

    // Verify user-only export excludes built-in lexicon & secrets.
    let app_dir = tempdir().unwrap();
    let app_paths = AppPaths::from_root(app_dir.path().to_path_buf());
    let secret = "sk-super-secret-user-key";
    let mut state = AppState::new_with_paths(
        app_paths,
        AiConfig {
            api_key: secret.to_owned(),
            ..AiConfig::default()
        },
        Rc::new(antd_rune::NoopHost),
    );
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    state.add_word_to_review("serene".to_owned(), "平静的".to_owned(), None, None);
    common::wait_until(&mut state, "serene card enrolled", |s| {
        s.lexicon.cards.len() == 1 && s.storage.lock().unwrap().list_cards().unwrap().len() == 1
    });

    let out_path = state.paths.backup_dir.join("personal.json");
    state.export_user_data_to_path(out_path.clone());
    common::wait_until(&mut state, "personal.json exported", |s| {
        matches!(&s.backup.export_status, AsyncStatus::Ready(p) if p == &out_path)
            && out_path.is_file()
    });
    let raw = std::fs::read_to_string(&out_path).unwrap();
    assert!(!raw.contains(secret));
    let decoded: DatabaseExport = serde_json::from_str(&raw).unwrap();
    assert_eq!(decoded.backup_scope, english_storage::BackupScope::UserData);
    assert!(decoded.lexicon_entries.is_empty());
    assert!(decoded.wordbooks.is_empty());
    assert!(decoded.curriculum_units.is_empty());
    assert_eq!(decoded.cards.len(), 1);
}

#[test]
fn settings_error_routes_to_explicit_target_without_import_loading_guess() {
    use english_app::events::{AppEvent, ErrorScope};

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));

    // Case 1: import_status is Idle while AI connection test is Loading ->
    // ErrorScope::Settings routes ONLY to settings.settings_draft.test_status
    // and never mutates backup.import_status.
    state.backup.import_status = AsyncStatus::Idle;
    state.settings.settings_draft.test_status =
        AsyncStatus::Loading("正在测试 AI 连接...".to_owned());
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Settings,
            message: "settings endpoint unreachable".to_owned(),
            retryable: true,
        })
        .unwrap();
    state.drain_events();

    assert!(
        matches!(state.backup.import_status, AsyncStatus::Idle),
        "Settings error must never mutate backup.import_status"
    );
    assert!(
        matches!(
            &state.settings.settings_draft.test_status,
            AsyncStatus::Error { message, retryable: true } if message == "settings endpoint unreachable"
        ),
        "Settings error while test_status is Loading must land on settings_draft.test_status"
    );

    // Case 2: import_status is Loading while test_status is Idle ->
    // ErrorScope::Settings must NOT guess import_status and must leave both states intact;
    // explicit ErrorScope::AiTest routes strictly to test_status while leaving import_status Loading.
    state.backup.import_status = AsyncStatus::Loading("正在恢复备份...".to_owned());
    state.settings.settings_draft.test_status = AsyncStatus::Idle;
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Settings,
            message: "unrelated settings warning".to_owned(),
            retryable: false,
        })
        .unwrap();
    state.drain_events();

    assert!(
        matches!(state.backup.import_status, AsyncStatus::Loading(_)),
        "ErrorScope::Settings must never guess or overwrite backup.import_status"
    );
    assert!(matches!(
        state.settings.settings_draft.test_status,
        AsyncStatus::Idle
    ));

    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::AiTest,
            message: "401 unauthorized".to_owned(),
            retryable: false,
        })
        .unwrap();
    state.drain_events();

    assert!(matches!(
        state.backup.import_status,
        AsyncStatus::Loading(_)
    ));
    assert!(matches!(
        &state.settings.settings_draft.test_status,
        AsyncStatus::Error { message, retryable: false } if message == "401 unauthorized"
    ));
}
