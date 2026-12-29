use english_core::{
    Card, CardType, LexiconEntry, WarmupModePreference, build_warmup_challenge, pos_family,
    primary_pos_label, quiz_gloss_zh,
};
use uuid::Uuid;

fn cjk_count(s: &str) -> usize {
    s.chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count()
}

#[test]
fn quiz_gloss_strips_pos_brackets_and_multi_pos_dump_without_ellipsis() {
    let way = "n. 路, 路线, 路途, 方法, 道路, 情形, 规模, 习惯, 行业, 方面；adv. 远远地, 非常";
    let g = quiz_gloss_zh(way);
    assert!(
        !g.contains("n.") && !g.contains("adv."),
        "no POS prefixes in quiz gloss: {g}"
    );
    assert!(
        !g.contains("…") && !g.contains("..."),
        "no truncation ellipsis: {g}"
    );
    assert!(
        g.chars().count() <= 10 && g.contains("路"),
        "concise gloss: {g}"
    );

    assert_eq!(quiz_gloss_zh("习惯"), "习惯");
    assert_eq!(quiz_gloss_zh("adj. 小的"), "小的");
    let else_g = quiz_gloss_zh("a. 别的, 其他的；adv. 另外, 否则, 不然");
    assert!(
        !else_g.contains("adv") && !else_g.contains("a. "),
        "single POS group only: {else_g}"
    );
    let tag_g = quiz_gloss_zh("n. 后端, 总线允许[计], 巴士");
    assert!(
        !tag_g.contains('[') && !tag_g.contains(']'),
        "bracket notes stripped: {tag_g}"
    );
}

#[test]
fn primary_pos_prefers_leading_gloss_pos_over_incomplete_pos_column() {
    assert_eq!(
        primary_pos_label("n. 路, 路线", Some("adv.")).as_deref(),
        Some("n.")
    );
    assert_eq!(
        primary_pos_label("a. 别的, 其他的", Some("adj.")).as_deref(),
        Some("adj.")
    );
    assert_eq!(primary_pos_label("习惯", Some("n.")).as_deref(), Some("n."));
    assert_eq!(pos_family("a."), "adj");
    assert_eq!(pos_family("ad."), "adv");
    assert_eq!(pos_family("vt."), "v");
}

#[test]
fn warmup_choice_uses_clean_glosses_and_near_length_distractors() {
    let card = Card {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        card_type: CardType::Word,
        front: "way".to_owned(),
        back: "n. 路, 路线, 路途, 方法, 道路, 情形, 规模, 习惯, 行业, 方面；adv. 远远地".to_owned(),
        due: 1_000,
        stability: 0.0,
        difficulty: 0.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 1_000,
    };
    let entries = [
        ("way", "n. 路, 路线, 路途, 方法, 道路", "adv."),
        ("street", "街道", "n."),
        ("lesson", "课程", "n."),
        ("park", "公园", "n."),
        ("window", "窗户", "n."),
        ("station", "车站", "n."),
        ("small", "小的", "adj."),
        ("go", "去", "v."),
    ];
    let lex: Vec<LexiconEntry> = entries
        .iter()
        .map(|(l, zh, pos)| LexiconEntry {
            lemma: (*l).to_owned(),
            phonetic: None,
            pos: Some((*pos).to_owned()),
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
        None,
        std::slice::from_ref(&card),
        &lex,
        &[],
        WarmupModePreference::Choice,
        0,
    );
    let choice = ch.choice.unwrap();
    assert_eq!(choice.instruction, "请选择该英文对应的正确中文释义");
    assert!(!choice.correct_value.contains("n.") && !choice.correct_value.contains('…'));
    assert_eq!(choice.options[choice.correct_index], choice.correct_value);
    assert!(choice.options.iter().all(|o| cjk_count(o) >= 1));
    assert!(
        choice
            .options
            .iter()
            .all(|o| !o.contains("…") && !o.contains("..."))
    );
    // All options come from the 2–3 char gloss pool (plus 路、方法 4 chars), so none is a long dump.
    assert!(
        choice.options.iter().all(|o| o.chars().count() <= 6),
        "options={:?}",
        choice.options
    );
}
