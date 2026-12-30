use super::common;

use std::collections::HashSet;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use antd_rune::prelude::*;
use english_ai::{AiConfig, ConfigValueSource};
use english_app::asr_manager::OfflineAsrInstallOptions;
use english_app::paths::AppPaths;
use english_app::{AppState, GrowthTab, NavRoute};
use english_storage::{
    AsrBundleFormat, AsrBundleLimits, WHISPER_SMALL_EN_FILENAME, WHISPER_TINY_EN_FILENAME,
    WhisperModelTier,
};
use rune::TextEdit;
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn make_fake_bundle_zip(exe_payload: &[u8]) -> Vec<u8> {
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut cur);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("Release/whisper-cli", opts).unwrap();
        zw.write_all(exe_payload).unwrap();
        zw.start_file("Release/ggml.dll", opts).unwrap();
        zw.write_all(b"FAKE-DLL-LIB-BYTES").unwrap();
        zw.finish().unwrap();
    }
    cur.into_inner()
}

fn make_fake_model(tag: &str) -> Vec<u8> {
    let mut v = b"lmgg".to_vec();
    v.extend_from_slice(format!("FAKE-GGML-MODEL-{tag}").as_bytes());
    v
}

enum MockBody {
    Static(Vec<u8>),
    Slow {
        body: Vec<u8>,
        sent_bytes: Arc<AtomicUsize>,
    },
}

struct MockServer {
    url: String,
    stop: Arc<AtomicBool>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn spawn_mock(routes: Vec<(&'static str, MockBody)>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let routes = Arc::new(routes);
    let stop_bg = Arc::clone(&stop);

    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !stop_bg.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    let routes_c = Arc::clone(&routes);
                    let stop_c = Arc::clone(&stop_bg);
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 2048];
                        let n = sock.read(&mut buf).unwrap_or(0);
                        let head = String::from_utf8_lossy(&buf[..n]);
                        let path = head
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("");
                        for (p, body) in routes_c.iter() {
                            if *p == path {
                                match body {
                                    MockBody::Static(b) => {
                                        let hdr = format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            b.len()
                                        );
                                        let _ = sock.write_all(hdr.as_bytes());
                                        let _ = sock.write_all(b);
                                    }
                                    MockBody::Slow { body, sent_bytes } => {
                                        let hdr = format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        );
                                        let _ = sock.write_all(hdr.as_bytes());
                                        for chunk in body.chunks(16 * 1024) {
                                            if stop_c.load(Ordering::SeqCst) {
                                                break;
                                            }
                                            if sock.write_all(chunk).is_err() {
                                                break;
                                            }
                                            sent_bytes.fetch_add(chunk.len(), Ordering::SeqCst);
                                            std::thread::sleep(Duration::from_millis(20));
                                        }
                                    }
                                }
                                let _ = sock.flush();
                                return;
                            }
                        }
                        let _ =
                            sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    MockServer {
        url: format!("http://{addr}"),
        stop,
    }
}

fn options_for(
    server_url: &str,
    bin_zip: &[u8],
    model: &[u8],
    asr_root: std::path::PathBuf,
) -> OfflineAsrInstallOptions {
    OfflineAsrInstallOptions {
        bin_url: format!("{server_url}/whisper-bin.zip"),
        model_url: format!("{server_url}/model.bin"),
        format: AsrBundleFormat::Zip,
        bin_sha256: Some(sha256_hex(bin_zip)),
        bin_bytes: Some(bin_zip.len() as u64),
        model_sha256: Some(sha256_hex(model)),
        model_bytes: Some(model.len() as u64),
        model_file_name: "ggml-base.en.bin".to_owned(),
        asr_root,
        limits: AsrBundleLimits::default(),
        model_only: false,
    }
}

#[test]
fn asr_install_success_writes_config_only_reloads_client_and_excludes_paths_from_backups() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut state = new_state(&root);

    let bin_zip = make_fake_bundle_zip(b"FAKE-WHISPER-CLI-BINARY-BYTES");
    let model = make_fake_model("GOOD-01");
    let asr_root = state.paths.assets_dir.join("asr");
    let server = spawn_mock(vec![
        ("/whisper-bin.zip", MockBody::Static(bin_zip.clone())),
        ("/model.bin", MockBody::Static(model.clone())),
    ]);

    // Pre-existing config.toml with API key and [audio] section.
    std::fs::write(
        &state.paths.config_path,
        "[ai]\napi_key = \"sk-file-key-must-survive-123\"\nbase_url = \"https://existing.example/v1\"\n\n[audio]\ncustom_device_tag = \"mic-keep-7\"\n",
    )
    .unwrap();

    let opts = options_for(&server.url, &bin_zip, &model, asr_root.clone());
    state.download_and_install_offline_asr_with_options(opts);
    assert!(state.settings.asr_installing);

    common::wait_until(&mut state, "ASR install finished ok", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });

    let installed_bin = asr_root.join("bin/whisper-cli");
    let installed_model = asr_root.join("models/ggml-base.en.bin");
    assert_eq!(
        std::fs::read(&installed_bin).unwrap(),
        b"FAKE-WHISPER-CLI-BINARY-BYTES"
    );
    assert_eq!(std::fs::read(&installed_model).unwrap(), model);
    assert!(asr_root.join("bin/ggml.dll").is_file());

    assert!(
        state.ai.uses_local_whisper(),
        "reloaded AiClient uses offline whisper"
    );
    assert_eq!(
        state.settings.ai_config.whisper_cpp_bin.as_deref(),
        Some(installed_bin.as_path())
    );
    assert_eq!(
        state.settings.ai_config.whisper_cpp_model.as_deref(),
        Some(installed_model.as_path())
    );
    assert!(
        state
            .settings
            .settings_draft
            .whisper_cpp_bin_edit
            .text
            .contains("whisper-cli")
    );

    let cfg_text = std::fs::read_to_string(&state.paths.config_path).unwrap();
    assert!(cfg_text.contains("sk-file-key-must-survive-123"));
    assert!(cfg_text.contains("mic-keep-7"));
    assert!(cfg_text.contains("https://existing.example/v1"));
    // TOML escapes `\` on Windows and stored paths may normalize `/` to `\`;
    // assert on parsed `Path` values (component comparison) rather than raw strings.
    let cfg_toml: toml::Value = toml::from_str(&cfg_text).unwrap();
    let cfg_ai = cfg_toml.get("ai").and_then(|v| v.as_table()).unwrap();
    assert_eq!(
        cfg_ai
            .get("whisper_cpp_model")
            .and_then(|v| v.as_str())
            .map(std::path::Path::new),
        Some(installed_model.as_path())
    );
    assert_eq!(
        cfg_ai
            .get("whisper_cpp_bin")
            .and_then(|v| v.as_str())
            .map(std::path::Path::new),
        Some(installed_bin.as_path())
    );

    // Persisted reload matches installed paths.
    let (reloaded, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        reloaded.whisper_cpp_bin.as_deref(),
        Some(installed_bin.as_path())
    );
    assert_eq!(
        reloaded.whisper_cpp_model.as_deref(),
        Some(installed_model.as_path())
    );

    // No staging or download temp files left.
    let leftovers: Vec<String> = std::fs::read_dir(&asr_root)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(
        leftovers.is_empty(),
        "hidden temp/staging leftovers in asr_root: {leftovers:?}"
    );

    // User JSON and ZIP backups never contain ASR machine paths or keys.
    common::refresh_and_wait(&mut state);
    let json_out = root.join("export.json");
    state.export_user_data_to_path(json_out.clone());
    common::wait_until(&mut state, "json export done", |s| {
        matches!(
            s.backup.export_status,
            english_app::events::AsyncStatus::Ready(_)
        )
    });
    let j = std::fs::read_to_string(&json_out).unwrap();
    assert!(!text_contains_path(&j, &asr_root));
    assert!(!j.contains("whisper_cpp_bin") && !j.contains("whisper_cpp_model"));

    let zip_out = root.join("export.zip");
    state.export_user_data_zip_to_path(zip_out.clone());
    common::wait_until(&mut state, "zip export done", |s| {
        matches!(
            s.backup.export_status,
            english_app::events::AsyncStatus::Ready(_)
        )
    });
    let zf = std::fs::File::open(&zip_out).unwrap();
    let mut za = zip::ZipArchive::new(zf).unwrap();
    let mut bjson = String::new();
    za.by_name("backup.json")
        .unwrap()
        .read_to_string(&mut bjson)
        .unwrap();
    assert!(!text_contains_path(&bjson, &asr_root));
    assert!(!bjson.contains("whisper_cpp_bin") && !bjson.contains("whisper_cpp_model"));
}

fn text_contains_path(haystack: &str, path: &std::path::Path) -> bool {
    let raw = path.to_string_lossy();
    haystack.contains(raw.as_ref())
        || haystack.contains(&raw.replace('\\', "\\\\"))
        || haystack.contains(&raw.replace('\\', "/"))
}

#[test]
fn bad_model_magic_or_bad_bin_hash_never_clobbers_old_config_or_model() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut state = new_state(&root);
    let asr_root = state.paths.assets_dir.join("asr");
    std::fs::create_dir_all(asr_root.join("models")).unwrap();

    let old_model_bytes = b"OLD-MODEL-BYTES-KEEP-ME".to_vec();
    std::fs::write(asr_root.join("models/ggml-base.en.bin"), &old_model_bytes).unwrap();
    std::fs::write(
        &state.paths.config_path,
        "[ai]\nwhisper_cpp_bin = \"/old/bin/whisper-cli\"\nwhisper_cpp_model = \"/old/models/old-model.bin\"\n",
    )
    .unwrap();

    let bin_zip = make_fake_bundle_zip(b"NEW-EXE");
    // Bad magic model whose SHA/bytes we even supply matching -> magic guard must still reject it.
    let bad_model = b"<html><body>404 Not Found</body></html>".to_vec();
    let server = spawn_mock(vec![
        ("/whisper-bin.zip", MockBody::Static(bin_zip.clone())),
        ("/model.bin", MockBody::Static(bad_model.clone())),
    ]);

    // A) Model magic invalid -> config unchanged and old model bytes intact.
    let opts = options_for(&server.url, &bin_zip, &bad_model, asr_root.clone());
    state.download_and_install_offline_asr_with_options(opts);
    common::wait_until(&mut state, "bad magic model install fails", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| !*ok)
    });
    let cfg1 = std::fs::read_to_string(&state.paths.config_path).unwrap();
    assert!(cfg1.contains("/old/bin/whisper-cli") && cfg1.contains("/old/models/old-model.bin"));
    assert_eq!(
        std::fs::read(asr_root.join("models/ggml-base.en.bin")).unwrap(),
        old_model_bytes
    );

    // B) Bin SHA mismatch -> rejected before swap, config and bin untouched.
    let mut opts_bad_sha = options_for(
        &server.url,
        &bin_zip,
        &make_fake_model("OK"),
        asr_root.clone(),
    );
    // Re-serve good model on separate server? Simpler bin hash fails first so model content irrelevant.
    opts_bad_sha.bin_sha256 =
        Some("0000000000000000000000000000000000000000000000000000000000000000".to_owned());
    state.download_and_install_offline_asr_with_options(opts_bad_sha);
    common::wait_until(&mut state, "bad bin sha install fails", |s| {
        !s.settings.asr_installing
    });
    let cfg2 = std::fs::read_to_string(&state.paths.config_path).unwrap();
    assert!(cfg2.contains("/old/bin/whisper-cli") && cfg2.contains("/old/models/old-model.bin"));
    assert_eq!(
        std::fs::read(asr_root.join("models/ggml-base.en.bin")).unwrap(),
        old_model_bytes
    );
}

#[test]
fn cancel_mid_model_download_cleans_partial_files_and_leaves_config_untouched() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut state = new_state(&root);
    let asr_root = state.paths.assets_dir.join("asr");

    let bin_zip = make_fake_bundle_zip(b"CANCEL-TEST-EXE");
    let mut big_model = b"lmgg".to_vec();
    big_model.resize(4 * 1024 * 1024, b'x'); // 4 MiB slow stream (~5s without cancel)

    let model_bytes_sent = Arc::new(AtomicUsize::new(0));
    let server = spawn_mock(vec![
        ("/whisper-bin.zip", MockBody::Static(bin_zip.clone())),
        (
            "/model.bin",
            MockBody::Slow {
                body: big_model,
                sent_bytes: Arc::clone(&model_bytes_sent),
            },
        ),
    ]);
    let opts = OfflineAsrInstallOptions {
        bin_url: format!("{}/whisper-bin.zip", server.url),
        model_url: format!("{}/model.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: Some(sha256_hex(&bin_zip)),
        bin_bytes: Some(bin_zip.len() as u64),
        model_sha256: None,
        model_bytes: None,
        model_file_name: "ggml-base.en.bin".to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: false,
    };
    state.download_and_install_offline_asr_with_options(opts);
    assert!(state.settings.asr_installing);

    // Cancel only once model download has actually started and streamed bytes:
    // the server confirms >=64 KiB of /model.bin body written (~4s of stream left),
    // and the client progress stage confirms the model (2/2) download stage (bin
    // stages cap at 44%, so this cannot pass during bin download/staging).
    let min_model_bytes = 64 * 1024usize;
    common::wait_until(&mut state, "model download streaming in progress", |s| {
        model_bytes_sent.load(Ordering::SeqCst) >= min_model_bytes
            && s.settings.asr_installing
            && s.settings
                .asr_install_stage
                .as_deref()
                .is_some_and(|stage| stage.contains("ggml"))
    });
    state.cancel_offline_asr_install();

    common::wait_until(
        &mut state,
        "cancel finishes and resets installing flag",
        |s| {
            !s.settings.asr_installing
                && s.settings
                    .asr_install_notice
                    .as_ref()
                    .is_some_and(|(ok, msg)| !*ok && msg.contains("已取消"))
        },
    );

    assert!(
        model_bytes_sent.load(Ordering::SeqCst) >= min_model_bytes,
        "mock server must have streamed model body bytes before cancel"
    );
    assert!(
        state
            .settings
            .asr_install_notice
            .as_ref()
            .is_some_and(|(ok, msg)| !*ok && msg.contains("模型下载")),
        "cancel must abort in the model download branch, got {:?}",
        state.settings.asr_install_notice
    );
    assert!(!state.settings.asr_installing);
    assert!(state.settings.asr_cancel_flag.is_none());
    if state.paths.config_path.is_file() {
        let cfg = std::fs::read_to_string(&state.paths.config_path).unwrap();
        assert!(
            !cfg.contains("ggml-base.en.bin"),
            "cancelled install never writes model path to config.toml"
        );
    }
    assert!(
        !asr_root.join("models/ggml-base.en.bin").exists(),
        "no partial model installed"
    );

    let hidden: Vec<String> = std::fs::read_dir(&asr_root)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    n.contains(".tmp")
                        || n.starts_with(".asr-staging")
                        || n.starts_with(".bin-download")
                        || n.starts_with(".model-download")
                })
                .collect()
        })
        .unwrap_or_default();
    assert!(
        hidden.is_empty(),
        "temp download/staging files cleaned after cancel: {hidden:?}"
    );
}

#[test]
fn settings_offline_asr_buttons_render_in_light_and_dark_without_duplicate_keys() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 960.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.2);

    for needle in [
        "set-download-offline-asr",
        "set-cancel-offline-asr",
        "set-offline-whisper-tier",
    ] {
        let elems = rt.elements();
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.contains(needle))),
            "expected key containing {needle}"
        );
    }

    // Platform gate check for Homebrew button: macOS renders it, non-macOS does not.
    let has_brew = rt.elements().iter().any(|e| {
        !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.contains("set-detect-homebrew-whisper"))
    });
    #[cfg(target_os = "macos")]
    assert!(has_brew, "macOS must render set-detect-homebrew-whisper");
    #[cfg(not(target_os = "macos"))]
    assert!(
        !has_brew,
        "non-macOS must not render set-detect-homebrew-whisper"
    );

    // Selecting `small` with default timeout (<300) renders suggestion Alert + explicit 300s button;
    // also exercise homebrew_whisper_detecting = true loading state without panic.
    rt.update(|st, _| {
        st.select_whisper_model_tier(WhisperModelTier::Small);
        st.settings.homebrew_whisper_detecting = true;
    });
    rt.frame(0.25);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.contains("set-apply-whisper-timeout-300"))),
        "small tier + Default timeout <300 must render explicit 300s apply button"
    );

    rt.update(|st, _| {
        st.settings.homebrew_whisper_detecting = false;
        let dark_theme = ConfigProvider::new().dark(true).resolve();
        let dark_ui = UiCtx::new(
            dark_theme,
            st.locale.clone(),
            st.store.clone(),
            Rc::clone(&st.host),
        );
        st.route = NavRoute::GrowthSettings;
        st.growth_tab = GrowthTab::Settings;
        let _ = english_app::views::build_shell(st, &dark_ui);
    });
    rt.frame(0.3);
    let mut seen = HashSet::new();
    for e in rt.elements().iter().filter(|e| !e.exiting) {
        if let Some(k) = e.key.as_deref()
            && (k.starts_with("set-download-offline-asr")
                || k.starts_with("set-offline-whisper-tier")
                || k.starts_with("set-apply-whisper-timeout-300")
                || k.starts_with("set-detect-homebrew-whisper"))
        {
            assert!(seen.insert(k.to_owned()), "duplicate key {k}");
        }
    }
}

#[test]
fn small_and_tiny_tier_mock_install_updates_model_path_and_preserves_other_tier_files() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let asr_root = state.paths.assets_dir.join("asr");

    // Pre-existing ggml-base.en.bin must stay untouched when installing small & tiny.
    let base_path = asr_root.join("models/ggml-base.en.bin");
    std::fs::create_dir_all(base_path.parent().unwrap()).unwrap();
    let base_bytes = make_fake_model("EXISTING-BASE");
    std::fs::write(&base_path, &base_bytes).unwrap();

    let bin_zip = make_fake_bundle_zip(b"TIER-BUNDLE-CLI");
    let small_bytes = make_fake_model("SMALL-TIER-01");
    let tiny_bytes = make_fake_model("TINY-TIER-02");
    let server = spawn_mock(vec![
        ("/bin.zip", MockBody::Static(bin_zip.clone())),
        ("/small.bin", MockBody::Static(small_bytes.clone())),
        ("/tiny.bin", MockBody::Static(tiny_bytes.clone())),
    ]);

    let small_opts = OfflineAsrInstallOptions {
        bin_url: format!("{}/bin.zip", server.url),
        model_url: format!("{}/small.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: Some(sha256_hex(&bin_zip)),
        bin_bytes: Some(bin_zip.len() as u64),
        model_sha256: Some(sha256_hex(&small_bytes)),
        model_bytes: Some(small_bytes.len() as u64),
        model_file_name: WHISPER_SMALL_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: false,
    };
    state.download_and_install_offline_asr_with_options(small_opts);
    common::wait_until(&mut state, "small tier install finished", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });
    assert_eq!(
        state.settings.selected_whisper_model_tier,
        WhisperModelTier::Small
    );
    assert_eq!(std::fs::read(&base_path).unwrap(), base_bytes);
    assert_eq!(
        std::fs::read(asr_root.join("models").join(WHISPER_SMALL_EN_FILENAME)).unwrap(),
        small_bytes
    );
    assert_eq!(
        state.settings.ai_config.whisper_cpp_model.as_deref(),
        Some(
            asr_root
                .join("models")
                .join(WHISPER_SMALL_EN_FILENAME)
                .as_path()
        )
    );

    // Install tiny via model_only: updates config model to tiny while preserving base & small files!
    let tiny_opts = OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/tiny.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: None,
        bin_bytes: None,
        model_sha256: Some(sha256_hex(&tiny_bytes)),
        model_bytes: Some(tiny_bytes.len() as u64),
        model_file_name: WHISPER_TINY_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    };
    state.download_and_install_offline_asr_with_options(tiny_opts);
    common::wait_until(&mut state, "tiny model-only install finished", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });
    assert_eq!(
        state.settings.selected_whisper_model_tier,
        WhisperModelTier::Tiny
    );
    assert_eq!(std::fs::read(&base_path).unwrap(), base_bytes);
    assert_eq!(
        std::fs::read(asr_root.join("models").join(WHISPER_SMALL_EN_FILENAME)).unwrap(),
        small_bytes
    );
    assert_eq!(
        std::fs::read(asr_root.join("models").join(WHISPER_TINY_EN_FILENAME)).unwrap(),
        tiny_bytes
    );
}

#[test]
fn model_only_install_preserves_existing_whisper_cpp_bin_and_cancel_keeps_custom_model() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let asr_root = state.paths.assets_dir.join("asr");

    let custom_bin = dir.path().join("custom/bin/my-whisper-cli");
    let custom_model = dir.path().join("custom/models/my-custom.bin");
    std::fs::write(
        &state.paths.config_path,
        format!(
            "[ai]\napi_key = \"sk-model-only-key\"\nwhisper_cpp_bin = \"{}\"\nwhisper_cpp_model = \"{}\"\n",
            custom_bin.to_string_lossy().replace('\\', "\\\\"),
            custom_model.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();

    // 1. Bad magic model-only install leaves custom bin & custom model untouched.
    let bad_html = b"<html>bad gateway</html>".to_vec();
    let mut slow_model = b"lmgg".to_vec();
    slow_model.resize(4 * 1024 * 1024, b'S');
    let sent = Arc::new(AtomicUsize::new(0));
    let good_tiny = make_fake_model("GOOD-TINY-MODEL");

    let server = spawn_mock(vec![
        ("/bad.bin", MockBody::Static(bad_html.clone())),
        (
            "/slow.bin",
            MockBody::Slow {
                body: slow_model,
                sent_bytes: Arc::clone(&sent),
            },
        ),
        ("/good-tiny.bin", MockBody::Static(good_tiny.clone())),
    ]);

    state.download_and_install_offline_asr_with_options(OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/bad.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: None,
        bin_bytes: None,
        model_sha256: Some(sha256_hex(&bad_html)),
        model_bytes: Some(bad_html.len() as u64),
        model_file_name: WHISPER_TINY_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    });
    common::wait_until(&mut state, "bad magic rejected", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| !*ok)
    });
    let (cfg_bad, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        cfg_bad.whisper_cpp_bin.as_deref(),
        Some(custom_bin.as_path())
    );
    assert_eq!(
        cfg_bad.whisper_cpp_model.as_deref(),
        Some(custom_model.as_path())
    );

    // 2. Cancelled slow model-only install leaves custom model path untouched & cleans temps.
    state.download_and_install_offline_asr_with_options(OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/slow.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: None,
        bin_bytes: None,
        model_sha256: None,
        model_bytes: None,
        model_file_name: WHISPER_SMALL_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    });
    common::wait_until(&mut state, "slow model streaming", |s| {
        sent.load(Ordering::SeqCst) >= 64 * 1024 && s.settings.asr_installing
    });
    state.cancel_offline_asr_install();
    common::wait_until(&mut state, "cancel finished", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, msg)| !*ok && msg.contains("已取消"))
    });
    let (cfg_cancel, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        cfg_cancel.whisper_cpp_model.as_deref(),
        Some(custom_model.as_path())
    );

    // 3. Successful model-only install updates ONLY whisper_cpp_model and preserves custom_bin!
    state.download_and_install_offline_asr_with_options(OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/good-tiny.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: Some(sha256_hex(&good_tiny)),
        bin_bytes: Some(good_tiny.len() as u64),
        model_sha256: Some(sha256_hex(&good_tiny)),
        model_bytes: Some(good_tiny.len() as u64),
        model_file_name: WHISPER_TINY_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    });
    common::wait_until(&mut state, "model-only ok", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });
    let (cfg_ok, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        cfg_ok.whisper_cpp_bin.as_deref(),
        Some(custom_bin.as_path())
    );
    assert_eq!(
        cfg_ok.whisper_cpp_model.as_deref(),
        Some(
            asr_root
                .join("models")
                .join(WHISPER_TINY_EN_FILENAME)
                .as_path()
        )
    );
    assert_eq!(cfg_ok.api_key, "sk-model-only-key");
}

#[test]
fn tier_dropdown_selection_and_custom_path_save_never_overwrite_config_model() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    assert_eq!(
        state.settings.selected_whisper_model_tier,
        WhisperModelTier::Base
    );

    let custom_model = dir.path().join("my-custom/model-v3.bin");
    state.settings.settings_draft.whisper_cpp_model_edit =
        TextEdit::new(custom_model.to_string_lossy().into_owned());
    state.settings.settings_draft.whisper_paths_dirty = true;
    state.save_and_test_ai_config(false);
    state.drain_events();

    let before_bytes = std::fs::read(&state.paths.config_path).unwrap();
    // Toggle dropdown back and forth without clicking download/apply -> NEVER writes config.toml.
    state.select_whisper_model_tier(WhisperModelTier::Tiny);
    state.select_whisper_model_tier(WhisperModelTier::Small);
    state.select_whisper_model_tier(WhisperModelTier::Base);
    assert_eq!(
        std::fs::read(&state.paths.config_path).unwrap(),
        before_bytes
    );

    let (loaded, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        loaded.whisper_cpp_model.as_deref(),
        Some(custom_model.as_path())
    );
}

#[test]
fn homebrew_detect_and_timeout_suggestion_respect_custom_and_env_sources() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // 1. Timeout suggestion with Default source (<300): never auto-written, explicit call writes 300.
    state.select_whisper_model_tier(WhisperModelTier::Small);
    assert_eq!(
        state.settings.ai_config_sources.whisper_timeout_secs,
        ConfigValueSource::Default
    );
    assert_eq!(state.settings.ai_config.whisper_timeout_secs, 180);
    if state.paths.config_path.is_file() {
        assert!(
            !std::fs::read_to_string(&state.paths.config_path)
                .unwrap()
                .contains("whisper_timeout_secs")
        );
    }

    std::fs::write(
        &state.paths.config_path,
        "[ai]\napi_key = \"sk-keep-timeout\"\n",
    )
    .unwrap();
    state.apply_whisper_timeout_suggestion_300();
    common::wait_until(&mut state, "timeout 300 applied", |s| {
        s.settings.ai_config.whisper_timeout_secs == 300
            && s.settings.ai_config_sources.whisper_timeout_secs == ConfigValueSource::File
    });
    assert_eq!(
        state.settings.settings_draft.whisper_timeout_secs_edit.text,
        "300"
    );
    let (loaded_300, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(loaded_300.whisper_timeout_secs, 300);
    assert_eq!(loaded_300.api_key, "sk-keep-timeout");

    // 2. Custom File=120: apply_whisper_timeout_suggestion_300 is a strict no-op.
    std::fs::write(
        &state.paths.config_path,
        "[ai]\napi_key = \"sk-keep-120\"\nwhisper_timeout_secs = 120\n",
    )
    .unwrap();
    let (cfg_120, src_120) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    state.settings.ai_config = cfg_120;
    state.settings.ai_config_sources = src_120;
    assert_eq!(
        state.settings.ai_config_sources.whisper_timeout_secs,
        ConfigValueSource::File
    );
    state.apply_whisper_timeout_suggestion_300();
    std::thread::sleep(Duration::from_millis(50));
    state.drain_events();
    let (still_120, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(still_120.whisper_timeout_secs, 120);

    // 3. Env=150: apply_whisper_timeout_suggestion_300 never writes config.toml.
    let dir_env = tempdir().unwrap();
    let mut state_env = new_state(dir_env.path());
    std::fs::write(&state_env.paths.config_path, "[ai]\napi_key = \"sk-env\"\n").unwrap();
    state_env.settings.ai_config.whisper_timeout_secs = 150;
    state_env.settings.ai_config_sources.whisper_timeout_secs = ConfigValueSource::Env;
    state_env.apply_whisper_timeout_suggestion_300();
    std::thread::sleep(Duration::from_millis(50));
    state_env.drain_events();
    assert!(
        !std::fs::read_to_string(&state_env.paths.config_path)
            .unwrap()
            .contains("whisper_timeout_secs")
    );

    // 4. Unix Homebrew candidate detection: miss -> untouched; hit with existing model -> keeps model;
    // hit without model + installed managed model -> attaches managed model!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let asr_root = state.paths.assets_dir.join("asr");
        let brew_dir = dir.path().join("fake-brew");
        std::fs::create_dir_all(&brew_dir).unwrap();
        let good_cli = brew_dir.join("whisper-cli");
        std::fs::write(&good_cli, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&good_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 4a. All missing -> config untouched
        let cfg_before = std::fs::read(&state.paths.config_path).unwrap();
        state.detect_whisper_cli_with_candidates(
            vec![brew_dir.join("missing-cli")],
            Duration::from_millis(300),
        );
        common::wait_until(&mut state, "miss finished", |s| {
            !s.settings.homebrew_whisper_detecting && s.settings.homebrew_whisper_notice.is_some()
        });
        assert!(!state.settings.homebrew_whisper_notice.as_ref().unwrap().0);
        assert_eq!(std::fs::read(&state.paths.config_path).unwrap(), cfg_before);

        // 4b. Hit with existing non-empty model -> preserves existing model
        let existing_model = dir.path().join("existing-model.bin");
        std::fs::write(
            &state.paths.config_path,
            format!(
                "[ai]\napi_key = \"sk-brew\"\nwhisper_cpp_model = \"{}\"\n",
                existing_model.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        state
            .detect_whisper_cli_with_candidates(vec![good_cli.clone()], Duration::from_millis(500));
        common::wait_until(&mut state, "hit keeping model", |s| {
            !s.settings.homebrew_whisper_detecting
                && s.settings
                    .homebrew_whisper_notice
                    .as_ref()
                    .is_some_and(|(ok, _)| *ok)
        });
        let (cfg_h1, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
        assert_eq!(cfg_h1.whisper_cpp_bin.as_deref(), Some(good_cli.as_path()));
        assert_eq!(
            cfg_h1.whisper_cpp_model.as_deref(),
            Some(existing_model.as_path())
        );
        assert_eq!(cfg_h1.api_key, "sk-brew");

        // 4c. Hit with no configured model + installed managed model -> auto-attaches managed model
        let managed_small = asr_root.join("models").join(WHISPER_SMALL_EN_FILENAME);
        std::fs::create_dir_all(managed_small.parent().unwrap()).unwrap();
        std::fs::write(&managed_small, make_fake_model("MANAGED-SMALL")).unwrap();
        std::fs::write(&state.paths.config_path, "[ai]\napi_key = \"sk-brew2\"\n").unwrap();
        state.select_whisper_model_tier(WhisperModelTier::Small);
        state
            .detect_whisper_cli_with_candidates(vec![good_cli.clone()], Duration::from_millis(500));
        common::wait_until(&mut state, "hit attaching managed model", |s| {
            !s.settings.homebrew_whisper_detecting
                && s.settings
                    .homebrew_whisper_notice
                    .as_ref()
                    .is_some_and(|(ok, _)| *ok)
        });
        let (cfg_h2, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
        assert_eq!(cfg_h2.whisper_cpp_bin.as_deref(), Some(good_cli.as_path()));
        assert_eq!(
            cfg_h2.whisper_cpp_model.as_deref(),
            Some(managed_small.as_path())
        );
        assert_eq!(cfg_h2.api_key, "sk-brew2");
    }
}

#[test]
fn background_whisper_patches_and_manual_settings_save_never_clobber_each_other() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let asr_root = state.paths.assets_dir.join("asr");

    std::fs::write(
        &state.paths.config_path,
        "[ai]\napi_key = \"sk-survive-cross-entry\"\n\n[audio]\npreferred_input_label = \"KeepMic\"\n",
    )
    .unwrap();
    let (cfg0, src0) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    state.settings.ai_config = cfg0;
    state.settings.ai_config_sources = src0;
    state.settings.settings_draft.api_key_edit = TextEdit::new("sk-survive-cross-entry");

    // 1. Model-only install updates whisper_cpp_model and refreshes settings_draft baseline.
    let tiny_bytes = make_fake_model("CROSS-ENTRY-TINY");
    let server = spawn_mock(vec![("/tiny.bin", MockBody::Static(tiny_bytes.clone()))]);
    state.download_and_install_offline_asr_with_options(OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/tiny.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: None,
        bin_bytes: None,
        model_sha256: Some(sha256_hex(&tiny_bytes)),
        model_bytes: Some(tiny_bytes.len() as u64),
        model_file_name: WHISPER_TINY_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    });
    common::wait_until(&mut state, "tiny installed", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });
    let expected_model = asr_root.join("models").join(WHISPER_TINY_EN_FILENAME);
    assert!(!state.settings.settings_draft.whisper_paths_dirty);
    assert_eq!(
        state
            .settings
            .settings_draft
            .whisper_paths_baseline
            .1
            .as_deref(),
        Some(expected_model.as_path())
    );

    // 2. Manual AI settings save (changing model name only) must NOT erase installed whisper_cpp_model.
    state.settings.settings_draft.model_edit = TextEdit::new("gpt-4o-mini");
    state.save_and_test_ai_config(false);
    state.drain_events();

    let (cfg_after, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(cfg_after.model, "gpt-4o-mini");
    assert_eq!(cfg_after.api_key, "sk-survive-cross-entry");
    assert_eq!(
        cfg_after.whisper_cpp_model.as_deref(),
        Some(expected_model.as_path())
    );
    let raw = std::fs::read_to_string(&state.paths.config_path).unwrap();
    assert!(raw.contains("KeepMic"));
}

#[test]
fn timeout_suggestion_preserves_unsaved_drafts_and_never_overwrites_concurrent_file_timeout() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    std::fs::write(&state.paths.config_path, "[ai]\napi_key = \"sk-base\"\n").unwrap();
    let (cfg0, src0) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    state.settings.ai_config = cfg0;
    state.settings.ai_config_sources = src0;
    state.settings.settings_draft.whisper_paths_baseline = (None, None);

    // 1. User types unsaved custom whisper bin/model AND an env-override API key, then clicks 300s suggestion.
    let unsaved_bin = dir.path().join("unsaved-whisper-cli");
    let unsaved_model = dir.path().join("unsaved-custom.bin");
    state.settings.settings_draft.whisper_cpp_bin_edit =
        TextEdit::new(unsaved_bin.to_string_lossy().into_owned());
    state.settings.settings_draft.whisper_cpp_model_edit =
        TextEdit::new(unsaved_model.to_string_lossy().into_owned());
    state.settings.settings_draft.whisper_paths_dirty = true;
    state.settings.settings_draft.api_key_from_env = true;
    state.settings.settings_draft.api_key_edit = TextEdit::new("sk-unsaved-override");
    state.settings.settings_draft.api_key_dirty = true;

    state.apply_whisper_timeout_suggestion_300();
    common::wait_until(
        &mut state,
        "timeout 300 applied without clobbering drafts",
        |s| {
            s.settings.ai_config.whisper_timeout_secs == 300
                && s.settings.ai_config_sources.whisper_timeout_secs == ConfigValueSource::File
        },
    );

    // Draft dirty flags, unsaved custom paths, and unsaved API key override MUST survive intact.
    assert!(state.settings.settings_draft.whisper_paths_dirty);
    assert_eq!(
        state.settings.settings_draft.whisper_paths_baseline,
        (None, None)
    );
    assert_eq!(
        state.settings.settings_draft.whisper_cpp_bin_edit.text,
        unsaved_bin.to_string_lossy()
    );
    assert_eq!(
        state.settings.settings_draft.whisper_cpp_model_edit.text,
        unsaved_model.to_string_lossy()
    );
    assert!(state.settings.settings_draft.api_key_dirty);
    assert_eq!(
        state.settings.settings_draft.api_key_edit.text,
        "sk-unsaved-override"
    );
    assert_eq!(
        state.settings.settings_draft.whisper_timeout_secs_edit.text,
        "300"
    );

    // Subsequent manual save writes all unsaved fields plus preserves timeout=300.
    state.save_and_test_ai_config(false);
    state.drain_events();
    let (saved_cfg, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(saved_cfg.whisper_timeout_secs, 300);
    assert_eq!(
        saved_cfg.whisper_cpp_bin.as_deref(),
        Some(unsaved_bin.as_path())
    );
    assert_eq!(
        saved_cfg.whisper_cpp_model.as_deref(),
        Some(unsaved_model.as_path())
    );
    assert_eq!(saved_cfg.api_key, "sk-unsaved-override");

    // 2. Concurrent disk write guard: UI still thinks Default(180), but config.toml already has 120.
    // The in-lock check MUST keep 120 and never overwrite it with 300.
    let dir2 = tempdir().unwrap();
    let mut state2 = new_state(dir2.path());
    state2.settings.ai_config.whisper_timeout_secs = 180;
    state2.settings.ai_config_sources.whisper_timeout_secs = ConfigValueSource::Default;
    std::fs::write(
        &state2.paths.config_path,
        "[ai]\napi_key = \"sk-race\"\nwhisper_timeout_secs = 120\n",
    )
    .unwrap();
    state2.apply_whisper_timeout_suggestion_300();
    common::wait_until(&mut state2, "in-lock guard preserved 120", |s| {
        s.settings.ai_config.whisper_timeout_secs == 120
            && s.settings.ai_config_sources.whisper_timeout_secs == ConfigValueSource::File
    });
    let (disk_cfg, _) = AiConfig::load_with_sources(Some(&state2.paths.config_path));
    assert_eq!(disk_cfg.whisper_timeout_secs, 120);
    assert_eq!(
        state2
            .settings
            .settings_draft
            .whisper_timeout_secs_edit
            .text,
        "120"
    );
}

#[test]
fn partial_whisper_path_updates_keep_other_unsaved_side_dirty_for_next_save() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let asr_root = state.paths.assets_dir.join("asr");

    std::fs::write(&state.paths.config_path, "[ai]\napi_key = \"sk-partial\"\n").unwrap();
    let (cfg0, src0) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    state.settings.ai_config = cfg0;
    state.settings.ai_config_sources = src0;
    state.settings.settings_draft.api_key_edit = TextEdit::new("sk-partial");
    state.settings.settings_draft.whisper_paths_baseline = (None, None);

    // 1. User edits whisper_cpp_bin_edit (unsaved), then runs model_only install.
    let unsaved_bin = dir.path().join("my-custom-whisper-cli");
    state.settings.settings_draft.whisper_cpp_bin_edit =
        TextEdit::new(unsaved_bin.to_string_lossy().into_owned());
    state.settings.settings_draft.whisper_paths_dirty = true;

    let tiny_bytes = make_fake_model("PARTIAL-MODEL-ONLY");
    let server = spawn_mock(vec![("/tiny.bin", MockBody::Static(tiny_bytes.clone()))]);
    state.download_and_install_offline_asr_with_options(OfflineAsrInstallOptions {
        bin_url: String::new(),
        model_url: format!("{}/tiny.bin", server.url),
        format: AsrBundleFormat::Zip,
        bin_sha256: None,
        bin_bytes: None,
        model_sha256: Some(sha256_hex(&tiny_bytes)),
        model_bytes: Some(tiny_bytes.len() as u64),
        model_file_name: WHISPER_TINY_EN_FILENAME.to_owned(),
        asr_root: asr_root.clone(),
        limits: AsrBundleLimits::default(),
        model_only: true,
    });
    common::wait_until(&mut state, "model_only finished", |s| {
        !s.settings.asr_installing
            && s.settings
                .asr_install_notice
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
    });

    let installed_model = asr_root.join("models").join(WHISPER_TINY_EN_FILENAME);
    assert_eq!(state.settings.settings_draft.whisper_paths_baseline.0, None);
    assert_eq!(
        state
            .settings
            .settings_draft
            .whisper_paths_baseline
            .1
            .as_deref(),
        Some(installed_model.as_path())
    );
    assert!(
        state.settings.settings_draft.whisper_paths_dirty,
        "unsaved bin draft must remain dirty after model_only install"
    );

    // Clicking save persists BOTH the unsaved bin path and the newly installed model path.
    state.save_and_test_ai_config(false);
    state.drain_events();
    let (after_save, _) = AiConfig::load_with_sources(Some(&state.paths.config_path));
    assert_eq!(
        after_save.whisper_cpp_bin.as_deref(),
        Some(unsaved_bin.as_path())
    );
    assert_eq!(
        after_save.whisper_cpp_model.as_deref(),
        Some(installed_model.as_path())
    );

    // 2. Symmetric case (Unix): user edits whisper_cpp_model_edit (unsaved), then Homebrew detect
    // writes ONLY bin_path (model_path == None). Unsaved model path must remain dirty and save cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir2 = tempdir().unwrap();
        let mut state2 = new_state(dir2.path());
        std::fs::write(
            &state2.paths.config_path,
            "[ai]\napi_key = \"sk-brew-partial\"\n",
        )
        .unwrap();
        let (cfg_b, src_b) = AiConfig::load_with_sources(Some(&state2.paths.config_path));
        state2.settings.ai_config = cfg_b;
        state2.settings.ai_config_sources = src_b;
        state2.settings.settings_draft.api_key_edit = TextEdit::new("sk-brew-partial");
        state2.settings.settings_draft.whisper_paths_baseline = (None, None);

        let unsaved_model = dir2.path().join("unsaved-homebrew-model.bin");
        state2.settings.settings_draft.whisper_cpp_model_edit =
            TextEdit::new(unsaved_model.to_string_lossy().into_owned());
        state2.settings.settings_draft.whisper_paths_dirty = true;

        let brew_dir = dir2.path().join("brew");
        std::fs::create_dir_all(&brew_dir).unwrap();
        let good_cli = brew_dir.join("whisper-cli");
        std::fs::write(&good_cli, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&good_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        state2
            .detect_whisper_cli_with_candidates(vec![good_cli.clone()], Duration::from_millis(500));
        common::wait_until(&mut state2, "brew detect bin only finished", |s| {
            !s.settings.homebrew_whisper_detecting
                && s.settings
                    .homebrew_whisper_notice
                    .as_ref()
                    .is_some_and(|(ok, _)| *ok)
        });

        assert_eq!(
            state2
                .settings
                .settings_draft
                .whisper_paths_baseline
                .0
                .as_deref(),
            Some(good_cli.as_path())
        );
        assert_eq!(
            state2.settings.settings_draft.whisper_paths_baseline.1,
            None
        );
        assert!(
            state2.settings.settings_draft.whisper_paths_dirty,
            "unsaved model draft must remain dirty after bin-only Homebrew detect"
        );

        state2.save_and_test_ai_config(false);
        state2.drain_events();
        let (after_brew_save, _) = AiConfig::load_with_sources(Some(&state2.paths.config_path));
        assert_eq!(
            after_brew_save.whisper_cpp_bin.as_deref(),
            Some(good_cli.as_path())
        );
        assert_eq!(
            after_brew_save.whisper_cpp_model.as_deref(),
            Some(unsaved_model.as_path())
        );
    }
}
