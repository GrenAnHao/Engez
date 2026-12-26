use std::time::Duration;

use english_app::AppState;

/// Polls `state.drain_events()` until `pred(state)` becomes true or times out.
#[allow(dead_code)]
pub fn wait_until(state: &mut AppState, label: &str, mut pred: impl FnMut(&AppState) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        state.drain_events();
        if pred(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    state.drain_events();
    assert!(pred(state), "timed out waiting for: {label}");
}

/// Triggers `refresh_all()` and waits until its `SnapshotLoaded` event is applied.
#[allow(dead_code)]
pub fn refresh_and_wait(state: &mut AppState) {
    let before = state.snapshot_seq;
    state.refresh_all();
    wait_until(state, "SnapshotLoaded", |s| s.snapshot_seq > before);
}

/// Triggers `complete_onboarding()` and waits until both `ProfileSaved` and the
/// follow-up `SnapshotLoaded` have been applied.
#[allow(dead_code)]
pub fn complete_onboarding_and_wait(state: &mut AppState) {
    let before = state.snapshot_seq;
    state.complete_onboarding();
    wait_until(
        state,
        "complete_onboarding ProfileSaved + SnapshotLoaded",
        |s| s.snapshot_seq > before && s.onboarding_completed,
    );
}
