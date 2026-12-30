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
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音请求超时，已自动回退本地语音".to_owned(),
            line_idx: None,
        }),
    );
    assert_eq!(
        state.settings.openai_tts_cooldown_until_ms, 0,
        "timeout fallback must not set the long cooldown"
    );
    // 429 fallback: still no cooldown.
    send_ev(
        &mut state,
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音请求过于频繁（限流），已自动回退本地语音".to_owned(),
            line_idx: None,
        }),
    );
    assert_eq!(state.settings.openai_tts_cooldown_until_ms, 0);

    // Unrecoverable 404 fallback: enters the 10-minute cooldown.
    let before = english_app::state::now_utc_ms();
    send_ev(
        &mut state,
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "当前 AI 接口不支持语音合成（404），已自动改用本地语音；如需在线语音请在「成长与设置」配置支持 TTS 的接口，或将语音模式切为本地".to_owned(),
            line_idx: None,
        }),
    );
    assert!(
        state.settings.openai_tts_cooldown_until_ms >= before + 9 * 60 * 1000,
        "404 must set the long cooldown, got {}",
        state.settings.openai_tts_cooldown_until_ms
    );

    // Auth failure fallback also enters the long cooldown.
    state.settings.openai_tts_cooldown_until_ms = 0;
    let before = english_app::state::now_utc_ms();
    send_ev(
        &mut state,
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsFallbackLocal {
            text: "hello".to_owned(),
            reason: "在线语音鉴权失败（请检查 API Key 与 TTS 权限），已自动回退本地语音".to_owned(),
            line_idx: None,
        }),
    );
    assert!(
        state.settings.openai_tts_cooldown_until_ms >= before + 9 * 60 * 1000,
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
    state.review.recall.current = state.review.recall.queue.first().cloned();
    assert_eq!(
        state.review.recall.current.as_ref().map(|c| c.id),
        Some(card_id)
    );
    state.rate_current_card(Rating::Again);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while state.stats.reviews_today < 2 || state.mistakes.items.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for merged Again rating + mistake refresh (today={}, mistakes={})",
            state.stats.reviews_today,
            state.mistakes.items.len()
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        state.stats.reviews_by_card_type.get(&CardType::Word),
        Some(&3)
    );
    assert_eq!(state.mistakes.items.len(), 1);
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
        src_state.backup.export_status,
        english_app::events::AsyncStatus::Ready(_)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "ZIP export timed out: {:?}",
            src_state.backup.export_status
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
        dst_state.backup.import_status,
        english_app::events::AsyncStatus::Ready(_)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "ZIP import timed out: {:?}",
            dst_state.backup.import_status
        );
        dst_state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dst_state.paths.audio_dir.join(&src_audio_name).is_file());

    // Calling `import_backup_from_path` while an export is Loading must be rejected so it cannot
    // race with or clear an active export's `cancel_flag`.
    dst_state.backup.export_status =
        english_app::events::AsyncStatus::Loading("导出中...".to_owned());
    dst_state.backup.import_status = english_app::events::AsyncStatus::Idle;
    let fake_json = dst_dir.path().join("ignored.json");
    std::fs::write(&fake_json, b"{}").unwrap();
    dst_state.import_backup_from_path(fake_json);
    assert!(
        matches!(
            dst_state.backup.import_status,
            english_app::events::AsyncStatus::Idle
        ),
        "import_backup_from_path must refuse when export_status is Loading"
    );
}

#[test]
fn orphan_recording_sweep_respects_grace_period_db_refs_whitelist_and_exclusions() {
    use english_app::state_deletion::sweep_orphan_personal_recordings;
    use english_core::{Material, MaterialSourceType};
    use std::collections::HashSet;
    use uuid::Uuid;

    let dir = tempdir().unwrap();
    let state = new_state(dir.path());
    let audio_dir = state.paths.audio_dir.clone();
    std::fs::create_dir_all(&audio_dir).unwrap();

    let old = Duration::from_secs(48 * 60 * 60);
    let fresh = Duration::from_secs(60);

    // 1. Old unreferenced UUID wav -> MUST be removed.
    let old_orphan = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    write_backdated(&old_orphan, b"RIFF-old-orphan", old);

    // 2. Old UUID wav referenced in DB (`materials.audio_path`) -> MUST be kept.
    let old_referenced = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    write_backdated(&old_referenced, b"RIFF-referenced", old);
    {
        let st = state.storage.lock().unwrap();
        st.insert_material(&Material {
            id: Uuid::new_v4(),
            title: "Referenced audio".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(old_referenced.to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
    }

    // 3. Fresh (<24h) unreferenced UUID wav -> MUST be kept (grace period).
    let fresh_orphan = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    write_backdated(&fresh_orphan, b"RIFF-fresh", fresh);

    // 4. Old human-named wav & nested dir wav -> MUST be protected by whitelist.
    let human_named = audio_dir.join("my-custom-recording.wav");
    write_backdated(&human_named, b"RIFF-human", old);
    let nested = audio_dir
        .join("sub")
        .join(format!("{}.wav", Uuid::new_v4()));
    write_backdated(&nested, b"RIFF-nested", old);

    // 5. Old unreferenced UUID wav in `exclude_paths` (active in-memory replay) -> MUST be kept.
    let excluded_active = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    write_backdated(&excluded_active, b"RIFF-active", old);
    let mut exclude = HashSet::new();
    exclude.insert(excluded_active.clone());

    let report = sweep_orphan_personal_recordings(
        &state.storage,
        &audio_dir,
        Duration::from_secs(24 * 60 * 60),
        &exclude,
    );
    assert_eq!(report.removed_files, 1, "report={report:?}");
    assert_eq!(report.bytes_reclaimed, b"RIFF-old-orphan".len() as u64);
    assert_eq!(report.skipped_referenced, 1);
    assert_eq!(report.skipped_recent, 2); // fresh_orphan + excluded_active
    assert!(report.skipped_protected >= 2); // human_named + sub dir

    assert!(
        !old_orphan.exists(),
        "old unreferenced UUID wav must be swept"
    );
    assert!(old_referenced.is_file(), "DB-referenced wav must stay");
    assert!(
        fresh_orphan.is_file(),
        "recent wav inside 24h grace period must stay"
    );
    assert!(human_named.is_file(), "non-UUID human-named wav must stay");
    assert!(nested.is_file(), "nested wav must stay");
    assert!(
        excluded_active.is_file(),
        "in-memory excluded wav must stay"
    );
}

#[test]
fn superseded_memory_only_recordings_are_reclaimed_while_persisted_stay() {
    use english_core::{Item, ItemKind, SpeakingSession};
    use uuid::Uuid;

    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let audio_dir = state.paths.audio_dir.clone();
    std::fs::create_dir_all(&audio_dir).unwrap();

    // 1. Unreferenced review voice WAV is reclaimed when `refresh_review_challenge` clears the slot.
    let review_wav = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&review_wav, b"RIFF-review").unwrap();
    state.review.recall.voice_audio_path = Some(review_wav.clone());
    state.refresh_review_challenge();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while review_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "superseded review voice WAV was not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // 2. Speaking practice: unreferenced WAV is reclaimed on prompt switch, while a persisted
    //    `SpeakingSession` WAV is preserved!
    let item_a = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::SpeakingPrompt,
        text: "Prompt A".to_owned(),
        translation: None,
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 100,
    };
    let item_b = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::SpeakingPrompt,
        text: "Prompt B".to_owned(),
        translation: None,
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 200,
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_item(&item_a).unwrap();
        st.insert_item(&item_b).unwrap();
    }
    state.lexicon.items.push(item_a.clone());
    state.lexicon.items.push(item_b.clone());

    let unreferenced_speaking = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&unreferenced_speaking, b"RIFF-unpersisted").unwrap();
    state.practice.speaking_last_audio_path = Some(unreferenced_speaking.clone());
    state.select_speaking_prompt_item(item_a.id);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while unreferenced_speaking.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "unreferenced speaking WAV was not reclaimed on prompt switch"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let persisted_speaking = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&persisted_speaking, b"RIFF-persisted").unwrap();
    {
        let st = state.storage.lock().unwrap();
        st.insert_speaking_session(&SpeakingSession {
            id: Uuid::new_v4(),
            item_id: item_a.id,
            audio_path: persisted_speaking.to_string_lossy().into_owned(),
            transcript: Some("hello".to_owned()),
            feedback_json: None,
            created_at: 300,
        })
        .unwrap();
    }
    state.practice.speaking_last_audio_path = Some(persisted_speaking.clone());
    state.select_speaking_prompt_item(item_b.id);
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        persisted_speaking.is_file(),
        "DB-referenced SpeakingSession WAV must NEVER be deleted on prompt switch"
    );
}

#[test]
fn tts_cache_atomic_write_inflight_dedup_bad_cache_self_heal_and_budget_prune() {
    use english_ai::AiConfig;
    use english_app::paths::write_tts_cache_atomic;
    use english_core::TtsMode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let dir = tempdir().unwrap();

    // 1. Atomic write rejects empty payload, atomically overwrites pre-existing (e.g. corrupt)
    //    files with fresh bytes, and leaves zero `.tmp` leftovers.
    let cache_dir = dir.path().join("atomic_tts");
    let target = cache_dir.join("abc.mp3");
    assert!(write_tts_cache_atomic(&target, b"").is_err());
    assert!(!target.exists());
    write_tts_cache_atomic(&target, b"corrupt-stale-bytes").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"corrupt-stale-bytes");
    write_tts_cache_atomic(&target, b"ID3-fresh-replacement").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"ID3-fresh-replacement");
    let tmp_count = std::fs::read_dir(&cache_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(tmp_count, 0);

    // 2. Rapid duplicate clicks on the same uncached sentence send ONLY 1 OpenAI TTS HTTP request.
    let req_hits = Arc::new(AtomicUsize::new(0));
    let req_hits_srv = Arc::clone(&req_hits);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base_url = rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let hits = Arc::clone(&req_hits_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    hits.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    let body = b"ID3-synthetic-mp3-payload";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        format!("http://{addr}/v1")
    });

    let paths = AppPaths::from_root(dir.path().join("app_dedup"));
    let cfg = AiConfig {
        base_url,
        api_key: "test-key".to_owned(),
        ..AiConfig::default()
    };
    let mut state = AppState::new_with_paths(paths, cfg, Rc::new(antd_rune::NoopHost));
    state.profile.tts_mode = TtsMode::OpenAi;
    let sentence = "Deduplicate rapid clicks for neural TTS.";
    let expected_cache = {
        let mode_tag = format!("openai:{}", state.profile.openai_tts_model);
        let key =
            english_ai::tts_cache_key(&mode_tag, &state.profile.openai_tts_voice, 1.0, sentence);
        english_ai::tts_cache_path(&state.paths.tts_cache_dir, &key)
    };

    state.speak_english(sentence);
    assert!(state.is_tts_inflight(&expected_cache));
    state.speak_english(sentence);
    state.speak_english(sentence);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !expected_cache.is_file() || state.is_tts_inflight(&expected_cache) {
        assert!(
            std::time::Instant::now() < deadline,
            "deduped TTS synthesis did not complete in time"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    state.drain_events();
    assert_eq!(
        req_hits.load(Ordering::SeqCst),
        1,
        "rapid clicks on identical sentence must coalesce into exactly 1 HTTP request"
    );
    assert_eq!(
        std::fs::read(&expected_cache).unwrap(),
        b"ID3-synthetic-mp3-payload"
    );

    // 3. Corrupt TTS cache triggers self-healing deletion; user audio outside cache is NEVER deleted.
    let bad_cache = state.paths.tts_cache_dir.join("corrupt.mp3");
    std::fs::write(&bad_cache, b"not-a-valid-mp3").unwrap();
    state.handle_audio_player_failure(bad_cache.clone(), "decoder error".to_owned());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while bad_cache.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "corrupt TTS cache file was not deleted on playback failure"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        state
            .settings
            .tts_state
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("损坏")),
        "expected self-heal notice, got {:?}",
        state.settings.tts_state.notice
    );

    let user_audio = state.paths.audio_dir.join("user-clip.mp3");
    std::fs::write(&user_audio, b"user-bytes").unwrap();
    state.handle_audio_player_failure(user_audio.clone(), "decoder error".to_owned());
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        user_audio.is_file(),
        "playback failure on user audio outside cache/tts must NEVER delete the file"
    );

    // 4. LRU budget pruning evicts oldest files first while retaining newest.
    let oldest = state.paths.tts_cache_dir.join("oldest.mp3");
    let newest = state.paths.tts_cache_dir.join("newest.mp3");
    write_backdated(&oldest, &[1u8; 4096], Duration::from_secs(7200));
    write_backdated(&newest, &[2u8; 4096], Duration::from_secs(30));
    let prune_rep = state.paths.prune_tts_cache_to_budget(5000);
    assert!(prune_rep.removed_files >= 1);
    assert!(!oldest.exists(), "oldest cached file must be evicted first");
    assert!(
        newest.is_file(),
        "newest cached file must stay within budget"
    );

    // 5. Zero-byte cache file on non-cooldown click is atomically overwritten by fresh synthesis
    //    without a racing background `remove_file` deleting the new MP3.
    let zero_sentence = "Replace zero byte truncated cache atomically.";
    let zero_cache = {
        let mode_tag = format!("openai:{}", state.profile.openai_tts_model);
        let key = english_ai::tts_cache_key(
            &mode_tag,
            &state.profile.openai_tts_voice,
            1.0,
            zero_sentence,
        );
        english_ai::tts_cache_path(&state.paths.tts_cache_dir, &key)
    };
    std::fs::create_dir_all(zero_cache.parent().unwrap()).unwrap();
    std::fs::write(&zero_cache, b"").unwrap();
    let hits_before_zero = req_hits.load(Ordering::SeqCst);
    state.speak_english(zero_sentence);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while state.is_tts_inflight(&zero_cache)
        || std::fs::metadata(&zero_cache).map(|m| m.len()).unwrap_or(0) == 0
    {
        assert!(
            std::time::Instant::now() < deadline,
            "zero-byte cache was not atomically replaced in time"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    state.drain_events();
    std::thread::sleep(Duration::from_millis(100));
    state.drain_events();
    assert_eq!(req_hits.load(Ordering::SeqCst), hits_before_zero + 1);
    assert_eq!(
        std::fs::read(&zero_cache).unwrap(),
        b"ID3-synthetic-mp3-payload",
        "newly synthesized MP3 must remain intact after replacing 0-byte cache"
    );

    // 6. While bad-cache deletion is pending (before `TtsBadCacheCleaned` is drained), clicking
    //    play falls back locally instead of launching a racing synthesis; once cleaned, synthesis
    //    runs cleanly. Also, ENOENT in `cache/tts/` must not misreport corrupt cache.
    let heal_sentence = "Self heal corrupt cache without delete race.";
    let heal_cache = {
        let mode_tag = format!("openai:{}", state.profile.openai_tts_model);
        let key = english_ai::tts_cache_key(
            &mode_tag,
            &state.profile.openai_tts_voice,
            1.0,
            heal_sentence,
        );
        english_ai::tts_cache_path(&state.paths.tts_cache_dir, &key)
    };
    std::fs::write(&heal_cache, b"corrupt-payload").unwrap();
    state.handle_audio_player_failure(heal_cache.clone(), "decoder error".to_owned());
    let hits_before_pending = req_hits.load(Ordering::SeqCst);
    // Immediate click before draining `TtsBadCacheCleaned`: must NOT start a racing HTTP request.
    state.speak_english(heal_sentence);
    assert!(
        !state.is_tts_inflight(&heal_cache),
        "must not start racing synthesis while bad-cache deletion is pending"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while heal_cache.exists() {
        assert!(std::time::Instant::now() < deadline);
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    // Drain the `TtsBadCacheCleaned` event so the next click synthesizes cleanly.
    for _ in 0..10 {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(req_hits.load(Ordering::SeqCst), hits_before_pending);
    state.speak_english(heal_sentence);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !heal_cache.is_file() || state.is_tts_inflight(&heal_cache) {
        assert!(
            std::time::Instant::now() < deadline,
            "re-synthesis after bad-cache cleanup did not finish"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    state.drain_events();
    assert_eq!(req_hits.load(Ordering::SeqCst), hits_before_pending + 1);
    assert_eq!(
        std::fs::read(&heal_cache).unwrap(),
        b"ID3-synthetic-mp3-payload"
    );

    // ENOENT inside `cache/tts/` (e.g. concurrently cleared) must not trigger corrupt-cache notice.
    state.settings.tts_state.notice = None;
    let missing_cache = state.paths.tts_cache_dir.join("already-cleared.mp3");
    state.handle_audio_player_failure(missing_cache, "file not found".to_owned());
    assert!(
        state
            .settings
            .tts_state
            .notice
            .as_deref()
            .is_none_or(|n| !n.contains("损坏")),
        "missing cache file must not misreport corrupt TTS cache, got {:?}",
        state.settings.tts_state.notice
    );

    drop(rt);
}

#[test]
fn recording_reclaim_unloads_replayed_audio_detaches_aborts_and_guards_asr_and_llm_races() {
    use english_ai::AiConfig;
    use english_app::events::AppEvent;
    use english_core::{Card, CardType, Item, ItemKind};
    use rune::FakeMicrophone;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    let dir = tempdir().unwrap();

    // Local delayed mock LLM server for Blocking #4 (cancel speaking pipeline mid-LLM).
    let llm_received = Arc::new(AtomicBool::new(false));
    let llm_received_srv = Arc::clone(&llm_received);
    let llm_replied = Arc::new(AtomicBool::new(false));
    let llm_replied_srv = Arc::clone(&llm_replied);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let base_url = rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let recv_flag = Arc::clone(&llm_received_srv);
                let flag = Arc::clone(&llm_replied_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let _ = sock.read(&mut buf).await;
                    recv_flag.store(true, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let body = r#"{"choices":[{"message":{"content":"{\"score\":90,\"natural_version\":\"Hello world\",\"issues\":[],\"praise\":\"Good\"}"}}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                    flag.store(true, Ordering::SeqCst);
                });
            }
        });
        format!("http://{addr}/v1")
    });

    let paths = AppPaths::from_root(dir.path().join("app_races"));
    let cfg = AiConfig {
        base_url,
        api_key: "test-key".to_owned(),
        ..AiConfig::default()
    };
    let mut state = AppState::new_with_paths(paths, cfg, Rc::new(antd_rune::NoopHost));
    let audio_dir = state.paths.audio_dir.clone();
    std::fs::create_dir_all(&audio_dir).unwrap();

    let item_a = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::SpeakingPrompt,
        text: "Prompt Alpha".to_owned(),
        translation: None,
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: Some("speaking".to_owned()),
        created_at: 100,
    };
    let item_b = Item {
        id: Uuid::new_v4(),
        kind: ItemKind::SpeakingPrompt,
        text: "Prompt Beta".to_owned(),
        translation: None,
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: Some("speaking".to_owned()),
        created_at: 200,
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_item(&item_a).unwrap();
        st.insert_item(&item_b).unwrap();
    }
    state.lexicon.items.push(item_a.clone());
    state.lexicon.items.push(item_b.clone());

    // 1. Blocking #1: A recording loaded into the audio player (replayed once) MUST still be
    //    unloaded (`current_path() == None`) and reclaimed when the user switches prompt.
    let replayed_wav = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&replayed_wav, b"RIFF-replayed-wav").unwrap();
    state.practice.speaking_last_audio_path = Some(replayed_wav.clone());
    {
        let mut hybrid = state.hybrid_audio.lock().unwrap();
        hybrid.audio_mut().load_audio(&replayed_wav).unwrap();
        assert_eq!(
            hybrid.audio().current_path(),
            Some(replayed_wav.as_path()),
            "precondition: player holds replayed recording path"
        );
    }
    state.select_speaking_prompt_item(item_a.id);
    assert_eq!(
        state.hybrid_audio.lock().unwrap().audio().current_path(),
        None,
        "reclaiming a replayed recording must unload its handle from AudioController"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while replayed_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "previously replayed WAV was not reclaimed after prompt switch"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // 2. Blocking #2: Aborting active review & guided warmup recordings must detach matching UI
    //    slots AND delete the aborted WAV files.
    let review_card = Card {
        id: Uuid::new_v4(),
        item_id: item_a.id,
        card_type: CardType::Word,
        front: "alpha".to_owned(),
        back: "alpha".to_owned(),
        due: 0,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 100,
    };
    state.review.recall.current = Some(review_card.clone());
    let aborted_review_wav = state
        .review_voice_start_recording_with_fake(FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    for step in 1..=5 {
        let t = step as f64 * 0.1;
        rune::media::recorder::headless_frame(t);
    }
    assert_eq!(
        state.review.recall.voice_audio_path.as_ref(),
        Some(&aborted_review_wav)
    );
    state.review_retry_current();
    assert!(
        state.review.recall.voice_audio_path.is_none()
            && state.review.recall.last_recording_path.is_none(),
        "aborting review recording must clear matching UI slots"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while aborted_review_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "aborted review recording WAV was not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // Guided warmup recording abort (`guided_next_step` -> `stop_warmup_recording_if_active`).
    let prev_seq = state.snapshot_seq;
    state.refresh_all();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while state.snapshot_seq <= prev_seq {
        assert!(std::time::Instant::now() < deadline);
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    let unit_id = state.curriculum.curriculum_units[0].id.clone();
    state.start_guided_session(&unit_id);
    if let Some(gs) = state.curriculum.guided.as_mut()
        && gs.recall.queue.is_empty()
    {
        gs.recall.queue.push(review_card.clone());
        gs.recall.current = Some(review_card.clone());
    }
    let warmup_card_id = state.curriculum.guided.as_ref().unwrap().recall.queue[0].id;
    let aborted_warmup_wav = state
        .guided_warmup_start_recording_with_fake(FakeMicrophone::sine(440.0, 0.3))
        .unwrap();
    for step in 1..=5 {
        let t = step as f64 * 0.1;
        rune::media::recorder::headless_frame(t);
    }
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .voice_audio_path
            .as_ref(),
        Some(&aborted_warmup_wav)
    );
    state.guided_next_step();
    assert!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .voice_audio_path
            .is_none(),
        "aborting guided warmup recording via guided_next_step must clear recall.voice_audio_path"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while aborted_warmup_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "aborted guided warmup recording WAV was not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // 3. Blocking #3: Stale `ReviewVoiceTranscribed` & `WarmupVoiceTranscribed` from an earlier /
    //    cancelled `asr_seq` for the SAME `card_id` must NOT overwrite or delete the active
    //    `WAV_2` slot, and must reclaim stale `WAV_1`.
    let wav_1 = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let wav_2 = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&wav_1, b"RIFF-stale-1").unwrap();
    std::fs::write(&wav_2, b"RIFF-active-2").unwrap();
    let (stale_seq, _flag) = state.review.recall.voice_slot.begin();
    state.review.recall.voice_slot.cancel();
    state.review.recall.voice_audio_path = Some(wav_2.clone());
    state.review.recall.last_recording_path = Some(wav_2.clone());
    state
        .event_tx
        .send(AppEvent::Review(
            english_app::review::ReviewEvent::ReviewVoiceTranscribed {
                card_id: review_card.id,
                audio_path: wav_1.clone(),
                transcript: "stale transcript".to_owned(),
                asr_seq: stale_seq,
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(
        state.review.recall.voice_audio_path.as_ref(),
        Some(&wav_2),
        "stale ReviewVoiceTranscribed must not overwrite active WAV_2 slot"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while wav_1.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "stale WAV_1 from cancelled ReviewVoiceTranscribed was not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        wav_2.is_file(),
        "active WAV_2 must remain intact on disk when stale ASR event arrives"
    );

    let g_wav_1 = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let g_wav_2 = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&g_wav_1, b"RIFF-guided-stale-1").unwrap();
    std::fs::write(&g_wav_2, b"RIFF-guided-active-2").unwrap();
    let (stale_g_seq, _g_flag) = state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_slot
        .begin();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_slot
        .cancel();
    state
        .curriculum
        .guided
        .as_mut()
        .unwrap()
        .recall
        .voice_audio_path = Some(g_wav_2.clone());
    state
        .event_tx
        .send(AppEvent::Curriculum(
            english_app::curriculum::CurriculumEvent::WarmupVoiceTranscribed {
                card_id: warmup_card_id,
                audio_path: g_wav_1.clone(),
                transcript: "stale warmup transcript".to_owned(),
                asr_seq: stale_g_seq,
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(
        state
            .curriculum
            .guided
            .as_ref()
            .unwrap()
            .recall
            .voice_audio_path
            .as_ref(),
        Some(&g_wav_2),
        "stale WarmupVoiceTranscribed must not overwrite active g_wav_2 slot"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while g_wav_1.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "stale g_wav_1 from cancelled WarmupVoiceTranscribed was not reclaimed"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        g_wav_2.is_file(),
        "active g_wav_2 must remain intact when stale WarmupVoiceTranscribed arrives"
    );

    // 4. Blocking #4: Switching prompt while `run_speaking_pipeline` (`existing_transcript=Some`)
    //    is waiting on LLM must cancel persistence so ZERO dangling `SpeakingSession` is written
    //    to SQLite after the WAV is reclaimed.
    let cancelled_wav = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&cancelled_wav, b"RIFF-cancelled-speaking").unwrap();
    state.practice.speaking_last_audio_path = Some(cancelled_wav.clone());
    state.run_speaking_pipeline(
        Some(item_a.id),
        item_a.text.clone(),
        cancelled_wav.clone(),
        Some("hello world".to_owned()),
    );
    // Wait until the mock LLM server has actually received the HTTP request, then switch prompt
    // while `ai.correct_speaking(...)` is still in flight (sleeping 250ms before replying).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !llm_received.load(Ordering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "mock LLM server never received speaking correction request"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    state.select_speaking_prompt_item(item_b.id);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !llm_replied.load(Ordering::SeqCst) || cancelled_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for cancelled LLM reply + WAV reclaim"
        );
        state.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::sleep(Duration::from_millis(120));
    state.drain_events();
    assert!(!cancelled_wav.exists(), "cancelled WAV must be reclaimed");
    let sessions = state
        .storage
        .lock()
        .unwrap()
        .list_speaking_sessions()
        .unwrap();
    assert!(
        sessions.is_empty(),
        "cancelled speaking pipeline must NOT insert a dangling SpeakingSession, found {sessions:?}"
    );

    // 5. Non-blocking #3: `AppEvent::SpeakingTargetReady` must also reclaim old unreferenced WAV.
    let target_old_wav = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&target_old_wav, b"RIFF-target-old").unwrap();
    state.practice.speaking_last_audio_path = Some(target_old_wav.clone());
    state
        .event_tx
        .send(AppEvent::Practice(
            english_app::practice::PracticeEvent::SpeakingTargetReady(Box::new(item_a)),
        ))
        .unwrap();
    state.drain_events();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while target_old_wav.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "SpeakingTargetReady did not reclaim previous unreferenced WAV"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    drop(rt);
}
