use std::sync::Arc;
use std::thread;

use english_ai::{read_config_string_subtable, update_config_toml};
use tempfile::tempdir;
use toml::Value;

#[test]
fn config_patch_study_scope_without_touching_ai_or_audio() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        r#"[ai]
api_key = "sk-keep-me"
base_url = "https://api.deepseek.com/v1"
custom_keep = "yes"

[audio]
input_device_id = "mic-42"
"#,
    )
    .unwrap();

    update_config_toml(&cfg_path, |root| {
        let study = root
            .entry("study".to_owned())
            .or_insert_with(|| Value::Table(Default::default()));
        if !study.is_table() {
            *study = Value::Table(Default::default());
        }
        let study_tbl = study.as_table_mut().unwrap();
        let scope = study_tbl
            .entry("exam_wordbook_scope".to_owned())
            .or_insert_with(|| Value::Table(Default::default()));
        if !scope.is_table() {
            *scope = Value::Table(Default::default());
        }
        scope
            .as_table_mut()
            .unwrap()
            .insert("cet4-core".to_owned(), Value::String("full".to_owned()));
        Ok(())
    })
    .unwrap();

    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    let parsed: toml::map::Map<String, Value> = toml::from_str(&raw).unwrap();
    assert_eq!(parsed["ai"]["api_key"].as_str(), Some("sk-keep-me"));
    assert_eq!(parsed["ai"]["custom_keep"].as_str(), Some("yes"));
    assert_eq!(parsed["audio"]["input_device_id"].as_str(), Some("mic-42"));
    assert_eq!(
        parsed["study"]["exam_wordbook_scope"]["cet4-core"].as_str(),
        Some("full")
    );
}

#[test]
fn config_patch_study_rejects_corrupt_toml_without_overwriting() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let broken = b"[study\nthis is not valid toml = = =\n";
    std::fs::write(&cfg_path, broken).unwrap();

    let res = update_config_toml(&cfg_path, |root| {
        root.insert("study".to_owned(), Value::Table(Default::default()));
        Ok(())
    });
    assert!(res.is_err(), "corrupt TOML must be rejected");
    assert_eq!(
        std::fs::read(&cfg_path).unwrap(),
        broken,
        "corrupt config.toml bytes must remain untouched"
    );
    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "no leftover temp files allowed: {entries:?}"
    );
}

#[test]
fn concurrent_config_toml_patches_for_ai_audio_and_study_lose_no_keys() {
    let dir = tempdir().unwrap();
    let cfg_path = Arc::new(dir.path().join("config.toml"));

    let mut handles = Vec::new();
    for i in 0..8 {
        let p = Arc::clone(&cfg_path);
        handles.push(thread::spawn(move || {
            update_config_toml(&p, |root| {
                let sec = root
                    .entry("ai".to_owned())
                    .or_insert_with(|| Value::Table(Default::default()))
                    .as_table_mut()
                    .unwrap();
                sec.insert(format!("k_{i}"), Value::String(format!("v_{i}")));
                Ok(())
            })
            .unwrap();
        }));
    }
    for (slug, val) in [
        ("cet4-core", "full"),
        ("cet6-core", "core"),
        ("ky-core", "full"),
    ] {
        let p = Arc::clone(&cfg_path);
        handles.push(thread::spawn(move || {
            update_config_toml(&p, |root| {
                let study = root
                    .entry("study".to_owned())
                    .or_insert_with(|| Value::Table(Default::default()))
                    .as_table_mut()
                    .unwrap();
                let scope = study
                    .entry("exam_wordbook_scope".to_owned())
                    .or_insert_with(|| Value::Table(Default::default()))
                    .as_table_mut()
                    .unwrap();
                scope.insert(slug.to_owned(), Value::String(val.to_owned()));
                Ok(())
            })
            .unwrap();
        }));
    }
    for i in 0..4 {
        let p = Arc::clone(&cfg_path);
        handles.push(thread::spawn(move || {
            update_config_toml(&p, |root| {
                let audio = root
                    .entry("audio".to_owned())
                    .or_insert_with(|| Value::Table(Default::default()))
                    .as_table_mut()
                    .unwrap();
                audio.insert(format!("dev_{i}"), Value::String(format!("id_{i}")));
                Ok(())
            })
            .unwrap();
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    let raw = std::fs::read_to_string(&*cfg_path).unwrap();
    let parsed: toml::map::Map<String, Value> = toml::from_str(&raw).unwrap();
    for i in 0..8 {
        assert_eq!(
            parsed["ai"][&format!("k_{i}")].as_str(),
            Some(format!("v_{i}").as_str())
        );
    }
    for i in 0..4 {
        assert_eq!(
            parsed["audio"][&format!("dev_{i}")].as_str(),
            Some(format!("id_{i}").as_str())
        );
    }
    let scopes = read_config_string_subtable(&cfg_path, "study", "exam_wordbook_scope");
    assert_eq!(scopes.get("cet4-core").map(String::as_str), Some("full"));
    assert_eq!(scopes.get("cet6-core").map(String::as_str), Some("core"));
    assert_eq!(scopes.get("ky-core").map(String::as_str), Some("full"));
}

#[test]
fn read_config_string_subtable_returns_only_strings_and_handles_missing_or_bad_toml() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("missing.toml");
    assert!(read_config_string_subtable(&missing, "study", "exam_wordbook_scope").is_empty());

    let bad = dir.path().join("bad.toml");
    let bad_bytes = b"[study\nbroken ===";
    std::fs::write(&bad, bad_bytes).unwrap();
    assert!(read_config_string_subtable(&bad, "study", "exam_wordbook_scope").is_empty());
    assert_eq!(std::fs::read(&bad).unwrap(), bad_bytes);

    let mixed = dir.path().join("mixed.toml");
    std::fs::write(
        &mixed,
        r#"[study.exam_wordbook_scope]
cet4-core = "full"
cet6-core = 123
ky-core = true
valid-extra = "core"
"#,
    )
    .unwrap();
    let got = read_config_string_subtable(&mixed, "study", "exam_wordbook_scope");
    assert_eq!(got.len(), 2);
    assert_eq!(got.get("cet4-core").map(String::as_str), Some("full"));
    assert_eq!(got.get("valid-extra").map(String::as_str), Some("core"));
}
