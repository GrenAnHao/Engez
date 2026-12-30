use super::common;

use std::collections::HashSet;
use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::{AppState, GrowthTab, NavRoute};
use english_core::{Card, CardType, Rating, schedule};
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

#[test]
fn tts_and_material_rates_persist_and_restore_independently_across_app_reload() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    {
        let mut s1 = new_state(&root);
        s1.commit_tts_rate_preference(0.90);
        s1.commit_listening_material_rate_preference(1.30);
        s1.commit_tts_rate_preference(0.80);
        assert!(
            (s1.practice.listening_material_rate - 1.30).abs() < 1e-6,
            "TTS commit must not change material rate"
        );
        s1.commit_listening_material_rate_preference(1.20);
        assert!(
            (s1.profile.tts_rate - 0.80).abs() < 1e-6,
            "material commit must not change TTS rate"
        );

        common::wait_until(&mut s1, "both rates persisted in SQLite profile", |s| {
            s.storage
                .lock()
                .ok()
                .and_then(|st| st.get_learner_profile().ok().flatten())
                .is_some_and(|p| {
                    (p.tts_rate - 0.80).abs() < 1e-6
                        && (p.listening_material_rate - 1.20).abs() < 1e-6
                })
        });
        drop(s1);
    }

    let mut s2 = new_state(&root);
    common::wait_until(
        &mut s2,
        "snapshot loaded profile rates into AppState",
        |s| {
            (s.profile.tts_rate - 0.80).abs() < 1e-6
                && (s.profile.listening_material_rate - 1.20).abs() < 1e-6
                && (s.practice.listening_material_rate - 1.20).abs() < 1e-6
        },
    );
    assert!(
        (s2.hybrid_audio.lock().unwrap().rate() - 1.20).abs() < 1e-6,
        "material audio player initialized at saved listening_material_rate"
    );
}

#[test]
fn desired_retention_and_rollover_preferences_persist_and_drive_behavior() {
    let dir = tempdir().unwrap();
    let mut s = new_state(dir.path());

    s.set_desired_retention_preference(0.80);
    assert!((s.profile.desired_retention - 0.80).abs() < 1e-6);
    common::wait_until(&mut s, "retention 0.80 persisted", |s| {
        s.storage
            .lock()
            .ok()
            .and_then(|st| st.get_learner_profile().ok().flatten())
            .is_some_and(|p| (p.desired_retention - 0.80).abs() < 1e-6)
    });

    let now =
        english_core::utc_day_start_ms(chrono::NaiveDate::from_ymd_opt(2026, 12, 28).unwrap())
            + 3_600_000;
    let card = Card {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        card_type: CardType::Word,
        front: "test".to_owned(),
        back: "测试".to_owned(),
        due: now,
        stability: 10.0,
        difficulty: 5.0,
        reps: 5,
        lapses: 0,
        last_review: Some(now - 10 * 86_400_000),
        created_at: now - 20 * 86_400_000,
    };
    let at_80 = schedule(
        &card,
        Rating::Good,
        now,
        s.profile.effective_desired_retention(),
    )
    .unwrap();
    let at_95 = schedule(&card, Rating::Good, now, 0.95).unwrap();
    assert!(
        at_80.next_due_ms - now > at_95.next_due_ms - now,
        "lower desired retention (0.80) yields longer next interval than 0.95"
    );

    s.set_desired_retention_preference(2.0);
    assert_eq!(s.profile.desired_retention, 0.99);
    s.set_desired_retention_preference(f64::NAN);
    assert_eq!(
        s.profile.desired_retention,
        english_core::DEFAULT_DESIRED_RETENTION
    );

    s.set_day_rollover_hour_preference(6);
    assert_eq!(s.profile.effective_day_rollover_hour(), 6);
    assert_eq!(s.current_day_boundary().rollover_hour, 6);
    common::wait_until(&mut s, "rollover 6 persisted in SQLite", |s| {
        s.storage
            .lock()
            .ok()
            .and_then(|st| st.get_learner_profile().ok().flatten())
            .is_some_and(|p| {
                p.day_rollover_hour == 6
                    && (p.desired_retention - english_core::DEFAULT_DESIRED_RETENTION).abs() < 1e-6
            })
    });
    s.set_day_rollover_hour_preference(99);
    assert_eq!(s.profile.day_rollover_hour, 23);
    assert_eq!(s.profile.effective_day_rollover_hour(), 23);
}

#[test]
fn settings_card_exposes_retention_rollover_and_tts_sliders_without_key_collisions() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 960.0),
        rune::Env::default(),
    );
    rt.set_chrome_insets({
        let mut i = rune::ChromeInsets::default();
        i.trailing = 138.0;
        i.height = english_app::TITLEBAR_H;
        i
    });
    rt.window_focus(true);
    rt.frame(0.0);
    rt.frame(0.2);

    for needle in [
        "set-desired-retention",
        "set-day-rollover-hour",
        "set-tts-rate",
    ] {
        let elems = rt.elements();
        let count = elems
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.contains(needle)))
            .count();
        assert!(
            count > 0,
            "expected key containing {needle} in settings view"
        );
    }

    let mut seen = HashSet::new();
    for e in rt.elements().iter().filter(|e| !e.exiting) {
        if let Some(k) = e.key.as_deref()
            && (k.contains("set-desired-retention") || k.contains("set-day-rollover"))
        {
            assert!(seen.insert(k.to_owned()), "duplicate key {k}");
        }
    }
}
