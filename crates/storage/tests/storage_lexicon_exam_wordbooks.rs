use english_core::{
    UserWordState, WordFamiliarity, common_exchange_items, entry_has_tag, entry_tag_labels,
};
use english_storage::Storage;
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn lookup_returns_tags_exchange_examples_and_exam_wordbooks_filter_by_real_tags() {
    let dir = tempdir().unwrap();
    let st = Storage::open(&dir.path().join("user-data.db")).unwrap();
    st.migrate().unwrap();
    st.seed_builtin_assets(1_000).unwrap();

    let e = st
        .lookup_lexicon("abandon")
        .unwrap()
        .expect("abandon found");
    assert!(
        entry_has_tag(&e, "cet4"),
        "abandon tag should contain cet4: {:?}",
        e.tag
    );
    assert!(entry_tag_labels(&e).contains(&"CET-4".to_owned()));
    let ex_str = e.exchange.as_deref().unwrap();
    assert!(!common_exchange_items(ex_str).is_empty());

    let core_tagged = st.lookup_lexicon("study").unwrap().expect("study found");
    assert!(
        core_tagged.tag.is_some(),
        "DB core entry enriched with extended tag"
    );

    let wbs = st.list_wordbooks().unwrap();
    assert_eq!(wbs.len(), 9);
    for (slug, tag) in [
        ("cet4-core", "cet4"),
        ("cet6-core", "cet6"),
        ("ky-core", "ky"),
    ] {
        let prog = st.wordbook_progress(slug).unwrap();
        assert!(
            prog.total >= 1_500 && prog.total <= 2_500,
            "{slug} total={}",
            prog.total
        );
        let batch = st.wordbook_next_new_words(slug, 400).unwrap();
        assert!(batch.len() >= 380, "{slug} batch returned {}", batch.len());
        for w in &batch {
            assert!(
                entry_has_tag(w, tag),
                "{slug} word {} lacks tag {} (tag={:?})",
                w.lemma,
                tag,
                w.tag
            );
        }
    }

    st.upsert_word_state(&UserWordState {
        lemma: "abandon".to_owned(),
        surface_sample: Some("abandoned".to_owned()),
        state: WordFamiliarity::Known,
        seen_count: 7,
        lookup_count: 3,
        updated_at: 5_000,
    })
    .unwrap();
    st.seed_builtin_assets(9_000).unwrap();
    assert_eq!(st.list_wordbooks().unwrap().len(), 9);
    let ws_conn = Connection::open(dir.path().join("user-data.db")).unwrap();
    let (state_str, seen): (String, i32) = ws_conn
        .query_row(
            "SELECT state, seen_count FROM user_word_states WHERE lemma = 'abandon'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state_str, "known");
    assert_eq!(seen, 7);
}
