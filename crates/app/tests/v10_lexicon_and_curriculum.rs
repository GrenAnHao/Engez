use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::paths::AppPaths;
use english_app::state_v2::WordLookupState;
use english_core::{CefrLevel, LearnerGoal};
use tempfile::tempdir;

fn new_state(root: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut s = AppState::new_with_paths(paths, AiConfig::default(), host);
    s.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut s);
    s
}

fn lookup_test_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    let ui = UiCtx::new(
        s.theme(),
        s.locale.clone(),
        s.store.clone(),
        Rc::clone(&s.host),
    );
    english_app::views::word_lookup::render_offline_lookup_card(
        s,
        &ui,
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .expect("lookup present"),
    )
}

#[test]
fn offline_lookup_card_renders_exam_tags_and_exchange_forms_for_extended_entry() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    // Look up via storage (layered: DB core -> extended) to get real enriched LexiconEntry.
    let entry = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("abandon")
        .unwrap()
        .expect("abandon resolved from abandoned inflection");

    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "abandon".to_owned(),
        context: "They abandon the old car.".to_owned(),
        line_idx: 0,
        tok_idx: 0,
        entry: Some(entry),
        state: None,
    });

    let mut rt = rune::Runtime::new(
        state,
        lookup_test_root,
        (900.0, 700.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.2);

    let els = rt.elements();
    let has_text = |needle: &str| {
        els.iter().any(|e| {
            !e.exiting
                && (e.text.as_deref().is_some_and(|t| t.contains(needle))
                    || e.label.as_deref().is_some_and(|l| l.contains(needle)))
        })
    };
    assert!(
        has_text("CET-4"),
        "CET-4 exam tag badge rendered on lookup card"
    );
    let exchange_present = els.iter().any(|e| {
        !e.exiting
            && e.key.as_deref() == Some("lookup-exchange-abandon")
            && (e.text.as_deref().is_some_and(|t| t.contains("过去式"))
                || e.label.as_deref().is_some_and(|l| l.contains("过去式")))
    });
    assert!(
        exchange_present,
        "exchange Paragraph with past tense rendered"
    );
}

#[test]
fn expanded_curriculum_recommends_matching_goal_and_exam_wordbooks_serve_words_in_app() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    assert_eq!(state.curriculum.curriculum_units.len(), 26);
    assert_eq!(state.wordbook.wordbooks.len(), 9);

    // Learner with A1 level and Immersion goal: with 25 combos covered, recommended unit goal_tag matches.
    state.profile.cefr_level = CefrLevel::A1;
    state.profile.goals = vec![LearnerGoal::Immersion];
    let rec = state.recommended_unit().expect("recommended unit exists");
    assert_eq!(rec.goal_tag, "immersion");

    // A1 learner whose only goal is Career and A1 career already completed: tolerance band allows A2 career over B1 travel non-goal.
    state.profile.goals = vec![LearnerGoal::Career];
    let rec_career = state
        .recommended_unit()
        .expect("career recommendation exists");
    assert_eq!(rec_career.goal_tag, "career");

    // Load first exam wordbook batch via AppState async method.
    state.load_wordbook_batch("cet4-core".to_owned(), 20);
    common::wait_until(&mut state, "cet4 batch loaded", |s| {
        !s.wordbook.active_wordbook_batch.is_empty()
            && s.wordbook
                .active_wordbook_batch
                .iter()
                .all(|w| !w.zh_meaning.is_empty())
    });
    assert!(state.wordbook.active_wordbook_batch.len() >= 10);
}
