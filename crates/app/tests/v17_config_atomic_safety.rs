use super::common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use antd_rune::prelude::DesktopHost;
use english_ai::{AiConfig, ConfigValueSource, patch_whisper_paths_in_config};
use english_app::AppState;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use rune::TextEdit;
use tempfile::tempdir;

fn make_state(root: &Path, cfg: AiConfig, sources: english_ai::AiConfigSources) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths_and_sources(paths, cfg, sources, host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn read_toml(path: &Path) -> toml::Value {
    let raw = std::fs::read_to_string(path).unwrap();
    toml::from_str(&raw).unwrap_or_else(|e| panic!("config must be valid TOML ({e}): {raw}"))
}

fn ai_str(root: &toml::Value, key: &str) -> Option<String> {
    root.get("ai")?.get(key)?.as_str().map(str::to_owned)
}

fn ai_path(root: &toml::Value, key: &str) -> Option<PathBuf> {
    ai_str(root, key).map(PathBuf::from)
}

#[test]
fn env_api_key_never_persists_from_file_or_missing_key() {
    let dir = tempdir().unwrap();
    let cfg_path = AppPaths::from_root(dir.path().to_path_buf()).config_path;

    // Case A: config file already has its own file-sourced api_key.
    std::fs::write(
        &cfg_path,
        "[ai]\napi_key = \"sk-file-original-123456\"\nmodel = \"deepseek-chat\"\n\n[audio]\nkeep = true\n",
    )
    .unwrap();
    let (env_cfg, sources) = AiConfig::load_with_lookup(Some(&cfg_path), |key| {
        (key == "ENGLISH_STUDIO_AI_API_KEY").then(|| "sk-env-supersecret-abcdef123456".to_owned())
    });
    assert_eq!(sources.api_key, ConfigValueSource::Env);
    assert_eq!(env_cfg.api_key, "sk-env-supersecret-abcdef123456");

    let mut state = make_state(dir.path(), env_cfg, sources);
    assert!(state.settings.settings_draft.api_key_from_env);
    assert_eq!(
        state.settings.settings_draft.api_key_edit.text, "",
        "env plaintext key must not sit in UI draft"
    );

    state.settings.settings_draft.model_edit = TextEdit::new("deepseek-reasoner");
    state.save_and_test_ai_config(false);
    state.drain_events();

    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(!raw.contains("sk-env-supersecret-abcdef123456"));
    let val = read_toml(&cfg_path);
    assert_eq!(
        ai_str(&val, "api_key").as_deref(),
        Some("sk-file-original-123456"),
        "existing file api_key must be preserved, env key never written"
    );
    assert_eq!(ai_str(&val, "model").as_deref(), Some("deepseek-reasoner"));
    assert_eq!(
        val.get("audio").and_then(|a| a.get("keep")),
        Some(&toml::Value::Boolean(true))
    );

    // Debug formatting must redact secrets on both AiConfig and SettingsDraft.
    state.settings.settings_draft.api_key_edit = TextEdit::new("sk-manual-draft-secret-9999");
    let cfg_dbg = format!("{:?}", state.settings.ai_config);
    let draft_dbg = format!("{:?}", state.settings.settings_draft);
    assert!(
        !cfg_dbg.contains("sk-env-supersecret-abcdef123456"),
        "{cfg_dbg}"
    );
    assert!(
        !draft_dbg.contains("sk-manual-draft-secret-9999"),
        "{draft_dbg}"
    );
    assert!(cfg_dbg.contains("REDACTED"), "{cfg_dbg}");
    assert!(
        draft_dbg.to_ascii_lowercase().contains("redacted"),
        "{draft_dbg}"
    );

    // Case B: config file has NO api_key key at all.
    let dir2 = tempdir().unwrap();
    let cfg_path2 = AppPaths::from_root(dir2.path().to_path_buf()).config_path;
    std::fs::write(&cfg_path2, "[ai]\nmodel = \"deepseek-chat\"\n").unwrap();
    let (env_cfg2, sources2) = AiConfig::load_with_lookup(Some(&cfg_path2), |key| {
        (key == "ENGLISH_STUDIO_AI_API_KEY").then(|| "sk-env-only-never-write-9988".to_owned())
    });
    let mut state2 = make_state(dir2.path(), env_cfg2, sources2);
    state2.settings.settings_draft.model_edit = TextEdit::new("deepseek-chat-custom");
    state2.save_and_test_ai_config(false);
    state2.drain_events();

    let val2 = read_toml(&cfg_path2);
    assert!(
        ai_str(&val2, "api_key").is_none(),
        "api_key must stay absent: {val2}"
    );
    assert_eq!(
        ai_str(&val2, "model").as_deref(),
        Some("deepseek-chat-custom")
    );
    // Runtime effective config matches load_with_sources reload after save.
    assert_eq!(
        state2.settings.ai_config,
        AiConfig::load_with_sources(Some(&cfg_path2)).0
    );
}

#[test]
fn manual_api_key_edit_under_env_source_can_write_and_explicitly_clear() {
    let dir = tempdir().unwrap();
    let cfg_path = AppPaths::from_root(dir.path().to_path_buf()).config_path;
    std::fs::write(&cfg_path, "[ai]\nmodel = \"deepseek-chat\"\n").unwrap();
    let (env_cfg, sources) = AiConfig::load_with_lookup(Some(&cfg_path), |key| {
        (key == "ENGLISH_STUDIO_AI_API_KEY").then(|| "sk-env-active-key-12345".to_owned())
    });
    let mut state = make_state(dir.path(), env_cfg, sources);
    assert!(state.settings.settings_draft.api_key_from_env);

    // User types a manual key (via on_edit dirty flag or non-empty text change).
    state.settings.settings_draft.api_key_dirty = true;
    state.settings.settings_draft.api_key_edit = TextEdit::new("sk-user-typed-key-654321");
    state.save_and_test_ai_config(false);
    state.drain_events();
    assert_eq!(
        ai_str(&read_toml(&cfg_path), "api_key").as_deref(),
        Some("sk-user-typed-key-654321")
    );

    // User explicitly clears the input while env key still overrides runtime.
    state.settings.settings_draft.api_key_dirty = true;
    state.settings.settings_draft.api_key_edit = TextEdit::new("");
    state.save_and_test_ai_config(false);
    state.drain_events();
    assert!(ai_str(&read_toml(&cfg_path), "api_key").is_none());
    assert_eq!(
        state.settings.ai_config,
        AiConfig::load_with_sources(Some(&cfg_path)).0
    );
}

#[test]
fn stale_whisper_draft_never_clobbers_background_asr_install_paths() {
    let dir = tempdir().unwrap();
    let cfg_path = AppPaths::from_root(dir.path().to_path_buf()).config_path;
    std::fs::write(&cfg_path, "[ai]\nmodel = \"deepseek-chat\"\n").unwrap();
    let sources = english_ai::AiConfigSources::default();
    let mut state = make_state(dir.path(), AiConfig::default(), sources);
    assert!(!state.settings.settings_draft.whisper_paths_dirty);

    // Background ASR install patches paths to disk before UI draft refreshes.
    let new_bin = dir.path().join("asr-install/bin/whisper-cli.exe");
    let new_model = dir.path().join("asr-install/models/ggml-base.en.bin");
    patch_whisper_paths_in_config(&cfg_path, &new_bin, &new_model).unwrap();

    state.settings.settings_draft.model_edit = TextEdit::new("deepseek-chat-v2");
    state.save_and_test_ai_config(false);
    state.drain_events();

    let val = read_toml(&cfg_path);
    assert_eq!(
        ai_path(&val, "whisper_cpp_bin").as_ref(),
        Some(&new_bin),
        "freshly installed whisper bin must not be overwritten by stale draft"
    );
    assert_eq!(
        ai_path(&val, "whisper_cpp_model").as_ref(),
        Some(&new_model)
    );
    assert_eq!(ai_str(&val, "model").as_deref(), Some("deepseek-chat-v2"));
    assert_eq!(
        PathBuf::from(
            state
                .settings
                .settings_draft
                .whisper_cpp_bin_edit
                .text
                .trim()
        ),
        new_bin,
        "draft whisper path inputs sync to current file paths after save"
    );

    // Manual whisper path edit (via dirty flag or programmatic divergence) still saves.
    let manual_bin = dir.path().join("manual/whisper-custom.exe");
    state.settings.settings_draft.whisper_paths_dirty = true;
    state.settings.settings_draft.whisper_cpp_bin_edit =
        TextEdit::new(manual_bin.to_string_lossy().into_owned());
    state.save_and_test_ai_config(false);
    state.drain_events();
    assert_eq!(
        ai_path(&read_toml(&cfg_path), "whisper_cpp_bin").as_ref(),
        Some(&manual_bin)
    );
}

#[test]
fn corrupt_config_toml_is_never_overwritten_and_reports_error() {
    let dir = tempdir().unwrap();
    let cfg_path = AppPaths::from_root(dir.path().to_path_buf()).config_path;
    std::fs::write(&cfg_path, "[ai]\napi_key = \"sk-keep-safe-123\"\n").unwrap();
    let mut state = make_state(
        dir.path(),
        AiConfig::load(Some(&cfg_path)),
        english_ai::AiConfigSources::default(),
    );
    state.settings.settings_draft.model_edit = TextEdit::new("deepseek-chat");
    state.save_and_test_ai_config(false);
    state.drain_events();
    assert!(!matches!(
        state.settings.settings_draft.test_status,
        AsyncStatus::Error { .. }
    ));

    let corrupt = b"[ai\napi_key = \"sk-must-survive-999\"\nbroken = ";
    std::fs::write(&cfg_path, corrupt).unwrap();
    state.settings.settings_draft.model_edit = TextEdit::new("should-not-persist");
    state.save_and_test_ai_config(false);
    state.drain_events();

    assert_eq!(std::fs::read(&cfg_path).unwrap(), corrupt);
    match &state.settings.settings_draft.test_status {
        AsyncStatus::Error { message, .. } => {
            assert!(message.contains("写入 config.toml 失败"), "{message}");
        }
        other => panic!("expected Error status on corrupt TOML, got {other:?}"),
    }
}

#[test]
fn audio_device_save_reports_real_result_and_never_clobbers_corrupt_file() {
    let dir = tempdir().unwrap();
    let cfg_path = AppPaths::from_root(dir.path().to_path_buf()).config_path;
    std::fs::write(
        &cfg_path,
        "[ai]\napi_key = \"sk-mic-preserve-key\"\n\n[audio]\ncustom_audio_key = 7\n",
    )
    .unwrap();
    let mut state = make_state(
        dir.path(),
        AiConfig::load(Some(&cfg_path)),
        english_ai::AiConfigSources::default(),
    );

    // Success path: toast only after disk write succeeds, and [ai] preserved.
    state.select_audio_input_device(Some("mic-device-42".to_owned()));
    common::wait_until(&mut state, "mic success toast after write", |s| {
        english_app::paths::load_input_device_id(&cfg_path).as_deref() == Some("mic-device-42")
            && s.messages
                .items
                .iter()
                .any(|m| m.content.contains("已切换麦克风"))
    });
    let val = read_toml(&cfg_path);
    assert_eq!(
        ai_str(&val, "api_key").as_deref(),
        Some("sk-mic-preserve-key")
    );
    assert_eq!(
        val.get("audio")
            .and_then(|a| a.get("custom_audio_key"))
            .and_then(toml::Value::as_integer),
        Some(7)
    );

    // Failure path: corrupt TOML write fails -> error toast + log line, file untouched.
    let corrupt = b"[audio\ncorrupt = [unclosed";
    std::fs::write(&cfg_path, corrupt).unwrap();
    state.select_audio_input_device(Some("mic-device-99".to_owned()));
    common::wait_until(&mut state, "mic error toast on failed save", |s| {
        s.messages
            .items
            .iter()
            .any(|m| m.content.contains("麦克风已切换，但写入 config.toml 失败"))
    });
    assert_eq!(std::fs::read(&cfg_path).unwrap(), corrupt);
    let log_path = state.logger.path();
    if log_path.is_file() {
        let log_text = std::fs::read_to_string(&log_path).unwrap();
        assert!(log_text.contains("保存麦克风配置失败"), "{log_text}");
    }
}
