use super::common;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use english_app::AppState;
use english_app::events::{AppEvent, AsyncStatus, ErrorScope};
use english_app::paths::AppPaths;
use tempfile::tempdir;

fn new_state(root: &Path) -> AppState {
    AppState::new_with_paths(
        AppPaths::from_root(root.to_path_buf()),
        english_ai::AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    )
}

fn has_toast_containing(state: &AppState, needle: &str) -> bool {
    format!("{:?}", state.messages).contains(needle)
}

#[test]
fn error_scope_export_import_aitest_are_isolated_without_cross_guessing() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Send Export error while import is NOT loading -> only export_status becomes Error, import untouched.
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Export,
            message: "disk full on export".to_owned(),
            retryable: true,
        })
        .unwrap();
    state.drain_events();
    assert!(matches!(
        state.backup.export_status,
        AsyncStatus::Error { .. }
    ));
    assert!(matches!(state.backup.import_status, AsyncStatus::Idle));

    // Send Import error while export is Ready -> import_status becomes Error, export_status NOT overwritten.
    let exported_path = dir.path().join("keep.json");
    state.backup.export_status = AsyncStatus::Ready(exported_path.clone());
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Import,
            message: "bad json backup".to_owned(),
            retryable: false,
        })
        .unwrap();
    state.drain_events();
    assert!(matches!(
        state.backup.import_status,
        AsyncStatus::Error { .. }
    ));
    assert!(matches!(state.backup.export_status, AsyncStatus::Ready(ref p) if p == &exported_path));

    // AI test failure while import IS loading must NOT turn into "恢复失败" on import_status.
    state.backup.import_status = AsyncStatus::Loading("正在恢复...".to_owned());
    state.settings.settings_draft.test_status = AsyncStatus::Loading("测试中".to_owned());
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::AiTest,
            message: "401 invalid api key".to_owned(),
            retryable: false,
        })
        .unwrap();
    state.drain_events();
    assert!(
        matches!(state.backup.import_status, AsyncStatus::Loading(_)),
        "AiTest error must NOT clobber ongoing import_status"
    );
    assert!(matches!(
        state.settings.settings_draft.test_status,
        AsyncStatus::Error { .. }
    ));
}

#[test]
fn restore_requires_explicit_confirmation_and_blocks_concurrent_dispatch() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    common::refresh_and_wait(&mut state);

    // Create a real valid JSON backup file to restore.
    let bak_path = dir.path().join("restore-me.json");
    state.export_user_data_to_path(bak_path.clone());
    common::wait_until(&mut state, "json export completed", |s| {
        matches!(s.backup.export_status, AsyncStatus::Ready(_)) && bak_path.is_file()
    });
    // Let background settle.
    std::thread::sleep(Duration::from_millis(50));
    state.drain_events();

    // Picking file only stages pending_restore_path — import_status must stay non-loading (no auto import).
    state.request_backup_restore(bak_path.clone());
    assert_eq!(
        state.backup.pending_restore_path.as_deref(),
        Some(bak_path.as_path())
    );
    assert!(!state.backup.import_status.is_loading());

    // Cancel clears pending without importing.
    state.cancel_pending_backup_restore();
    assert!(state.backup.pending_restore_path.is_none());
    assert!(!state.backup.import_status.is_loading());

    // Re-stage and confirm -> actually dispatches import and completes.
    state.request_backup_restore(bak_path.clone());
    assert!(state.backup.pending_restore_path.is_some());
    state.confirm_pending_backup_restore();
    assert!(state.backup.pending_restore_path.is_none());
    assert!(
        state.backup.import_status.is_loading()
            || matches!(state.backup.import_status, AsyncStatus::Ready(_))
    );

    // While import is marked Loading (simulate slow import), concurrent import/export methods all refuse.
    state.backup.import_status = AsyncStatus::Loading("slow restore in progress".to_owned());
    state.import_backup_from_path(bak_path.clone());
    state.import_backup_zip_from_path(bak_path.clone());
    state.export_user_data_to_path(dir.path().join("should-not-start.json"));
    state.export_user_data_zip_to_path(dir.path().join("should-not-start.zip"));
    assert!(
        !state.backup.export_status.is_loading(),
        "export_status untouched by duplicate import triggers"
    );
    // request_backup_restore also refuses while import Loading:
    state.request_backup_restore(bak_path.clone());
    assert!(state.backup.pending_restore_path.is_none());
}

#[test]
fn export_failure_sets_export_error_and_resolve_mistake_failure_does_not_touch_export_status() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Export to an invalid destination (a directory path -> temp file + rename onto directory fails, or create_dir_all on parent file fails).
    let blocker_file = dir.path().join("blocker-file");
    std::fs::write(&blocker_file, b"not a dir").unwrap();
    let bad_out = blocker_file.join("child/backup.json");
    state.export_user_data_to_path(bad_out);
    common::wait_until(
        &mut state,
        "export failure reaches export_status Error",
        |s| matches!(s.backup.export_status, AsyncStatus::Error { .. }),
    );
    assert!(matches!(
        state.backup.export_status,
        AsyncStatus::Error { .. }
    ));
    // Old target/backup unrelated preserved; last_error scope must be Export (not Stats).
    assert!(
        state
            .last_error
            .as_ref()
            .is_some_and(|(sc, _, _)| *sc == ErrorScope::Export),
        "expected last_error scope Export, got {:?}",
        state.last_error
    );

    // resolve_mistake failure must NOT clobber export_status with an error banner.
    state.backup.export_status = AsyncStatus::Ready(dir.path().join("good-export.json"));
    let export_before = state.backup.export_status.clone();
    // Create trigger failing resolve_mistake UPDATE on mistakes table.
    let conn = rusqlite::Connection::open(&state.paths.db_path).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER v22_fail_resolve BEFORE UPDATE ON mistakes
         BEGIN SELECT RAISE(FAIL, 'forced resolve mistake failure'); END;",
    )
    .unwrap();
    drop(conn);

    let real_mistake = english_app::state_mistakes::new_mistake(
        "bad original".to_owned(),
        "good corrected".to_owned(),
        Some("grammar".to_owned()),
        english_core::MistakeSource::Speaking,
        None,
        None,
        None,
        None,
        1_700_000_000_000,
    );
    let real_id = real_mistake.id;
    {
        let st = state.storage.lock().unwrap();
        st.record_or_bump_mistake(&real_mistake).unwrap();
    }
    state.resolve_mistake(real_id);
    common::wait_until(
        &mut state,
        "resolve_mistake failure emitted error toast/log",
        |s| {
            s.last_error
                .as_ref()
                .is_some_and(|(sc, _, _)| *sc == ErrorScope::Global)
                && has_toast_containing(s, "forced resolve mistake failure")
        },
    );
    assert_eq!(
        format!("{:?}", state.backup.export_status),
        format!("{:?}", export_before),
        "resolve_mistake failure must not change export_status"
    );
}

#[test]
fn oversized_json_file_rejected_by_app_without_touching_db() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let huge = dir.path().join("huge.json");
    // Build a sparse-ish large file efficiently by writing bytes larger than small limit via direct reader unit
    // and a real moderately sized file check on metadata path using DEFAULT limit constant comparison.
    let meta_len = english_storage::DEFAULT_JSON_IMPORT_MAX_BYTES + 1;
    let f = std::fs::File::create(&huge).unwrap();
    f.set_len(meta_len).unwrap();
    drop(f);

    let items_before = state
        .storage
        .lock()
        .unwrap()
        .list_items(None, None)
        .unwrap()
        .len();
    state.import_backup_from_path(huge.clone());
    common::wait_until(
        &mut state,
        "oversized file rejected with import Error",
        |s| matches!(s.backup.import_status, AsyncStatus::Error { .. }),
    );
    assert!(matches!(
        state.backup.import_status,
        AsyncStatus::Error { .. }
    ));
    assert_eq!(
        state
            .storage
            .lock()
            .unwrap()
            .list_items(None, None)
            .unwrap()
            .len(),
        items_before
    );
    assert!(
        format!("{:?}", state.backup.import_status).contains("超过上限"),
        "status={:?}",
        state.backup.import_status
    );
}
