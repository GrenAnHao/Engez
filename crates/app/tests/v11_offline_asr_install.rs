use super::common;

use std::collections::HashSet;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::asr_manager::OfflineAsrInstallOptions;
use english_app::paths::AppPaths;
use english_app::{AppState, GrowthTab, NavRoute};
use english_storage::{AsrBundleFormat, AsrBundleLimits};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.speaking_seed_attempted = true;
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
    assert!(state.asr_installing);

    common::wait_until(&mut state, "ASR install finished ok", |s| {
        !s.asr_installing && s.asr_install_notice.as_ref().is_some_and(|(ok, _)| *ok)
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
        state.ai_config.whisper_cpp_bin.as_deref(),
        Some(installed_bin.as_path())
    );
    assert_eq!(
        state.ai_config.whisper_cpp_model.as_deref(),
        Some(installed_model.as_path())
    );
    assert!(
        state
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
        matches!(s.export_status, english_app::events::AsyncStatus::Ready(_))
    });
    let j = std::fs::read_to_string(&json_out).unwrap();
    assert!(!text_contains_path(&j, &asr_root));
    assert!(!j.contains("whisper_cpp_bin") && !j.contains("whisper_cpp_model"));

    let zip_out = root.join("export.zip");
    state.export_user_data_zip_to_path(zip_out.clone());
    common::wait_until(&mut state, "zip export done", |s| {
        matches!(s.export_status, english_app::events::AsyncStatus::Ready(_))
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
        !s.asr_installing && s.asr_install_notice.as_ref().is_some_and(|(ok, _)| !*ok)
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
        !s.asr_installing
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
    };
    state.download_and_install_offline_asr_with_options(opts);
    assert!(state.asr_installing);

    // Cancel only once model download has actually started and streamed bytes:
    // the server confirms >=64 KiB of /model.bin body written (~4s of stream left),
    // and the client progress stage confirms the model (2/2) download stage (bin
    // stages cap at 44%, so this cannot pass during bin download/staging).
    let min_model_bytes = 64 * 1024usize;
    common::wait_until(&mut state, "model download streaming in progress", |s| {
        model_bytes_sent.load(Ordering::SeqCst) >= min_model_bytes
            && s.asr_installing
            && s.asr_install_stage
                .as_deref()
                .is_some_and(|stage| stage.contains("ggml"))
    });
    state.cancel_offline_asr_install();

    common::wait_until(
        &mut state,
        "cancel finishes and resets installing flag",
        |s| {
            !s.asr_installing
                && s.asr_install_notice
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
            .asr_install_notice
            .as_ref()
            .is_some_and(|(ok, msg)| !*ok && msg.contains("模型下载")),
        "cancel must abort in the model download branch, got {:?}",
        state.asr_install_notice
    );
    assert!(!state.asr_installing);
    assert!(state.asr_cancel_flag.is_none());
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

    for needle in ["set-download-offline-asr", "set-cancel-offline-asr"] {
        let elems = rt.elements();
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.contains(needle))),
            "expected key containing {needle}"
        );
    }

    rt.update(|st, _| {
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
            && k.starts_with("set-download-offline-asr")
        {
            assert!(seen.insert(k.to_owned()), "duplicate key {k}");
        }
    }
}
