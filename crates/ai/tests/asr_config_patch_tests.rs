use std::path::PathBuf;
use std::sync::Arc;

use english_ai::{
    AiClient, AiConfig, patch_whisper_model_in_config, patch_whisper_paths_in_config,
};
use tempfile::tempdir;

#[test]
fn patch_preserves_api_key_custom_keys_and_audio_section() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        r#"[ai]
base_url = "https://custom.example/v1"
api_key = "sk-existing-secret-key-123456"
model = "my-model"
custom_keep = 42

[audio]
preferred_input_label = "USB Mic"
"#,
    )
    .unwrap();

    let bin = dir.path().join("assets/asr/bin/whisper-cli");
    let model = dir.path().join("assets/asr/models/ggml-base.en.bin");
    patch_whisper_paths_in_config(&cfg_path, &bin, &model).unwrap();

    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(
        raw.contains("sk-existing-secret-key-123456"),
        "file API key preserved"
    );
    assert!(raw.contains("https://custom.example/v1"));
    assert!(raw.contains("42"));
    assert!(raw.contains("USB Mic"), "[audio] section preserved");

    let (loaded, _) = AiConfig::load_with_sources(Some(&cfg_path));
    assert_eq!(loaded.api_key, "sk-existing-secret-key-123456");
    assert_eq!(loaded.whisper_cpp_bin.as_deref(), Some(bin.as_path()));
    assert_eq!(loaded.whisper_cpp_model.as_deref(), Some(model.as_path()));
    let client = AiClient::from_config(loaded).unwrap();
    assert!(
        client.uses_local_whisper(),
        "loaded AiClient has local whisper bin configured"
    );

    // No leftover temp/prev config files.
    let leftovers: Vec<PathBuf> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "no hidden temp config files left: {leftovers:?}"
    );
}

#[test]
fn patch_whisper_model_only_leaves_bin_and_other_sections_intact() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let orig_bin = dir.path().join("homebrew/bin/whisper-cli");
    std::fs::write(
        &cfg_path,
        format!(
            "[ai]\napi_key = \"sk-keep-model-only\"\nwhisper_cpp_bin = \"{}\"\ncustom_keep = 99\n\n[audio]\npreferred_input_label = \"Studio Mic\"\n",
            orig_bin.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    let new_model = dir.path().join("assets/asr/models/ggml-small.en.bin");
    patch_whisper_model_in_config(&cfg_path, &new_model).unwrap();

    let (loaded, _) = AiConfig::load_with_sources(Some(&cfg_path));
    assert_eq!(loaded.api_key, "sk-keep-model-only");
    assert_eq!(loaded.whisper_cpp_bin.as_deref(), Some(orig_bin.as_path()));
    assert_eq!(
        loaded.whisper_cpp_model.as_deref(),
        Some(new_model.as_path())
    );
    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(raw.contains("custom_keep = 99"));
    assert!(raw.contains("Studio Mic"));
}

#[test]
fn concurrent_model_patch_and_bin_patch_do_not_lose_keys() {
    let dir = tempdir().unwrap();
    let cfg_path = Arc::new(dir.path().join("config.toml"));
    std::fs::write(
        cfg_path.as_ref(),
        "[ai]\napi_key = \"sk-concurrent-secret\"\ncustom_keep = \"yes\"\n\n[audio]\npreferred_input_label = \"Deck Mic\"\n",
    )
    .unwrap();

    let bin = Arc::new(dir.path().join("assets/asr/bin/whisper-cli"));
    let model1 = Arc::new(dir.path().join("assets/asr/models/ggml-tiny.en.bin"));
    let model2 = Arc::new(dir.path().join("assets/asr/models/ggml-small.en.bin"));

    let mut handles = Vec::new();
    for i in 0..8 {
        let p = Arc::clone(&cfg_path);
        let b = Arc::clone(&bin);
        let m1 = Arc::clone(&model1);
        let m2 = Arc::clone(&model2);
        handles.push(std::thread::spawn(move || {
            for _ in 0..5 {
                if i % 2 == 0 {
                    patch_whisper_paths_in_config(&p, &b, &m1).unwrap();
                } else {
                    patch_whisper_model_in_config(&p, &m2).unwrap();
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let (loaded, _) = AiConfig::load_with_sources(Some(cfg_path.as_ref()));
    assert_eq!(loaded.api_key, "sk-concurrent-secret");
    assert_eq!(loaded.whisper_cpp_bin.as_deref(), Some(bin.as_path()));
    assert!(
        loaded.whisper_cpp_model.as_deref() == Some(model1.as_path())
            || loaded.whisper_cpp_model.as_deref() == Some(model2.as_path())
    );
    let raw = std::fs::read_to_string(cfg_path.as_ref()).unwrap();
    assert!(raw.contains("custom_keep = \"yes\""));
    assert!(raw.contains("Deck Mic"));

    // Corrupt TOML must fail without overwriting original bytes or leaving temp files.
    let corrupt_path = dir.path().join("corrupt.toml");
    let corrupt_bytes = b"[ai\nbroken = ";
    std::fs::write(&corrupt_path, corrupt_bytes).unwrap();
    assert!(patch_whisper_model_in_config(&corrupt_path, &model2).is_err());
    assert_eq!(std::fs::read(&corrupt_path).unwrap(), corrupt_bytes);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftovers.is_empty());
}
