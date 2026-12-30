use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::paths::AppPaths;
use english_app::state_mistakes::new_mistake;
use english_core::{MistakeErrorTag, MistakeSource};
use tempfile::tempdir;

fn card_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    let ui = UiCtx::new(
        s.theme(),
        s.locale.clone(),
        s.store.clone(),
        Rc::clone(&s.host),
    );
    english_app::views::stats::render_unresolved_mistakes_card(s, &ui)
        .expect("unresolved mistakes card present")
}

#[test]
fn unresolved_mistake_rows_are_dense_chinese_labeled_and_keep_resolve_buttons() {
    let dir = tempdir().unwrap();
    let mut state = AppState::new_with_paths(
        AppPaths::from_root(dir.path().to_path_buf()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    state.practice.speaking_seed_attempted = true;

    let m1 = new_mistake(
        "conj. 和, 与; [计] 与".to_owned(),
        "be".to_owned(),
        Some("词义混淆".to_owned()),
        MistakeSource::Vocab,
        None,
        Some(MistakeErrorTag::VOCAB_MEANING.to_owned()),
        None,
        None,
        1_000,
    );
    let m2 = new_mistake(
        "beybey".to_owned(),
        "bye-bye".to_owned(),
        Some("spelling".to_owned()),
        MistakeSource::Spelling,
        None,
        None,
        None,
        None,
        2_000,
    );
    let m3 = new_mistake(
        "Alipay ok?".to_owned(),
        "Is Alipay OK?".to_owned(),
        Some("grammar".to_owned()),
        MistakeSource::Grammar,
        None,
        None,
        None,
        None,
        3_000,
    );
    let m4 = new_mistake(
        "No, Thank you".to_owned(),
        "No, thank you.".to_owned(),
        Some("capitalization/punctuation".to_owned()),
        MistakeSource::Speaking,
        None,
        None,
        None,
        None,
        4_000,
    );
    let ids = [m1.id, m2.id, m3.id, m4.id];
    state.mistakes.items = vec![m1, m2, m3, m4];

    let mut rt = rune::Runtime::new(state, card_root, (1440.0, 900.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.25);

    let els = rt.elements();
    let mut heights = Vec::new();
    for id in &ids {
        let key = format!("stats-mistake-item-{id}");
        let el = els
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing row key {key}"));
        heights.push(el.rect[3]);
        let btn_key = format!("stats-resolve-{id}");
        assert!(
            els.iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(btn_key.as_str())),
            "resolve button {btn_key} preserved"
        );
    }
    for (idx, h) in heights.iter().enumerate() {
        assert!(
            *h < 72.0,
            "short mistake row {idx} too tall: {h} px (heights={heights:?})"
        );
    }

    let texts: Vec<&str> = els
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.as_deref().or(e.label.as_deref()))
        .collect();
    for bad in ["spelling", "grammar", "capitalization/punctuation"] {
        assert!(
            !texts.contains(&bad),
            "raw English slug {bad} leaked as tag: {texts:?}"
        );
    }
    for good in ["词义混淆", "拼写", "语法", "大小写/标点"] {
        assert!(
            texts.contains(&good),
            "missing Chinese tag {good} in {texts:?}"
        );
    }
    let all_joined = texts.join(" | ");
    assert!(
        all_joined.contains("目标词：be") && all_joined.contains("误选释义"),
        "vocab labels clear: {all_joined}"
    );
    assert!(
        all_joined.contains("beybey") && all_joined.contains("bye-bye"),
        "spelling pair present: {all_joined}"
    );

    println!("MEASURED_COMPACT_ROW_HEIGHTS={heights:?}");
}
