use std::collections::BTreeMap;

use english_core::{
    Card, CardType, EXAM_WORDBOOK_CET4_FULL_COUNT, EXAM_WORDBOOK_CET6_FULL_COUNT,
    EXAM_WORDBOOK_CORE_CAP, EXAM_WORDBOOK_KY_FULL_COUNT, ExamWordbookScope, Item, ItemKind, Rating,
    Review, UserWordState, WordFamiliarity, entry_has_tag,
};
use english_storage::{Storage, seeds};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn query_wordbook_lemmas(conn: &Connection, wb_id: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT lemma FROM wordbook_words WHERE wordbook_id = ?1 ORDER BY ord ASC")
        .unwrap();
    stmt.query_map([wb_id], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn query_word_states_snapshot(conn: &Connection) -> Vec<(String, String, i64, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT lemma, state, seen_count, lookup_count FROM user_word_states ORDER BY lemma",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn query_count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn scope_reconcile_exact_counts_roundtrip_idempotence_and_word_state_preservation() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    let seed_report = st.seed_builtin_assets(1_000).unwrap();
    assert_eq!(seed_report.wordbooks_inserted, 9);
    assert_eq!(seed_report.wordbook_words_pruned, 0);

    // Default Core scope: all three exam wordbooks have exactly 2,000 words.
    let raw = Connection::open(&db_path).unwrap();
    let wbs = st.list_wordbooks().unwrap();
    assert_eq!(wbs.len(), 9);
    for slug in ["cet4-core", "cet6-core", "ky-core"] {
        let prog = st.wordbook_progress(slug).unwrap();
        assert_eq!(prog.total, EXAM_WORDBOOK_CORE_CAP, "{slug} default total");
        let wb = wbs.iter().find(|w| w.slug == slug).unwrap();
        assert_eq!(wb.word_count as usize, EXAM_WORDBOOK_CORE_CAP);
        assert_eq!(
            query_wordbook_lemmas(&raw, slug).len(),
            EXAM_WORDBOOK_CORE_CAP
        );
    }

    // Snapshot the 6 non-exam wordbooks before any exam scope switches.
    let non_exam_slugs: Vec<String> = wbs
        .iter()
        .filter(|w| !english_core::is_exam_wordbook_slug(&w.slug))
        .map(|w| w.slug.clone())
        .collect();
    assert_eq!(non_exam_slugs.len(), 6);
    let non_exam_before: BTreeMap<String, Vec<String>> = non_exam_slugs
        .iter()
        .map(|slug| (slug.clone(), query_wordbook_lemmas(&raw, slug)))
        .collect();

    // Find a CET-4 core lemma ("abandon") and a CET-4 full-only lemma (> 2,000).
    let builtin_wbs = seeds::load_builtin_wordbooks().unwrap();
    let cet4_seed = builtin_wbs.iter().find(|w| w.slug == "cet4-core").unwrap();
    let cet4_core_lemmas =
        seeds::expanded_wordbook_lemmas_for_scope(cet4_seed, ExamWordbookScope::Core);
    let cet4_full_lemmas =
        seeds::expanded_wordbook_lemmas_for_scope(cet4_seed, ExamWordbookScope::Full);
    assert!(cet4_core_lemmas.iter().any(|l| l == "abandon"));
    let full_only_lemma = cet4_full_lemmas[EXAM_WORDBOOK_CORE_CAP + 10].clone();
    assert!(!cet4_core_lemmas.contains(&full_only_lemma));

    // Record user word states + item + card + review.
    st.upsert_word_state(&UserWordState {
        lemma: "abandon".to_owned(),
        surface_sample: Some("abandon".to_owned()),
        state: WordFamiliarity::Known,
        seen_count: 5,
        lookup_count: 2,
        updated_at: 2_000,
    })
    .unwrap();
    st.upsert_word_state(&UserWordState {
        lemma: full_only_lemma.clone(),
        surface_sample: None,
        state: WordFamiliarity::Learning,
        seen_count: 3,
        lookup_count: 1,
        updated_at: 2_100,
    })
    .unwrap();

    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    st.insert_item(&Item {
        id: item_id,
        kind: ItemKind::Word,
        text: "abandon".to_owned(),
        translation: Some("放弃".to_owned()),
        note: None,
        source_material_id: None,
        source_segment_id: None,
        tags: Some("cet4".to_owned()),
        created_at: 2_200,
    })
    .unwrap();
    st.insert_card(&Card {
        id: card_id,
        item_id,
        card_type: CardType::Word,
        front: "abandon".to_owned(),
        back: "放弃".to_owned(),
        due: 10_000,
        stability: 3.0,
        difficulty: 5.0,
        reps: 1,
        lapses: 0,
        last_review: Some(2_300),
        created_at: 2_200,
    })
    .unwrap();
    st.insert_review(&Review {
        id: Uuid::new_v4(),
        card_id,
        rating: Rating::Good,
        reviewed_at: 2_300,
        elapsed_ms: Some(1_200),
    })
    .unwrap();

    let states_before = query_word_states_snapshot(&raw);
    let items_before = query_count(&raw, "items");
    let cards_before = query_count(&raw, "cards");
    let reviews_before = query_count(&raw, "reviews");

    // 1. Switch cet4-core to Full -> exact 3,846 (+1,846 inserted, 0 pruned).
    let mut scopes = BTreeMap::new();
    scopes.insert("cet4-core".to_owned(), ExamWordbookScope::Full);
    let res1 = st.apply_exam_wordbook_scopes(&scopes).unwrap();
    let cet4_r1 = res1.iter().find(|r| r.slug == "cet4-core").unwrap();
    assert_eq!(cet4_r1.scope, ExamWordbookScope::Full);
    assert_eq!(cet4_r1.total, EXAM_WORDBOOK_CET4_FULL_COUNT);
    assert_eq!(
        cet4_r1.inserted,
        EXAM_WORDBOOK_CET4_FULL_COUNT - EXAM_WORDBOOK_CORE_CAP
    );
    assert_eq!(cet4_r1.pruned, 0);

    let wbs_after_full = st.list_wordbooks().unwrap();
    let cet4_wb = wbs_after_full
        .iter()
        .find(|w| w.slug == "cet4-core")
        .unwrap();
    assert_eq!(cet4_wb.word_count as usize, EXAM_WORDBOOK_CET4_FULL_COUNT);
    let cet4_prog = st.wordbook_progress("cet4-core").unwrap();
    assert_eq!(cet4_prog.total, EXAM_WORDBOOK_CET4_FULL_COUNT);
    let cet4_sql_lemmas = query_wordbook_lemmas(&raw, "cet4-core");
    assert_eq!(cet4_sql_lemmas.len(), EXAM_WORDBOOK_CET4_FULL_COUNT);
    assert_eq!(
        &cet4_sql_lemmas[..EXAM_WORDBOOK_CORE_CAP],
        cet4_core_lemmas.as_slice()
    );

    let cet4_sample = st.wordbook_next_new_words("cet4-core", 500).unwrap();
    assert_eq!(cet4_sample.len(), 500);
    assert!(cet4_sample.iter().all(|w| entry_has_tag(w, "cet4")));
    assert!(
        cet4_sample.iter().all(|w| w.lemma != "abandon"),
        "known word must never return as new word"
    );

    // 2. Idempotence: applying Full again changes 0 rows.
    let res2 = st.apply_exam_wordbook_scopes(&scopes).unwrap();
    let cet4_r2 = res2.iter().find(|r| r.slug == "cet4-core").unwrap();
    assert_eq!(cet4_r2.total, EXAM_WORDBOOK_CET4_FULL_COUNT);
    assert_eq!(cet4_r2.inserted, 0);
    assert_eq!(cet4_r2.pruned, 0);

    // 3. Switch cet4-core back to Core -> exact 2,000 (0 inserted, 1,846 pruned).
    scopes.insert("cet4-core".to_owned(), ExamWordbookScope::Core);
    let res3 = st.apply_exam_wordbook_scopes(&scopes).unwrap();
    let cet4_r3 = res3.iter().find(|r| r.slug == "cet4-core").unwrap();
    assert_eq!(cet4_r3.total, EXAM_WORDBOOK_CORE_CAP);
    assert_eq!(cet4_r3.inserted, 0);
    assert_eq!(
        cet4_r3.pruned,
        EXAM_WORDBOOK_CET4_FULL_COUNT - EXAM_WORDBOOK_CORE_CAP
    );

    // 4. Idempotence on Core.
    let res4 = st.apply_exam_wordbook_scopes(&scopes).unwrap();
    let cet4_r4 = res4.iter().find(|r| r.slug == "cet4-core").unwrap();
    assert_eq!(cet4_r4.inserted, 0);
    assert_eq!(cet4_r4.pruned, 0);

    // Known word still excluded from new-word batches after Core roundtrip.
    let cet4_core_batch = st.wordbook_next_new_words("cet4-core", 2_000).unwrap();
    assert!(cet4_core_batch.iter().all(|w| w.lemma != "abandon"));

    // 5. Switch cet6-core and ky-core to Full and verify exact counts + tag purity.
    scopes.insert("cet4-core".to_owned(), ExamWordbookScope::Full);
    scopes.insert("cet6-core".to_owned(), ExamWordbookScope::Full);
    scopes.insert("ky-core".to_owned(), ExamWordbookScope::Full);
    let res5 = st.apply_exam_wordbook_scopes(&scopes).unwrap();
    assert_eq!(
        res5.iter().find(|r| r.slug == "cet4-core").unwrap().total,
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
    assert_eq!(
        res5.iter().find(|r| r.slug == "cet6-core").unwrap().total,
        EXAM_WORDBOOK_CET6_FULL_COUNT
    );
    assert_eq!(
        res5.iter().find(|r| r.slug == "ky-core").unwrap().total,
        EXAM_WORDBOOK_KY_FULL_COUNT
    );
    for (slug, tag, expected) in [
        ("cet6-core", "cet6", EXAM_WORDBOOK_CET6_FULL_COUNT),
        ("ky-core", "ky", EXAM_WORDBOOK_KY_FULL_COUNT),
    ] {
        assert_eq!(st.wordbook_progress(slug).unwrap().total, expected);
        let sample = st.wordbook_next_new_words(slug, 500).unwrap();
        assert_eq!(sample.len(), 500);
        assert!(sample.iter().all(|w| entry_has_tag(w, tag)));
    }

    // Verify full-only word with Learning state is still NOT served as a new word when re-added to Full!
    let all_new_cet4 = st.wordbook_next_new_words("cet4-core", 4_000).unwrap();
    assert!(all_new_cet4.iter().all(|w| w.lemma != "abandon"));
    assert!(all_new_cet4.iter().all(|w| w.lemma != full_only_lemma));

    // Verify user_word_states, items, cards, reviews, FK integrity, and 6 non-exam wordbooks.
    assert_eq!(query_word_states_snapshot(&raw), states_before);
    assert_eq!(query_count(&raw, "items"), items_before);
    assert_eq!(query_count(&raw, "cards"), cards_before);
    assert_eq!(query_count(&raw, "reviews"), reviews_before);

    let fk_violations: usize = raw
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    assert_eq!(
        fk_violations, 0,
        "PRAGMA foreign_key_check must return 0 rows"
    );

    for (slug, before_lemmas) in &non_exam_before {
        assert_eq!(
            &query_wordbook_lemmas(&raw, slug),
            before_lemmas,
            "non-exam wordbook {slug} must be untouched"
        );
    }

    // Returning to default Core via seed_builtin_assets leaves reseed idempotent with 0 inserted.
    let reseed_core = st.seed_builtin_assets(3_000).unwrap();
    assert_eq!(reseed_core.wordbook_words_inserted, 0);
    assert!(reseed_core.wordbook_words_pruned > 0);
    let reseed_again = st.seed_builtin_assets(4_000).unwrap();
    assert_eq!(reseed_again.wordbook_words_inserted, 0);
    assert_eq!(reseed_again.wordbook_words_pruned, 0);
}

#[test]
fn enrich_only_pairs_translation_for_identical_sentence_and_lookup_is_offline() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("enrich.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();

    let ext_menu = seeds::lookup_extended_lexicon_exact("menu").expect("menu in extended lexicon");
    let ext_menu_en = ext_menu.example_en.as_deref().expect("menu has example_en");
    let ext_menu_zh = ext_menu.example_zh.as_deref().expect("menu has example_zh");
    assert_eq!(ext_menu_en, "Could we see the menu for one more minute?");
    assert!(
        ext_menu_zh
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    );

    let raw = Connection::open(&db_path).unwrap();
    // Case 1: Custom different English sentence with NULL translation -> must NOT borrow ext translation.
    let custom_sentence = "A completely custom sentence not in the lexicon 12345.";
    raw.execute(
        "INSERT INTO lexicon_entries (lemma, phonetic, pos, zh_meaning, en_brief, cefr, freq_rank, example_en, example_zh)
         VALUES ('menu', '/menju:/', 'n.', '菜单', NULL, 'A2', 2000, ?1, NULL)",
        [custom_sentence],
    )
    .unwrap();
    let custom_entry = st
        .lookup_lexicon_exact("menu")
        .unwrap()
        .expect("custom menu found");
    assert_eq!(custom_entry.example_en.as_deref(), Some(custom_sentence));
    assert_eq!(
        custom_entry.example_zh, None,
        "must not pair translation from a different English sentence"
    );

    // Case 2: Same English sentence (modulo whitespace normalization) with NULL translation -> fills exact translation.
    raw.execute(
        "UPDATE lexicon_entries SET example_en = 'Could we see   the menu for one more minute?', example_zh = NULL WHERE lemma = 'menu'",
        [],
    )
    .unwrap();
    let matched_entry = st
        .lookup_lexicon_exact("menu")
        .unwrap()
        .expect("matched menu found");
    assert_eq!(matched_entry.example_zh.as_deref(), Some(ext_menu_zh));

    // Case 3: Missing example_en -> copies example_en + example_zh together as a pair.
    raw.execute(
        "UPDATE lexicon_entries SET example_en = NULL, example_zh = NULL WHERE lemma = 'menu'",
        [],
    )
    .unwrap();
    let filled_pair = st
        .lookup_lexicon_exact("menu")
        .unwrap()
        .expect("filled menu found");
    assert_eq!(filled_pair.example_en.as_deref(), Some(ext_menu_en));
    assert_eq!(filled_pair.example_zh.as_deref(), Some(ext_menu_zh));

    // Case 4: Clean seeded DB (completely offline, no external ECDICT) resolves extended-only
    // entries (menu, latte) with exact reviewed translations while keeping core curated cash intact.
    let clean_dir = tempdir().unwrap();
    let clean_st = Storage::open(&clean_dir.path().join("clean.db")).unwrap();
    clean_st.migrate().unwrap();
    clean_st.seed_builtin_assets(1_000).unwrap();
    assert!(!clean_st.has_external_ecdict());

    let cash_db = clean_st
        .lookup_lexicon("cash")
        .unwrap()
        .expect("cash found");
    assert!(
        cash_db
            .example_en
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && cash_db
                .example_zh
                .as_deref()
                .is_some_and(|z| z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "cash core curated bilingual example must stay intact offline"
    );
    let cash_ext = seeds::lookup_extended_lexicon_exact("cash").expect("cash in extended lexicon");
    assert_eq!(cash_ext.example_en.as_deref(), Some("Can I pay with cash?"));
    assert!(
        cash_ext
            .example_zh
            .as_deref()
            .is_some_and(|z| z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "extended cash must have reviewed Chinese translation offline"
    );

    let menu_db = clean_st
        .lookup_lexicon("menu")
        .unwrap()
        .expect("menu found");
    assert!(
        menu_db
            .example_en
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && menu_db
                .example_zh
                .as_deref()
                .is_some_and(|z| z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "menu core curated bilingual example must stay intact offline"
    );

    let peanut = clean_st
        .lookup_lexicon("peanut")
        .unwrap()
        .expect("peanut found");
    assert_eq!(
        peanut.example_en.as_deref(),
        Some("I am allergic to peanuts.")
    );
    assert!(
        peanut
            .example_zh
            .as_deref()
            .is_some_and(|z| z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "peanut must have reviewed Chinese translation offline"
    );

    let coat = clean_st
        .lookup_lexicon("coat")
        .unwrap()
        .expect("coat found");
    assert_eq!(
        coat.example_en.as_deref(),
        Some("What is the price of this coat?")
    );
    assert!(
        coat.example_zh
            .as_deref()
            .is_some_and(|z| z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))),
        "coat must have reviewed Chinese translation offline"
    );
}
