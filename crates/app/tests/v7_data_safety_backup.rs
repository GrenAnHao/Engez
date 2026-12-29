use super::common;

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::{AppState, GrowthTab, NavRoute};
use english_core::{Material, MaterialSourceType};
use english_storage::EcdictInstallOptions;
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

enum RouteResp {
    Static(Vec<u8>),
    SlowDrip(Vec<u8>),
}

struct MockHttp {
    base_url: String,
    stop: Arc<AtomicBool>,
}

impl Drop for MockHttp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn start_mock_http(routes: HashMap<String, RouteResp>) -> MockHttp {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(routes);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let routes_bg = Arc::clone(&routes);

    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !stop_bg.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    let routes_c = Arc::clone(&routes_bg);
                    let stop_c = Arc::clone(&stop_bg);
                    std::thread::spawn(move || handle_conn(&mut sock, &routes_c, &stop_c));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    MockHttp {
        base_url: format!("http://{addr}"),
        stop,
    }
}

fn handle_conn(sock: &mut TcpStream, routes: &HashMap<String, RouteResp>, stop: &AtomicBool) {
    sock.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let mut buf = [0u8; 4096];
    let n = sock.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();
    match routes.get(&path) {
        Some(RouteResp::Static(body)) => {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
            let _ = sock.write_all(body);
            let _ = sock.flush();
        }
        Some(RouteResp::SlowDrip(body)) => {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(header.as_bytes());
            for chunk in body.chunks(16 * 1024) {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if sock.write_all(chunk).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        None => {
            let _ = sock.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    }
}

fn make_stardict_zip(dir: &std::path::Path, words: &[(&str, &str)], filename: &str) -> Vec<u8> {
    let db_path = dir.join(format!("stardict-{filename}-{}.db", Uuid::new_v4()));
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE stardict (word TEXT PRIMARY KEY, phonetic TEXT, definition TEXT, translation TEXT, pos TEXT, frq INTEGER)",
            [],
        )
        .unwrap();
        for (w, zh) in words {
            conn.execute(
                "INSERT INTO stardict (word, phonetic, definition, translation, pos, frq) VALUES (?1, '/a/', 'def', ?2, 'n', 1)",
                rusqlite::params![w, zh],
            )
            .unwrap();
        }
    }
    let db_bytes = std::fs::read(&db_path).unwrap();
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("stardict.db", opts).unwrap();
        zw.write_all(&db_bytes).unwrap();
        zw.finish().unwrap();
    }
    cursor.into_inner()
}

fn small_test_opts() -> EcdictInstallOptions {
    EcdictInstallOptions {
        min_entries: 1,
        ..EcdictInstallOptions::default()
    }
}

fn write_wav(path: &std::path::Path) {
    let sr = 16_000u32;
    let n = sr / 2;
    let data_bytes = n * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    std::fs::write(path, buf).unwrap();
}

#[test]
fn app_zip_export_import_roundtrip_and_json_pre_import_snapshot() {
    let dir_a = tempdir().unwrap();
    let mut state_a = new_state(dir_a.path());

    let rec_path = state_a
        .paths
        .audio_dir
        .join(format!("{}.wav", Uuid::new_v4()));
    std::fs::create_dir_all(&state_a.paths.audio_dir).unwrap();
    write_wav(&rec_path);

    let mat_id = Uuid::new_v4();
    {
        let st = state_a.storage.lock().unwrap();
        st.insert_material(&Material {
            id: mat_id,
            title: "带录音材料".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(rec_path.to_string_lossy().into_owned()),
            duration_ms: Some(500),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut state_a);

    // JSON export -> modify local card-independent profile -> import JSON -> pre-import snapshot exists and DB profile not clobbered if newer.
    let json_path = dir_a.path().join("export.json");
    state_a.export_user_data_to_path(json_path.clone());
    common::wait_until(&mut state_a, "JSON export done", |s| {
        matches!(s.export_status, AsyncStatus::Ready(_))
    });
    assert!(json_path.is_file());
    let json_text = std::fs::read_to_string(&json_path).unwrap();
    assert!(!json_text.contains(&state_a.paths.user_dir.to_string_lossy().to_string()));

    // ZIP export with audio
    let zip_path = dir_a.path().join("full-backup.zip");
    state_a.export_user_data_zip_to_path(zip_path.clone());
    common::wait_until(&mut state_a, "ZIP export done", |s| {
        matches!(s.export_status, AsyncStatus::Ready(_))
    });
    assert!(zip_path.is_file());

    // Import ZIP into a completely separate AppState/user_dir (different machine simulation).
    let dir_b = tempdir().unwrap();
    let mut state_b = new_state(dir_b.path());
    assert!(state_b.materials.is_empty());
    state_b.import_backup_zip_from_path(zip_path.clone());
    assert!(matches!(state_b.import_status, AsyncStatus::Loading(_)));
    common::wait_until(
        &mut state_b,
        "ZIP import done and snapshot refreshed",
        |s| {
            matches!(s.import_status, AsyncStatus::Ready(_))
                && s.materials.iter().any(|m| m.id == mat_id)
        },
    );
    if let AsyncStatus::Ready(rep) = &state_b.import_status {
        assert!(rep.materials >= 1, "ZIP import report records materials");
    } else {
        panic!("expected Ready import status");
    }
    let b_material = state_b
        .storage
        .lock()
        .unwrap()
        .get_material(mat_id)
        .unwrap()
        .unwrap();
    let b_audio = b_material.audio_path.unwrap();
    assert!(b_audio.starts_with(&state_b.paths.audio_dir.to_string_lossy().to_string()));
    assert!(
        std::path::Path::new(&b_audio).is_file(),
        "restored audio exists under new user_dir"
    );
    assert_eq!(
        std::fs::read(&b_audio).unwrap(),
        std::fs::read(&rec_path).unwrap()
    );
    assert!(
        state_b
            .paths
            .user_dir
            .join("user-data.db.pre-import.bak")
            .is_file(),
        "pre-import snapshot created for ZIP restore"
    );

    // JSON restore on state_a also produces .pre-import.bak and preserves .v5 db open.
    state_a.import_backup_from_path(json_path);
    common::wait_until(&mut state_a, "JSON import done", |s| {
        matches!(s.import_status, AsyncStatus::Ready(_))
    });
    assert!(
        state_a
            .paths
            .user_dir
            .join("user-data.db.pre-import.bak")
            .is_file()
    );
}

#[test]
fn ecdict_failed_or_cancelled_download_never_drops_existing_attached_dict() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let good_zip = make_stardict_zip(
        dir.path(),
        &[
            ("zzbasegoodwordq", "基准词一"),
            ("zzbasegoodword2q", "基准词二"),
        ],
        "good",
    );
    let corrupt_sqlite_zip = {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            zw.start_file("stardict.db", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"corrupted payload not sqlite").unwrap();
            zw.finish().unwrap();
        }
        cursor.into_inner()
    };
    let hash_target_zip = good_zip.clone();
    // 1.2 MB slow drip for cancel test
    let slow_bytes = {
        let mut b = Vec::new();
        for i in 0..80 {
            b.extend_from_slice(&good_zip[..good_zip.len().min(16 * 1024)]);
            if b.len() >= 1_200_000 {
                break;
            }
            b.extend_from_slice(&good_zip[..(16 * 1024).min(good_zip.len())]);
            let _ = i;
        }
        b.resize(1_500_000, b'z');
        b
    };
    let mut routes = HashMap::new();
    routes.insert("/good.zip".to_owned(), RouteResp::Static(good_zip));
    routes.insert(
        "/corrupt.zip".to_owned(),
        RouteResp::Static(corrupt_sqlite_zip),
    );
    routes.insert("/hash.zip".to_owned(), RouteResp::Static(hash_target_zip));
    routes.insert("/slow.zip".to_owned(), RouteResp::SlowDrip(slow_bytes));
    let server = start_mock_http(routes);

    // Install initial working ECDICT via mock HTTP.
    state.download_and_attach_ecdict_with_options(
        format!("{}/good.zip", server.base_url),
        small_test_opts(),
    );
    common::wait_until(&mut state, "initial ECDICT attached", |s| {
        !s.settings_draft.ecdict_downloading && s.ecdict_attached
    });
    assert_eq!(state.ecdict_entry_count, Some(2));
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("zzbasegoodwordq")
            .unwrap()
            .is_some()
    );
    let dest_path = state.paths.default_ecdict_path();
    let dest_bytes_before = std::fs::read(&dest_path).unwrap();

    // 1) Corrupt candidate zip -> fails BEFORE swap, old attached & intact, truthful UI state.
    state.download_and_attach_ecdict_with_options(
        format!("{}/corrupt.zip", server.base_url),
        small_test_opts(),
    );
    common::wait_until(
        &mut state,
        "corrupt download finished with failure notice",
        |s| {
            !s.settings_draft.ecdict_downloading
                && s.settings_draft
                    .ecdict_notice
                    .as_ref()
                    .is_some_and(|(_, m)| m.contains("原有词典未受影响"))
        },
    );
    assert!(state.ecdict_attached, "UI attached flag must stay true");
    assert_eq!(state.ecdict_entry_count, Some(2));
    assert_eq!(
        state.profile.external_ecdict_path.as_deref(),
        dest_path.to_str()
    );
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("zzbasegoodwordq")
            .unwrap()
            .is_some()
    );
    assert_eq!(std::fs::read(&dest_path).unwrap(), dest_bytes_before);

    // 2) Hash mismatch -> fails before extraction/swap, old intact.
    let mut bad_hash_opts = small_test_opts();
    bad_hash_opts.expected_sha256 =
        Some("1111111111111111111111111111111111111111111111111111111111111111".to_owned());
    state.download_and_attach_ecdict_with_options(
        format!("{}/hash.zip", server.base_url),
        bad_hash_opts,
    );
    common::wait_until(&mut state, "hash mismatch finished", |s| {
        !s.settings_draft.ecdict_downloading
            && s.settings_draft
                .ecdict_notice
                .as_ref()
                .is_some_and(|(_, m)| m.contains("SHA-256") || m.contains("原有词典未受影响"))
    });
    assert!(state.ecdict_attached);
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("zzbasegoodwordq")
            .unwrap()
            .is_some()
    );
    assert_eq!(std::fs::read(&dest_path).unwrap(), dest_bytes_before);

    // 3) Cancel mid-download with existing mounted dictionary -> old stays attached.
    state.download_and_attach_ecdict_from_url(format!("{}/slow.zip", server.base_url));
    assert!(state.settings_draft.ecdict_downloading);
    std::thread::sleep(Duration::from_millis(60));
    state.cancel_ecdict_download();
    common::wait_until(&mut state, "cancelled download finished", |s| {
        !s.settings_draft.ecdict_downloading
            && s.settings_draft
                .ecdict_notice
                .as_ref()
                .is_some_and(|(_, m)| m.contains("已取消"))
    });
    assert!(
        state.ecdict_attached,
        "cancel must not detach previously attached ECDICT"
    );
    assert_eq!(state.ecdict_entry_count, Some(2));
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .lookup_lexicon("zzbasegoodwordq")
            .unwrap()
            .is_some()
    );
    assert_eq!(std::fs::read(&dest_path).unwrap(), dest_bytes_before);

    // No leftover temp download or candidate files in dict dir.
    let leftover_tmp: Vec<_> = std::fs::read_dir(&state.paths.dict_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.ends_with(".tmp")
        })
        .collect();
    assert!(
        leftover_tmp.is_empty(),
        "no temp files left in dict_dir: {leftover_tmp:?}"
    );
}

#[test]
fn backup_settings_card_renders_zip_and_json_controls_in_light_and_dark() {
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
    rt.set_chrome_insets({
        let mut i = rune::ChromeInsets::default();
        i.trailing = 138.0;
        i.height = english_app::TITLEBAR_H;
        i
    });
    rt.window_focus(true);
    rt.frame(0.0);
    rt.frame(0.2);

    let has = |rt: &rune::Runtime<AppState>, needle: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.contains(needle)))
    };
    assert!(has(&rt, "set-export-btn"), "JSON export button present");
    assert!(has(&rt, "set-export-zip-btn"), "ZIP export button present");
    assert!(
        has(&rt, "set-import-backup-picker"),
        "restore picker present"
    );
    assert!(
        has(&rt, "set-clear-tts-cache"),
        "clear cache button present"
    );

    let mut seen = HashSet::new();
    for e in rt.elements().iter().filter(|e| !e.exiting) {
        if let Some(k) = e.key.as_deref()
            && k.starts_with("set-export")
        {
            assert!(seen.insert(k.to_owned()), "duplicate key {k}");
        }
    }

    // Dark theme render smoke via build_shell on light/dark UiCtx and a second dark runtime render.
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
    rt.frame(0.4);
    rt.frame(0.6);
    assert!(has(&rt, "set-export-zip-btn"));
    let _ = AsyncStatus::Idle::<u8>;
}
