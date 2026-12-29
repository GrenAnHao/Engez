use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use english_app::AppState;
use english_app::events::AppEvent;
use english_app::paths::{AppPaths, STALE_TEMP_MAX_AGE};
use english_app::state_v2::friendly_tts_fallback_reason;
use tempfile::tempdir;

fn new_state(root: &Path) -> AppState {
    AppState::new_with_paths(
        AppPaths::from_root(root.to_path_buf()),
        english_ai::AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    )
}

fn write_backdated(path: &Path, bytes: &[u8], age: Duration) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

fn send_ev(state: &mut AppState, ev: AppEvent) {
    state.event_tx.send(ev).unwrap();
    state.drain_events();
}

#[test]
fn startup_cleanup_removes_only_stale_app_temp_files_and_staging_dirs() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let old = Duration::from_secs(48 * 60 * 60); // 48h > 24h threshold
    let fresh = Duration::from_secs(60);

    // Stale app-owned temp files across every app-managed directory.
    let stale_files: Vec<PathBuf> = vec![
        paths.user_dir.join(".pre-import-old.tmp"),
        paths.user_dir.join(".json-backup-old.tmp"),
        paths.audio_dir.join(".import-old.tmp"),
        paths.backup_dir.join(".backup.zip.tmp-1234"),
        paths.dict_dir.join("ecdict-old.download.tmp"),
        paths.dict_dir.join("ecdict.candidate-old.sqlite.tmp"),
        paths.assets_dir.join("asr").join(".bin-download-old.tmp"),
        paths.assets_dir.join("asr").join(".model-download-old.tmp"),
        paths
            .assets_dir
            .join("asr")
            .join("models")
            .join(".model-old.tmp"),
        paths.tts_cache_dir.join(".tts-old.tmp"),
    ];
    for (i, f) in stale_files.iter().enumerate() {
        write_backdated(f, format!("stale-{i}").as_bytes(), old);
    }

    // Stale partial ASR staging directory (file-based staleness; dir mtime cannot be backdated portably).
    let stale_staging = paths.assets_dir.join("asr").join(".asr-staging-old");
    write_backdated(
        &stale_staging.join("bin").join("whisper-cli"),
        b"partial",
        old,
    );

    // Must be preserved: fresh temp file, fresh staging dir, preserved rollback copy, real data.
    let fresh_tmp = paths.user_dir.join(".pre-import-fresh.tmp");
    write_backdated(&fresh_tmp, b"fresh", fresh);
    let fresh_staging = paths.assets_dir.join("asr").join(".asr-staging-fresh");
    write_backdated(
        &fresh_staging.join("bin").join("whisper-cli"),
        b"fresh",
        fresh,
    );
    let preserved_prev = paths.user_dir.join(".user-data.db.prev-old.tmp");
    write_backdated(&preserved_prev, b"valid old copy", old);
    let pre_import_bak = paths.user_dir.join("user-data.db.pre-import.bak");
    write_backdated(&pre_import_bak, b"snapshot", old);
    let keep_wav = paths.audio_dir.join("keep.wav");
    write_backdated(&keep_wav, b"RIFFdata", old);
    let ecdict_db = paths.dict_dir.join("ecdict.sqlite");
    write_backdated(&ecdict_db, b"db", old);
    let asr_exe = paths.assets_dir.join("asr").join("whisper-cli");
    write_backdated(&asr_exe, b"exe", old);

    let report = paths.cleanup_stale_temp_files(STALE_TEMP_MAX_AGE);
    assert_eq!(report.files_removed, stale_files.len(), "report={report:?}");
    assert_eq!(report.dirs_removed, 1, "report={report:?}");
    assert!(report.bytes_reclaimed > 0, "report={report:?}");

    for f in &stale_files {
        assert!(
            !f.exists(),
            "stale temp file must be removed: {}",
            f.display()
        );
    }
    assert!(!stale_staging.exists(), "stale staging dir must be removed");

    assert!(fresh_tmp.exists(), "fresh temp file must be kept");
    assert!(
        fresh_staging.join("bin").join("whisper-cli").exists(),
        "fresh staging dir must be kept"
    );
    assert!(
        preserved_prev.exists(),
        "preserved .prev- rollback copy must never be cleaned"
    );
    assert!(
        pre_import_bak.exists(),
        "pre-import snapshot must never be cleaned"
    );
    assert!(keep_wav.exists(), "user recordings must never be cleaned");
    assert!(
        ecdict_db.exists(),
        "installed dictionary must never be cleaned"
    );
    assert!(
        asr_exe.exists(),
        "installed ASR binary must never be cleaned"
    );

    // A second pass is a no-op (idempotent).
    let again = paths.cleanup_stale_temp_files(STALE_TEMP_MAX_AGE);
    assert_eq!(again, Default::default());
}

#[test]
fn tts_cooldown_only_for_unrecoverable_errors_and_transient_failures_retry_immediately() {
    // Unrecoverable endpoint/auth failures keep the long 10-minute cooldown.
    for err in [
        "AI HTTP error 404: {\"error\":{\"type\":\"not_found_error\"}}",
        "AI HTTP error 401: {\"error\":{\"message\":\"invalid_api_key\"}}",
        "AI HTTP error 403: forbidden",
    ] {
        let (_, cd_ms) = friendly_tts_fallback_reason(err);
        assert_eq!(
            cd_ms,
            10 * 60 * 1000,
            "unrecoverable error must cool down: {err}"
        );
    }
    // Transient failures were already retried automatically and must not enter a cooldown.
    for err in [
        "AI HTTP error 429: rate limited",
        "AI request timed out after 30s",
        "AI HTTP error 500: internal server error",
        "AI network error: connection reset by peer",
        "AI HTTP error 502: bad gateway",
    ] {
        let (_, cd_ms) = friendly_tts_fallback_reason(err);
        assert_eq!(cd_ms, 0, "transient error must not cool down: {err}");
    }

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Transient timeout fallback: no cooldown, so the next click retries online TTS.
    send_ev(
        &mut state,
        AppEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音请求超时，已自动回退本地语音".to_owned(),
            line_idx: None,
        },
    );
    assert_eq!(
        state.openai_tts_cooldown_until_ms, 0,
        "timeout fallback must not set the long cooldown"
    );
    // 429 fallback: still no cooldown.
    send_ev(
        &mut state,
        AppEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音请求过于频繁（限流），已自动回退本地语音".to_owned(),
            line_idx: None,
        },
    );
    assert_eq!(state.openai_tts_cooldown_until_ms, 0);

    // Unrecoverable 404 fallback: enters the 10-minute cooldown.
    let before = english_app::state::now_utc_ms();
    send_ev(
        &mut state,
        AppEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned(),
            line_idx: None,
        },
    );
    assert!(
        state.openai_tts_cooldown_until_ms >= before + 9 * 60 * 1000,
        "404 must set the long cooldown, got {}",
        state.openai_tts_cooldown_until_ms
    );

    // Auth failure fallback also enters the long cooldown.
    state.openai_tts_cooldown_until_ms = 0;
    let before = english_app::state::now_utc_ms();
    send_ev(
        &mut state,
        AppEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音鉴权失败（请检查 API Key 与 TTS 权限），已自动回退本地语音".to_owned(),
            line_idx: None,
        },
    );
    assert!(
        state.openai_tts_cooldown_until_ms >= before + 9 * 60 * 1000,
        "auth failure must set the long cooldown"
    );
}

#[test]
fn startup_cleanup_prunes_excess_migration_backups_and_preserves_latest_two_plus_pre_import() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();

    for v in 1..=5 {
        let p = paths.user_dir.join(format!("user-data.db.v{v}.bak"));
        std::fs::write(&p, format!("snap-v{v}")).unwrap();
    }
    let pre_import = paths.user_dir.join("user-data.db.pre-import.bak");
    std::fs::write(&pre_import, b"pre-import").unwrap();

    let report = paths.cleanup_stale_temp_files(STALE_TEMP_MAX_AGE);
    assert_eq!(report.migration_backups_removed, 3, "report={report:?}");
    for v in 1..=3 {
        assert!(
            !paths
                .user_dir
                .join(format!("user-data.db.v{v}.bak"))
                .exists()
        );
    }
    assert!(paths.user_dir.join("user-data.db.v4.bak").is_file());
    assert!(paths.user_dir.join("user-data.db.v5.bak").is_file());
    assert!(pre_import.is_file());
}

#[test]
fn refresh_bounds_in_memory_reviews_to_heatmap_window_while_preserving_all_time_sql_stats() {
    use english_core::{Card, CardType, Item, ItemKind, Rating, Review};
    use uuid::Uuid;

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = english_app::state::now_utc_ms();
    let day_ms: i64 = 86_400_000;

    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: "resilient".to_owned(),
            translation: Some("有韧性的".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: now_ms - 400 * day_ms,
        })
        .unwrap();
        st.insert_card(&Card {
            id: card_id,
            item_id,
            card_type: CardType::Word,
            front: "resilient".to_owned(),
            back: "有韧性的".to_owned(),
            due: now_ms - 1_000,
            stability: 1.0,
            difficulty: 5.0,
            reps: 1,
            lapses: 0,
            last_review: Some(now_ms - 400 * day_ms),
            created_at: now_ms - 400 * day_ms,
        })
        .unwrap();
        // Historical review 400 days ago (outside 12-week window) + one today.
        st.insert_review(&Review {
            id: Uuid::new_v4(),
            card_id,
            rating: Rating::Good,
            reviewed_at: now_ms - 400 * day_ms,
            elapsed_ms: Some(1_000),
        })
        .unwrap();
        st.insert_review(&Review {
            id: Uuid::new_v4(),
            card_id,
            rating: Rating::Good,
            reviewed_at: now_ms - 5_000,
            elapsed_ms: Some(1_000),
        })
        .unwrap();
    }

    state.refresh_all();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while state.snapshot_seq == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "refresh_all timed out"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }

    // In-memory reviews only carry the 12-week heatmap window (1 review), while all-time
    // reviews_by_card_type computed in SQLite counts both reviews!
    assert_eq!(state.reviews.len(), 1);
    assert_eq!(state.stats.reviews_today, 1);
    assert_eq!(
        state.stats.reviews_by_card_type.get(&CardType::Word),
        Some(&2)
    );

    // Rating Again persists both the card review and the captured mistake in one flow.
    state.current_review = state.review_queue.first().cloned();
    assert_eq!(state.current_review.as_ref().map(|c| c.id), Some(card_id));
    state.rate_current_card(Rating::Again);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while state.stats.reviews_today < 2 || state.mistakes.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for merged Again rating + mistake refresh (today={}, mistakes={})",
            state.stats.reviews_today,
            state.mistakes.len()
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        state.stats.reviews_by_card_type.get(&CardType::Word),
        Some(&3)
    );
    assert_eq!(state.mistakes.len(), 1);
}

#[test]
fn startup_cleanup_removes_stale_zip_import_staging_dir_and_app_zip_round_trip_works() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let old = Duration::from_secs(48 * 60 * 60);
    let fresh = Duration::from_secs(60);

    let stale_zip_stage = paths.audio_dir.join(".zip-import-stale");
    write_backdated(&stale_zip_stage.join("clip.wav"), b"partial", old);
    let fresh_zip_stage = paths.audio_dir.join(".zip-import-fresh");
    write_backdated(&fresh_zip_stage.join("clip.wav"), b"active", fresh);

    let report = paths.cleanup_stale_temp_files(STALE_TEMP_MAX_AGE);
    assert_eq!(report.dirs_removed, 1, "report={report:?}");
    assert!(!stale_zip_stage.exists());
    assert!(fresh_zip_stage.join("clip.wav").is_file());

    // App-level two-phase lock-free ZIP export & restore round-trip.
    let src_dir = tempdir().unwrap();
    let mut src_state = new_state(src_dir.path());
    let src_audio_name = format!("{}.mp3", uuid::Uuid::new_v4());
    let src_audio = src_state.paths.audio_dir.join(&src_audio_name);
    std::fs::write(&src_audio, vec![0x5Au8; 16 * 1024]).unwrap();
    let zip_out = src_dir.path().join("app-bundle.zip");
    src_state.export_user_data_zip_to_path(zip_out.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !matches!(
        src_state.export_status,
        english_app::events::AsyncStatus::Ready(_)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "ZIP export timed out: {:?}",
            src_state.export_status
        );
        src_state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(zip_out.is_file());

    let dst_dir = tempdir().unwrap();
    let mut dst_state = new_state(dst_dir.path());
    dst_state.import_backup_zip_from_path(zip_out);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !matches!(
        dst_state.import_status,
        english_app::events::AsyncStatus::Ready(_)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "ZIP import timed out: {:?}",
            dst_state.import_status
        );
        dst_state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dst_state.paths.audio_dir.join(&src_audio_name).is_file());

    // Calling `import_backup_from_path` while an export is Loading must be rejected so it cannot
    // race with or clear an active export's `backup_cancel_flag`.
    dst_state.export_status = english_app::events::AsyncStatus::Loading("导出中...".to_owned());
    dst_state.import_status = english_app::events::AsyncStatus::Idle;
    let fake_json = dst_dir.path().join("ignored.json");
    std::fs::write(&fake_json, b"{}").unwrap();
    dst_state.import_backup_from_path(fake_json);
    assert!(
        matches!(
            dst_state.import_status,
            english_app::events::AsyncStatus::Idle
        ),
        "import_backup_from_path must refuse when export_status is Loading"
    );
}
