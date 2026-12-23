use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab};
use tempfile::tempdir;

#[test]
fn builds_shell_for_every_route_and_inline_panel_state() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    let theme = state.theme();
    let ui = UiCtx::new(theme, state.locale.clone(), state.store.clone(), Rc::clone(&state.host));

    for route in [
        NavRoute::Onboarding,
        NavRoute::Learn,
        NavRoute::GuidedSession,
        NavRoute::Practice(PracticeTab::Wordbook),
        NavRoute::Practice(PracticeTab::GradedReader),
        NavRoute::Practice(PracticeTab::Listening),
        NavRoute::Practice(PracticeTab::Speaking),
        NavRoute::Practice(PracticeTab::MyMaterials),
        NavRoute::Library,
        NavRoute::GrowthSettings,
        NavRoute::ReviewQueue,
    ] {
        state.route = route;
        state.ai_draft_open = false;
        let _ = build_shell(&state, &ui);
        state.ai_draft_open = true;
        let _ = build_shell(&state, &ui);
    }

    state.route = NavRoute::Library;
    for tab in [LibraryTab::WordStates, LibraryTab::SavedItems, LibraryTab::Mistakes] {
        state.library_tab = tab;
        let _ = build_shell(&state, &ui);
    }

    state.route = NavRoute::GrowthSettings;
    for tab in [GrowthTab::Overview, GrowthTab::Settings] {
        state.growth_tab = tab;
        let _ = build_shell(&state, &ui);
    }

    assert!(!state.listening_is_playing);
    assert!(state.paths.db_path.exists());
    assert!(state.paths.audio_dir.is_dir());
}
