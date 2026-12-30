use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::state_phonetics::{
    MinimalPairSourceTab, PhonemeChartTab, PhoneticsSubTab, VowelChartMode,
};
use english_app::views::build_shell;
use english_app::views::phonetics_diagrams::{vocal_tract_diagram, vowel_trapezoid_backdrop};
use english_app::{AppState, NavRoute, PracticeTab};
use english_core::{CefrLevel, MinimalPairDrillKind, PhonemeCategory, PhonemeMasteryStatus};
use rune::{Key, KeyEvent, Mods, Tx};
use tempfile::tempdir;

#[test]
fn renders_all_48_vocal_tract_diagrams_and_all_phonetics_sub_views() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    let catalog = state.phoneme_catalog();
    assert_eq!(catalog.len(), 48);
    let diphthongs: Vec<_> = catalog
        .iter()
        .filter(|p| p.category == PhonemeCategory::Diphthong)
        .cloned()
        .collect();
    for ph in catalog {
        let _ = vocal_tract_diagram(ph, false, &ui);
        let _ = vocal_tract_diagram(ph, true, &ui);
    }
    let _ = vowel_trapezoid_backdrop(false, &diphthongs, "ih", &ui);
    let _ = vowel_trapezoid_backdrop(true, &diphthongs, "ey", &ui);

    // Chart view (monophthongs, diphthongs, consonants, CN priority highlight).
    state.route = NavRoute::Practice(PracticeTab::Phonetics);
    state.practice.phonetics.sub_tab = PhoneticsSubTab::Chart;
    state.practice.phonetics.chart_tab = PhonemeChartTab::Vowels;
    state.practice.phonetics.vowel_mode = VowelChartMode::Monophthongs;
    let _ = build_shell(&state, &ui);
    state.practice.phonetics.vowel_mode = VowelChartMode::Diphthongs;
    state.practice.phonetics.selected_phoneme_id = "ey".to_owned();
    let _ = build_shell(&state, &ui);
    state.practice.phonetics.chart_tab = PhonemeChartTab::Consonants;
    state.practice.phonetics.cn_priority_only = true;
    state.practice.phonetics.selected_phoneme_id = "th".to_owned();
    let _ = build_shell(&state, &ui);

    // Minimal pairs: curated packs, wrong-answer side-by-side contrast, custom pair, weak review.
    state.start_minimal_pair_pack("cn-dental-fricative");
    let _ = build_shell(&state, &ui);
    let expected = state
        .practice
        .phonetics
        .session
        .as_ref()
        .unwrap()
        .current_question()
        .unwrap()
        .correct_choice;
    state.submit_minimal_pair_choice(1 - expected); // intentional wrong answer
    common::wait_until(&mut state, "confusion recorded", |s| {
        !s.practice.phonetics.confusions.is_empty()
    });
    let _ = build_shell(&state, &ui);
    assert!(!state.practice.phonetics.confusions.is_empty());

    // Custom pair mode (real CMUdict pairs + empty notice fallback).
    state.start_custom_minimal_pairs("ih", "iy");
    assert!(state.practice.phonetics.session.is_some());
    assert!(state.practice.phonetics.custom_empty_notice.is_none());
    let _ = build_shell(&state, &ui);
    state.start_custom_minimal_pairs("ih", "ih");
    assert!(state.practice.phonetics.custom_empty_notice.is_some());
    let _ = build_shell(&state, &ui);

    // Weak review mode picks up the wrong answer recorded above.
    state.practice.phonetics.pair_source_tab = MinimalPairSourceTab::WeakReview;
    state.start_weak_confusion_review();
    assert!(state.practice.phonetics.session.is_some());
    let _ = build_shell(&state, &ui);

    // Diagnostic start, in-progress question, and finished result report.
    state.practice.phonetics.sub_tab = PhoneticsSubTab::Diagnostic;
    state.practice.phonetics.diagnostic_engine = None;
    state.practice.phonetics.diagnostic_summary = None;
    let _ = build_shell(&state, &ui);

    state.start_phonetics_diagnostic(false);
    let _ = build_shell(&state, &ui);
    while state
        .practice
        .phonetics
        .diagnostic_engine
        .as_ref()
        .is_some_and(|e| !e.is_finished())
    {
        let target = state
            .practice
            .phonetics
            .diagnostic_engine
            .as_ref()
            .unwrap()
            .current_question()
            .unwrap()
            .target_index;
        state.submit_diagnostic_choice(target);
    }
    common::wait_until(&mut state, "diagnostic saved", |s| {
        s.practice.phonetics.diagnostics.len() == 1
    });
    assert!(state.practice.phonetics.diagnostic_summary.is_some());
    assert_eq!(state.practice.phonetics.diagnostics.len(), 1);
    let _ = build_shell(&state, &ui);
}

#[test]
fn phonetics_shortcuts_and_beginner_onboarding_behave_cleanly() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);

    // A1 onboarding enables kickstart card and persists dismissal.
    state.onboarding.selected_cefr = CefrLevel::A1;
    state.onboarding.start_with_phonetics = true;
    common::complete_onboarding_and_wait(&mut state);
    assert!(!state.profile.phonetics_onboarding_done);
    assert!(state.practice.phonetics.kickstart_opted_in);

    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.route = NavRoute::Learn;
    let _ = build_shell(&state, &ui);

    state.mark_phonetics_onboarding_done(true);
    common::wait_until(&mut state, "phonetics onboarding done persisted", |s| {
        s.storage
            .lock()
            .unwrap()
            .get_learner_profile()
            .ok()
            .flatten()
            .is_some_and(|p| p.phonetics_onboarding_done)
            && s.messages
                .items
                .iter()
                .any(|m| m.key.as_deref() == Some("profile-saved"))
    });
    assert!(state.profile.phonetics_onboarding_done);
    assert!(!state.practice.phonetics.kickstart_opted_in);

    // Upgraded A2-C1 user without opt-in gets phonetics_onboarding_done = true.
    state.onboarding.selected_cefr = CefrLevel::B1;
    state.onboarding.start_with_phonetics = false;
    common::complete_onboarding_and_wait(&mut state);
    assert!(state.profile.phonetics_onboarding_done);

    // Manual phoneme mastery status update persists.
    state.set_phoneme_mastery_status("v", PhonemeMasteryStatus::Mastered);
    common::wait_until(&mut state, "phoneme mastery status updated", |s| {
        s.practice.phonetics.status_of("v") == PhonemeMasteryStatus::Mastered
    });

    // Keyboard shortcuts on Minimal Pairs: Space, 1/2, R, Enter.
    state.set_minimal_pair_drill_kind(MinimalPairDrillKind::AbChoice);
    state.start_minimal_pair_pack("cn-vowel-ih-iy");
    let mut tx = Tx::default();
    let ev = |key: Key| KeyEvent {
        key,
        mods: Mods::default(),
    };
    assert!(state.handle_global_key(&ev(Key::Text(" ".to_owned())), &mut tx));
    assert!(state.handle_global_key(&ev(Key::Text("1".to_owned())), &mut tx));
    assert!(
        state
            .practice
            .phonetics
            .session
            .as_ref()
            .unwrap()
            .last_feedback
            .is_some()
    );
    assert!(!state.handle_global_key(&ev(Key::Text("2".to_owned())), &mut tx));
    assert!(state.handle_global_key(&ev(Key::Text("r".to_owned())), &mut tx));
    assert!(state.handle_global_key(&ev(Key::Enter), &mut tx));
    assert_eq!(
        state
            .practice
            .phonetics
            .session
            .as_ref()
            .unwrap()
            .current_index(),
        1
    );

    // Shortcuts on Diagnostic: Space and 1/2.
    state.start_phonetics_diagnostic(false);
    assert!(state.handle_global_key(&ev(Key::Text(" ".to_owned())), &mut tx));
    assert!(state.handle_global_key(&ev(Key::Text("2".to_owned())), &mut tx));
    assert_eq!(
        state
            .practice
            .phonetics
            .diagnostic_engine
            .as_ref()
            .unwrap()
            .current_index(),
        1
    );
}
