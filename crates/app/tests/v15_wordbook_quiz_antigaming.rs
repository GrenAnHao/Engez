use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::paths::AppPaths;
use english_app::wordbook_study::build_wordbook_choices;
use english_core::{primary_pos_label, quiz_gloss_zh};
use tempfile::tempdir;

fn make_wordbook_state(root: &std::path::Path) -> AppState {
    let mut s = AppState::new_with_paths(
        AppPaths::from_root(root.to_path_buf()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    s.practice.speaking_seed_attempted = true;
    s
}

fn wordbook_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    let ui = UiCtx::new(
        s.theme(),
        s.locale.clone(),
        s.store.clone(),
        Rc::clone(&s.host),
    );
    english_app::views::wordbook::view(s, &ui)
}

#[test]
fn way_quiz_gloss_and_distractors_prevent_picking_by_longest_option() {
    // Real bundled extended lexicon entry for `way` (has pos="adv." and long multi-sense zh_meaning).
    let ext = english_storage::seeds::extended_lexicon();
    let way = ext
        .get("way")
        .cloned()
        .expect("way in bundled extended lexicon");
    let builtin = english_storage::seeds::load_builtin_lexicon().unwrap();

    // Build a batch deliberately including very short distractor glosses from the user's screenshot
    // (`小的`, `去`, `课程；教训`) to verify the new builder does not pair them against a 28-char dump.
    let mut batch = vec![way.clone()];
    for lemma in [
        "small", "go", "lesson", "course", "street", "station", "park", "window",
    ] {
        if let Some(e) = ext
            .get(lemma)
            .cloned()
            .or_else(|| builtin.iter().find(|b| b.lemma == lemma).cloned())
        {
            batch.push(e);
        }
    }

    let (opts, correct_idx) = build_wordbook_choices(&way, &batch, &builtin);
    let clean_correct = quiz_gloss_zh(&way.zh_meaning);
    for probe in ["way", "habit", "abandon"] {
        if let Some(pe) = ext.get(probe) {
            let (po, pi) = build_wordbook_choices(pe, &batch, &builtin);
            eprintln!("SAMPLE {probe} => opts={po:?} correct_idx={pi}");
        }
    }
    assert_eq!(opts.len(), 4);
    assert_eq!(opts[correct_idx], clean_correct);
    assert!(
        !opts[correct_idx].contains("n.")
            && !opts[correct_idx].contains('…')
            && !opts[correct_idx].contains("...")
    );

    let c_len = clean_correct.chars().count() as f32;
    let other_lens: Vec<f32> = opts
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != correct_idx)
        .map(|(_, s)| s.chars().count() as f32)
        .collect();
    let avg_other = other_lens.iter().sum::<f32>() / other_lens.len().max(1) as f32;
    assert!(
        c_len <= avg_other * 1.5 + 2.0,
        "correct gloss length {c_len} must not stand out far above distractor average {avg_other}: opts={opts:?}"
    );
    assert!(
        opts.iter().all(|o| o.chars().count() <= 12),
        "no multi-sense dump options allowed: {opts:?}"
    );
    assert_eq!(
        primary_pos_label(&way.zh_meaning, way.pos.as_deref()).as_deref(),
        Some("n."),
        "way gloss starts with n. so primary POS is n. rather than ECDICT's adv."
    );

    // Deterministic across repeated calls.
    let (opts2, idx2) = build_wordbook_choices(&way, &batch, &builtin);
    assert_eq!(opts, opts2);
    assert_eq!(correct_idx, idx2);

    // Render real wordbook view: POS badge shows n. (not adv.) and all option texts wrap inside cards.
    let ui_dir = tempdir().unwrap();
    let mut state = make_wordbook_state(ui_dir.path());
    state.wordbook.active_wordbook_batch = batch.clone();
    state.wordbook_study.active_lemma = Some(way.lemma.clone());
    state.wordbook_study.options = opts.clone();
    state.wordbook_study.correct_idx = correct_idx;
    state.wordbook_study.revealed = false;

    let mut rt = rune::Runtime::new(state, wordbook_root, (1100.0, 1000.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.2);

    let els = rt.elements();
    let has_n_pos_pill = els
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some("n."));
    assert!(
        has_n_pos_pill,
        "expected n. POS badge in rendered wordbook view"
    );
    for oi in 0..opts.len() {
        let key = format!("wb-choice-{oi}");
        let card = els
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        let tkey = format!("wb-choice-text-{oi}");
        let tw = els
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(tkey.as_str()))
            .unwrap_or_else(|| panic!("missing {tkey}"))
            .rect;
        assert!(
            tw[0] >= card[0] - 0.5 && tw[0] + tw[2] <= card[0] + card[2] + 1.0,
            "option {oi} text must wrap inside card: text={tw:?}, card={card:?}"
        );
    }
}
