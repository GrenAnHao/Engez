use english_core::{
    Card, CardType, Item, ItemKind, LexiconEntry, WarmupModePreference, build_warmup_challenge,
    extract_warmup_card_meta,
};
use uuid::Uuid;

fn cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn lex(lemma: &str, zh: &str, en: &str) -> LexiconEntry {
    LexiconEntry {
        lemma: lemma.to_owned(),
        phonetic: Some(format!("/{lemma}/")),
        pos: Some("adv.".to_owned()),
        zh_meaning: zh.to_owned(),
        en_brief: Some(en.to_owned()),
        cefr: None,
        freq_rank: Some(100),
        example_en: Some(format!("Please use {lemma} in this sentence.")),
        example_zh: None,
        tag: None,
        exchange: None,
    }
}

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

#[test]
fn dirty_word_back_and_phonetic_note_recover_zh_meaning_and_real_example() {
    let card = word_card(
        "else",
        "Used after anything to ask whether there is an additional thing or item.",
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
    let entry = lex("else", "adv. 别的, 其他的", "Other");

    let meta = extract_warmup_card_meta(&card, Some(&item), Some(&entry));
    assert_eq!(
        meta.meaning_zh, "adv. 别的，其他的",
        "must pick Chinese gloss over English back"
    );
    assert_eq!(
        meta.example_en.as_deref(),
        entry.example_en.as_deref(),
        "must not use phonetic /els/ as example"
    );

    let ch = build_warmup_challenge(
        &card,
        Some(&item),
        std::slice::from_ref(&card),
        std::slice::from_ref(&entry),
        &[],
        WarmupModePreference::Choice,
        0,
    );
    assert!(
        ch.cloze_example
            .as_deref()
            .map(|c| c.contains("____") && !c.starts_with("/"))
            .unwrap_or(false)
    );
    let choice = ch.choice.unwrap();
    assert_eq!(choice.instruction, "请选择该英文对应的正确中文释义");
    assert!(
        choice.options.iter().all(|o| cjk(o)),
        "every option must be Chinese when correct answer is Chinese: {:?}",
        choice.options
    );
}

#[test]
fn chinese_teaching_note_is_not_mistaken_for_example_and_pure_english_fallback_pools_stay_english()
{
    let card = word_card("work", "Work");
    let mut item = Item {
        id: card.item_id,
        kind: ItemKind::Word,
        text: "work".to_owned(),
        translation: None,
        note: Some("部门前用介词 in".to_owned()),
        source_material_id: None,
        source_segment_id: None,
        tags: None,
        created_at: 1,
    };
    let mut entry = lex("work", "", "do a job");
    entry.example_en = None;
    entry.example_zh = None;

    let meta = extract_warmup_card_meta(&card, Some(&item), Some(&entry));
    assert_eq!(
        meta.example_en, None,
        "Chinese note and no example must yield None example, not bogus cloze"
    );

    let pool = vec![
        entry.clone(),
        lex("play", "玩耍", "engage in activity for enjoyment"),
        lex("read", "阅读", "look at and comprehend written matter"),
        lex("write", "书写", "mark letters on a surface"),
        lex("sing", "唱歌", "make musical sounds with voice"),
    ];
    let ch = build_warmup_challenge(
        &card,
        Some(&item),
        std::slice::from_ref(&card),
        &pool,
        &[],
        WarmupModePreference::Choice,
        0,
    );
    assert!(ch.cloze_example.is_none());
    let choice = ch.choice.unwrap();
    assert_eq!(choice.instruction, "请选择该英文对应的正确英文释义");
    assert!(
        choice.options.iter().all(|o| !cjk(o)),
        "pure English fallback must never mix CJK options: {:?}",
        choice.options
    );

    // Also test Chinese note inside item.note is ignored even when a real example exists in lexicon.
    item.note = Some("注意搭配介词 in".to_owned());
    entry.example_en = Some("She works in sales.".to_owned());
    let meta2 = extract_warmup_card_meta(&card, Some(&item), Some(&entry));
    assert_eq!(meta2.example_en.as_deref(), Some("She works in sales."));
}
