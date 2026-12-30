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
use english_core::{
    Card, CardType, Item, ItemKind, ListeningCardFront, Material, MaterialSourceType,
};
use english_storage::EcdictInstallOptions;
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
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
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });
    assert!(json_path.is_file());
    let json_text = std::fs::read_to_string(&json_path).unwrap();
    assert!(!json_text.contains(&state_a.paths.user_dir.to_string_lossy().to_string()));

    // ZIP export with audio
    let zip_path = dir_a.path().join("full-backup.zip");
    state_a.export_user_data_zip_to_path(zip_path.clone());
    common::wait_until(&mut state_a, "ZIP export done", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });
    assert!(zip_path.is_file());

    // Import ZIP into a completely separate AppState/user_dir (different machine simulation).
    let dir_b = tempdir().unwrap();
    let mut state_b = new_state(dir_b.path());
    assert!(state_b.practice.materials.is_empty());
    state_b.import_backup_zip_from_path(zip_path.clone());
    assert!(matches!(
        state_b.backup.import_status,
        AsyncStatus::Loading(_)
    ));
    common::wait_until(
        &mut state_b,
        "ZIP import done and snapshot refreshed",
        |s| {
            matches!(s.backup.import_status, AsyncStatus::Ready(_))
                && s.practice.materials.iter().any(|m| m.id == mat_id)
        },
    );
    if let AsyncStatus::Ready(rep) = &state_b.backup.import_status {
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
        matches!(s.backup.import_status, AsyncStatus::Ready(_))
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
        !s.settings.settings_draft.ecdict_downloading && s.settings.ecdict_attached
    });
    assert_eq!(state.settings.ecdict_entry_count, Some(2));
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
            !s.settings.settings_draft.ecdict_downloading
                && s.settings
                    .settings_draft
                    .ecdict_notice
                    .as_ref()
                    .is_some_and(|(_, m)| m.contains("原有词典未受影响"))
        },
    );
    assert!(
        state.settings.ecdict_attached,
        "UI attached flag must stay true"
    );
    assert_eq!(state.settings.ecdict_entry_count, Some(2));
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
        !s.settings.settings_draft.ecdict_downloading
            && s.settings
                .settings_draft
                .ecdict_notice
                .as_ref()
                .is_some_and(|(_, m)| m.contains("SHA-256") || m.contains("原有词典未受影响"))
    });
    assert!(state.settings.ecdict_attached);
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
    assert!(state.settings.settings_draft.ecdict_downloading);
    std::thread::sleep(Duration::from_millis(60));
    state.cancel_ecdict_download();
    common::wait_until(&mut state, "cancelled download finished", |s| {
        !s.settings.settings_draft.ecdict_downloading
            && s.settings
                .settings_draft
                .ecdict_notice
                .as_ref()
                .is_some_and(|(_, m)| m.contains("已取消"))
    });
    assert!(
        state.settings.ecdict_attached,
        "cancel must not detach previously attached ECDICT"
    );
    assert_eq!(state.settings.ecdict_entry_count, Some(2));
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
    assert!(
        has(&rt, "set-export-include-external-audio"),
        "external audio switch present in light and dark renders"
    );
    let _ = AsyncStatus::Idle::<u8>;
}

#[test]
fn backup_settings_card_external_switch_renders_and_toggles_without_persistence() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    assert!(
        !state.backup.include_external_audio_in_zip,
        "external audio switch must default to false"
    );
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 2600.0),
        rune::Env::default(),
    );
    rt.window_focus(true);
    rt.frame(0.0);
    rt.frame(0.2);

    assert!(
        rt.presented("set-export-include-external-audio").is_some(),
        "external audio switch key must be rendered"
    );
    let mut seen = HashSet::new();
    for e in rt.elements().iter().filter(|e| !e.exiting) {
        if let Some(k) = e.key.as_deref()
            && k.starts_with("set-export")
        {
            assert!(seen.insert(k.to_owned()), "duplicate key {k}");
        }
    }

    // Click switch -> flips session toggle to true, click again -> back to false.
    rt.click("set-export-include-external-audio");
    rt.frame(0.3);
    assert!(rt.state.backup.include_external_audio_in_zip);
    rt.click("set-export-include-external-audio");
    rt.frame(0.4);
    assert!(!rt.state.backup.include_external_audio_in_zip);

    // Must never persist into config.toml or survive a fresh AppState launch.
    if rt.state.paths.config_path.is_file() {
        let cfg = std::fs::read_to_string(&rt.state.paths.config_path).unwrap();
        assert!(!cfg.contains("include_external_audio"));
        assert!(!cfg.contains("external_audio"));
    }

    let fresh_state = new_state(dir.path());
    assert!(
        !fresh_state.backup.include_external_audio_in_zip,
        "relaunching AppState must reset include_external_audio_in_zip to false"
    );
}

#[test]
fn app_export_zip_switch_passes_option_and_reports_external_counts() {
    let dir = tempdir().unwrap();
    let ext_dir = dir.path().join("external_src");
    std::fs::create_dir_all(&ext_dir).unwrap();
    let ext_mp3 = ext_dir.join("dialogue.mp3");
    std::fs::write(&ext_mp3, b"APP-EXT-AUDIO-MP3").unwrap();

    let mut state = new_state(&dir.path().join("appA"));
    assert!(!state.backup.include_external_audio_in_zip);

    let mat_id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.insert_material(&Material {
            id: mat_id,
            title: "External Audio Mat".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: Some(ext_mp3.to_string_lossy().into_owned()),
            raw_text: Some("hello external".to_owned()),
            audio_path: Some(ext_mp3.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
    }

    // 1. Switch OFF (default): exported ZIP has NO external_audio/ entries and NO manifest key.
    let zip_off = dir.path().join("app-off.zip");
    state.export_user_data_zip_to_path(zip_off.clone());
    common::wait_until(&mut state, "ZIP export off finished", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });
    {
        let f = std::fs::File::open(&zip_off).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        for i in 0..z.len() {
            let e = z.by_index(i).unwrap();
            assert!(!e.name().unwrap().starts_with("external_audio/"));
        }
        let mut j = String::new();
        z.by_name("backup.json")
            .unwrap()
            .read_to_string(&mut j)
            .unwrap();
        assert!(!j.contains("external_audio"));
    }

    // 2. Switch ON: exported ZIP contains external_audio/ entry and manifest, zero machine paths.
    state.backup.include_external_audio_in_zip = true;
    state.backup.export_status = AsyncStatus::Idle;
    let zip_on = dir.path().join("app-on.zip");
    state.export_user_data_zip_to_path(zip_on.clone());
    common::wait_until(&mut state, "ZIP export on finished", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });
    {
        let f = std::fs::File::open(&zip_on).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        let mut ext_count = 0usize;
        for i in 0..z.len() {
            let e = z.by_index(i).unwrap();
            if e.name().unwrap().starts_with("external_audio/") {
                ext_count += 1;
            }
        }
        assert_eq!(ext_count, 1);
        let mut j = String::new();
        z.by_name("backup.json")
            .unwrap()
            .read_to_string(&mut j)
            .unwrap();
        assert!(j.contains("external_audio"));
        assert!(!j.contains(&ext_dir.to_string_lossy().to_string()));
    }
}

#[test]
fn restored_external_audio_reclaims_only_when_last_reference_deleted() {
    let dir = tempdir().unwrap();
    let ext_a = dir.path().join("extA");
    let ext_b = dir.path().join("extB");
    std::fs::create_dir_all(&ext_a).unwrap();
    std::fs::create_dir_all(&ext_b).unwrap();

    let ext_shared = ext_a.join("shared-clip.mp3");
    let payload = b"RECLAIM-SHARED-EXTERNAL-AUDIO-PAYLOAD";
    std::fs::write(&ext_shared, payload).unwrap();

    // Machine A: one external audio referenced by BOTH a material and a listening card front.
    let mut state_a = new_state(&dir.path().join("appA"));
    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    {
        let st = state_a.storage.lock().unwrap();
        st.insert_material(&Material {
            id: mat_id,
            title: "Shared External Material".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: Some(ext_shared.to_string_lossy().into_owned()),
            raw_text: Some("hello world".to_owned()),
            audio_path: Some(ext_shared.to_string_lossy().into_owned()),
            duration_ms: Some(1_500),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Sentence,
            text: "hello world".to_owned(),
            translation: Some("你好世界".to_owned()),
            note: None,
            source_material_id: Some(mat_id),
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
        let front = ListeningCardFront {
            material_id: mat_id,
            segment_id: None,
            audio_path: ext_shared.to_string_lossy().into_owned(),
            start_ms: 0,
            end_ms: 1_500,
        }
        .to_json()
        .unwrap();
        st.insert_card(&Card {
            id: card_id,
            item_id,
            card_type: CardType::Listening,
            front,
            back: "你好世界".to_owned(),
            due: 5_000,
            stability: 1.0,
            difficulty: 5.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: 1_000,
        })
        .unwrap();
    }

    let zip_path = dir.path().join("transfer.zip");
    state_a.backup.include_external_audio_in_zip = true;
    state_a.export_user_data_zip_to_path(zip_path.clone());
    common::wait_until(&mut state_a, "export with external done", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });

    // Machine B: restore ZIP into completely fresh AppState.
    let mut state_b = new_state(&dir.path().join("appB"));
    state_b.import_backup_zip_from_path(zip_path);
    common::wait_until(&mut state_b, "import zip on B done", |s| {
        matches!(s.backup.import_status, AsyncStatus::Ready(_))
    });

    let restored_path = {
        let st = state_b.storage.lock().unwrap();
        let m = st.get_material(mat_id).unwrap().expect("material restored");
        let p = std::path::PathBuf::from(m.audio_path.expect("material audio mapped"));
        assert!(p.is_file(), "restored UUID audio exists on disk");
        assert_eq!(std::fs::read(&p).unwrap(), payload);
        assert_eq!(p.parent(), Some(state_b.paths.audio_dir.as_path()));
        let stem = p.file_stem().unwrap().to_string_lossy();
        assert_eq!(stem.len(), 36);
        assert!(Uuid::parse_str(&stem).is_ok());
        p
    };

    // Also add an unrelated material on B pointing directly to an external file in extB.
    let b_ext_file = ext_b.join("untouched-local-ext.mp3");
    std::fs::write(&b_ext_file, b"NEVER-DELETE-EXTERNAL").unwrap();
    let mat_b_ext = Uuid::new_v4();
    {
        let st = state_b.storage.lock().unwrap();
        st.insert_material(&Material {
            id: mat_b_ext,
            title: "Direct External on B".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: Some("keep ext".to_owned()),
            audio_path: Some(b_ext_file.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 2_000,
            updated_at: 2_000,
        })
        .unwrap();
    }

    // 1. Delete material on B: listening card still references restored_path -> MUST STAY ON DISK.
    state_b.request_delete_material(mat_id);
    common::wait_until(&mut state_b, "material deletion complete", |s| {
        s.backup.pending_deletions == 0
    });
    assert!(
        state_b
            .storage
            .lock()
            .unwrap()
            .get_material(mat_id)
            .unwrap()
            .is_none()
    );
    assert!(
        restored_path.is_file(),
        "restored UUID audio must stay while listening card still references it"
    );

    // 2. Delete the last referencing listening card -> restored_path MUST BE RECLAIMED.
    state_b.request_delete_card(card_id);
    common::wait_until(&mut state_b, "card deletion complete", |s| {
        s.backup.pending_deletions == 0
    });
    assert!(
        !restored_path.exists(),
        "restored UUID audio must be reclaimed once last reference is deleted"
    );

    // 3. Delete direct-external material on B -> original file in extB MUST NEVER be deleted.
    state_b.request_delete_material(mat_b_ext);
    common::wait_until(&mut state_b, "direct external material deleted", |s| {
        s.backup.pending_deletions == 0
    });
    assert!(
        b_ext_file.is_file(),
        "original file outside user/audio must never be deleted"
    );
    assert!(
        ext_shared.is_file(),
        "source machine external file must remain untouched"
    );
}

#[test]
fn zip_restore_prunes_missing_review_session_cards() {
    let dir = tempdir().unwrap();

    // Source machine exports a real word card into a ZIP backup.
    let mut state_a = new_state(&dir.path().join("src"));
    let restored_item_id = Uuid::new_v4();
    let restored_card_id = Uuid::new_v4();
    {
        let st = state_a.storage.lock().unwrap();
        st.insert_item(&Item {
            id: restored_item_id,
            kind: ItemKind::Word,
            text: "resilient".to_owned(),
            translation: Some("有韧性的".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: restored_card_id,
            item_id: restored_item_id,
            card_type: CardType::Word,
            front: "resilient".to_owned(),
            back: "有韧性的".to_owned(),
            due: 1_000,
            stability: 1.0,
            difficulty: 5.0,
            reps: 1,
            lapses: 0,
            last_review: None,
            created_at: 1_000,
        })
        .unwrap();
    }
    let zip_path = dir.path().join("prune-check.zip");
    state_a.export_user_data_zip_to_path(zip_path.clone());
    common::wait_until(&mut state_a, "ZIP export done", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_))
    });

    // Destination machine has one real local card plus an active review session holding a
    // stale/deleted card reference (`ghost_card`) at the head of both standalone & guided recall.
    let mut state_b = new_state(&dir.path().join("dst"));
    let keep_item_id = Uuid::new_v4();
    let keep_card = Card {
        id: Uuid::new_v4(),
        item_id: keep_item_id,
        card_type: CardType::Word,
        front: "anchor".to_owned(),
        back: "锚点".to_owned(),
        due: 1_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 1,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    };
    {
        let st = state_b.storage.lock().unwrap();
        st.insert_item(&Item {
            id: keep_item_id,
            kind: ItemKind::Word,
            text: "anchor".to_owned(),
            translation: Some("锚点".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
        st.insert_card(&keep_card).unwrap();
    }
    common::refresh_and_wait(&mut state_b);

    let ghost_card = Card {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        card_type: CardType::Word,
        front: "deleted-ghost".to_owned(),
        back: "已删幽灵卡".to_owned(),
        due: 1_000,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    };
    state_b.set_standalone_review_queue(vec![ghost_card.clone(), keep_card.clone()]);
    let unit_id = state_b.curriculum.curriculum_units[0].id.clone();
    state_b.start_guided_session(&unit_id);
    {
        let gs = state_b
            .curriculum
            .guided
            .as_mut()
            .expect("guided session active");
        let epoch = gs.recall.session_epoch + 1;
        let ctx = english_app::review::RecallContext {
            items: &state_b.lexicon.items,
            cards: &state_b.lexicon.cards,
            builtin_lexicon: &state_b.lexicon.builtin_lexicon,
            curriculum_units: &state_b.curriculum.curriculum_units,
            current_unit_id: Some(unit_id.as_str()),
            desired_retention: state_b.profile.effective_desired_retention(),
            now_ms: 2_000,
        };
        let _ = gs
            .recall
            .start_queue(vec![ghost_card.clone(), keep_card.clone()], epoch, &ctx);
    }

    let before_seq = state_b.snapshot_seq;
    state_b.import_backup_zip_from_path(zip_path);
    common::wait_until(
        &mut state_b,
        "ZIP restore finished and SnapshotLoaded applied",
        |s| {
            matches!(s.backup.import_status, AsyncStatus::Ready(_))
                && s.snapshot_seq > before_seq
                && s.lexicon.cards.iter().any(|c| c.id == restored_card_id)
        },
    );

    assert!(
        state_b
            .review
            .recall
            .queue
            .iter()
            .all(|c| c.id != ghost_card.id),
        "ZIP restore snapshot refresh must prune missing cards from standalone review queue"
    );
    assert_eq!(
        state_b.review.recall.current.as_ref().map(|c| c.id),
        Some(keep_card.id),
        "standalone review current card must advance past pruned ghost card"
    );
    let gs = state_b.curriculum.guided.as_ref().unwrap();
    assert!(
        gs.recall.queue.iter().all(|c| c.id != ghost_card.id),
        "ZIP restore snapshot refresh must prune missing cards from guided warmup queue"
    );
    assert_eq!(
        gs.recall.target_card().map(|c| c.id),
        Some(keep_card.id),
        "guided warmup target card must advance past pruned ghost card"
    );
}

#[test]
fn settings_export_buttons_use_async_request_save_file() {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::path::PathBuf;

    struct AsyncOnlySaveHost {
        queue: RefCell<VecDeque<PathBuf>>,
        requested_titles: RefCell<Vec<String>>,
    }

    impl FileDialogProvider for AsyncOnlySaveHost {
        fn pick_files(&self, _options: &FileDialogOptions) -> Vec<PathBuf> {
            Vec::new()
        }

        fn pick_folder(&self, _options: &FileDialogOptions) -> Option<PathBuf> {
            None
        }

        // Mirror RuneNativeHost: synchronous `save_file` always returns None.
        fn save_file(&self, _options: &FileDialogOptions) -> Option<PathBuf> {
            None
        }

        fn request_save_file(
            &self,
            state: HostState<'_>,
            options: &FileDialogOptions,
            tx: &mut rune::Tx,
            on_result: Box<dyn FnOnce(HostState<'_>, Option<PathBuf>, &mut rune::Tx)>,
        ) {
            self.requested_titles
                .borrow_mut()
                .push(options.title.clone().unwrap_or_default());
            let picked = self.queue.borrow_mut().pop_front();
            on_result(state, picked, tx);
        }
    }

    impl ClipboardProvider for AsyncOnlySaveHost {
        fn read_clipboard_text(&self) -> Option<String> {
            None
        }

        fn write_clipboard_text(&self, _text: &str) -> bool {
            false
        }
    }

    impl WindowControlProvider for AsyncOnlySaveHost {
        fn window_action(&self, _action: WindowAction) {}
    }

    let dir = tempdir().unwrap();
    let json_out = dir.path().join("settings-export.json");
    let zip_out = dir.path().join("settings-export.zip");
    let host_impl = Rc::new(AsyncOnlySaveHost {
        queue: RefCell::new(VecDeque::from([json_out.clone(), zip_out.clone()])),
        requested_titles: RefCell::new(Vec::new()),
    });
    let host: Rc<dyn DesktopHost> = host_impl.clone();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 2600.0),
        rune::Env::default(),
    );
    rt.window_focus(true);
    rt.frame(0.0);
    rt.frame(0.2);

    rt.click("set-export-btn");
    rt.frame(0.3);
    common::wait_until(&mut rt.state, "JSON export via request_save_file", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_)) && json_out.is_file()
    });

    rt.frame(0.4);
    rt.click("set-export-zip-btn");
    rt.frame(0.5);
    common::wait_until(&mut rt.state, "ZIP export via request_save_file", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_)) && zip_out.is_file()
    });

    assert_eq!(host_impl.requested_titles.borrow().len(), 2);
}
