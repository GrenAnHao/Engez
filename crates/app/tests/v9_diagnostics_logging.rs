use super::common;

use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::AppPaths;
use english_app::{AppState, GrowthTab, NavRoute};
use tempfile::tempdir;

#[test]
fn app_startup_and_async_errors_write_redacted_rolling_log_file() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut state = AppState::new_with_paths(
        AppPaths::from_root(root.clone()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    let log_file = root.join("logs/english-studio.log");
    assert!(
        log_file.is_file(),
        "startup must create <data_dir>/logs/english-studio.log"
    );
    assert_eq!(state.logger.path(), log_file);

    // 1) Real async IO failure logs an ERROR line without blocking UI.
    let missing_zip = root.join("missing-backup.zip");
    state.import_backup_zip_from_path(missing_zip);
    common::wait_until(&mut state, "import failed with error status", |s| {
        matches!(s.backup.import_status, AsyncStatus::Error { .. })
    });
    state.drain_events();

    // 2) Send AppEvent::Error with secret-like payload through real event channel -> redacted in log.
    let fake_key_name = "sk-zzzz9999iiii8888";
    state
        .event_tx
        .send(english_app::events::AppEvent::Error {
            scope: english_app::events::ErrorScope::Settings,
            message: format!("diagnostic failure with leaked credential {fake_key_name}"),
            retryable: true,
        })
        .unwrap();
    state.drain_events();
    std::thread::sleep(Duration::from_millis(50));

    let content = std::fs::read_to_string(&log_file).unwrap();
    assert!(
        content.contains("English Studio starting"),
        "startup line written: {content}"
    );
    assert!(content.contains("[ERROR]"), "error line written: {content}");
    assert!(
        content.contains("App error (Settings"),
        "real event error logged: {content}"
    );
    assert!(
        content.contains("sk-***REDACTED***"),
        "secret token redacted in log: {content}"
    );
    assert!(
        !content.contains(fake_key_name),
        "raw secret token must never appear in log file"
    );

    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = english_app::views::build_shell(&state, &ui);
}
