use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use english_core::{DayBoundary, ForegroundStudyTracker, STUDY_FLUSH_INTERVAL_MS, StudyInputKind};
use rune::{QuitCleanup, Tx, WakeKey, WindowEvent};

use crate::events::AppEvent;
use crate::state::{AppState, now_utc_ms};

/// Keyed 1-second foreground wake timer (deduplicated/cancelled by Rune per surface).
pub const ACTIVE_STUDY_WAKE_KEY: WakeKey = WakeKey::new(0xA57E_2026_0001);

/// Bounded wait budget inside the 2-second quit-cleanup window for an already in-flight flush
/// batch to finish its SQLite commit before quitting or writing the final tail batch.
const QUIT_WAIT_INFLIGHT_TIMEOUT: Duration = Duration::from_millis(1_500);

pub(crate) type InflightFlushGate = Arc<(Mutex<bool>, Condvar)>;

struct InflightGateGuard(InflightFlushGate);

impl Drop for InflightGateGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}

fn wait_inflight_gate(gate: &InflightFlushGate, timeout: Duration) {
    let (lock, cvar) = &**gate;
    let deadline = Instant::now() + timeout;
    let Ok(mut done) = lock.lock() else {
        return;
    };
    while !*done {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        let Ok((guard, wait_res)) = cvar.wait_timeout(done, remaining) else {
            break;
        };
        done = guard;
        if wait_res.timed_out() {
            break;
        }
    }
}

/// In-memory runtime state for foreground active study accounting and throttled SQLite flushing.
///
/// Display invariant:
/// `today_active_study_ms = persisted_by_day[k] + pending_deltas[k] + inflight_deltas[k]`.
/// Moving `pending_deltas` into `inflight_deltas` on flush dispatch keeps this sum invariant.
/// Concurrent `SnapshotLoaded` totals for days currently present in `inflight_deltas` are buffered
/// in `deferred_snapshot_persisted` until the in-flight batch settles, avoiding transient double
/// counting and subsequent display regression while preserving higher imported totals.
#[derive(Debug, Clone)]
pub struct ActiveStudyRuntime {
    pub tracker: ForegroundStudyTracker,
    pub pending_deltas: BTreeMap<String, i64>,
    pub inflight_deltas: BTreeMap<String, i64>,
    pub persisted_by_day: HashMap<String, i64>,
    pub deferred_snapshot_persisted: HashMap<String, i64>,
    pub last_flush_attempt_ms: i64,
    pub flush_in_flight: bool,
    pub pending_force_flush: bool,
    pub(crate) inflight_done: Option<InflightFlushGate>,
    pub last_rendered_bucket: i64,
    pub last_day_key: String,
}

impl ActiveStudyRuntime {
    pub fn new(now_ms: i64, initial_today_key: String, initial_persisted_ms: i64) -> Self {
        let mut persisted_by_day = HashMap::new();
        let persisted = initial_persisted_ms.max(0);
        if persisted > 0 {
            persisted_by_day.insert(initial_today_key.clone(), persisted);
        }
        Self {
            tracker: ForegroundStudyTracker::new(now_ms, true),
            pending_deltas: BTreeMap::new(),
            inflight_deltas: BTreeMap::new(),
            persisted_by_day,
            deferred_snapshot_persisted: HashMap::new(),
            last_flush_attempt_ms: now_ms,
            flush_in_flight: false,
            pending_force_flush: false,
            inflight_done: None,
            last_rendered_bucket: persisted / 6_000,
            last_day_key: initial_today_key,
        }
    }

    pub fn total_ms_for_day(&self, day_key: &str) -> i64 {
        let persisted = self
            .persisted_by_day
            .get(day_key)
            .copied()
            .unwrap_or(0)
            .max(0);
        let pending = self
            .pending_deltas
            .get(day_key)
            .copied()
            .unwrap_or(0)
            .max(0);
        let inflight = self
            .inflight_deltas
            .get(day_key)
            .copied()
            .unwrap_or(0)
            .max(0);
        persisted.saturating_add(pending).saturating_add(inflight)
    }

    pub fn merge_persisted_max(&mut self, day_key: String, active_ms: i64) {
        let clamped = active_ms.max(0);
        if clamped == 0 {
            return;
        }
        self.persisted_by_day
            .entry(day_key)
            .and_modify(|cur| *cur = (*cur).max(clamped))
            .or_insert(clamped);
    }

    /// Merges `study_active_days` from a background `SnapshotLoaded` event.
    ///
    /// Days not currently in `inflight_deltas` merge immediately via `MAX`. Days that DO have an
    /// in-flight flush delta are buffered in `deferred_snapshot_persisted` (also via `MAX`) until
    /// `StudyActiveTimeFlushed` settles and deducts `inflight_deltas`, preventing transient
    /// double-counting (`persisted + 2Δ`) and a subsequent regression back to `persisted + Δ`.
    pub fn merge_snapshot_days(&mut self, days: impl IntoIterator<Item = (String, i64)>) {
        for (day_key, active_ms) in days {
            let clamped = active_ms.max(0);
            if clamped == 0 {
                continue;
            }
            if self.inflight_deltas.contains_key(&day_key) {
                self.deferred_snapshot_persisted
                    .entry(day_key)
                    .and_modify(|cur| *cur = (*cur).max(clamped))
                    .or_insert(clamped);
            } else {
                self.merge_persisted_max(day_key, clamped);
            }
        }
    }

    /// Applies any buffered snapshot totals whose day keys are no longer in `inflight_deltas`.
    pub fn drain_non_inflight_deferred_snapshots(&mut self) {
        if self.deferred_snapshot_persisted.is_empty() {
            return;
        }
        let deferred = std::mem::take(&mut self.deferred_snapshot_persisted);
        for (day_key, active_ms) in deferred {
            if self.inflight_deltas.contains_key(&day_key) {
                self.deferred_snapshot_persisted.insert(day_key, active_ms);
            } else {
                self.merge_persisted_max(day_key, active_ms);
            }
        }
    }
}

/// Pure, side-effect-free mapping from native [`WindowEvent`] to valid [`StudyInputKind`].
///
/// Only discrete active learning interactions count: key presses (including auto-repeat), mouse
/// button presses, wheel scroll, touch contact, and IME composition. Pure pointer moves, enter/
/// leave, modifier changes, and key/button releases return `None`.
pub fn active_study_signal_from_window_event(ev: &WindowEvent) -> Option<StudyInputKind> {
    match ev {
        WindowEvent::Key(k) if k.pressed => Some(StudyInputKind::KeyPress),
        WindowEvent::PointerButton { pressed: true, .. } => Some(StudyInputKind::MousePress),
        WindowEvent::Wheel { .. } => Some(StudyInputKind::Wheel),
        WindowEvent::Touch { .. } => Some(StudyInputKind::Touch),
        WindowEvent::Ime(_) => Some(StudyInputKind::Ime),
        _ => None,
    }
}

fn day_key_for(boundary: DayBoundary, now_ms: i64) -> String {
    boundary.date_key_from_ms(now_ms).unwrap_or_else(|| {
        boundary
            .date_or_epoch_from_ms(now_ms)
            .format("%Y-%m-%d")
            .to_string()
    })
}

impl AppState {
    pub fn handle_active_study_input(&mut self, kind: StudyInputKind, now_ms: i64) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let boundary = self.current_day_boundary();
        self.active_study.tracker.handle_input(
            kind,
            now_ms,
            boundary,
            &mut self.active_study.pending_deltas,
        );
    }

    /// Pre-dispatch observer called by `App::on_window_event`. Never consumes events.
    pub fn handle_active_study_window_event(&mut self, ev: &WindowEvent, now_ms: i64) {
        if let Some(kind) = active_study_signal_from_window_event(ev) {
            self.handle_active_study_input(kind, now_ms);
        }
    }

    /// Settles elapsed foreground active time up to `now_ms` under the current day boundary.
    pub fn accrue_active_study_now(&mut self, now_ms: i64) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let boundary = self.current_day_boundary();
        self.active_study
            .tracker
            .accrue(now_ms, boundary, &mut self.active_study.pending_deltas);
    }

    /// Updates focus state and immediately dispatches a background flush when losing focus with
    /// pending deltas (single in-flight batch protocol, zero UI blocking).
    pub fn set_active_study_focus(&mut self, focused: bool, now_ms: i64) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let prev = self.active_study.tracker.focused;
        let boundary = self.current_day_boundary();
        self.active_study.tracker.set_focus(
            focused,
            now_ms,
            boundary,
            &mut self.active_study.pending_deltas,
        );
        if prev && !focused && !self.active_study.pending_deltas.is_empty() {
            self.dispatch_active_study_flush_at(true, now_ms);
        }
    }

    /// Updates focus state from Rune's `on_window_focus` callback and immediately syncs
    /// `ACTIVE_STUDY_WAKE_KEY` via `tx` (cancelling immediately on blur, scheduling immediately on
    /// focus while visible) so background wakeups never wait for an extra `poll` tick.
    pub fn set_active_study_focus_with_tx(&mut self, focused: bool, now_ms: i64, tx: &mut Tx) {
        if self.fatal_startup_error.is_some() {
            tx.cancel_wake(ACTIVE_STUDY_WAKE_KEY);
            return;
        }
        let visible = tx.window_visible();
        if visible != self.active_study.tracker.visible {
            self.set_active_study_visible(visible, now_ms);
        }
        self.set_active_study_focus(focused, now_ms);
        if self.active_study.tracker.focused && self.active_study.tracker.visible {
            tx.wake_after_key(ACTIVE_STUDY_WAKE_KEY, Duration::from_millis(1_000));
        } else {
            tx.cancel_wake(ACTIVE_STUDY_WAKE_KEY);
        }
    }

    /// Updates window visibility (e.g. minimize/hide) and immediately dispatches a background flush
    /// when hidden with pending deltas.
    pub fn set_active_study_visible(&mut self, visible: bool, now_ms: i64) {
        if self.fatal_startup_error.is_some() {
            return;
        }
        let prev = self.active_study.tracker.visible;
        let boundary = self.current_day_boundary();
        self.active_study.tracker.set_visible(
            visible,
            now_ms,
            boundary,
            &mut self.active_study.pending_deltas,
        );
        if prev && !visible && !self.active_study.pending_deltas.is_empty() {
            self.dispatch_active_study_flush_at(true, now_ms);
        }
    }

    /// Returns the total foreground active study milliseconds for the current local study day
    /// (`persisted_by_day + pending_deltas + inflight_deltas`), without touching SQLite.
    pub fn today_active_study_ms(&self, now_ms: i64) -> i64 {
        let key = day_key_for(self.current_day_boundary(), now_ms);
        self.active_study.total_ms_for_day(&key)
    }

    /// Dispatches dirty `pending_deltas` to SQLite in a background `spawn_blocking` task using a
    /// strict single-in-flight batch protocol:
    /// - If `pending_deltas` is empty or `fatal_startup_error.is_some()`, this is a no-op.
    /// - If a batch is already in flight, periodic calls return immediately; `force` calls set
    ///   `pending_force_flush = true` so one immediate follow-up flush runs once the active batch
    ///   completes (preventing overlapping writes while guaranteeing blur/hide deltas persist).
    pub fn dispatch_active_study_flush(&mut self, force: bool) {
        self.dispatch_active_study_flush_at(force, now_utc_ms());
    }

    pub fn dispatch_active_study_flush_at(&mut self, force: bool, now_ms: i64) {
        if self.fatal_startup_error.is_some() || self.active_study.pending_deltas.is_empty() {
            return;
        }
        if self.active_study.flush_in_flight {
            if force {
                self.active_study.pending_force_flush = true;
            }
            return;
        }

        let taken = std::mem::take(&mut self.active_study.pending_deltas);
        let flushed_deltas: Vec<(String, i64)> =
            taken.into_iter().filter(|(_, ms)| *ms > 0).collect();
        if flushed_deltas.is_empty() {
            return;
        }

        for (day, ms) in &flushed_deltas {
            self.active_study
                .inflight_deltas
                .entry(day.clone())
                .and_modify(|v| *v = v.saturating_add(*ms))
                .or_insert(*ms);
        }
        let inflight_gate: InflightFlushGate = Arc::new((Mutex::new(false), Condvar::new()));
        self.active_study.flush_in_flight = true;
        self.active_study.pending_force_flush = false;
        self.active_study.inflight_done = Some(Arc::clone(&inflight_gate));
        self.active_study.last_flush_attempt_ms = now_ms;

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let db_batch = flushed_deltas.clone();

        self.runtime.spawn(async move {
            let gate_guard = InflightGateGuard(inflight_gate);
            let res =
                tokio::task::spawn_blocking(move || -> Result<Vec<(String, i64, i64)>, String> {
                    // Declared before acquiring `storage.lock()` so `st` drops before `_gate_guard`
                    // signals completion (and panic/early-return still wakes quit waiters).
                    let _gate_guard = gate_guard;
                    let st = storage
                        .lock()
                        .map_err(|e| format!("storage lock poisoned: {e}"))?;
                    let totals = st
                        .add_study_active_batch(&db_batch, now_ms)
                        .map_err(|e| e.to_string())?;
                    Ok(totals
                        .into_iter()
                        .map(|(day, total)| (day, total, now_ms))
                        .collect())
                })
                .await;

            let ev = match res {
                Ok(Ok(new_totals)) => AppEvent::StudyActiveTimeFlushed {
                    flushed_deltas,
                    new_totals,
                    error: None,
                },
                Ok(Err(err)) => AppEvent::StudyActiveTimeFlushed {
                    flushed_deltas,
                    new_totals: Vec::new(),
                    error: Some(err),
                },
                Err(join_err) => AppEvent::StudyActiveTimeFlushed {
                    flushed_deltas,
                    new_totals: Vec::new(),
                    error: Some(format!("study active flush task failed: {join_err}")),
                },
            };
            let _ = tx.send(ev);
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub(crate) fn apply_study_active_time_flushed(
        &mut self,
        flushed_deltas: Vec<(String, i64)>,
        new_totals: Vec<(String, i64, i64)>,
        error: Option<String>,
    ) {
        for (day, ms) in &flushed_deltas {
            if let Some(cur) = self.active_study.inflight_deltas.get_mut(day) {
                *cur = cur.saturating_sub(*ms);
                if *cur <= 0 {
                    self.active_study.inflight_deltas.remove(day);
                }
            }
        }
        self.active_study.flush_in_flight = false;
        self.active_study.inflight_done = None;

        if let Some(err_msg) = error {
            for (day, ms) in flushed_deltas {
                if ms > 0 {
                    self.active_study
                        .pending_deltas
                        .entry(day)
                        .and_modify(|v| *v = v.saturating_add(ms))
                        .or_insert(ms);
                }
            }
            self.active_study.drain_non_inflight_deferred_snapshots();
            self.active_study.pending_force_flush = false;
            self.logger.error(&format!(
                "foreground active study time flush failed: {err_msg}"
            ));
        } else {
            for (day, total, _updated_at) in new_totals {
                self.active_study.merge_persisted_max(day, total);
            }
            self.active_study.drain_non_inflight_deferred_snapshots();
            if self.active_study.pending_force_flush && !self.active_study.pending_deltas.is_empty()
            {
                self.active_study.pending_force_flush = false;
                self.dispatch_active_study_flush_at(true, now_utc_ms());
            }
        }
    }

    /// Pure deterministic core of `poll` active-study ticking (injectable `now_ms` and `visible`).
    /// Returns `(ui_dirty, should_periodic_flush)` and accrues elapsed intervals into `pending_deltas`.
    pub fn tick_active_study_at(&mut self, now_ms: i64, visible: bool) -> (bool, bool) {
        if self.fatal_startup_error.is_some() {
            return (false, false);
        }
        if visible != self.active_study.tracker.visible {
            self.set_active_study_visible(visible, now_ms);
        }
        let boundary = self.current_day_boundary();
        self.active_study
            .tracker
            .accrue(now_ms, boundary, &mut self.active_study.pending_deltas);

        let today_key = day_key_for(boundary, now_ms);
        let bucket = self.active_study.total_ms_for_day(&today_key) / 6_000;
        let dirty = today_key != self.active_study.last_day_key
            || bucket != self.active_study.last_rendered_bucket;
        if dirty {
            self.active_study.last_day_key = today_key;
            self.active_study.last_rendered_bucket = bucket;
        }

        let due_flush = !self.active_study.flush_in_flight
            && !self.active_study.pending_deltas.is_empty()
            && now_ms.saturating_sub(self.active_study.last_flush_attempt_ms)
                >= STUDY_FLUSH_INTERVAL_MS;
        (dirty, due_flush)
    }

    /// Runs at the end of `AppState::poll`: syncs window visibility, accrues elapsed active time,
    /// manages the keyed 1s foreground wake (cancelling immediately in background), checks UI
    /// redraw bucket (6s = 0.1 min), and dispatches 30s dirty flushes.
    pub fn tick_active_study(&mut self, now_ms: i64, visible: bool, tx: &mut Tx) -> bool {
        let (dirty, due_flush) = self.tick_active_study_at(now_ms, visible);
        if self.active_study.tracker.focused && self.active_study.tracker.visible {
            tx.wake_after_key(ACTIVE_STUDY_WAKE_KEY, Duration::from_millis(1_000));
        } else {
            tx.cancel_wake(ACTIVE_STUDY_WAKE_KEY);
        }
        if due_flush {
            self.dispatch_active_study_flush_at(false, now_ms);
        }
        dirty
    }

    /// Spawns a plain OS thread (independent of Tokio runtime shutdown) to wait (bounded) for any
    /// already in-flight flush batch and then persist any final pending active study deltas before
    /// process exit. Always signals `cleanup.finish()`.
    pub fn flush_active_study_on_quit(&mut self, cleanup: QuitCleanup) {
        let now_ms = now_utc_ms();
        let batch = self.take_final_active_study_batch_at(now_ms);
        let inflight_done = self.active_study.inflight_done.take();
        if batch.is_empty() && inflight_done.is_none() {
            cleanup.finish();
            return;
        }
        let storage = Arc::clone(&self.storage);
        let _ = std::thread::Builder::new()
            .name("study-time-quit-flush".to_owned())
            .spawn(move || {
                if let Some(gate) = inflight_done {
                    wait_inflight_gate(&gate, QUIT_WAIT_INFLIGHT_TIMEOUT);
                }
                if !batch.is_empty()
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.add_study_active_batch(&batch, now_ms);
                }
                cleanup.finish();
            });
    }

    /// Testable joinable variant of quit-time active study flushing without Tokio dependency.
    pub fn flush_active_study_on_quit_joinable(
        &mut self,
        now_ms: i64,
    ) -> Option<std::thread::JoinHandle<()>> {
        let batch = self.take_final_active_study_batch_at(now_ms);
        let inflight_done = self.active_study.inflight_done.take();
        if batch.is_empty() && inflight_done.is_none() {
            return None;
        }
        let storage = Arc::clone(&self.storage);
        std::thread::Builder::new()
            .name("study-time-quit-flush-test".to_owned())
            .spawn(move || {
                if let Some(gate) = inflight_done {
                    wait_inflight_gate(&gate, QUIT_WAIT_INFLIGHT_TIMEOUT);
                }
                if !batch.is_empty()
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.add_study_active_batch(&batch, now_ms);
                }
            })
            .ok()
    }

    fn take_final_active_study_batch_at(&mut self, now_ms: i64) -> Vec<(String, i64)> {
        if self.fatal_startup_error.is_some() {
            return Vec::new();
        }
        let boundary = self.current_day_boundary();
        self.active_study
            .tracker
            .accrue(now_ms, boundary, &mut self.active_study.pending_deltas);
        std::mem::take(&mut self.active_study.pending_deltas)
            .into_iter()
            .filter(|(_, ms)| *ms > 0)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{
        GesturePhase, Ime, KeyLocation, LogicalKey, Mods, NativeKeyCode, PhysicalKey,
        PointerButton, RawKeyEvent, TouchPhase, WheelDelta,
    };

    fn make_raw_key(pressed: bool, repeat: bool) -> RawKeyEvent {
        RawKeyEvent::from_parts(
            PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
            LogicalKey::Character("a".to_owned()),
            None,
            KeyLocation::Standard,
            pressed,
            repeat,
            None,
            Mods::default(),
            Mods::default(),
        )
    }

    #[test]
    fn active_study_runtime_sums_persisted_pending_and_inflight_without_double_count() {
        let mut rt = ActiveStudyRuntime::new(1_000, "2026-12-28".to_owned(), 60_000);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 60_000);

        rt.pending_deltas.insert("2026-12-28".to_owned(), 30_000);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 90_000);

        // Moving pending -> inflight keeps sum strictly invariant (no jump, no double count).
        let moved = rt.pending_deltas.remove("2026-12-28").unwrap();
        rt.inflight_deltas.insert("2026-12-28".to_owned(), moved);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 90_000);

        // New pending accrued while inflight is running adds cleanly.
        rt.pending_deltas.insert("2026-12-28".to_owned(), 15_000);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 105_000);

        // Inflight settles with DB total 90_000 -> subtract inflight, MAX-merge persisted -> still 105_000!
        rt.inflight_deltas.remove("2026-12-28");
        rt.merge_persisted_max("2026-12-28".to_owned(), 90_000);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 105_000);

        // Stale smaller persisted total must never regress baseline.
        rt.merge_persisted_max("2026-12-28".to_owned(), 40_000);
        assert_eq!(rt.total_ms_for_day("2026-12-28"), 105_000);
    }

    #[test]
    fn window_event_signal_mapping_and_non_consumption_rules() {
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Key(make_raw_key(true, false))),
            Some(StudyInputKind::KeyPress)
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Key(make_raw_key(true, true))),
            Some(StudyInputKind::KeyPress)
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Key(make_raw_key(false, false))),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::PointerButton {
                button: PointerButton::Primary,
                pressed: true,
                position: Some((10.0, 20.0)),
                mods: Mods::default(),
            }),
            Some(StudyInputKind::MousePress)
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::PointerButton {
                button: PointerButton::Primary,
                pressed: false,
                position: Some((10.0, 20.0)),
                mods: Mods::default(),
            }),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Wheel {
                delta: WheelDelta::Lines { dx: 0.0, dy: -3.0 },
                phase: GesturePhase::Moved,
                mods: Mods::default(),
            }),
            Some(StudyInputKind::Wheel)
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Touch {
                id: 1,
                phase: TouchPhase::Started,
                x: 5.0,
                y: 5.0,
                physical_x: 5.0,
                physical_y: 5.0,
            }),
            Some(StudyInputKind::Touch)
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Ime(Ime::Commit("hi".to_owned()))),
            Some(StudyInputKind::Ime)
        );
        // Non-active events MUST return None:
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::PointerMoved {
                x: 1.0,
                y: 2.0,
                physical_x: 1.0,
                physical_y: 2.0,
                mods: Mods::default(),
            }),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::PointerEntered {
                mods: Mods::default(),
            }),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::PointerLeft {
                mods: Mods::default(),
            }),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::ModifiersChanged(Mods::default())),
            None
        );
        assert_eq!(
            active_study_signal_from_window_event(&WindowEvent::Focused(true)),
            None
        );
    }
}
