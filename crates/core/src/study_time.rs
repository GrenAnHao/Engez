use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::DayBoundary;

/// Validates that `day` is a strict canonical `YYYY-MM-DD` calendar date string.
pub fn is_valid_study_day_key(day: &str) -> bool {
    day.len() == 10
        && day.is_ascii()
        && NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .is_ok_and(|d| d.format("%Y-%m-%d").to_string() == day)
}

/// Maximum continuous idle window (3 minutes) counted after the last valid user input
/// while the application window remains focused and visible.
pub const STUDY_IDLE_TIMEOUT_MS: i64 = 180_000;

/// Throttle interval (30 seconds) for flushing dirty foreground active study deltas to SQLite.
pub const STUDY_FLUSH_INTERVAL_MS: i64 = 30_000;

/// Pure UI-free classification of valid user input signals that reset the foreground idle window.
/// Pure pointer movement, enter/leave, modifier changes, and key/button releases are excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudyInputKind {
    KeyPress,
    MousePress,
    Wheel,
    Touch,
    Ime,
}

/// Persisted foreground active study total for one local study day (`YYYY-MM-DD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudyActiveDay {
    pub study_day: String,
    pub active_ms: i64,
    pub updated_at: i64,
}

/// Pure, clock-free state machine that accounts for real foreground active study duration.
///
/// Invariants:
/// - Only accrues while `focused && visible`.
/// - Accrues exact half-open intervals `[last_tick_ms, min(t_eff, active_until_ms))` split across
///   [`DayBoundary`] rollovers into the caller-owned `BTreeMap<String, i64>`.
/// - Clocks moving backward (`now_ms < last_tick_ms`) yield `0` ms without duplicating intervals.
/// - At all times `active_until_ms - last_tick_ms <= STUDY_IDLE_TIMEOUT_MS`, bounding any single
///   unflushed accrual (e.g. after an 8-hour OS sleep) to at most 180 seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundStudyTracker {
    pub focused: bool,
    pub visible: bool,
    pub last_input_ms: i64,
    pub last_tick_ms: i64,
    pub active_until_ms: i64,
}

impl ForegroundStudyTracker {
    pub fn new(now_ms: i64, initial_focused: bool) -> Self {
        Self {
            focused: initial_focused,
            visible: true,
            last_input_ms: now_ms,
            last_tick_ms: now_ms,
            active_until_ms: now_ms.saturating_add(STUDY_IDLE_TIMEOUT_MS),
        }
    }

    /// Settles `[last_tick_ms, now_ms)` into `out` (keyed by local study day `YYYY-MM-DD`) and
    /// advances `last_tick_ms` monotonically. Returns the total milliseconds added (>= 0).
    pub fn accrue(
        &mut self,
        now_ms: i64,
        boundary: DayBoundary,
        out: &mut BTreeMap<String, i64>,
    ) -> i64 {
        let t_eff = now_ms.max(self.last_tick_ms);
        let seg_end = if self.focused && self.visible {
            t_eff.min(self.active_until_ms).max(self.last_tick_ms)
        } else {
            self.last_tick_ms
        };

        let mut added = 0i64;
        let mut cur = self.last_tick_ms;
        while cur < seg_end {
            let cur_day = boundary.date_or_epoch_from_ms(cur);
            let next_day = cur_day + Duration::days(1);
            let next_start = boundary.day_start_ms(next_day);
            let piece_end = if next_start > cur {
                seg_end.min(next_start)
            } else {
                seg_end
            };
            let piece = piece_end.saturating_sub(cur);
            if piece > 0 {
                let key = boundary
                    .date_key_from_ms(cur)
                    .unwrap_or_else(|| cur_day.format("%Y-%m-%d").to_string());
                out.entry(key)
                    .and_modify(|v| *v = v.saturating_add(piece))
                    .or_insert(piece);
                added = added.saturating_add(piece);
            }
            if piece_end <= cur {
                break;
            }
            cur = piece_end;
        }

        self.last_tick_ms = t_eff;
        added
    }

    /// Settles pending elapsed time up to `now_ms`, then resets the idle deadline to
    /// `last_tick_ms + STUDY_IDLE_TIMEOUT_MS`.
    pub fn record_input(
        &mut self,
        now_ms: i64,
        boundary: DayBoundary,
        out: &mut BTreeMap<String, i64>,
    ) -> i64 {
        let added = self.accrue(now_ms, boundary, out);
        let t_eff = self.last_tick_ms;
        self.last_input_ms = t_eff;
        self.active_until_ms = t_eff.saturating_add(STUDY_IDLE_TIMEOUT_MS);
        added
    }

    /// Maps any valid [`StudyInputKind`] signal to [`Self::record_input`].
    pub fn handle_input(
        &mut self,
        _kind: StudyInputKind,
        now_ms: i64,
        boundary: DayBoundary,
        out: &mut BTreeMap<String, i64>,
    ) -> i64 {
        self.record_input(now_ms, boundary, out)
    }

    /// Updates window focus after settling elapsed time under the previous focus state.
    /// Idempotent when `focused == self.focused`. Regaining focus does NOT reset `last_input_ms`.
    pub fn set_focus(
        &mut self,
        focused: bool,
        now_ms: i64,
        boundary: DayBoundary,
        out: &mut BTreeMap<String, i64>,
    ) -> i64 {
        let added = self.accrue(now_ms, boundary, out);
        if self.focused != focused {
            self.focused = focused;
        }
        added
    }

    /// Updates window visibility (e.g. minimized/hidden) after settling elapsed time under the
    /// previous visibility state. Idempotent when `visible == self.visible`.
    pub fn set_visible(
        &mut self,
        visible: bool,
        now_ms: i64,
        boundary: DayBoundary,
        out: &mut BTreeMap<String, i64>,
    ) -> i64 {
        let added = self.accrue(now_ms, boundary, out);
        if self.visible != visible {
            self.visible = visible;
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use chrono::{NaiveDate, TimeZone, Utc};

    use super::*;

    fn local_ms(y: i32, m: u32, d: u32, h: u32, min: u32, sec: u32, tz_offset_secs: i32) -> i64 {
        let naive = NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, sec)
            .unwrap();
        Utc.from_utc_datetime(&naive).timestamp_millis() - i64::from(tz_offset_secs) * 1_000
    }

    fn total_ms(map: &BTreeMap<String, i64>) -> i64 {
        map.values().copied().sum()
    }

    #[test]
    fn active_input_accumulates_elapsed_interval_exactly() {
        let base = local_ms(2026, 12, 28, 10, 0, 0, 28_800);
        let boundary = DayBoundary::new(28_800, 4);
        let mut tracker = ForegroundStudyTracker::new(base, true);
        let mut out = BTreeMap::new();

        tracker.handle_input(StudyInputKind::KeyPress, base, boundary, &mut out);
        tracker.handle_input(
            StudyInputKind::MousePress,
            base + 30_000,
            boundary,
            &mut out,
        );
        tracker.handle_input(StudyInputKind::Wheel, base + 60_000, boundary, &mut out);
        tracker.handle_input(StudyInputKind::Ime, base + 90_000, boundary, &mut out);
        tracker.accrue(base + 120_000, boundary, &mut out);

        assert_eq!(total_ms(&out), 120_000);
        assert_eq!(out.get("2026-12-28").copied(), Some(120_000));
    }

    #[test]
    fn idle_stops_exactly_at_180s_and_pointer_move_does_not_reset() {
        let base = local_ms(2026, 12, 28, 10, 0, 0, 28_800);
        let boundary = DayBoundary::new(28_800, 4);
        let mut tracker = ForegroundStudyTracker::new(base, true);
        let mut out = BTreeMap::new();

        tracker.handle_input(StudyInputKind::Touch, base, boundary, &mut out);
        // At t = 30s, pure pointer movement is NOT recorded as input (only accrue happens if polled).
        tracker.accrue(base + 30_000, boundary, &mut out);
        assert_eq!(total_ms(&out), 30_000);

        // At t = 600s, idle window ended strictly at t = 180s.
        let added = tracker.accrue(base + 600_000, boundary, &mut out);
        assert_eq!(added, 150_000);
        assert_eq!(total_ms(&out), STUDY_IDLE_TIMEOUT_MS);

        // Repeated ticks after idle timeout add 0 ms.
        assert_eq!(tracker.accrue(base + 900_000, boundary, &mut out), 0);
        assert_eq!(total_ms(&out), STUDY_IDLE_TIMEOUT_MS);
    }

    #[test]
    fn blur_minimize_and_visibility_pause_and_resume_follow_idle_window() {
        let base = local_ms(2026, 12, 28, 10, 0, 0, 28_800);
        let boundary = DayBoundary::new(28_800, 4);

        // Case 1: focus resumes BEFORE the 180s idle deadline (at t=120s), hides at t=130s -> 50s + 10s = 60s.
        let mut tracker = ForegroundStudyTracker::new(base, true);
        let mut out = BTreeMap::new();
        tracker.record_input(base, boundary, &mut out);
        tracker.set_focus(false, base + 50_000, boundary, &mut out);
        // Idempotent duplicate blur must not alter totals or timestamps.
        assert_eq!(
            tracker.set_focus(false, base + 80_000, boundary, &mut out),
            0
        );
        // Regain focus within 180s window (without resetting last_input_ms).
        assert_eq!(
            tracker.set_focus(true, base + 120_000, boundary, &mut out),
            0
        );
        assert_eq!(tracker.last_input_ms, base);
        // Hide after 10s -> accrues [120s, 130s) = 10_000ms.
        assert_eq!(
            tracker.set_visible(false, base + 130_000, boundary, &mut out),
            10_000
        );
        // Idempotent duplicate hide & late restore at t=400s (> 180s idle) add 0.
        assert_eq!(
            tracker.set_visible(false, base + 250_000, boundary, &mut out),
            0
        );
        assert_eq!(
            tracker.set_visible(true, base + 400_000, boundary, &mut out),
            0
        );
        assert_eq!(tracker.accrue(base + 450_000, boundary, &mut out), 0);
        assert_eq!(total_ms(&out), 60_000);

        // Case 2: refocusing AFTER 180s without new input must NOT reset idle window (stays 50s).
        let mut t2 = ForegroundStudyTracker::new(base, true);
        let mut out2 = BTreeMap::new();
        t2.record_input(base, boundary, &mut out2);
        t2.set_focus(false, base + 50_000, boundary, &mut out2);
        t2.set_focus(true, base + 200_000, boundary, &mut out2);
        t2.set_visible(false, base + 210_000, boundary, &mut out2);
        assert_eq!(total_ms(&out2), 50_000);
    }

    #[test]
    fn clock_rollback_and_eight_hour_sleep_are_bounded() {
        let base = local_ms(2026, 12, 28, 10, 0, 0, 0);
        let boundary = DayBoundary::UTC;
        let mut tracker = ForegroundStudyTracker::new(base + 100_000, true);
        let mut out = BTreeMap::new();

        // Advance to +120s -> accrues 20s.
        assert_eq!(tracker.accrue(base + 120_000, boundary, &mut out), 20_000);
        // Clock jumps backward to +110s -> 0 accrual, monotonic last_tick_ms stays +120s.
        assert_eq!(tracker.accrue(base + 110_000, boundary, &mut out), 0);
        assert_eq!(tracker.last_tick_ms, base + 120_000);
        // Clock advances to +130s -> only +10s (no duplicate counting of [110s, 120s)).
        assert_eq!(tracker.accrue(base + 130_000, boundary, &mut out), 10_000);
        assert_eq!(total_ms(&out), 30_000);

        // New input at +150s -> accrues [130s, 150s) = 20s, extends active_until to +330s.
        assert_eq!(
            tracker.record_input(base + 150_000, boundary, &mut out),
            20_000
        );
        // Simulate 8-hour OS sleep: jump +8h forward -> single accrual bounded to <= 180s.
        let eight_hours_ms = 8 * 3_600 * 1_000;
        let sleep_added = tracker.accrue(base + 150_000 + eight_hours_ms, boundary, &mut out);
        assert_eq!(sleep_added, STUDY_IDLE_TIMEOUT_MS);
        assert!(sleep_added <= STUDY_IDLE_TIMEOUT_MS);
        assert_eq!(total_ms(&out), 50_000 + STUDY_IDLE_TIMEOUT_MS);
    }

    #[test]
    fn interval_split_across_beijing_4am_and_midnight_rollover() {
        // UTC+8, rollover_hour = 4: Monday 2026-12-28 03:58 belongs to study day 2026-12-27;
        // Monday 04:00 transitions to study day 2026-12-28.
        let tz = 28_800;
        let b4 = DayBoundary::new(tz, 4);
        let t_0358 = local_ms(2026, 12, 28, 3, 58, 0, tz);
        let t_0400_30 = local_ms(2026, 12, 28, 4, 0, 30, tz);
        let t_0403 = local_ms(2026, 12, 28, 4, 3, 0, tz);

        let mut tracker = ForegroundStudyTracker::new(t_0358, true);
        let mut out = BTreeMap::new();
        tracker.record_input(t_0358, b4, &mut out);
        // Keep active across the 5-minute span via an input at 04:00:30 (< 180s gap).
        tracker.record_input(t_0400_30, b4, &mut out);
        tracker.accrue(t_0403, b4, &mut out);

        assert_eq!(out.get("2026-12-27").copied(), Some(120_000));
        assert_eq!(out.get("2026-12-28").copied(), Some(180_000));
        assert_eq!(total_ms(&out), 300_000);

        // UTC+8, rollover_hour = 0 (local midnight): Tuesday 2026-12-29 00:00 splits
        // [Mon 23:59, Tue 00:01) into 60_000ms for 2026-12-28 and 60_000ms for 2026-12-29.
        let b0 = DayBoundary::new(tz, 0);
        let t_2359 = local_ms(2026, 12, 28, 23, 59, 0, tz);
        let t_0001 = local_ms(2026, 12, 29, 0, 1, 0, tz);
        let mut t_mid = ForegroundStudyTracker::new(t_2359, true);
        let mut out_mid = BTreeMap::new();
        t_mid.accrue(t_0001, b0, &mut out_mid);
        assert_eq!(out_mid.get("2026-12-28").copied(), Some(60_000));
        assert_eq!(out_mid.get("2026-12-29").copied(), Some(60_000));
        assert_eq!(total_ms(&out_mid), 120_000);
    }
}
