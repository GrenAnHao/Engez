use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{Card, CardType, Mistake, Review, SpeakingSession};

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
pub fn compute_study_stats(
    now_ms: i64,
    cards: &[Card],
    reviews: &[Review],
    mistakes: &[Mistake],
    speaking_sessions: &[SpeakingSession],
    session_durations_ms: &HashMap<Uuid, i64>,
) -> StudyStats {
    let today = utc_date_from_ms(now_ms).unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
    let week_start = today - chrono::Duration::days(6);

    let card_types: HashMap<Uuid, CardType> = cards.iter().map(|c| (c.id, c.card_type)).collect();
    let mut reviews_by_card_type = BTreeMap::new();
    let mut active_days = HashSet::new();
    let mut reviews_today = 0usize;
    let mut reviews_this_week = 0usize;

    for r in reviews {
        if let Some(day) = utc_date_from_ms(r.reviewed_at) {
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

    let mut unresolved_mistakes_by_error_type = BTreeMap::new();
    for m in mistakes {
        if !m.resolved {
            let key = m
                .error_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unspecified")
                .to_owned();
            *unresolved_mistakes_by_error_type.entry(key).or_insert(0) += 1;
        }
    }

    let mut speaking_sessions_today = 0usize;
    let mut speaking_duration_ms_today = 0i64;
    for s in speaking_sessions {
        if let Some(day) = utc_date_from_ms(s.created_at) {
            active_days.insert(day);
            if day == today {
                speaking_sessions_today += 1;
                if let Some(&dur) = session_durations_ms.get(&s.id) {
                    speaking_duration_ms_today = speaking_duration_ms_today.saturating_add(dur.max(0));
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
        assert_eq!(stats.reviews_by_card_type.get(&CardType::Listening), Some(&1));
        assert_eq!(stats.unresolved_mistakes_by_error_type.get("grammar"), Some(&1));
        assert_eq!(stats.unresolved_mistakes_by_error_type.get("unspecified"), Some(&1));
        assert_eq!(stats.unresolved_mistakes_by_error_type.get("collocation"), None);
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
}
