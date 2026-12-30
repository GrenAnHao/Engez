use crate::day_boundary::DayBoundary;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::curriculum::{UnitProgress, UnitStage};
use crate::lexicon::{UserWordState, WordFamiliarity};
use crate::model::{Card, CardType, Mistake, Review, ShadowingAttempt, SpeakingSession};
use crate::profile::LearnerProfile;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudyStats {
    pub reviews_today: usize,
    pub reviews_this_week: usize,
    pub reviews_by_card_type: BTreeMap<CardType, usize>,
    pub unresolved_mistakes_by_error_type: BTreeMap<String, usize>,
    pub speaking_sessions_today: usize,
    pub speaking_duration_ms_today: i64,
    pub streak_days: u32,
}

pub fn utc_date_from_ms(ts_ms: i64) -> Option<NaiveDate> {
    DateTime::<Utc>::from_timestamp_millis(ts_ms).map(|dt| dt.date_naive())
}

pub fn utc_day_start_ms(date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    Utc.from_utc_datetime(&naive).timestamp_millis()
}

/// Pure aggregation over `reviews`, `mistakes`, and `speaking_sessions` (no extra DB tables).
/// Integer percentage `(num * 100) / den`, returning `empty_default` when `den == 0`.
/// Uses `checked_div` so division-by-zero is handled explicitly in one place.
pub fn percent_ratio(num: usize, den: usize, empty_default: usize) -> usize {
    (num * 100).checked_div(den).unwrap_or(empty_default)
}

pub fn compute_study_stats(
    now_ms: i64,
    cards: &[Card],
    reviews: &[Review],
    mistakes: &[Mistake],
    speaking_sessions: &[SpeakingSession],
    session_durations_ms: &HashMap<Uuid, i64>,
) -> StudyStats {
    compute_study_stats_with_boundary(
        now_ms,
        cards,
        reviews,
        mistakes,
        speaking_sessions,
        session_durations_ms,
        DayBoundary::UTC,
    )
}

#[allow(clippy::too_many_arguments)] // Pure aggregation over independent domain slices plus DayBoundary config.
pub fn compute_study_stats_with_boundary(
    now_ms: i64,
    cards: &[Card],
    reviews: &[Review],
    mistakes: &[Mistake],
    speaking_sessions: &[SpeakingSession],
    session_durations_ms: &HashMap<Uuid, i64>,

    boundary: DayBoundary,
) -> StudyStats {
    let today = boundary
        .date_from_ms(now_ms)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let week_start = today - chrono::Duration::days(6);

    let card_types: HashMap<Uuid, CardType> = cards.iter().map(|c| (c.id, c.card_type)).collect();
    let mut reviews_by_card_type = BTreeMap::new();
    let mut active_days = HashSet::new();
    let mut reviews_today = 0usize;
    let mut reviews_this_week = 0usize;

    for r in reviews {
        if let Some(day) = boundary.date_from_ms(r.reviewed_at) {
            active_days.insert(day);
            if day == today {
                reviews_today += 1;
            }
            if day >= week_start && day <= today {
                reviews_this_week += 1;
            }
        }
        if let Some(&ct) = card_types.get(&r.card_id) {
            *reviews_by_card_type.entry(ct).or_insert(0) += 1;
        }
    }

    let unresolved_mistakes_by_error_type = count_unresolved_mistakes_by_error_type(mistakes);

    let mut speaking_sessions_today = 0usize;
    let mut speaking_duration_ms_today = 0i64;
    for s in speaking_sessions {
        if let Some(day) = boundary.date_from_ms(s.created_at) {
            active_days.insert(day);
            if day == today {
                speaking_sessions_today += 1;
                if let Some(&dur) = session_durations_ms.get(&s.id) {
                    speaking_duration_ms_today =
                        speaking_duration_ms_today.saturating_add(dur.max(0));
                }
            }
        }
    }

    let streak_days = compute_streak(today, &active_days);

    StudyStats {
        reviews_today,
        reviews_this_week,
        reviews_by_card_type,
        unresolved_mistakes_by_error_type,
        speaking_sessions_today,
        speaking_duration_ms_today,
        streak_days,
    }
}

/// Counts unresolved mistakes grouped by normalized `error_type` (trimming Unicode whitespace
/// and mapping empty/missing labels to `"unspecified"`).
pub fn count_unresolved_mistakes_by_error_type(mistakes: &[Mistake]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for m in mistakes {
        if !m.resolved {
            let key = m
                .error_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unspecified")
                .to_owned();
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// Pre-aggregated review and mistake inputs computed in SQLite so hot refresh paths do not
/// materialize the entire historical `reviews` or `mistakes` tables in memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewStatsAggregate {
    pub reviews_today: usize,
    pub reviews_this_week: usize,
    pub reviews_by_card_type: BTreeMap<CardType, usize>,
    pub active_review_dates: HashSet<NaiveDate>,
    pub unresolved_mistakes_by_error_type: BTreeMap<String, usize>,
}

/// Computes `StudyStats` from SQL pre-aggregated review/mistake statistics combined with
/// speaking sessions and their durations (identical semantics to `compute_study_stats_with_boundary`).
pub fn compute_study_stats_from_aggregates(
    now_ms: i64,
    agg: ReviewStatsAggregate,
    speaking_sessions: &[SpeakingSession],
    session_durations_ms: &HashMap<Uuid, i64>,
    boundary: DayBoundary,
) -> StudyStats {
    let today = boundary
        .date_from_ms(now_ms)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let mut active_days = agg.active_review_dates;
    let mut speaking_sessions_today = 0usize;
    let mut speaking_duration_ms_today = 0i64;
    for s in speaking_sessions {
        if let Some(day) = boundary.date_from_ms(s.created_at) {
            active_days.insert(day);
            if day == today {
                speaking_sessions_today += 1;
                if let Some(&dur) = session_durations_ms.get(&s.id) {
                    speaking_duration_ms_today =
                        speaking_duration_ms_today.saturating_add(dur.max(0));
                }
            }
        }
    }

    let streak_days = compute_streak(today, &active_days);
    StudyStats {
        reviews_today: agg.reviews_today,
        reviews_this_week: agg.reviews_this_week,
        reviews_by_card_type: agg.reviews_by_card_type,
        unresolved_mistakes_by_error_type: agg.unresolved_mistakes_by_error_type,
        speaking_sessions_today,
        speaking_duration_ms_today,
        streak_days,
    }
}

fn compute_streak(today: NaiveDate, active_days: &HashSet<NaiveDate>) -> u32 {
    let mut cursor = if active_days.contains(&today) {
        today
    } else if let Some(yesterday) = today.pred_opt()
        && active_days.contains(&yesterday)
    {
        yesterday
    } else {
        return 0;
    };

    let mut streak = 0u32;
    while active_days.contains(&cursor) {
        streak = streak.saturating_add(1);
        let Some(prev) = cursor.pred_opt() else {
            break;
        };
        cursor = prev;
    }
    streak
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityHeatmapDay {
    pub date: NaiveDate,
    pub review_count: usize,
    pub speaking_count: usize,
    pub shadowing_count: usize,
    pub unit_events: usize,
    pub total_events: usize,
    /// Relative intensity bucket `0..=4`.
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityHeatmap {
    pub weeks: usize,
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    /// Column-major grid (`col * 7 + row`, Monday = row 0, Sunday = row 6).
    /// Future days past `end_date` are `None`.
    pub cells: Vec<Option<ActivityHeatmapDay>>,
    pub active_days_count: usize,
    pub total_events: usize,
    pub max_day_events: usize,
}

/// Aggregates the last `weeks` calendar weeks (Monday-aligned) purely from existing tables:
/// `reviews`, `speaking_sessions`, `shadowing_attempts`, and `unit_progress`.
pub fn compute_activity_heatmap(
    now_ms: i64,
    weeks: usize,
    reviews: &[Review],
    speaking_sessions: &[SpeakingSession],
    shadowing_attempts: &[ShadowingAttempt],
    unit_progress: &[UnitProgress],
) -> ActivityHeatmap {
    compute_activity_heatmap_with_boundary(
        now_ms,
        weeks,
        reviews,
        speaking_sessions,
        shadowing_attempts,
        unit_progress,
        DayBoundary::UTC,
    )
}

pub fn compute_activity_heatmap_with_boundary(
    now_ms: i64,
    weeks: usize,
    reviews: &[Review],
    speaking_sessions: &[SpeakingSession],
    shadowing_attempts: &[ShadowingAttempt],
    unit_progress: &[UnitProgress],

    boundary: DayBoundary,
) -> ActivityHeatmap {
    let weeks = weeks.max(1);
    let today = boundary
        .date_from_ms(now_ms)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let current_week_monday =
        today - chrono::Duration::days(i64::from(today.weekday().num_days_from_monday()));
    let start_date =
        current_week_monday - chrono::Duration::days((weeks.saturating_sub(1) as i64) * 7);

    let mut buckets: HashMap<NaiveDate, (usize, usize, usize, usize)> = HashMap::new();
    let in_window = |d: NaiveDate| d >= start_date && d <= today;

    for r in reviews {
        if let Some(d) = boundary.date_from_ms(r.reviewed_at)
            && in_window(d)
        {
            buckets.entry(d).or_default().0 += 1;
        }
    }
    for s in speaking_sessions {
        if let Some(d) = boundary.date_from_ms(s.created_at)
            && in_window(d)
        {
            buckets.entry(d).or_default().1 += 1;
        }
    }
    for a in shadowing_attempts {
        if let Some(d) = boundary.date_from_ms(a.created_at)
            && in_window(d)
        {
            buckets.entry(d).or_default().2 += 1;
        }
    }
    for up in unit_progress {
        if up.stage == UnitStage::NotStarted {
            continue;
        }
        let ts = up.completed_at.unwrap_or(up.updated_at);
        if ts > 0
            && let Some(d) = boundary.date_from_ms(ts)
            && in_window(d)
        {
            buckets.entry(d).or_default().3 += 1;
        }
    }

    let mut max_day_events = 0usize;
    let mut active_days_count = 0usize;
    let mut total_events = 0usize;
    for &(rv, sp, sh, un) in buckets.values() {
        let sum = rv + sp + sh + un;
        if sum > 0 {
            active_days_count += 1;
            total_events += sum;
            max_day_events = max_day_events.max(sum);
        }
    }

    let level_for = |count: usize| -> u8 {
        if count == 0 {
            0
        } else if max_day_events <= 4 {
            count.min(4) as u8
        } else {
            let scaled = (count as f64 / max_day_events as f64) * 4.0;
            scaled.ceil().clamp(1.0, 4.0) as u8
        }
    };

    let total_slots = weeks * 7;
    let mut cells = Vec::with_capacity(total_slots);
    for idx in 0..total_slots {
        let date = start_date + chrono::Duration::days(idx as i64);
        if date > today {
            cells.push(None);
        } else {
            let (review_count, speaking_count, shadowing_count, unit_events) =
                buckets.get(&date).copied().unwrap_or((0, 0, 0, 0));
            let day_total = review_count + speaking_count + shadowing_count + unit_events;
            cells.push(Some(ActivityHeatmapDay {
                date,
                review_count,
                speaking_count,
                shadowing_count,
                unit_events,
                total_events: day_total,
                level: level_for(day_total),
            }));
        }
    }

    ActivityHeatmap {
        weeks,
        start_date,
        end_date: today,
        cells,
        active_days_count,
        total_events,
        max_day_events,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowingGrowthSummary {
    pub total_attempts: usize,
    pub attempts_last_7_days: usize,
    pub scored_attempts: usize,
    pub avg_contour_score: Option<u32>,
    pub best_contour_score: Option<u32>,
    pub avg_voiced_ratio_pct: Option<u32>,
}

/// Summarizes shadowing attempt count, contour score averages, and voiced ratio.
pub fn compute_shadowing_summary(
    now_ms: i64,
    attempts: &[ShadowingAttempt],
) -> ShadowingGrowthSummary {
    compute_shadowing_summary_with_boundary(now_ms, attempts, DayBoundary::UTC)
}

pub fn compute_shadowing_summary_with_boundary(
    now_ms: i64,
    attempts: &[ShadowingAttempt],

    boundary: DayBoundary,
) -> ShadowingGrowthSummary {
    let today = boundary
        .date_from_ms(now_ms)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let week_start = today - chrono::Duration::days(6);

    let mut attempts_last_7_days = 0usize;
    let mut score_sum = 0u64;
    let mut scored_attempts = 0usize;
    let mut best_contour_score: Option<u32> = None;
    let mut voiced_sum = 0f64;
    let mut voiced_count = 0usize;

    for a in attempts {
        if let Some(d) = boundary.date_from_ms(a.created_at)
            && d >= week_start
            && d <= today
        {
            attempts_last_7_days += 1;
        }
        if let Some(score) = a.contour_score {
            let s = score.clamp(0, 100) as u32;
            score_sum += u64::from(s);
            scored_attempts += 1;
            best_contour_score = Some(best_contour_score.map_or(s, |prev| prev.max(s)));
        }
        if let Some(vr) = a.voiced_ratio
            && vr.is_finite()
        {
            voiced_sum += f64::from(vr.clamp(0.0, 1.0));
            voiced_count += 1;
        }
    }

    let avg_contour_score = (scored_attempts > 0)
        .then(|| ((score_sum as f64) / (scored_attempts as f64)).round() as u32);
    let avg_voiced_ratio_pct =
        (voiced_count > 0).then(|| ((voiced_sum / voiced_count as f64) * 100.0).round() as u32);

    ShadowingGrowthSummary {
        total_attempts: attempts.len(),
        attempts_last_7_days,
        scored_attempts,
        avg_contour_score,
        best_contour_score,
        avg_voiced_ratio_pct,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyGoalProgress {
    pub reviews_today: usize,
    pub speaking_today: usize,
    pub units_touched_today: usize,
    pub active_minutes_today: f32,
    pub target_minutes: u32,
    pub minutes_pct: f32,
    pub words_practiced_today: usize,
    pub target_new_words: u32,
    pub words_pct: f32,
    pub overall_pct: f32,
    pub goal_reached: bool,
}

/// Computes today's UTC goal progress comparing user targets against real foreground active time,
/// reviews, speaking/shadowing, curriculum unit progress, and updated word states.
#[allow(clippy::too_many_arguments)] // Pure aggregation over independent domain slices plus foreground active ms.
pub fn compute_daily_goal_progress(
    now_ms: i64,
    profile: &LearnerProfile,
    reviews: &[Review],
    speaking_sessions: &[SpeakingSession],
    shadowing_attempts: &[ShadowingAttempt],
    unit_progress: &[UnitProgress],
    word_states: &[UserWordState],
    active_ms_today_ms: i64,
) -> DailyGoalProgress {
    compute_daily_goal_progress_with_boundary(
        now_ms,
        profile,
        reviews,
        speaking_sessions,
        shadowing_attempts,
        unit_progress,
        word_states,
        active_ms_today_ms,
        DayBoundary::UTC,
    )
}

#[allow(clippy::too_many_arguments)] // Pure aggregation over independent domain slices plus foreground active ms and DayBoundary.
pub fn compute_daily_goal_progress_with_boundary(
    now_ms: i64,
    profile: &LearnerProfile,
    reviews: &[Review],
    speaking_sessions: &[SpeakingSession],
    shadowing_attempts: &[ShadowingAttempt],
    unit_progress: &[UnitProgress],
    word_states: &[UserWordState],
    active_ms_today_ms: i64,
    boundary: DayBoundary,
) -> DailyGoalProgress {
    let today = boundary
        .date_from_ms(now_ms)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let is_today = |ts_ms: i64| ts_ms > 0 && boundary.date_from_ms(ts_ms) == Some(today);

    let reviews_today = reviews.iter().filter(|r| is_today(r.reviewed_at)).count();

    let speaking_sessions_today = speaking_sessions
        .iter()
        .filter(|s| is_today(s.created_at))
        .count();
    let shadowing_attempts_today = shadowing_attempts
        .iter()
        .filter(|a| is_today(a.created_at))
        .count();
    let speaking_today = speaking_sessions_today + shadowing_attempts_today;

    let mut completed_units_today = 0usize;
    let mut in_progress_units_today = 0usize;
    for up in unit_progress {
        if up.stage == UnitStage::Completed && up.completed_at.is_some_and(is_today) {
            completed_units_today += 1;
        } else if up.stage != UnitStage::NotStarted && is_today(up.updated_at) {
            in_progress_units_today += 1;
        }
    }
    let units_touched_today = completed_units_today + in_progress_units_today;

    let active_minutes_today = (active_ms_today_ms.max(0) as f32) / 60_000.0;

    let target_minutes = profile.daily_minutes.max(1) as u32;
    let minutes_pct = (active_minutes_today / target_minutes as f32 * 100.0).clamp(0.0, 100.0);

    let words_practiced_today = word_states
        .iter()
        .filter(|ws| ws.state != WordFamiliarity::New && is_today(ws.updated_at))
        .count();
    let target_new_words = profile.daily_new_words.max(1) as u32;
    let words_pct =
        (words_practiced_today as f32 / target_new_words as f32 * 100.0).clamp(0.0, 100.0);

    let overall_pct = ((minutes_pct + words_pct) * 0.5).clamp(0.0, 100.0);
    let goal_reached = minutes_pct >= 100.0 && words_pct >= 100.0;

    DailyGoalProgress {
        reviews_today,
        speaking_today,
        units_touched_today,
        active_minutes_today,
        target_minutes,
        minutes_pct,
        words_practiced_today,
        target_new_words,
        words_pct,
        overall_pct,
        goal_reached,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MistakeSource, Rating};

    fn ts_utc(y: i32, m: u32, d: u32, h: u32) -> i64 {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn computes_streak_across_utc_midnight_and_aggregates_counts() {
        let now_ms = ts_utc(2026, 12, 23, 1);
        let word_card = Card {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            card_type: CardType::Word,
            front: "a".to_owned(),
            back: "b".to_owned(),
            due: now_ms,
            stability: 1.0,
            difficulty: 5.0,
            reps: 1,
            lapses: 0,
            last_review: Some(now_ms),
            created_at: now_ms,
        };
        let listen_card = Card {
            id: Uuid::new_v4(),
            card_type: CardType::Listening,
            ..word_card.clone()
        };

        let reviews = vec![
            Review {
                id: Uuid::new_v4(),
                card_id: word_card.id,
                rating: Rating::Good,
                reviewed_at: ts_utc(2026, 12, 23, 0),
                elapsed_ms: Some(2_000),
            },
            Review {
                id: Uuid::new_v4(),
                card_id: listen_card.id,
                rating: Rating::Again,
                reviewed_at: ts_utc(2026, 12, 22, 23),
                elapsed_ms: Some(4_000),
            },
            // Gap on Dec 20 after Dec 21 speaking session -> streak = 3.
            Review {
                id: Uuid::new_v4(),
                card_id: word_card.id,
                rating: Rating::Easy,
                reviewed_at: ts_utc(2026, 12, 19, 12),
                elapsed_ms: Some(1_500),
            },
        ];

        let s1 = SpeakingSession {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            audio_path: "audio/1.wav".to_owned(),
            transcript: Some("hello".to_owned()),
            feedback_json: None,
            created_at: ts_utc(2026, 12, 21, 10),
        };
        let s2 = SpeakingSession {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            audio_path: "audio/2.wav".to_owned(),
            transcript: Some("world".to_owned()),
            feedback_json: None,
            created_at: ts_utc(2026, 12, 23, 0),
        };
        let mut durations = HashMap::new();
        durations.insert(s2.id, 5_200);

        let mistakes = vec![
            Mistake {
                id: Uuid::new_v4(),
                original: "he go".to_owned(),
                corrected: "he goes".to_owned(),
                error_type: Some("grammar".to_owned()),
                source: Some(MistakeSource::Speaking),
                material_id: None,
                created_at: now_ms,
                resolved: false,
                error_tag: None,
                phoneme_pair_key: None,
                detail_json: None,
                occurrence_count: 1,
                correct_streak: 0,
                last_practiced_day: None,
                last_drill_kind: None,
                updated_at: now_ms,
            },
            Mistake {
                id: Uuid::new_v4(),
                original: "make a party".to_owned(),
                corrected: "throw a party".to_owned(),
                error_type: Some("collocation".to_owned()),
                source: Some(MistakeSource::Speaking),
                material_id: None,
                created_at: now_ms,
                resolved: true,
                error_tag: None,
                phoneme_pair_key: None,
                detail_json: None,
                occurrence_count: 1,
                correct_streak: 3,
                last_practiced_day: None,
                last_drill_kind: None,
                updated_at: now_ms,
            },
            Mistake {
                id: Uuid::new_v4(),
                original: "x".to_owned(),
                corrected: "y".to_owned(),
                error_type: None,
                source: Some(MistakeSource::Speaking),
                material_id: None,
                created_at: now_ms,
                resolved: false,
                error_tag: None,
                phoneme_pair_key: None,
                detail_json: None,
                occurrence_count: 1,
                correct_streak: 0,
                last_practiced_day: None,
                last_drill_kind: None,
                updated_at: now_ms,
            },
        ];

        let stats = compute_study_stats(
            now_ms,
            &[word_card, listen_card],
            &reviews,
            &mistakes,
            &[s1, s2],
            &durations,
        );

        assert_eq!(stats.streak_days, 3);
        assert_eq!(stats.reviews_today, 1);
        assert_eq!(stats.reviews_this_week, 3);
        assert_eq!(stats.reviews_by_card_type.get(&CardType::Word), Some(&2));
        assert_eq!(
            stats.reviews_by_card_type.get(&CardType::Listening),
            Some(&1)
        );
        assert_eq!(
            stats.unresolved_mistakes_by_error_type.get("grammar"),
            Some(&1)
        );
        assert_eq!(
            stats.unresolved_mistakes_by_error_type.get("unspecified"),
            Some(&1)
        );
        assert_eq!(
            stats.unresolved_mistakes_by_error_type.get("collocation"),
            None
        );
        assert_eq!(stats.speaking_sessions_today, 1);
        assert_eq!(stats.speaking_duration_ms_today, 5_200);
    }

    #[test]
    fn streak_stays_alive_before_first_review_today_and_resets_after_gap() {
        let now_ms = ts_utc(2026, 12, 23, 8);
        let yesterday_review = Review {
            id: Uuid::new_v4(),
            card_id: Uuid::new_v4(),
            rating: Rating::Good,
            reviewed_at: ts_utc(2026, 12, 22, 20),
            elapsed_ms: None,
        };
        let s = compute_study_stats(now_ms, &[], &[yesterday_review], &[], &[], &HashMap::new());
        assert_eq!(s.streak_days, 1);

        let old_review = Review {
            id: Uuid::new_v4(),
            card_id: Uuid::new_v4(),
            rating: Rating::Good,
            reviewed_at: ts_utc(2026, 12, 20, 20),
            elapsed_ms: None,
        };
        let s2 = compute_study_stats(now_ms, &[], &[old_review], &[], &[], &HashMap::new());
        assert_eq!(s2.streak_days, 0);
    }

    #[test]
    fn activity_heatmap_aggregates_all_four_sources_and_masks_future_days() {
        // 2026-12-26 is Saturday (weekday index 5 -> Sunday is future None cell).
        let now_ms = ts_utc(2026, 12, 26, 10);
        let reviews = vec![
            Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Good,
                reviewed_at: ts_utc(2026, 12, 26, 9),
                elapsed_ms: Some(10_000),
            },
            Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Hard,
                reviewed_at: ts_utc(2026, 12, 20, 9),
                elapsed_ms: Some(8_000),
            },
            // Outside 12-week window (should be ignored)
            Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Easy,
                reviewed_at: ts_utc(2026, 8, 1, 9),
                elapsed_ms: Some(5_000),
            },
        ];
        let speaking = vec![SpeakingSession {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            audio_path: "a.wav".to_owned(),
            transcript: None,
            feedback_json: None,
            created_at: ts_utc(2026, 12, 26, 9),
        }];
        let shadowing = vec![ShadowingAttempt {
            id: Uuid::new_v4(),
            source_kind: crate::model::ShadowingSourceKind::Unit,
            target_text: "Hello world.".to_owned(),
            ref_audio_path: None,
            ref_start_ms: None,
            ref_end_ms: None,
            user_audio_path: "u.wav".to_owned(),
            contour_score: Some(82),
            duration_ratio: Some(1.0),
            voiced_ratio: Some(0.68),
            transcript: None,
            missed_words: Vec::new(),
            created_at: ts_utc(2026, 12, 26, 9),
        }];
        let units = vec![
            UnitProgress {
                unit_id: "u1".to_owned(),
                stage: UnitStage::Completed,
                best_score: Some(90),
                last_step_idx: 5,
                completed_at: Some(ts_utc(2026, 12, 25, 14)),
                updated_at: ts_utc(2026, 12, 25, 14),
            },
            UnitProgress {
                unit_id: "u2".to_owned(),
                stage: UnitStage::NotStarted,
                best_score: None,
                last_step_idx: 0,
                completed_at: None,
                updated_at: ts_utc(2026, 12, 25, 14),
            },
        ];

        let hm = compute_activity_heatmap(now_ms, 12, &reviews, &speaking, &shadowing, &units);
        assert_eq!(hm.weeks, 12);
        assert_eq!(hm.cells.len(), 84);
        assert_eq!(hm.start_date, NaiveDate::from_ymd_opt(2026, 10, 5).unwrap());
        assert_eq!(hm.end_date, NaiveDate::from_ymd_opt(2026, 12, 26).unwrap());
        assert!(hm.cells[83].is_none(), "Sunday 2026-12-27 must be None");
        let sat = hm.cells[82].as_ref().expect("Saturday 2026-12-26 present");
        assert_eq!(sat.review_count, 1);
        assert_eq!(sat.speaking_count, 1);
        assert_eq!(sat.shadowing_count, 1);
        assert_eq!(sat.total_events, 3);
        assert_eq!(sat.level, 3);
        assert_eq!(hm.active_days_count, 3);
        assert_eq!(hm.total_events, 5);
        assert_eq!(hm.max_day_events, 3);
    }

    #[test]
    fn activity_heatmap_uses_quartile_levels_above_four_events() {
        let now_ms = ts_utc(2026, 12, 26, 12);
        let mut reviews = Vec::new();
        for _ in 0..8 {
            reviews.push(Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Good,
                reviewed_at: ts_utc(2026, 12, 26, 8),
                elapsed_ms: None,
            });
        }
        reviews.push(Review {
            id: Uuid::new_v4(),
            card_id: Uuid::new_v4(),
            rating: Rating::Good,
            reviewed_at: ts_utc(2026, 12, 25, 8),
            elapsed_ms: None,
        });
        let hm = compute_activity_heatmap(now_ms, 12, &reviews, &[], &[], &[]);
        assert_eq!(hm.max_day_events, 8);
        assert_eq!(hm.cells[82].as_ref().unwrap().level, 4);
        assert_eq!(hm.cells[81].as_ref().unwrap().level, 1);
    }

    #[test]
    fn shadowing_summary_and_daily_goal_progress_compute_accurately() {
        let now_ms = ts_utc(2026, 12, 26, 12);
        let attempts = vec![
            ShadowingAttempt {
                id: Uuid::new_v4(),
                source_kind: crate::model::ShadowingSourceKind::Unit,
                target_text: "One".to_owned(),
                ref_audio_path: None,
                ref_start_ms: None,
                ref_end_ms: None,
                user_audio_path: "1.wav".to_owned(),
                contour_score: Some(80),
                duration_ratio: Some(1.0),
                voiced_ratio: Some(0.60),
                transcript: None,
                missed_words: Vec::new(),
                created_at: ts_utc(2026, 12, 26, 9),
            },
            ShadowingAttempt {
                id: Uuid::new_v4(),
                source_kind: crate::model::ShadowingSourceKind::Custom,
                target_text: "Two".to_owned(),
                ref_audio_path: None,
                ref_start_ms: None,
                ref_end_ms: None,
                user_audio_path: "2.wav".to_owned(),
                contour_score: Some(90),
                duration_ratio: Some(0.95),
                voiced_ratio: Some(0.80),
                transcript: None,
                missed_words: Vec::new(),
                created_at: ts_utc(2026, 12, 10, 9),
            },
        ];
        let summary = compute_shadowing_summary(now_ms, &attempts);
        assert_eq!(summary.total_attempts, 2);
        assert_eq!(summary.attempts_last_7_days, 1);
        assert_eq!(summary.scored_attempts, 2);
        assert_eq!(summary.avg_contour_score, Some(85));
        assert_eq!(summary.best_contour_score, Some(90));
        assert_eq!(summary.avg_voiced_ratio_pct, Some(70));

        let profile = LearnerProfile {
            daily_minutes: 5,
            daily_new_words: 2,
            ..LearnerProfile::default()
        };
        let reviews = vec![Review {
            id: Uuid::new_v4(),
            card_id: Uuid::new_v4(),
            rating: Rating::Good,
            reviewed_at: ts_utc(2026, 12, 26, 10),
            elapsed_ms: Some(30_000),
        }];
        let units = vec![UnitProgress {
            unit_id: "u1".to_owned(),
            stage: UnitStage::Completed,
            best_score: Some(95),
            last_step_idx: 5,
            completed_at: Some(ts_utc(2026, 12, 26, 10)),
            updated_at: ts_utc(2026, 12, 26, 10),
        }];
        let word_states = vec![
            UserWordState {
                lemma: "habit".to_owned(),
                surface_sample: None,
                state: WordFamiliarity::Known,
                seen_count: 1,
                lookup_count: 0,
                updated_at: ts_utc(2026, 12, 26, 10),
            },
            UserWordState {
                lemma: "routine".to_owned(),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 1,
                lookup_count: 1,
                updated_at: ts_utc(2026, 12, 26, 10),
            },
            UserWordState {
                lemma: "old".to_owned(),
                surface_sample: None,
                state: WordFamiliarity::New,
                seen_count: 1,
                lookup_count: 0,
                updated_at: ts_utc(2026, 12, 26, 10),
            },
        ];

        let goal = compute_daily_goal_progress(
            now_ms,
            &profile,
            &reviews,
            &[],
            &attempts,
            &units,
            &word_states,
            300_000,
        );
        assert_eq!(goal.reviews_today, 1);
        assert_eq!(goal.speaking_today, 1);
        assert_eq!(goal.units_touched_today, 1);
        assert_eq!(goal.words_practiced_today, 2);
        assert!((goal.active_minutes_today - 5.0).abs() < 0.001);
        assert_eq!(goal.minutes_pct, 100.0);
        assert_eq!(goal.words_pct, 100.0);
        assert_eq!(goal.overall_pct, 100.0);
        assert!(goal.goal_reached);
    }

    #[test]
    fn daily_goal_minutes_ignore_reviews_heuristic_and_use_real_active_ms() {
        let tz = 28_800;
        let boundary = DayBoundary::new(tz, 4);
        let today_ms = ts_utc(2026, 12, 28, 10);
        let yesterday_ms = ts_utc(2026, 12, 27, 10);

        let profile = LearnerProfile {
            daily_minutes: 20,
            daily_new_words: 10,
            ..LearnerProfile::default()
        };
        let mut reviews = Vec::new();
        for _ in 0..4 {
            reviews.push(Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Good,
                reviewed_at: today_ms,
                elapsed_ms: Some(60_000),
            });
        }
        for _ in 0..5 {
            reviews.push(Review {
                id: Uuid::new_v4(),
                card_id: Uuid::new_v4(),
                rating: Rating::Good,
                reviewed_at: yesterday_ms,
                elapsed_ms: Some(60_000),
            });
        }
        let speaking = vec![SpeakingSession {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            audio_path: "spk.wav".to_owned(),
            transcript: None,
            feedback_json: None,
            created_at: today_ms,
        }];
        let shadowing = vec![ShadowingAttempt {
            id: Uuid::new_v4(),
            source_kind: crate::model::ShadowingSourceKind::Unit,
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
            created_at: today_ms,
        }];
        let units = vec![UnitProgress {
            unit_id: "u1".to_owned(),
            stage: UnitStage::Completed,
            best_score: Some(95),
            last_step_idx: 5,
            completed_at: Some(today_ms),
            updated_at: today_ms,
        }];
        let words: Vec<UserWordState> = (0..5)
            .map(|i| UserWordState {
                lemma: format!("w{i}"),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 1,
                lookup_count: 0,
                updated_at: today_ms,
            })
            .collect();

        // 0 or negative active ms -> 0.0 active minutes, 0% minutes progress, NOT reached,
        // while real auxiliary counts still reflect today only.
        for zero_or_neg in [0_i64, -50_000_i64] {
            let g0 = compute_daily_goal_progress_with_boundary(
                today_ms,
                &profile,
                &reviews,
                &speaking,
                &shadowing,
                &units,
                &words,
                zero_or_neg,
                boundary,
            );
            assert_eq!(g0.active_minutes_today, 0.0);
            assert_eq!(g0.minutes_pct, 0.0);
            assert!(!g0.goal_reached);
            assert_eq!(g0.reviews_today, 4);
            assert_eq!(g0.speaking_today, 2);
            assert_eq!(g0.units_touched_today, 1);
            assert_eq!(g0.words_practiced_today, 5);
        }

        // 600_000ms (10 min) against 20-min target + 5/10 words -> 50% minutes, 50% words, 50% overall.
        let g_half = compute_daily_goal_progress_with_boundary(
            today_ms, &profile, &reviews, &speaking, &shadowing, &units, &words, 600_000, boundary,
        );
        assert!((g_half.active_minutes_today - 10.0).abs() < 0.001);
        assert!((g_half.minutes_pct - 50.0).abs() < 0.001);
        assert!((g_half.words_pct - 50.0).abs() < 0.001);
        assert!((g_half.overall_pct - 50.0).abs() < 0.001);
        assert!(!g_half.goal_reached);

        // Both >= 100% -> goal_reached == true.
        let words_full: Vec<UserWordState> = (0..10)
            .map(|i| UserWordState {
                lemma: format!("f{i}"),
                surface_sample: None,
                state: WordFamiliarity::Known,
                seen_count: 1,
                lookup_count: 0,
                updated_at: today_ms,
            })
            .collect();
        let g_full = compute_daily_goal_progress_with_boundary(
            today_ms,
            &profile,
            &reviews,
            &speaking,
            &shadowing,
            &units,
            &words_full,
            1_200_000,
            boundary,
        );
        assert_eq!(g_full.minutes_pct, 100.0);
        assert_eq!(g_full.words_pct, 100.0);
        assert_eq!(g_full.overall_pct, 100.0);
        assert!(g_full.goal_reached);
    }
}
