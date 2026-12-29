use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use english_ai::{AiConfig, AiError, patch_whisper_paths_in_config, update_config_toml};
use tempfile::tempdir;
use toml::Value;

fn assert_no_hidden_leftovers(dir: &Path) {
    let mut hidden = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            hidden.push(path);
        }
    }
    assert!(
        hidden.is_empty(),
        "unexpected hidden temp files: {hidden:?}"
    );
}

fn read_table(path: &Path) -> toml::map::Map<String, Value> {
    let raw = std::fs::read_to_string(path).unwrap();
    match toml::from_str::<Value>(&raw).unwrap() {
        Value::Table(tbl) => tbl,
        other => panic!("expected TOML table root, got {other:?}"),
    }
}

fn ai_table(root: &toml::map::Map<String, Value>) -> &toml::map::Map<String, Value> {
    root.get("ai").and_then(Value::as_table).unwrap()
}

fn table_string(table: &toml::map::Map<String, Value>, key: &str) -> Option<String> {
    table.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn table_path(table: &toml::map::Map<String, Value>, key: &str) -> Option<PathBuf> {
    table_string(table, key).map(PathBuf::from)
}

#[test]
fn update_config_toml_preserves_sections_across_sequential_updates() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        r#"title = "top-level"

[ai]
api_key = "sk-initial-secret"
model = "old-model"
custom_ai = "keep-ai"

[audio]
preferred_input_label = "USB Mic"
input_device_id = "old-dev"

[custom]
answer = 42
"#,
    )
    .unwrap();

    update_config_toml(&cfg_path, |root| {
        let mut audio = root
            .get("audio")
            .and_then(Value::as_table)
            .cloned()
            .unwrap_or_default();
        audio.insert(
            "input_device_id".to_owned(),
            Value::String("new-dev".to_owned()),
        );
        root.insert("audio".to_owned(), Value::Table(audio));
        Ok(())
    })
    .unwrap();

    update_config_toml(&cfg_path, |root| {
        let mut ai = root
            .get("ai")
            .and_then(Value::as_table)
            .cloned()
            .unwrap_or_default();
        ai.insert("model".to_owned(), Value::String("new-model".to_owned()));
        ai.insert(
            "base_url".to_owned(),
            Value::String("https://example.test/v1".to_owned()),
        );
        root.insert("ai".to_owned(), Value::Table(ai));
        Ok(())
    })
    .unwrap();

    let root = read_table(&cfg_path);
    assert_eq!(table_string(&root, "title").as_deref(), Some("top-level"));
    assert_eq!(
        root.get("custom")
            .and_then(|v| v.get("answer"))
            .and_then(Value::as_integer),
        Some(42)
    );

    let ai = ai_table(&root);
    assert_eq!(
        table_string(ai, "api_key").as_deref(),
        Some("sk-initial-secret")
    );
    assert_eq!(table_string(ai, "model").as_deref(), Some("new-model"));
    assert_eq!(
        table_string(ai, "base_url").as_deref(),
        Some("https://example.test/v1")
    );
    assert_eq!(table_string(ai, "custom_ai").as_deref(), Some("keep-ai"));

    let audio = root.get("audio").and_then(Value::as_table).unwrap();
    assert_eq!(
        table_string(audio, "preferred_input_label").as_deref(),
        Some("USB Mic")
    );
    assert_eq!(
        table_string(audio, "input_device_id").as_deref(),
        Some("new-dev")
    );

    assert_no_hidden_leftovers(dir.path());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn malformed_config_is_never_overwritten_by_updaters() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let bad = b"[ai\napi_key = \"sk-should-survive\"\ninvalid";
    std::fs::write(&cfg_path, bad).unwrap();

    let cfg = AiConfig {
        api_key: "sk-new-key".to_owned(),
        ..AiConfig::default()
    };

    let err = update_config_toml(&cfg_path, |root| {
        root.insert("touched".to_owned(), Value::Boolean(true));
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(err, AiError::Io(_)));
    assert!(err.to_string().contains("解析失败"), "err: {err}");
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    assert!(cfg.save_ai_settings_to_file(&cfg_path, true, true).is_err());
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    assert!(
        cfg.save_ai_settings_to_file(&cfg_path, false, false)
            .is_err()
    );
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    assert!(cfg.save_to_file(&cfg_path).is_err());
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    let bin = dir.path().join("bin/whisper-cli");
    let model = dir.path().join("models/ggml.bin");
    assert!(patch_whisper_paths_in_config(&cfg_path, &bin, &model).is_err());
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    // Same closure body as `english_app::paths::save_input_device_id` (which delegates to
    // `update_config_toml`; `english-app` cannot be imported here without a crate cycle).
    let audio_result = update_config_toml(&cfg_path, |root| {
        let mut audio = root
            .remove("audio")
            .and_then(|v| match v {
                Value::Table(tbl) => Some(tbl),
                _ => None,
            })
            .unwrap_or_default();
        audio.insert(
            "input_device_id".to_owned(),
            Value::String("mic-1".to_owned()),
        );
        root.insert("audio".to_owned(), Value::Table(audio));
        Ok(())
    });
    assert!(audio_result.is_err());
    assert_eq!(std::fs::read(&cfg_path).unwrap(), bad);

    // Malformed non-table scalar text also fails cleanly.
    std::fs::write(&cfg_path, b"12345").unwrap();
    assert!(update_config_toml(&cfg_path, |_root| Ok(())).is_err());
    assert_eq!(std::fs::read(&cfg_path).unwrap(), b"12345");

    // Whitespace-only file is treated as an empty table and succeeds.
    std::fs::write(&cfg_path, b"  \n\t\n").unwrap();
    update_config_toml(&cfg_path, |root| {
        root.insert("created".to_owned(), Value::Boolean(true));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        read_table(&cfg_path)
            .get("created")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_no_hidden_leftovers(dir.path());
}

#[test]
fn closure_error_or_panic_never_writes_and_lock_recovers() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let original = b"[ai]\napi_key = \"sk-keep-me\"\n";
    std::fs::write(&cfg_path, original).unwrap();

    let err = update_config_toml(&cfg_path, |root| {
        root.insert("partial".to_owned(), Value::Integer(1));
        Err(AiError::Io("abort update".to_owned()))
    })
    .unwrap_err();
    assert!(matches!(err, AiError::Io(_)));
    assert_eq!(std::fs::read(&cfg_path).unwrap(), original);

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = update_config_toml(&cfg_path, |_root| -> english_ai::Result<()> {
            panic!("intentional panic inside update closure");
        });
    }));
    assert!(panicked.is_err(), "closure panic must propagate");
    assert_eq!(std::fs::read(&cfg_path).unwrap(), original);

    // Mutex was poisoned by the panic above; update_config_toml must recover and keep working.
    update_config_toml(&cfg_path, |root| {
        root.insert("after_poison".to_owned(), Value::String("ok".to_owned()));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        table_string(&read_table(&cfg_path), "after_poison").as_deref(),
        Some("ok")
    );
    assert_eq!(
        table_string(ai_table(&read_table(&cfg_path)), "api_key").as_deref(),
        Some("sk-keep-me")
    );
    assert_no_hidden_leftovers(dir.path());
}

#[test]
fn selective_save_api_key_and_whisper_paths_flags() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let init_bin = dir.path().join("installed/bin/whisper-cli");
    let init_model = dir.path().join("installed/models/model.bin");
    std::fs::write(
        &cfg_path,
        format!(
            "[ai]\napi_key = \"sk-file-original-key\"\nwhisper_cpp_bin = \"{}\"\nwhisper_cpp_model = \"{}\"\ncustom_keep = 7\n\n[audio]\ninput_device_id = \"mic-x\"\n",
            init_bin.to_string_lossy().replace('\\', "\\\\"),
            init_model.to_string_lossy().replace('\\', "\\\\"),
        ),
    )
    .unwrap();

    // Simulate an AiConfig whose api_key came from env (never touch real process env).
    let (env_loaded, _) = AiConfig::load_with_lookup(Some(&cfg_path), |key| match key {
        "ENGLISH_STUDIO_AI_API_KEY" => Some("sk-from-env-should-not-persist".to_owned()),
        _ => None,
    });
    assert_eq!(env_loaded.api_key, "sk-from-env-should-not-persist");

    let mut draft = AiConfig {
        base_url: "https://new.example/v1/".to_owned(),
        chat_path: " /chat/completions ".to_owned(),
        model: "  new-model  ".to_owned(),
        whisper_model: "  whisper-large  ".to_owned(),
        timeout_secs: 0,
        whisper_timeout_secs: 0,
        whisper_cpp_bin: None,
        whisper_cpp_model: Some(dir.path().join("struct/old-model.bin")),
        api_key: env_loaded.api_key,
    };

    // write_api_key = false, write_whisper_paths = false:
    draft
        .save_ai_settings_to_file(&cfg_path, false, false)
        .unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert_eq!(
            table_string(ai, "api_key").as_deref(),
            Some("sk-file-original-key"),
            "api_key must be untouched when write_api_key=false"
        );
        assert_eq!(table_path(ai, "whisper_cpp_bin"), Some(init_bin.clone()));
        assert_eq!(
            table_path(ai, "whisper_cpp_model"),
            Some(init_model.clone())
        );
        assert_eq!(
            table_string(ai, "base_url").as_deref(),
            Some("https://new.example/v1")
        );
        assert_eq!(
            table_string(ai, "chat_path").as_deref(),
            Some("/chat/completions")
        );
        assert_eq!(table_string(ai, "model").as_deref(), Some("new-model"));
        assert_eq!(
            table_string(ai, "whisper_model").as_deref(),
            Some("whisper-large")
        );
        assert_eq!(ai.get("timeout_secs").and_then(Value::as_integer), Some(1));
        assert_eq!(
            ai.get("whisper_timeout_secs").and_then(Value::as_integer),
            Some(1)
        );
        assert_eq!(ai.get("custom_keep").and_then(Value::as_integer), Some(7));
        assert_eq!(
            root.get("audio")
                .and_then(|v| v.get("input_device_id"))
                .and_then(Value::as_str),
            Some("mic-x")
        );
    }

    // write_api_key = true with whitespace-only key removes api_key; whisper paths still untouched.
    draft.api_key = "   ".to_owned();
    draft
        .save_ai_settings_to_file(&cfg_path, true, false)
        .unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert!(
            ai.get("api_key").is_none(),
            "empty trimmed key must remove key"
        );
        assert_eq!(table_path(ai, "whisper_cpp_bin"), Some(init_bin.clone()));
        assert_eq!(
            table_path(ai, "whisper_cpp_model"),
            Some(init_model.clone())
        );
    }

    // write_api_key = true with non-empty key writes trimmed key.
    draft.api_key = "  sk-written-key  ".to_owned();
    draft
        .save_ai_settings_to_file(&cfg_path, true, false)
        .unwrap();
    assert_eq!(
        table_string(ai_table(&read_table(&cfg_path)), "api_key").as_deref(),
        Some("sk-written-key")
    );

    // write_whisper_paths = false preserves even when struct paths are Some(old) or None.
    draft.whisper_cpp_bin = Some(dir.path().join("stale/other-bin"));
    draft.whisper_cpp_model = None;
    draft
        .save_ai_settings_to_file(&cfg_path, false, false)
        .unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert_eq!(
            table_string(ai, "api_key").as_deref(),
            Some("sk-written-key"),
            "write_api_key=false must keep previously written key"
        );
        assert_eq!(table_path(ai, "whisper_cpp_bin"), Some(init_bin.clone()));
        assert_eq!(
            table_path(ai, "whisper_cpp_model"),
            Some(init_model.clone())
        );
    }

    // write_whisper_paths = true clears when None and writes when Some.
    draft.whisper_cpp_bin = None;
    draft.whisper_cpp_model = None;
    draft
        .save_ai_settings_to_file(&cfg_path, false, true)
        .unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert!(ai.get("whisper_cpp_bin").is_none());
        assert!(ai.get("whisper_cpp_model").is_none());
    }

    let new_bin = dir.path().join("new-bin/whisper-cli");
    let new_model = dir.path().join("new-model/ggml.bin");
    draft.whisper_cpp_bin = Some(new_bin.clone());
    draft.whisper_cpp_model = Some(new_model.clone());
    draft
        .save_ai_settings_to_file(&cfg_path, false, true)
        .unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert_eq!(table_path(ai, "whisper_cpp_bin"), Some(new_bin));
        assert_eq!(table_path(ai, "whisper_cpp_model"), Some(new_model));
        assert_eq!(
            table_string(ai, "api_key").as_deref(),
            Some("sk-written-key")
        );
    }

    // Empty base_url / chat_path / model remove their keys (legacy trim rules).
    draft.base_url = " / ".to_owned();
    draft.chat_path = "  ".to_owned();
    draft.model = String::new();
    draft.save_to_file(&cfg_path).unwrap();
    {
        let root = read_table(&cfg_path);
        let ai = ai_table(&root);
        assert!(ai.get("base_url").is_none());
        assert!(ai.get("chat_path").is_none());
        assert!(ai.get("model").is_none());
        assert_eq!(
            table_path(ai, "whisper_cpp_bin"),
            draft.whisper_cpp_bin.clone()
        );
    }

    assert_no_hidden_leftovers(dir.path());
}

#[test]
fn concurrent_updates_do_not_lose_keys_or_tear_config() {
    let dir = tempdir().unwrap();
    let cfg_path = Arc::new(dir.path().join("config.toml"));
    let init_bin = dir.path().join("init/bin/whisper-cli");
    let init_model = dir.path().join("init/models/model.bin");
    std::fs::write(
        cfg_path.as_path(),
        format!(
            "[ai]\napi_key = \"sk-concurrent-key\"\nwhisper_cpp_bin = \"{}\"\nwhisper_cpp_model = \"{}\"\n\n[audio]\npreferred_input_label = \"Keep Label\"\n",
            init_bin.to_string_lossy().replace('\\', "\\\\"),
            init_model.to_string_lossy().replace('\\', "\\\\"),
        ),
    )
    .unwrap();

    let ai_draft = AiConfig {
        base_url: "https://concurrent.example/v1".to_owned(),
        api_key: "sk-struct-env-key-must-not-land".to_owned(),
        whisper_cpp_bin: Some(dir.path().join("stale/struct-bin")),
        whisper_cpp_model: Some(dir.path().join("stale/struct-model")),
        ..AiConfig::default()
    };

    let patched_pairs: Arc<Mutex<Vec<(PathBuf, PathBuf)>>> = Arc::new(Mutex::new(Vec::new()));
    const COUNTER_THREADS: usize = 8;
    const COUNTERS_PER_THREAD: usize = 10;
    const PATCH_THREADS: usize = 4;

    let dir_root = dir.path().to_path_buf();
    std::thread::scope(|scope| {
        for tid in 0..COUNTER_THREADS {
            let cfg_path = Arc::clone(&cfg_path);
            let ai_draft = &ai_draft;
            scope.spawn(move || {
                for i in 0..COUNTERS_PER_THREAD {
                    let key = format!("t{tid}_{i}");
                    update_config_toml(&cfg_path, |root| {
                        let mut counters = root
                            .get("counters")
                            .and_then(Value::as_table)
                            .cloned()
                            .unwrap_or_default();
                        counters.insert(key, Value::Integer(1));
                        root.insert("counters".to_owned(), Value::Table(counters));
                        Ok(())
                    })
                    .unwrap();

                    // Interleave AI settings saves with write_api_key=false, write_whisper_paths=false
                    // and interleave audio device updates (same closure shape as save_input_device_id).
                    ai_draft
                        .save_ai_settings_to_file(&cfg_path, false, false)
                        .unwrap();

                    update_config_toml(&cfg_path, |root| {
                        let mut audio = root
                            .remove("audio")
                            .and_then(|v| match v {
                                Value::Table(tbl) => Some(tbl),
                                _ => None,
                            })
                            .unwrap_or_default();
                        audio.insert(
                            "input_device_id".to_owned(),
                            Value::String(format!("mic-{tid}-{i}")),
                        );
                        root.insert("audio".to_owned(), Value::Table(audio));
                        Ok(())
                    })
                    .unwrap();
                }
            });
        }

        for tid in 0..PATCH_THREADS {
            let cfg_path = Arc::clone(&cfg_path);
            let patched_pairs = Arc::clone(&patched_pairs);
            let dir_root = &dir_root;
            scope.spawn(move || {
                for i in 0..COUNTERS_PER_THREAD {
                    let bin = dir_root.join(format!("patch-bin-{tid}/whisper-cli-{tid}-{i}"));
                    let model = dir_root.join(format!("patch-model-{tid}/ggml-{tid}-{i}.bin"));
                    patch_whisper_paths_in_config(&cfg_path, &bin, &model).unwrap();
                    patched_pairs.lock().unwrap().push((bin, model));
                }
            });
        }
    });

    // Final deterministic patch followed by AI settings save must leave the exact patch paths.
    let final_bin = dir.path().join("final-bin/whisper-cli");
    let final_model = dir.path().join("final-model/ggml.bin");
    patch_whisper_paths_in_config(&cfg_path, &final_bin, &final_model).unwrap();
    ai_draft
        .save_ai_settings_to_file(&cfg_path, false, false)
        .unwrap();

    let root = read_table(&cfg_path);
    let counters = root.get("counters").and_then(Value::as_table).unwrap();
    for tid in 0..COUNTER_THREADS {
        for i in 0..COUNTERS_PER_THREAD {
            let key = format!("t{tid}_{i}");
            assert!(counters.contains_key(&key), "missing counter key {key}");
        }
    }

    let ai = ai_table(&root);
    assert_eq!(
        table_string(ai, "api_key").as_deref(),
        Some("sk-concurrent-key"),
        "concurrent saves must never clobber or delete file api_key"
    );
    assert_eq!(
        root.get("audio")
            .and_then(|v| v.get("preferred_input_label"))
            .and_then(Value::as_str),
        Some("Keep Label")
    );

    let final_pair = (
        table_path(ai, "whisper_cpp_bin").unwrap(),
        table_path(ai, "whisper_cpp_model").unwrap(),
    );
    assert_eq!(final_pair.0, final_bin);
    assert_eq!(final_pair.1, final_model);

    // Also verify concurrent phase alone never leaves a stale/torn path pair (checked by
    // re-running a pure patch-only interleaved round and checking pair membership).
    let dir2 = tempdir().unwrap();
    let cfg2 = Arc::new(dir2.path().join("config.toml"));
    std::fs::write(cfg2.as_path(), "[ai]\napi_key = \"sk-keep\"\n").unwrap();
    let pairs2: Arc<Mutex<Vec<(PathBuf, PathBuf)>>> = Arc::new(Mutex::new(Vec::new()));
    let dir2_root = dir2.path().to_path_buf();
    std::thread::scope(|scope| {
        for tid in 0..PATCH_THREADS {
            let cfg2 = Arc::clone(&cfg2);
            let pairs2 = Arc::clone(&pairs2);
            let dir2_root = &dir2_root;
            scope.spawn(move || {
                for i in 0..COUNTERS_PER_THREAD {
                    let bin = dir2_root.join(format!("b-{tid}-{i}"));
                    let model = dir2_root.join(format!("m-{tid}-{i}"));
                    patch_whisper_paths_in_config(&cfg2, &bin, &model).unwrap();
                    pairs2.lock().unwrap().push((bin, model));
                }
            });
        }
        for tid in 0..COUNTER_THREADS {
            let cfg2 = Arc::clone(&cfg2);
            let ai_draft = &ai_draft;
            scope.spawn(move || {
                for i in 0..COUNTERS_PER_THREAD {
                    let key = format!("u{tid}_{i}");
                    update_config_toml(&cfg2, |root| {
                        let mut counters = root
                            .get("counters")
                            .and_then(Value::as_table)
                            .cloned()
                            .unwrap_or_default();
                        counters.insert(key, Value::Integer(1));
                        root.insert("counters".to_owned(), Value::Table(counters));
                        Ok(())
                    })
                    .unwrap();
                    ai_draft
                        .save_ai_settings_to_file(&cfg2, false, false)
                        .unwrap();
                }
            });
        }
    });

    let root2 = read_table(&cfg2);
    let ai2 = ai_table(&root2);
    let observed_pair = (
        table_path(ai2, "whisper_cpp_bin").unwrap(),
        table_path(ai2, "whisper_cpp_model").unwrap(),
    );
    let known_pairs = pairs2.lock().unwrap();
    assert!(
        known_pairs
            .iter()
            .any(|(b, m)| b == &observed_pair.0 && m == &observed_pair.1),
        "observed whisper path pair must be one intact patch pair, got {observed_pair:?}"
    );
    assert_eq!(table_string(ai2, "api_key").as_deref(), Some("sk-keep"));

    assert_no_hidden_leftovers(dir.path());
    assert_no_hidden_leftovers(dir2.path());
}

#[test]
fn ai_config_debug_redacts_api_key_and_keeps_eq_clone() {
    let cfg = AiConfig {
        api_key: "sk-super-secret-value-123456789".to_owned(),
        base_url: "https://api.example.com/v1".to_owned(),
        ..AiConfig::default()
    };
    let debug = format!("{cfg:?}");
    assert!(debug.contains("***REDACTED***"), "debug: {debug}");
    assert!(
        !debug.contains("sk-super-secret-value-123456789"),
        "debug leaked api_key: {debug}"
    );
    assert!(!format!("{cfg:#?}").contains("sk-super-secret-value-123456789"));
    assert_eq!(cfg, cfg.clone());

    let empty = AiConfig::default();
    let empty_debug = format!("{empty:?}");
    assert!(
        empty_debug.contains("api_key: \"\""),
        "empty api_key should render as empty string: {empty_debug}"
    );
}

#[test]
fn stale_hidden_config_temps_cleanup_removes_only_old_hidden_files() {
    const CHILD_ENV: &str = "ENGLISH_AI_STALE_CLEANUP_CHILD";
    const TEST_NAME: &str = "stale_hidden_config_temps_cleanup_removes_only_old_hidden_files";

    if std::env::var_os(CHILD_ENV).is_none() {
        // Compute the module-qualified test name so `--exact` matches whether this file is
        // compiled standalone or inside a consolidated umbrella test binary (`suite_ai`).
        let qualified_name = match module_path!().split_once("::") {
            Some((_, rest)) if !rest.is_empty() => format!("{rest}::{TEST_NAME}"),
            _ => TEST_NAME.to_owned(),
        };
        // Run in a fresh child process so process-global `CLEANUP_ONCE` is guaranteed unfired,
        // regardless of test ordering or --test-threads settings in the parent process.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg(&qualified_name)
            .arg("--exact")
            .arg("--nocapture")
            .env(CHILD_ENV, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "stale cleanup child failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
        assert!(
            stdout.contains("1 passed"),
            "child must actually execute `{qualified_name}` (got 0 passed):\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        return;
    }

    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(&cfg_path, "[ai]\napi_key = \"sk-stay\"\n").unwrap();

    let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    let recent = SystemTime::now() - Duration::from_secs(60 * 60);

    let stale_prev = dir.path().join(".config-prev-1-100-0.toml");
    let stale_tmp = dir.path().join(".config-tmp-2-200-1.toml");
    let fresh_prev = dir.path().join(".config-prev-3-300-2.toml");
    let fresh_tmp = dir.path().join(".config-tmp-4-400-3.toml");
    let wrong_ext = dir.path().join(".config-prev-5-500-4.txt");
    let non_hidden = dir.path().join("config-prev-6-600-5.toml");
    let other_hidden = dir.path().join(".other-hidden.toml");

    for p in [
        &stale_prev,
        &stale_tmp,
        &fresh_prev,
        &fresh_tmp,
        &wrong_ext,
        &non_hidden,
        &other_hidden,
    ] {
        std::fs::write(p, b"stale secret key = 1\n").unwrap();
    }

    for (p, mtime) in [
        (&stale_prev, old),
        (&stale_tmp, old),
        (&fresh_prev, SystemTime::now()),
        (&fresh_tmp, recent),
        (&wrong_ext, old),
        (&non_hidden, old),
        (&other_hidden, old),
    ] {
        let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(mtime))
            .unwrap();
    }

    update_config_toml(&cfg_path, |_root| Ok(())).unwrap();

    assert!(!stale_prev.exists(), "stale .config-prev must be removed");
    assert!(!stale_tmp.exists(), "stale .config-tmp must be removed");
    assert!(fresh_prev.exists(), "recent .config-prev must be kept");
    assert!(fresh_tmp.exists(), "recent .config-tmp must be kept");
    assert!(wrong_ext.exists(), "non-.toml suffix must be kept");
    assert!(
        non_hidden.exists(),
        "dotless normal config file must be kept"
    );
    assert!(other_hidden.exists(), "unrelated hidden file must be kept");
    assert_eq!(
        table_string(ai_table(&read_table(&cfg_path)), "api_key").as_deref(),
        Some("sk-stay")
    );
}

#[cfg(unix)]
#[test]
fn unix_config_and_replacements_always_use_0600() {
    use std::os::unix::fs::PermissionsExt;

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }
    fn chmod_0644(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(mode_of(path), 0o644);
    }

    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");

    update_config_toml(&cfg_path, |root| {
        root.insert("k".to_owned(), Value::Integer(1));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        mode_of(&cfg_path),
        0o600,
        "newly created config must be 0600"
    );

    chmod_0644(&cfg_path);
    update_config_toml(&cfg_path, |root| {
        root.insert("k".to_owned(), Value::Integer(2));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        mode_of(&cfg_path),
        0o600,
        "update_config_toml must tighten 0644"
    );

    chmod_0644(&cfg_path);
    AiConfig::default()
        .save_ai_settings_to_file(&cfg_path, false, false)
        .unwrap();
    assert_eq!(
        mode_of(&cfg_path),
        0o600,
        "save_ai_settings_to_file must tighten 0644"
    );

    chmod_0644(&cfg_path);
    let bin = dir.path().join("bin/whisper-cli");
    let model = dir.path().join("models/ggml.bin");
    patch_whisper_paths_in_config(&cfg_path, &bin, &model).unwrap();
    assert_eq!(
        mode_of(&cfg_path),
        0o600,
        "patch_whisper_paths_in_config must tighten 0644"
    );

    chmod_0644(&cfg_path);
    AiConfig {
        api_key: "sk-0600-check".to_owned(),
        ..AiConfig::default()
    }
    .save_to_file(&cfg_path)
    .unwrap();
    assert_eq!(mode_of(&cfg_path), 0o600, "save_to_file must tighten 0644");

    // Also ensure creating a brand new config via patch_whisper_paths_in_config is 0600.
    let cfg2 = dir.path().join("sub").join("config.toml");
    patch_whisper_paths_in_config(&cfg2, &bin, &model).unwrap();
    assert_eq!(mode_of(&cfg2), 0o600);

    // No leftover 0644 (or any other) temporary files in either directory.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    assert_eq!(
        std::fs::read_dir(cfg2.parent().unwrap()).unwrap().count(),
        1
    );
    assert_no_hidden_leftovers(dir.path());
    assert_no_hidden_leftovers(cfg2.parent().unwrap());
}
