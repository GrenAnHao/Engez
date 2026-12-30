use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{CefrLevel, Item, ItemKind, LearnerGoal, Material, MaterialSourceType};
use english_storage::{Storage, schema};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn clean_startup_seeds_assets_and_routes_to_onboarding() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    common::refresh_and_wait(&mut state);

    assert_eq!(state.route, NavRoute::Onboarding);
    assert!(!state.v1_upgrade_banner);
    assert!(state.lexicon.lexicon_count >= 350);
    assert_eq!(state.wordbook.wordbooks.len(), 9);
    assert!(state.curriculum.curriculum_units.len() >= 15);
    assert!(state.roleplay.scenarios.len() >= 30);
    assert!(state.paths.tts_cache_dir.is_dir());

    // Self-select onboarding flow (B1, Career + Daily, 20 min).
    state.toggle_onboarding_goal(LearnerGoal::Career);
    state.onboarding.selected_cefr = CefrLevel::B1;
    state.onboarding.daily_minutes = 20;
    common::complete_onboarding_and_wait(&mut state);

    assert_eq!(state.route, NavRoute::Learn);
    assert!(state.onboarding_completed);
    assert_eq!(state.profile.cefr_level, CefrLevel::B1);
    assert_eq!(
        state.profile.active_wordbook_id.as_deref(),
        Some("b1-oxford")
    );

    // Render onboarding & learn views cleanly.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Learn;
    let _ = build_shell(&state, &ui);
    state.route = NavRoute::Onboarding;
    let _ = build_shell(&state, &ui);

    // Reload against same DB: routes straight to Learn with persisted profile.
    let host2: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state2 = AppState::new_with_paths(
        AppPaths::from_root(dir.path().to_path_buf()),
        AiConfig::default(),
        host2,
    );
    state2.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state2);
    assert_eq!(state2.route, NavRoute::Learn);
    assert_eq!(state2.profile.cefr_level, CefrLevel::B1);
}

#[test]
fn v1_database_upgrade_sets_banner_and_adaptive_placement_test_persists() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("english-studio.db");
    let mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        let st = Storage::open(&db_path).unwrap();
        st.migrate().unwrap();
        st.insert_material(&Material {
            id: mat_id,
            title: "Legacy V1 Article".to_owned(),
            source_type: MaterialSourceType::Article,
            source_uri: None,
            raw_text: Some("History must survive.".to_owned()),
            audio_path: None,
            duration_ms: None,
            created_at: 100,
            updated_at: 100,
        })
        .unwrap();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: "resilient".to_owned(),
            translation: Some("有韧性的".to_owned()),
            note: None,
            source_material_id: Some(mat_id),
            source_segment_id: None,
            tags: None,
            created_at: 100,
        })
        .unwrap();
    }

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(
        AppPaths::from_root(dir.path().to_path_buf()),
        AiConfig::default(),
        host,
    );
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    assert_eq!(state.route, NavRoute::Onboarding);
    assert!(state.v1_upgrade_banner);
    assert_eq!(state.practice.materials.len(), 1);
    assert_eq!(state.practice.materials[0].title, "Legacy V1 Article");

    // Complete 10-question adaptive placement test answering every question correctly.
    state.start_placement_test(false);
    while let Some(q) = state
        .onboarding
        .placement_engine
        .as_ref()
        .and_then(|e| e.current_question())
        .cloned()
    {
        state.answer_placement_question(q.correct_index);
    }
    let result = state
        .onboarding
        .placement_result
        .clone()
        .expect("placement test must finish with result");
    assert!(result.recommended_level >= CefrLevel::B2);
    assert_eq!(result.total_questions, 10);

    common::complete_onboarding_and_wait(&mut state);
    assert_eq!(state.route, NavRoute::Learn);
    assert!(!state.v1_upgrade_banner);
    assert!(state.profile.cefr_level >= CefrLevel::B2);
    assert_eq!(state.practice.materials.len(), 1);
}

#[test]
fn corrupted_db_enters_fatal_startup_error_page_without_panic_and_recovers_on_retry() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    std::fs::create_dir_all(&paths.user_dir).unwrap();
    std::fs::write(&paths.db_path, b"NOT_A_VALID_SQLITE_DATABASE_HEADER").unwrap();

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths.clone(), AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    // Startup must not panic and must capture the fatal error + write diagnostic log.
    let err = state
        .fatal_startup_error
        .clone()
        .expect("corrupted database must set fatal_startup_error");
    assert!(
        err.contains("无法打开本地数据库") || err.contains("迁移失败"),
        "fatal error should explain database failure clearly: {err}"
    );
    let log_text =
        std::fs::read_to_string(paths.data_dir.join("logs").join("english-studio.log")).unwrap();
    assert!(
        log_text.contains("fatal startup error"),
        "fatal startup error must be recorded in rolling log"
    );

    // Normal refresh must be blocked while in fatal startup mode (never touch placeholder storage).
    state.refresh_all();
    assert_eq!(state.drain_events(), 0);
    assert!(!state.initial_route_resolved);

    // Rendering the shell must succeed and stay on the full-screen fatal startup error page.
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);

    // Retrying while DB is still broken stays on the fatal error page with a recovery notice.
    state.retry_startup();
    assert!(state.startup_retrying);
    common::wait_until(&mut state, "failed startup retry settles", |s| {
        !s.startup_retrying
    });
    assert!(state.fatal_startup_error.is_some());
    assert!(
        state
            .startup_recovery_notice
            .as_ref()
            .is_some_and(|(ok, _)| !ok),
        "failed retry should surface warning notice on error screen"
    );

    // After removing the corrupted DB file, retrying recovers into normal operation off-thread.
    std::fs::remove_file(&paths.db_path).unwrap();
    state.retry_startup();
    common::wait_until(
        &mut state,
        "startup recovers and completes initial refresh",
        |s| s.fatal_startup_error.is_none() && s.initial_route_resolved,
    );
    assert_eq!(state.route, NavRoute::Onboarding);
    assert!(paths.db_path.is_file());
    let _ = build_shell(&state, &ui);
}

#[test]
fn future_schema_db_blocks_half_migrated_run_and_recovers_by_switching_user_dir() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    std::fs::create_dir_all(&paths.user_dir).unwrap();
    {
        let st = Storage::open_with_user_dir(&paths.db_path, &paths.user_dir).unwrap();
        st.migrate().unwrap();
    }
    {
        let raw = Connection::open(&paths.db_path).unwrap();
        raw.execute_batch("PRAGMA user_version = 999;").unwrap();
    }

    let headless = Rc::new(antd_rune::HeadlessHost::new());
    let host: Rc<dyn DesktopHost> = headless.clone();
    let mut state = AppState::new_with_paths(paths.clone(), AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    let err = state
        .fatal_startup_error
        .clone()
        .expect("future schema db must enter fatal startup error mode");
    assert!(
        err.contains("v999"),
        "fatal error should report incompatible future schema version: {err}"
    );
    // Original DB must remain untouched (no downgrade / half-migration).
    let ver_after: u32 = Connection::open(&paths.db_path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver_after, 999);

    // Choose a fresh writable user_dir via DesktopHost::request_folder and recover seamlessly.
    let alternate_user_dir = dir.path().join("alternate-user-data");
    headless.push_folder(&alternate_user_dir);
    let mut tx = rune::Tx::default();
    state.choose_startup_user_dir(&mut tx);
    common::wait_until(
        &mut state,
        "switching user_dir recovers into normal app flow",
        |s| s.fatal_startup_error.is_none() && s.initial_route_resolved,
    );
    assert_eq!(state.paths.user_dir, alternate_user_dir);
    assert!(alternate_user_dir.join("user-data.db").is_file());
    assert_eq!(state.route, NavRoute::Onboarding);
}

#[test]
fn unwritable_user_dir_file_blocker_enters_fatal_startup_error_without_panic() {
    let dir = tempdir().unwrap();
    let blocked_user_dir = dir.path().join("blocked-user-dir");
    std::fs::write(&blocked_user_dir, b"regular file blocking dir creation").unwrap();
    let paths = AppPaths::from_roots(dir.path().join("data"), blocked_user_dir.clone());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let state = AppState::new_with_paths(paths, AiConfig::default(), host);

    let err = state
        .fatal_startup_error
        .as_deref()
        .expect("uncreatable user_dir must set fatal_startup_error");
    assert!(
        err.contains("无法准备数据目录") || err.contains("无法打开本地数据库"),
        "unexpected error text: {err}"
    );
    let log_dir = state.logger.log_dir();
    let (program, arg) = english_app::state::format_log_dir_open_command(&log_dir);
    assert!(!program.is_empty());
    assert_eq!(arg, log_dir.as_os_str());

    // When data_dir itself is blocked by a regular file, open_startup_log_dir must report ok: false
    // instead of spawning the OS file manager on a non-existent directory.
    let blocked_data_dir = dir.path().join("blocked-data-dir");
    std::fs::write(&blocked_data_dir, b"regular file blocking data_dir").unwrap();
    let blocked_paths = AppPaths::from_roots(blocked_data_dir, blocked_user_dir);
    let mut blocked_state = AppState::new_with_paths(
        blocked_paths,
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    blocked_state.open_startup_log_dir();
    common::wait_until(
        &mut blocked_state,
        "blocked log dir reports failure notice",
        |s| s.startup_recovery_notice.is_some(),
    );
    let (ok, msg) = blocked_state.startup_recovery_notice.as_ref().unwrap();
    assert!(!ok, "uncreatable log_dir must report ok=false, got: {msg}");
    assert!(
        msg.contains("无法创建或访问日志目录"),
        "expected create_dir_all error message, got: {msg}"
    );
}
