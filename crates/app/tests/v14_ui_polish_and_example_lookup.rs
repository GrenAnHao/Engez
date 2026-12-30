use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::events::AppEvent;
use english_app::paths::AppPaths;
use english_app::state_mistakes::new_mistake;
use english_app::state_v2::{WordLookupState, friendly_tts_fallback_reason};
use english_app::views::active_recall::{RecallHost, render_active_recall_body};
use english_app::views::stats::render_unresolved_mistakes_card;
use english_core::{
    Card, CardType, Item, ItemKind, LexiconEntry, MistakeSource, TtsMode, WarmupEvalOutcome,
    WarmupModePreference, build_warmup_challenge, tokenize_for_reading,
};
use rune::{el, row};
use tempfile::tempdir;
use uuid::Uuid;

fn make_state(root: &std::path::Path) -> AppState {
    let mut s = AppState::new_with_paths(
        AppPaths::from_root(root.to_path_buf()),
        AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    );
    s.practice.speaking_seed_attempted = true;
    s
}

fn right_edge(r: &[f32; 4]) -> f32 {
    r[0] + r[2]
}

fn ui_of(s: &AppState) -> UiCtx {
    UiCtx::new(
        s.theme(),
        s.locale.clone(),
        s.store.clone(),
        Rc::clone(&s.host),
    )
}

// ── 1. Popover tags/example fit width and show translation + clickable tokens ──

fn popover_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    row().w_full().child(
        el().key("test-pop-box").w(380.0).shrink_by(0.0).child(
            english_app::views::word_lookup::build_lookup_popover_body(
                s,
                &ui_of(s),
                s.lexicon
                    .reader_lookup_popover
                    .as_ref()
                    .expect("lookup open"),
            ),
        ),
    )
}

#[test]
fn lookup_popover_tags_wrap_without_overflow_and_example_shows_translation_and_clickable_tokens() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let entry = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("work")
        .unwrap()
        .expect("work in lexicon");
    let expected_zh = entry.example_zh.clone().unwrap_or_default();
    let example_sentence = entry.example_en.clone().unwrap_or_default();
    assert!(
        !expected_zh.is_empty() && !example_sentence.is_empty(),
        "work core entry has bilingual example"
    );
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "work".to_owned(),
        context: "I work in sales.".to_owned(),
        line_idx: 0,
        tok_idx: 1,
        entry: Some(entry),
        state: None,
    });

    let mut rt = rune::Runtime::new(state, popover_root, (430.0, 1100.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.2);

    let card_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("test-pop-box"))
        .expect("test pop box exists")
        .rect;
    let card_right = right_edge(&card_rect);

    for e in rt.elements() {
        if e.exiting {
            continue;
        }
        if let Some(t) = e.text.as_deref().filter(|t| !t.trim().is_empty()) {
            let r = right_edge(&e.rect);
            assert!(
                r <= card_right + 1.5,
                "text {t:?} overflows card right edge: rect={:?}, card_right={card_right}",
                e.rect
            );
        }
    }

    assert!(
        rt.presented("pop-ex-work").is_some(),
        "example block present"
    );
    assert!(
        rt.presented("pop-ex-zh-work").is_some(),
        "example translation wrapper present"
    );
    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        texts.iter().any(|t| t.contains(&expected_zh)),
        "expected example_zh translation {expected_zh:?}, got texts: {texts:?}"
    );

    // Pick an actual word token from the entry's example_en ("work" headword or another word like "sales"/"city").
    let tokens = tokenize_for_reading(&example_sentence);
    let city_idx = tokens
        .iter()
        .rposition(|t| {
            t.is_word && t.raw.eq_ignore_ascii_case("city")
                || (t.is_word && t.raw.eq_ignore_ascii_case("sales"))
        })
        .expect("clickable word token in example");
    let city_key = format!("pop-ex-work-w{city_idx}");
    let city_rect = rt
        .presented(&city_key)
        .unwrap_or_else(|| panic!("clickable city token {city_key} presented"))
        .0;
    assert!(city_rect[2] > 8.0 && city_rect[3] > 10.0);
    assert!(
        right_edge(&city_rect) <= card_right + 1.5,
        "city token inside card bounds"
    );
}

#[test]
fn example_word_click_updates_popover_in_place_and_restore_bar_renders() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let entry = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("work")
        .unwrap()
        .unwrap();
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "work".to_owned(),
        context: "I work in sales.".to_owned(),
        line_idx: 2,
        tok_idx: 1,
        entry: Some(entry),
        state: None,
    });

    state.lookup_example_word_in_popover(
        "city".to_owned(),
        "I work near the city center.".to_owned(),
    );
    common::wait_until(&mut state, "popover switched to city", |s| {
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .map(|lp| lp.surface.eq_ignore_ascii_case("city"))
            .unwrap_or(false)
    });
    {
        let lp = state.lexicon.reader_lookup_popover.as_ref().unwrap();
        assert_eq!(
            (lp.line_idx, lp.tok_idx),
            (2, 1),
            "popover anchor must stay on original token"
        );
        assert!(lp.entry.is_some());
    }
    assert_eq!(
        state
            .lexicon
            .lookup_return_to
            .as_ref()
            .map(|(s, _)| s.as_str()),
        Some("work")
    );

    let mut rt = rune::Runtime::new(state, popover_root, (430.0, 1100.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.2);
    assert!(
        rt.presented("pop-back-to-parent").is_some(),
        "return-to-parent button rendered"
    );
}

#[test]
fn restore_lookup_parent_returns_to_original_word_and_clears_history() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let entry = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("work")
        .unwrap()
        .unwrap();
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "work".to_owned(),
        context: "I work in sales.".to_owned(),
        line_idx: 2,
        tok_idx: 1,
        entry: Some(entry),
        state: None,
    });
    state.lookup_example_word_in_popover(
        "city".to_owned(),
        "I work near the city center.".to_owned(),
    );
    common::wait_until(&mut state, "switched to city", |s| {
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .map(|lp| lp.surface.eq_ignore_ascii_case("city"))
            .unwrap_or(false)
    });
    state.restore_lookup_parent();
    common::wait_until(&mut state, "restored to work", |s| {
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .map(|lp| lp.surface.eq_ignore_ascii_case("work"))
            .unwrap_or(false)
            && s.lexicon.lookup_return_to.is_none()
    });
    let lp = state.lexicon.reader_lookup_popover.as_ref().unwrap();
    assert_eq!((lp.line_idx, lp.tok_idx), (2, 1));
}

// ── 2. Warmup dirty card meta repair + option text stays inside card ──

fn word_card(front: &str, back: &str) -> Card {
    Card {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        card_type: CardType::Word,
        front: front.to_owned(),
        back: back.to_owned(),
        due: 1_000,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    }
}

fn warmup_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    el().w(720.0).child(render_active_recall_body(
        s,
        &ui_of(s),
        RecallHost::StandaloneReview,
    ))
}

#[test]
fn warmup_dirty_english_back_and_phonetic_note_render_chinese_only_options_without_overflow() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let card = word_card(
        "else",
        "Used after \"anything\" to ask whether there is an additional thing or item besides what has already been mentioned or offered.",
    );
    let item = Item {
        id: card.item_id,
        kind: ItemKind::Word,
        text: "else".to_owned(),
        translation: Some("adv. 别的，其他的".to_owned()),
        note: Some("/els/".to_owned()),
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 1,
    };
    let glosses = [
        ("else", "adv. 别的，其他的；adv. 另外，否则"),
        ("street", "街道"),
        ("station", "车站"),
        ("write", "写"),
        ("city", "城市"),
        ("apple", "苹果"),
        ("school", "学校"),
        ("friend", "朋友"),
    ];
    let lex: Vec<LexiconEntry> = glosses
        .iter()
        .map(|(l, zh)| LexiconEntry {
            lemma: (*l).to_owned(),
            phonetic: None,
            pos: Some("adv.".to_owned()),
            zh_meaning: (*zh).to_owned(),
            en_brief: None,
            cefr: None,
            freq_rank: Some(10),
            example_en: None,
            example_zh: None,
            tag: None,
            exchange: None,
        })
        .collect();

    let ch = build_warmup_challenge(
        &card,
        Some(&item),
        std::slice::from_ref(&card),
        &lex,
        &[],
        WarmupModePreference::Choice,
        0,
    );
    let option_count = ch.choice.as_ref().expect("choice built").options.len();
    let choice = ch.choice.as_ref().expect("choice built");
    assert_eq!(choice.instruction, "请选择该英文对应的正确中文释义");
    assert!(
        choice
            .options
            .iter()
            .all(|o| o.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "all choice options must be Chinese, got {:?}",
        choice.options
    );

    state.review.recall.queue = vec![card.clone()];
    state.review.recall.current = Some(card);
    state.review.recall.challenge = Some(ch);
    state.review.recall.answer_shown = false;
    state.review.recall.mode_pref = WarmupModePreference::Choice;

    let mut rt = rune::Runtime::new(state, warmup_root, (760.0, 1100.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.25);

    for oi in 0..option_count {
        let card_rect = rt
            .presented(&format!("review-recall-choice-{oi}"))
            .unwrap_or_else(|| panic!("choice card {oi} presented"))
            .0;
        let text_rect = rt
            .presented(&format!("review-recall-choice-text-{oi}"))
            .unwrap_or_else(|| panic!("choice text wrapper {oi} presented"))
            .0;
        assert!(
            text_rect[0] >= card_rect[0] - 0.5
                && right_edge(&text_rect) <= right_edge(&card_rect) + 1.0,
            "option {oi} text overflows card horizontally: text={text_rect:?}, card={card_rect:?}"
        );
        assert!(text_rect[2] > 20.0);
    }

    let all_texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        !all_texts.iter().any(|t| t.contains("例句填空：/els/")),
        "phonetic note must never be rendered as example cloze: {all_texts:?}"
    );
}

#[test]
fn warmup_evaluated_ref_box_does_not_repeat_phonetic_as_meaning() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let card = word_card("be", "be");
    let item = Item {
        id: card.item_id,
        kind: ItemKind::Word,
        text: "be".to_owned(),
        translation: Some("v. 是".to_owned()),
        note: Some("/bi:/".to_owned()),
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 1,
    };
    let mut ch = build_warmup_challenge(
        &card,
        Some(&item),
        &[],
        &[],
        &[],
        WarmupModePreference::Choice,
        0,
    );
    ch.drill_kind = english_core::WarmupDrillKind::Choice;
    state.review.recall.queue = vec![card.clone()];
    state.review.recall.current = Some(card);
    state.review.recall.challenge = Some(ch);
    state.review.recall.answer_shown = true;
    state.review.recall.attempt = Some(WarmupEvalOutcome::Correct {
        detail: "回答正确：是".to_owned(),
    });

    let mut rt = rune::Runtime::new(state, warmup_root, (760.0, 1100.0), rune::Env::default());
    rt.frame(0.0);
    rt.frame(0.2);
    let phonetic_texts = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter(|e| e.text.as_deref() == Some("/bi:/"))
        .count();
    assert!(
        phonetic_texts <= 1,
        "phonetic must not appear twice: {phonetic_texts}"
    );
}

// ── 3. TTS 404 friendly reason & cooldown ──

#[test]
fn tts_fallback_hides_raw_json_and_sets_cooldown_cleared_by_config_save() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());

    let raw_err = r#"AI HTTP error 404: {"error":{"message":"Not Found (request_id: 8f701a6d-bc82)","type":"not_found_error","code":"not_found_error"}}"#;
    let (reason, cd_ms) = friendly_tts_fallback_reason(raw_err);
    assert!(
        !reason.contains('{') && !reason.contains("request_id"),
        "no raw JSON leaked: {reason}"
    );
    assert!(
        reason.contains("404") && reason.contains("本地"),
        "actionable Chinese reason: {reason}"
    );
    assert_eq!(cd_ms, 10 * 60 * 1000);

    state
        .event_tx
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::TtsFallbackLocal {
                text: "hello".to_owned(),
                reason: reason.clone(),
                line_idx: None,
            },
        ))
        .unwrap();
    state.drain_events();
    assert!(state.settings.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert!(
        state
            .settings
            .tts_state
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("（404）") && !n.contains('{')),
        "notice={:?}",
        state.settings.tts_state.notice
    );

    state.profile.tts_mode = TtsMode::OpenAi;
    state.speak_english("cooldown bypasses network call");
    assert!(state.settings.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);

    let cfg = state.settings.ai_config.clone();
    let sources = state.settings.ai_config_sources.clone();
    state
        .event_tx
        .send(AppEvent::Settings(
            english_app::settings::SettingsEvent::AiConfigSaved {
                config: Box::new(cfg),
                sources: Box::new(sources),
            },
        ))
        .unwrap();
    state.drain_events();
    assert_eq!(
        state.settings.openai_tts_cooldown_until_ms, 0,
        "saving AI config clears cooldown"
    );
    assert_eq!(state.settings.tts_state.notice, None);
}

// ── 4. Long unresolved mistake row text wraps inside its compact row ──

fn mistake_card_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    el().w(720.0)
        .child(render_unresolved_mistakes_card(s, &ui_of(s)).unwrap())
}

#[test]
fn long_mistake_text_wraps_inside_compact_row_without_horizontal_overflow() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let long_orig = "This is a quite long original sentence from speaking practice that needs to wrap cleanly over two lines rather than spilling out of its card";
    let long_corr = "This is a much cleaner corrected English version of that long sentence which also must wrap inside the allotted width";
    let m1 = new_mistake(
        long_orig.to_owned(),
        long_corr.to_owned(),
        Some("grammar".to_owned()),
        MistakeSource::Speaking,
        None,
        None,
        None,
        None,
        1_000,
    );
    let mid = m1.id;
    state.mistakes.items = vec![m1];

    let mut rt = rune::Runtime::new(
        state,
        mistake_card_root,
        (760.0, 800.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.2);

    let row_r = rt
        .presented(&format!("stats-mistake-item-{mid}"))
        .expect("row presented")
        .0;
    let prim_r = rt
        .presented(&format!("stats-mistake-primary-{mid}"))
        .expect("primary text wrapper presented")
        .0;
    assert!(
        right_edge(&prim_r) <= right_edge(&row_r) + 1.0 && prim_r[0] >= row_r[0] - 0.5,
        "long mistake primary text must wrap inside row: prim={prim_r:?}, row={row_r:?}"
    );
    assert!(
        row_r[3] < 140.0,
        "long mistake row still compact: h={}",
        row_r[3]
    );
}

fn narrow_popover_body_root(s: &AppState, _cx: &mut rune::Cx<AppState>) -> rune::El {
    row().w_full().child(
        el().key("narrow-pop-box").w(320.0).shrink_by(0.0).child(
            english_app::views::word_lookup::build_lookup_popover_body(
                s,
                &ui_of(s),
                s.lexicon
                    .reader_lookup_popover
                    .as_ref()
                    .expect("lookup open"),
            ),
        ),
    )
}

#[test]
fn many_tag_popover_body_in_320px_width_never_overlaps_tts_button_or_overflows() {
    let dir = tempdir().unwrap();
    let mut state = make_state(dir.path());
    let entry = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("awake")
        .unwrap()
        .expect("awake in lexicon");
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "awake".to_owned(),
        context: "Are you awake?".to_owned(),
        line_idx: 0,
        tok_idx: 2,
        entry: Some(entry),
        state: None,
    });

    let mut rt = rune::Runtime::new(
        state,
        narrow_popover_body_root,
        (500.0, 1200.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.2);

    let els = rt.elements();
    let box_rect = els
        .iter()
        .find(|e| e.key.as_deref() == Some("narrow-pop-box"))
        .expect("narrow box exists")
        .rect;
    let box_right = right_edge(&box_rect);
    assert!(
        (box_rect[2] - 320.0).abs() < 2.0,
        "test box width is 320, got {:?}",
        box_rect
    );

    let tts_rect = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("pop-tts-awake"))
        .expect("popover tts button rendered")
        .rect;
    let tts_right = right_edge(&tts_rect);

    for e in &els {
        if e.exiting {
            continue;
        }
        let Some(txt) = e.text.as_deref().filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        assert!(
            right_edge(&e.rect) <= box_right + 1.5,
            "text {txt:?} exceeds 320px popover body right: {:?} vs box_right={box_right}",
            e.rect
        );
        // TTS button overlap check (exclude its own "朗读" label).
        if txt == "朗读" && e.rect[0] >= tts_rect[0] && right_edge(&e.rect) <= tts_right + 1.0 {
            continue;
        }
        let intersects_tts = e.rect[0] < tts_right - 2.0
            && right_edge(&e.rect) > tts_rect[0] + 2.0
            && e.rect[1] < tts_rect[1] + tts_rect[3] - 2.0
            && e.rect[1] + e.rect[3] > tts_rect[1] + 2.0;
        assert!(
            !intersects_tts,
            "tag/content text {txt:?} overlaps 朗读 button: {:?} vs {tts_rect:?}",
            e.rect
        );
    }
}
