use std::rc::Rc;
use std::time::Duration;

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

fn wait_for_events(state: &mut AppState, expected_min: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = 0;
    while seen < expected_min && std::time::Instant::now() < deadline {
        seen += state.drain_events();
        if seen < expected_min {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert!(
        seen >= expected_min,
        "expected >= {expected_min} events, got {seen}"
    );
}

#[test]
fn clean_startup_seeds_assets_and_routes_to_onboarding() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.speaking_seed_attempted = true;

    state.refresh_all();
    wait_for_events(&mut state, 1);

    assert_eq!(state.route, NavRoute::Onboarding);
    assert!(!state.v1_upgrade_banner);
    assert!(state.lexicon_count >= 350);
    assert_eq!(state.wordbooks.len(), 6);
    assert!(state.curriculum_units.len() >= 15);
    assert!(state.roleplay_scenarios.len() >= 30);
    assert!(state.paths.tts_cache_dir.is_dir());

    // Self-select onboarding flow (B1, Career + Daily, 20 min).
    state.toggle_onboarding_goal(LearnerGoal::Career);
    state.onboarding.selected_cefr = CefrLevel::B1;
    state.onboarding.daily_minutes = 20;
    state.complete_onboarding();
    wait_for_events(&mut state, 2); // ProfileSaved + SnapshotLoaded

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
    state2.speaking_seed_attempted = true;
    state2.refresh_all();
    wait_for_events(&mut state2, 1);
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
    state.speaking_seed_attempted = true;
    state.refresh_all();
    wait_for_events(&mut state, 1);

    assert_eq!(state.route, NavRoute::Onboarding);
    assert!(state.v1_upgrade_banner);
    assert_eq!(state.materials.len(), 1);
    assert_eq!(state.materials[0].title, "Legacy V1 Article");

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

    state.complete_onboarding();
    wait_for_events(&mut state, 2); // ProfileSaved + SnapshotLoaded
    assert_eq!(state.route, NavRoute::Learn);
    assert!(!state.v1_upgrade_banner);
    assert!(state.profile.cefr_level >= CefrLevel::B2);
    assert_eq!(state.materials.len(), 1);
}
