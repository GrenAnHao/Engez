use super::common;

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::state::now_utc_ms;
use english_app::{AppState, GrowthTab, NavRoute};
use english_core::{
    Rating, Review, STUDY_FLUSH_INTERVAL_MS, ShadowingAttempt, ShadowingSourceKind,
    SpeakingSession, StudyInputKind,
};
use english_storage::{SCHEMA_VERSION, Storage};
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

fn current_day_key(s: &AppState, now_ms: i64) -> String {
    let b = s.current_day_boundary();
    b.date_key_from_ms(now_ms).unwrap_or_else(|| {
        b.date_or_epoch_from_ms(now_ms)
            .format("%Y-%m-%d")
            .to_string()
    })
}

#[test]
fn root_view_window_focus_updates_active_study_tracker_headlessly() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.route = NavRoute::Learn;

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1360.0, 860.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    assert!(rt.state.active_study.tracker.focused);

    rt.window_focus(false);
    rt.frame(0.1);
    assert!(
        !rt.state.active_study.tracker.focused,
        "blur via Runtime::window_focus(false) must update active_study.tracker.focused"
    );

    rt.window_focus(true);
    rt.frame(0.2);
    assert!(
        rt.state.active_study.tracker.focused,
        "refocus via Runtime::window_focus(true) must restore active_study.tracker.focused"
    );
}

#[test]
fn active_study_flush_is_throttled_30s_only_when_dirty_and_retries_on_failure() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let t0 = now_utc_ms();
    let today_key = current_day_key(&state, t0);

    // Reset tracker cleanly at t0 for deterministic virtual timestamps.
    state.active_study =
        english_app::state_study_time::ActiveStudyRuntime::new(t0, today_key.clone(), 0);

    // 1. Before 30s elapsed: dirty accrual occurs in memory, but flush is NOT due and DB is 0.
    state.handle_active_study_input(StudyInputKind::KeyPress, t0 + 10_000);
    let (_, due_early) = state.tick_active_study_at(t0 + 25_000, true);
    assert!(!due_early, "must not flush before 30s throttle interval");
    assert_eq!(state.today_active_study_ms(t0 + 25_000), 25_000);
    assert_eq!(
        state
            .storage
            .lock()
            .unwrap()
            .get_study_active_ms(&today_key)
            .unwrap(),
        0
    );

    // 2. At >= 30s when dirty: due_flush becomes true; dispatch moves pending -> inflight once.
    let (_, due_30s) = state.tick_active_study_at(t0 + STUDY_FLUSH_INTERVAL_MS, true);
    assert!(due_30s);
    state.dispatch_active_study_flush_at(false, t0 + STUDY_FLUSH_INTERVAL_MS);
    assert!(state.active_study.flush_in_flight);
    assert_eq!(
        state.today_active_study_ms(t0 + STUDY_FLUSH_INTERVAL_MS),
        30_000
    );

    // While in flight, new pending deltas accrued are preserved and duplicate periodic dispatch is ignored.
    state.handle_active_study_input(StudyInputKind::MousePress, t0 + 35_000);
    assert_eq!(
        state.active_study.pending_deltas.get(&today_key).copied(),
        Some(5_000)
    );
    state.dispatch_active_study_flush_at(false, t0 + 35_000);
    assert_eq!(
        state.active_study.pending_deltas.get(&today_key).copied(),
        Some(5_000),
        "in-flight guard must leave newly accrued pending_deltas intact"
    );

    common::wait_until(&mut state, "first active-study flush completes", |s| {
        !s.active_study.flush_in_flight
    });
    assert_eq!(
        state
            .storage
            .lock()
            .unwrap()
            .get_study_active_ms(&today_key)
            .unwrap(),
        30_000
    );
    assert_eq!(
        state.active_study.pending_deltas.get(&today_key).copied(),
        Some(5_000)
    );
    assert_eq!(state.today_active_study_ms(t0 + 35_000), 35_000);

    // 3. Inject DB write failure (unmigrated placeholder missing study_active_days table):
    // failed flushed_deltas must return to pending_deltas without error banners, then succeed on retry.
    let real_storage = Arc::clone(&state.storage);
    let broken_storage = Arc::new(Mutex::new(
        Storage::open_in_memory_placeholder(&state.paths.user_dir).unwrap(),
    ));
    state.storage = broken_storage;
    let msg_count_before = state.messages.items.len();

    state.dispatch_active_study_flush_at(false, t0 + 70_000);
    assert!(state.active_study.flush_in_flight);
    common::wait_until(
        &mut state,
        "failed flush settles and restores pending",
        |s| !s.active_study.flush_in_flight,
    );
    assert_eq!(
        state.active_study.pending_deltas.get(&today_key).copied(),
        Some(5_000),
        "failed flush must return delta to pending_deltas for retry"
    );
    assert!(state.active_study.inflight_deltas.is_empty());
    assert_eq!(
        state.messages.items.len(),
        msg_count_before,
        "flush failure must log quietly without flashing a disruptive UI error banner"
    );

    // Restore real storage and retry -> succeeds cleanly!
    state.storage = real_storage;
    state.dispatch_active_study_flush_at(false, t0 + 100_000);
    common::wait_until(&mut state, "retry flush succeeds", |s| {
        !s.active_study.flush_in_flight
    });
    assert!(state.active_study.pending_deltas.is_empty());
    assert_eq!(
        state
            .storage
            .lock()
            .unwrap()
            .get_study_active_ms(&today_key)
            .unwrap(),
        35_000
    );
    assert_eq!(state.today_active_study_ms(t0 + 100_000), 35_000);
}

#[test]
fn active_study_persists_across_app_restart_with_same_study_day() {
    let dir = tempdir().unwrap();
    let now_ms = now_utc_ms();
    {
        let mut s1 = new_state(dir.path());
        let today_key = current_day_key(&s1, now_ms);
        s1.active_study
            .pending_deltas
            .insert(today_key.clone(), 240_000);
        s1.dispatch_active_study_flush_at(true, now_ms);
        common::wait_until(&mut s1, "s1 flush persisted", |s| {
            !s.active_study.flush_in_flight
                && s.active_study
                    .persisted_by_day
                    .get(&today_key)
                    .copied()
                    .unwrap_or(0)
                    >= 240_000
        });
    }

    // Reopen fresh AppState on the same directory: persisted baseline loads immediately.
    let s2 = new_state(dir.path());
    assert!(
        s2.today_active_study_ms(now_ms) >= 240_000,
        "reopened AppState must include persisted active study ms, got {}",
        s2.today_active_study_ms(now_ms)
    );
}

#[test]
fn stale_snapshot_never_regresses_persisted_active_baseline() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = now_utc_ms();
    let today_key = current_day_key(&state, now_ms);

    // Seed DB with smaller value (60_000), while in-memory persisted baseline is already higher (180_000).
    state
        .storage
        .lock()
        .unwrap()
        .add_study_active_batch(&[(today_key.clone(), 60_000)], now_ms)
        .unwrap();
    state
        .active_study
        .persisted_by_day
        .insert(today_key.clone(), 180_000);

    let seq_before = state.snapshot_seq;
    state.refresh_all();
    common::wait_until(&mut state, "stale snapshot applied", |s| {
        s.snapshot_seq > seq_before
    });
    assert_eq!(
        state.active_study.persisted_by_day.get(&today_key).copied(),
        Some(180_000),
        "older/smaller SnapshotLoaded must never regress persisted_by_day"
    );
}

#[test]
fn quit_cleanup_flushes_pending_delta_without_tokio_dependency() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = now_utc_ms();
    let today_key = current_day_key(&state, now_ms);

    state
        .active_study
        .pending_deltas
        .insert(today_key.clone(), 75_000);
    let handle = state
        .flush_active_study_on_quit_joinable(now_ms)
        .expect("non-empty pending delta must spawn quit flush thread");
    handle.join().unwrap();

    assert!(state.active_study.pending_deltas.is_empty());
    let db_ms = state
        .storage
        .lock()
        .unwrap()
        .get_study_active_ms(&today_key)
        .unwrap();
    assert!(
        db_ms >= 75_000,
        "quit cleanup plain std::thread must persist pending delta to SQLite, got {db_ms}"
    );
}

#[test]
fn home_daily_goal_card_displays_real_active_minutes_aux_counts_and_caption() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let now_ms = now_utc_ms();
    let today_key = current_day_key(&state, now_ms);

    // Inject 120_000ms persisted + 60_000ms pending (= 180_000ms = 3.0 min) in memory ONLY;
    // DB study_active_days starts empty (0 rows) and MUST stay 0 rows after rendering.
    state.active_study =
        english_app::state_study_time::ActiveStudyRuntime::new(now_ms, today_key.clone(), 120_000);
    state.active_study.pending_deltas.insert(today_key, 60_000);
    state.profile.daily_minutes = 20;

    // Inject 3 today reviews + 1 today speaking session + 1 today shadowing attempt (= 2 speaking/shadowing).
    state.reviews = (0..3)
        .map(|_| Review {
            id: Uuid::new_v4(),
            card_id: Uuid::new_v4(),
            rating: Rating::Good,
            reviewed_at: now_ms,
            elapsed_ms: Some(15_000),
        })
        .collect();
    state.practice.speaking_sessions = vec![SpeakingSession {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        audio_path: "spk.wav".to_owned(),
        transcript: None,
        feedback_json: None,
        created_at: now_ms,
    }];
    state.practice.shadowing_attempts = vec![ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Unit,
        target_text: "Hello".to_owned(),
        ref_audio_path: None,
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: "shd.wav".to_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: now_ms,
    }];
    state.route = NavRoute::Learn;

    let db_rows_before = state
        .storage
        .lock()
        .unwrap()
        .list_study_active_days()
        .unwrap()
        .len();
    assert_eq!(db_rows_before, 0);

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1360.0, 860.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.15);

    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("3.0 / 20 分钟")),
        "expected '3.0 / 20 分钟' in home daily goal card, texts={texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("今日复习 3 次 · 开口/跟读 2 次")),
        "expected auxiliary counts text, texts={texts:?}"
    );

    let hint_rect = rt
        .presented("learn-active-time-hint")
        .expect("learn-active-time-hint element must be presented")
        .0;
    let card_rect = rt.presented("learn-daily-goal-card").map(|(r, _)| r);
    assert!(hint_rect[2] > 20.0 && hint_rect[3] > 8.0);
    if let Some(cr) = card_rect {
        assert!(
            hint_rect[0] + hint_rect[2] <= cr[0] + cr[2] + 1.5,
            "hint rect {hint_rect:?} overflows daily goal card {cr:?}"
        );
    } else {
        assert!(hint_rect[0] + hint_rect[2] <= 1360.0);
    }

    // Verify dark theme render also builds cleanly without panic or overflow.
    rt.update(|st, _| {
        let dark_theme = ConfigProvider::new().dark(true).resolve();
        let dark_ui = UiCtx::new(
            dark_theme,
            st.locale.clone(),
            st.store.clone(),
            Rc::clone(&st.host),
        );
        let _ = english_app::views::build_shell(st, &dark_ui);
    });
    rt.frame(0.25);

    // Rendering MUST NOT perform any SQLite write to study_active_days.
    let db_rows_after = rt
        .state
        .storage
        .lock()
        .unwrap()
        .list_study_active_days()
        .unwrap()
        .len();
    assert_eq!(
        db_rows_after, db_rows_before,
        "rendering must never write to study_active_days"
    );
}

#[test]
fn export_feedback_reports_v7_and_21_tables_and_json_contains_study_active_days() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state
        .storage
        .lock()
        .unwrap()
        .add_study_active_batch(&[("2026-12-28".to_owned(), 420_000)], 50_000)
        .unwrap();

    let out_path = dir.path().join("export-v7-check.json");
    state.export_all_data_to_path(out_path.clone());
    common::wait_until(&mut state, "export finished", |s| {
        matches!(&s.backup.export_status, AsyncStatus::Ready(p) if p == &out_path)
            && out_path.is_file()
    });

    let raw_json = std::fs::read_to_string(&out_path).unwrap();
    assert!(raw_json.contains("\"study_active_days\""));
    assert!(raw_json.contains("2026-12-28"));
    assert!(raw_json.contains("420000"));
    assert!(!raw_json.contains("api_key"));
    assert!(
        !raw_json.contains(&dir.path().to_string_lossy().into_owned()),
        "exported personal JSON must not leak temp directory absolute path"
    );

    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Overview;
    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 2600.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.15);

    let expected_ver = format!("v{SCHEMA_VERSION}");
    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains(&expected_ver) && t.contains("21 张表")),
        "expected export feedback mentioning {expected_ver} and 21 张表, got {texts:?}"
    );
}

#[test]
fn snapshot_loaded_during_inflight_flush_defers_without_double_count_or_regression() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let t0 = now_utc_ms();
    let today_key = current_day_key(&state, t0);
    let other_day = "2026-12-20".to_owned();

    // Case 1: Normal flush of Δ = 30_000ms on top of persisted = 60_000ms.
    // While flush is in flight, SQLite already has 90_000ms and a concurrent SnapshotLoaded arrives.
    state.active_study =
        english_app::state_study_time::ActiveStudyRuntime::new(t0, today_key.clone(), 60_000);
    state
        .active_study
        .inflight_deltas
        .insert(today_key.clone(), 30_000);
    state.active_study.flush_in_flight = true;
    assert_eq!(state.today_active_study_ms(t0), 90_000);

    // Non-inflight day merges immediately, while inflight day is buffered (no transient 120_000ms spike!).
    state
        .active_study
        .merge_snapshot_days([(today_key.clone(), 90_000), (other_day.clone(), 45_000)]);
    assert_eq!(
        state.today_active_study_ms(t0),
        90_000,
        "SnapshotLoaded during in-flight flush must not double-count inflight delta"
    );
    assert_eq!(
        state.active_study.persisted_by_day.get(&other_day).copied(),
        Some(45_000)
    );
    assert_eq!(
        state
            .active_study
            .deferred_snapshot_persisted
            .get(&today_key)
            .copied(),
        Some(90_000)
    );

    // Suppose a concurrent backup import raised the DB total even higher (150_000ms) and a real
    // background SnapshotLoaded arrives via refresh_all() before StudyActiveTimeFlushed settles.
    state
        .storage
        .lock()
        .unwrap()
        .add_study_active_batch(&[(today_key.clone(), 150_000)], t0)
        .unwrap();
    let seq_before = state.snapshot_seq;
    state.refresh_all();
    common::wait_until(
        &mut state,
        "concurrent snapshot loaded during inflight flush",
        |s| s.snapshot_seq > seq_before,
    );
    assert_eq!(
        state.today_active_study_ms(t0),
        90_000,
        "real SnapshotLoaded during inflight flush must stay buffered without double-count"
    );
    assert_eq!(
        state
            .active_study
            .deferred_snapshot_persisted
            .get(&today_key)
            .copied(),
        Some(150_000)
    );

    // Now the in-flight flush settles with its own DB total 90_000ms -> inflight deducted,
    // deferred 150_000ms drained via MAX -> display jumps monotonically to 150_000ms (never regresses!).
    state
        .event_tx
        .send(english_app::events::AppEvent::StudyActiveTimeFlushed {
            flushed_deltas: vec![(today_key.clone(), 30_000)],
            new_totals: vec![(today_key.clone(), 90_000, t0)],
            error: None,
        })
        .unwrap();
    state.drain_events();
    assert!(state.active_study.inflight_deltas.is_empty());
    assert!(state.active_study.deferred_snapshot_persisted.is_empty());
    assert_eq!(state.today_active_study_ms(t0), 150_000);
    assert_eq!(
        state.active_study.persisted_by_day.get(&today_key).copied(),
        Some(150_000)
    );

    // Case 2: Flush fails while a concurrent backup SnapshotLoaded buffered a higher persisted value.
    // On error settlement, failed delta returns to pending_deltas AND deferred snapshot still merges.
    state
        .active_study
        .inflight_deltas
        .insert(today_key.clone(), 20_000);
    state.active_study.flush_in_flight = true;
    state
        .active_study
        .merge_snapshot_days([(today_key.clone(), 210_000)]);
    assert_eq!(state.today_active_study_ms(t0), 170_000);

    state
        .event_tx
        .send(english_app::events::AppEvent::StudyActiveTimeFlushed {
            flushed_deltas: vec![(today_key.clone(), 20_000)],
            new_totals: Vec::new(),
            error: Some("simulated sqlite busy".to_owned()),
        })
        .unwrap();
    state.drain_events();
    assert!(state.active_study.inflight_deltas.is_empty());
    assert!(state.active_study.deferred_snapshot_persisted.is_empty());
    assert_eq!(
        state.active_study.persisted_by_day.get(&today_key).copied(),
        Some(210_000)
    );
    assert_eq!(
        state.active_study.pending_deltas.get(&today_key).copied(),
        Some(20_000)
    );
    assert_eq!(state.today_active_study_ms(t0), 230_000);
}

#[test]
fn quit_cleanup_waits_for_inflight_flush_with_empty_and_nonempty_tail_batch() {
    // Path 1: Blur/force-flush empties pending_deltas into inflight_deltas, then immediate quit
    // arrives while the Tokio spawn_blocking write is still blocked on storage.lock().
    {
        let dir = tempdir().unwrap();
        let mut state = new_state(dir.path());
        let t0 = now_utc_ms();
        let today_key = current_day_key(&state, t0);
        state.active_study =
            english_app::state_study_time::ActiveStudyRuntime::new(t0, today_key.clone(), 0);
        state
            .active_study
            .pending_deltas
            .insert(today_key.clone(), 40_000);

        let storage_arc = Arc::clone(&state.storage);
        let storage_lock = storage_arc.lock().unwrap();
        state.dispatch_active_study_flush_at(true, t0);
        assert!(state.active_study.flush_in_flight);
        assert!(state.active_study.pending_deltas.is_empty());

        // Quit immediately with empty tail batch: must STILL spawn and wait for in-flight flush.
        let handle = state
            .flush_active_study_on_quit_joinable(t0)
            .expect("in-flight flush must keep quit cleanup waiting even when tail batch is empty");
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(
            !handle.is_finished(),
            "quit thread must wait on inflight barrier until in-flight flush completes"
        );

        drop(storage_lock);
        handle.join().unwrap();

        let db_ms = state
            .storage
            .lock()
            .unwrap()
            .get_study_active_ms(&today_key)
            .unwrap();
        assert_eq!(
            db_ms, 40_000,
            "in-flight blur flush must finish before quit returns"
        );
    }

    // Path 2: In-flight periodic flush AND additional pending tail delta accrued before quit.
    {
        let dir = tempdir().unwrap();
        let mut state = new_state(dir.path());
        let t0 = now_utc_ms();
        let today_key = current_day_key(&state, t0);
        state.active_study =
            english_app::state_study_time::ActiveStudyRuntime::new(t0, today_key.clone(), 0);
        state
            .active_study
            .pending_deltas
            .insert(today_key.clone(), 30_000);

        let storage_arc = Arc::clone(&state.storage);
        let storage_lock = storage_arc.lock().unwrap();
        state.dispatch_active_study_flush_at(false, t0);
        state
            .active_study
            .pending_deltas
            .insert(today_key.clone(), 15_000);

        let handle = state
            .flush_active_study_on_quit_joinable(t0)
            .expect("must wait for in-flight flush and persist tail batch");
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert!(!handle.is_finished());

        drop(storage_lock);
        handle.join().unwrap();

        let db_ms = state
            .storage
            .lock()
            .unwrap()
            .get_study_active_ms(&today_key)
            .unwrap();
        assert_eq!(
            db_ms, 45_000,
            "quit must persist both the in-flight batch (30s) and the final tail batch (15s)"
        );
    }
}

#[test]
fn startup_uses_persisted_rollover_hour_for_initial_active_study_baseline() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    std::fs::create_dir_all(&paths.user_dir).unwrap();
    let now_ms = now_utc_ms();

    // Persist a custom rollover hour (e.g., 23) and a study_active_days entry matching that boundary.
    let custom_rollover: i32 = 23;
    let custom_boundary = english_core::DayBoundary::new(
        chrono::Local::now().offset().local_minus_utc(),
        custom_rollover as u32,
    );
    let custom_today_key = custom_boundary.date_key_from_ms(now_ms).unwrap_or_else(|| {
        custom_boundary
            .date_or_epoch_from_ms(now_ms)
            .format("%Y-%m-%d")
            .to_string()
    });
    {
        let st = Storage::open_with_user_dir(&paths.db_path, &paths.user_dir).unwrap();
        st.migrate().unwrap();
        let prof = english_core::LearnerProfile {
            day_rollover_hour: custom_rollover,
            updated_at: now_ms,
            ..Default::default()
        };
        st.upsert_learner_profile(&prof).unwrap();
        st.add_study_active_batch(&[(custom_today_key.clone(), 240_000)], now_ms)
            .unwrap();
    }

    // Even BEFORE SnapshotLoaded runs, initial startup baseline must use persisted day_rollover_hour.
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let state = AppState::new_with_paths(paths, AiConfig::default(), host);
    assert_eq!(state.profile.day_rollover_hour, custom_rollover);
    assert_eq!(state.active_study.last_day_key, custom_today_key);
    assert_eq!(state.today_active_study_ms(now_ms), 240_000);
}
