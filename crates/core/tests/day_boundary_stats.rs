use std::collections::HashMap;

use chrono::{NaiveDate, TimeZone, Utc};
use english_core::{
    Card, CardType, DayBoundary, Mistake, MistakeSource, Rating, RemediationDrillKind, Review,
    apply_remediation_transition_with_date, compute_activity_heatmap_with_boundary,
    compute_study_stats_with_boundary,
};
use uuid::Uuid;

fn beijing_ms(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
    let naive = NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .and_hms_opt(h, min, 0)
        .unwrap();
    Utc.from_utc_datetime(&naive).timestamp_millis() - 28_800 * 1_000
}

fn mk_review(card_id: Uuid, ts: i64) -> Review {
    Review {
        id: Uuid::new_v4(),
        card_id,
        rating: Rating::Good,
        reviewed_at: ts,
        elapsed_ms: Some(8_000),
    }
}

fn mk_card(id: Uuid) -> Card {
    Card {
        id,
        item_id: Uuid::new_v4(),
        card_type: CardType::Word,
        front: "f".to_owned(),
        back: "b".to_owned(),
        due: 0,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 0,
    }
}

#[test]
fn study_stats_with_beijing_4am_boundary_keeps_early_morning_in_previous_study_day() {
    let b = DayBoundary::new(28_800, 4);
    let now = beijing_ms(2026, 12, 28, 5, 0);
    let cid = Uuid::new_v4();
    let reviews = vec![
        mk_review(cid, beijing_ms(2026, 12, 28, 2, 0)),
        mk_review(cid, beijing_ms(2026, 12, 27, 5, 0)),
        mk_review(cid, beijing_ms(2026, 12, 26, 10, 0)),
        mk_review(cid, beijing_ms(2026, 12, 25, 10, 0)),
    ];
    let cards = vec![mk_card(cid)];
    let stats =
        compute_study_stats_with_boundary(now, &cards, &reviews, &[], &[], &HashMap::new(), b);
    assert_eq!(
        stats.reviews_today, 0,
        "Monday 02:00 belongs to Sunday study day, not Monday"
    );
    assert_eq!(
        stats.streak_days, 3,
        "Fri, Sat, Sun active local study days give streak 3 when Monday not yet active"
    );

    let b0 = DayBoundary::new(28_800, 0);
    let s0 =
        compute_study_stats_with_boundary(now, &cards, &reviews, &[], &[], &HashMap::new(), b0);
    assert_eq!(
        s0.reviews_today, 1,
        "with midnight rollover Monday 02:00 is Monday"
    );

    let hm = compute_activity_heatmap_with_boundary(now, 2, &reviews, &[], &[], &[], b);
    let mon_cell = hm
        .cells
        .iter()
        .flatten()
        .find(|d| d.date == NaiveDate::from_ymd_opt(2026, 12, 28).unwrap())
        .unwrap();
    assert_eq!(
        mon_cell.review_count, 0,
        "heatmap Monday bucket has 0 reviews before 04:00"
    );
    let sun_cell = hm
        .cells
        .iter()
        .flatten()
        .find(|d| d.date == NaiveDate::from_ymd_opt(2026, 12, 27).unwrap())
        .unwrap();
    assert_eq!(
        sun_cell.review_count, 2,
        "Sunday bucket contains Sun 05:00 and Mon 02:00"
    );
}

#[test]
fn remediation_uses_local_study_day_not_utc_date_across_utc_midnight() {
    let b = DayBoundary::new(28_800, 4);
    let ts1 = beijing_ms(2026, 12, 28, 4, 30);
    let ts2 = beijing_ms(2026, 12, 28, 9, 0);
    let ts3 = beijing_ms(2026, 12, 29, 3, 0);

    assert_eq!(b.date_key_from_ms(ts1).as_deref(), Some("2026-12-28"));
    assert_eq!(b.date_key_from_ms(ts2).as_deref(), Some("2026-12-28"));
    assert_eq!(b.date_key_from_ms(ts3).as_deref(), Some("2026-12-28"));
    assert_eq!(
        b.date_key_from_ms(beijing_ms(2026, 12, 29, 4, 30))
            .as_deref(),
        Some("2026-12-29")
    );
    assert_ne!(
        english_core::utc_date_from_ms(ts1),
        english_core::utc_date_from_ms(ts2),
        "sanity: ts1 and ts2 really fall on different UTC calendar dates"
    );

    let m = Mistake {
        id: Uuid::new_v4(),
        original: "a".to_owned(),
        corrected: "b".to_owned(),
        error_type: Some("grammar".to_owned()),
        source: Some(MistakeSource::Writing),
        material_id: None,
        created_at: 1,
        resolved: false,
        occurrence_count: 1,
        error_tag: None,
        phoneme_pair_key: None,
        detail_json: None,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: 1,
    };
    let (m1, inc1) = apply_remediation_transition_with_date(
        &m,
        true,
        RemediationDrillKind::Choice,
        ts1,
        b.date_or_epoch_from_ms(ts1),
    );
    assert!(inc1);
    assert_eq!(m1.correct_streak, 1);

    let (m2, inc2) = apply_remediation_transition_with_date(
        &m1,
        true,
        RemediationDrillKind::Spelling,
        ts2,
        b.date_or_epoch_from_ms(ts2),
    );
    assert!(
        !inc2,
        "crossed UTC midnight but still same local study day Monday"
    );
    assert_eq!(m2.correct_streak, 1);

    let (m3, inc3) = apply_remediation_transition_with_date(
        &m2,
        true,
        RemediationDrillKind::Dictation,
        ts3,
        b.date_or_epoch_from_ms(ts3),
    );
    assert!(
        !inc3,
        "Tuesday 03:00 Beijing is still Monday local study day before 04:00 rollover"
    );
    assert_eq!(m3.correct_streak, 1);
    assert!(!m3.resolved);

    let tue_0430 = beijing_ms(2026, 12, 29, 4, 30);
    let (m4, inc4) = apply_remediation_transition_with_date(
        &m3,
        true,
        RemediationDrillKind::Choice,
        tue_0430,
        b.date_or_epoch_from_ms(tue_0430),
    );
    assert!(
        inc4,
        "crossing local 04:00 rollover advances to Tuesday local study day"
    );
    assert_eq!(m4.correct_streak, 2);
}
