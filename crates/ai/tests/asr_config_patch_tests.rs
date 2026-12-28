use std::path::PathBuf;

use english_ai::{AiClient, AiConfig, patch_whisper_paths_in_config};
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
