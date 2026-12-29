use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};

/// Pure local study-day boundary configuration.
///
/// A study day starts at local `rollover_hour:00` and ends at the same hour the next calendar day.
/// For an instant `ts_ms` the study-day calendar date is the UTC date of:
/// `floor(ts_ms / 1000) + tz_offset_secs - rollover_hour * 3600`.
///
/// When `tz_offset_secs = 0` and `rollover_hour = 0`, this reduces exactly to the UTC calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayBoundary {
    pub tz_offset_secs: i32,
    pub rollover_hour: u32,
}

impl DayBoundary {
    pub const UTC: Self = Self {
        tz_offset_secs: 0,
        rollover_hour: 0,
    };

    pub fn new(tz_offset_secs: i32, rollover_hour: u32) -> Self {
        Self {
            tz_offset_secs,
            rollover_hour: rollover_hour.min(23),
        }
    }

    pub fn date_from_ms(self, ts_ms: i64) -> Option<NaiveDate> {
        let shifted = ts_ms
            .div_euclid(1_000)
            .checked_add(i64::from(self.tz_offset_secs))?
            .checked_sub(i64::from(self.rollover_hour) * 3_600)?;
        DateTime::<Utc>::from_timestamp(shifted, 0).map(|dt| dt.date_naive())
    }

    pub fn date_or_epoch_from_ms(self, ts_ms: i64) -> NaiveDate {
        self.date_from_ms(ts_ms)
            .or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1))
            .unwrap_or(NaiveDate::MIN)
    }

    /// Millisecond timestamp (UTC epoch ms) at which local study day `date` starts.
    pub fn day_start_ms(self, date: NaiveDate) -> i64 {
        let naive_local = date
            .and_hms_opt(self.rollover_hour.min(23), 0, 0)
            .or_else(|| date.and_hms_opt(0, 0, 0))
            .unwrap_or_else(|| date.and_hms_opt(0, 0, 0).expect("valid midnight"));
        Utc.from_utc_datetime(&naive_local)
            .timestamp_millis()
            .saturating_sub(i64::from(self.tz_offset_secs) * 1_000)
    }

    pub fn day_start_ms_for_ts(self, ts_ms: i64) -> i64 {
        self.date_from_ms(ts_ms)
            .map(|d| self.day_start_ms(d))
            .unwrap_or(0)
    }

    pub fn date_key_from_ms(self, ts_ms: i64) -> Option<String> {
        self.date_from_ms(ts_ms)
            .map(|d| d.format("%Y-%m-%d").to_string())
    }

    /// Millisecond offset added to a UTC epoch timestamp before Euclidean division by
    /// `86_400_000` yields the exact study-day epoch day index matching [`Self::date_from_ms`].
    pub fn shift_ms(self) -> i64 {
        (i64::from(self.tz_offset_secs) - i64::from(self.rollover_hour) * 3_600) * 1_000
    }

    /// Converts a signed day offset from `1970-01-01` back into a `NaiveDate`.
    pub fn date_from_epoch_day(epoch_day: i64) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(1970, 1, 1)?.checked_add_signed(chrono::Duration::days(epoch_day))
    }

    /// Returns `(today_start_ms, tomorrow_start_ms, week_start_ms)` for `now_ms`, where the
    /// 7-day window spans `[today - 6 days, today]` inclusive.
    pub fn stats_window_bounds_ms(self, now_ms: i64) -> (i64, i64, i64) {
        let today = self.date_or_epoch_from_ms(now_ms);
        let tomorrow = today + chrono::Duration::days(1);
        let week_start = today - chrono::Duration::days(6);
        (
            self.day_start_ms(today),
            self.day_start_ms(tomorrow),
            self.day_start_ms(week_start),
        )
    }

    /// Returns the earliest timestamp needed to populate a `weeks`-week activity heatmap plus a
    /// 1-day safety margin for local day-boundary adjustments.
    pub fn heatmap_window_start_ms(self, now_ms: i64, weeks: usize) -> i64 {
        let weeks = weeks.max(1);
        let today = self.date_or_epoch_from_ms(now_ms);
        let current_week_monday =
            today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()));
        let start_date = current_week_monday
            - chrono::Duration::days((weeks.saturating_sub(1) as i64) * 7)
            - chrono::Duration::days(1);
        self.day_start_ms(start_date)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_ms(y: i32, m: u32, d: u32, h: u32, min: u32, tz_offset_secs: i32) -> i64 {
        let naive = NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap();
        Utc.from_utc_datetime(&naive).timestamp_millis() - i64::from(tz_offset_secs) * 1_000
    }

    #[test]
    fn beijing_default_four_am_boundary_splits_late_night_from_early_morning() {
        let b = DayBoundary::new(28_800, 4);
        // Monday is 2026-12-28, Sunday is 2026-12-27.
        let mon_0230 = local_ms(2026, 12, 28, 2, 30, 28_800);
        let mon_0359 = local_ms(2026, 12, 28, 3, 59, 28_800);
        let mon_0400 = local_ms(2026, 12, 28, 4, 0, 28_800);
        let mon_2330 = local_ms(2026, 12, 28, 23, 30, 28_800);
        let tue_0200 = local_ms(2026, 12, 29, 2, 0, 28_800);
        let sun = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        let mon = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();

        assert_eq!(b.date_from_ms(mon_0230), Some(sun));
        assert_eq!(b.date_from_ms(mon_0359), Some(sun));
        assert_eq!(b.date_from_ms(mon_0400), Some(mon));
        assert_eq!(b.date_from_ms(mon_2330), Some(mon));
        assert_eq!(b.date_from_ms(tue_0200), Some(mon));
        assert_eq!(b.date_key_from_ms(mon_0230).as_deref(), Some("2026-12-27"));
        assert_eq!(b.day_start_ms(mon), mon_0400);
        assert_eq!(b.day_start_ms(sun), local_ms(2026, 12, 27, 4, 0, 28_800));
        assert_eq!(b.day_start_ms_for_ts(tue_0200), b.day_start_ms(mon));
    }

    #[test]
    fn rollover_zero_and_utc_match_utc_date_and_day_start_exactly() {
        for ts in [
            -86_400_123,
            -1,
            0,
            1,
            86_399_999,
            1_700_000_000_000,
            1_767_283_200_123,
        ] {
            let d = DayBoundary::UTC.date_from_ms(ts);
            assert_eq!(d, crate::stats::utc_date_from_ms(ts));
            if let Some(date) = d {
                assert_eq!(
                    DayBoundary::UTC.day_start_ms(date),
                    crate::stats::utc_day_start_ms(date)
                );
            }
        }
        let b0 = DayBoundary::new(28_800, 0);
        // Beijing Monday 00:30 belongs to Monday local midnight day (UTC Sunday 16:30).
        let mon_0030 = local_ms(2026, 12, 28, 0, 30, 28_800);
        assert_eq!(
            b0.date_from_ms(mon_0030),
            Some(NaiveDate::from_ymd_opt(2026, 12, 28).unwrap())
        );
    }

    #[test]
    fn half_hour_and_negative_timezone_offsets_work() {
        // India UTC+5:30, rollover 4:00 local = 22:30 UTC previous day.
        let india = DayBoundary::new(19_800, 4);
        let ist_mon_0330 = local_ms(2026, 12, 28, 3, 30, 19_800);
        let ist_mon_0430 = local_ms(2026, 12, 28, 4, 30, 19_800);
        assert_eq!(
            india.date_from_ms(ist_mon_0330),
            Some(NaiveDate::from_ymd_opt(2026, 12, 27).unwrap())
        );
        assert_eq!(
            india.date_from_ms(ist_mon_0430),
            Some(NaiveDate::from_ymd_opt(2026, 12, 28).unwrap())
        );
        assert_eq!(
            india.day_start_ms(NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()),
            local_ms(2026, 12, 28, 4, 0, 19_800)
        );

        // New York EST UTC-5, rollover 4:00 local = 09:00 UTC.
        let nyc = DayBoundary::new(-18_000, 4);
        let nyc_mon_0200 = local_ms(2026, 12, 28, 2, 0, -18_000);
        assert_eq!(
            nyc.date_from_ms(nyc_mon_0200),
            Some(NaiveDate::from_ymd_opt(2026, 12, 27).unwrap())
        );
    }
}
