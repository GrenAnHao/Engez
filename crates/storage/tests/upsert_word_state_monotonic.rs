use english_core::{UserWordState, WordFamiliarity};
use english_storage::Storage;
use tempfile::TempDir;
use tempfile::tempdir;

fn open_storage() -> (TempDir, Storage) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    (dir, st)
}

fn ws(
    lemma: &str,
    state: WordFamiliarity,
    seen: i32,
    lookup: i32,
    updated_at: i64,
) -> UserWordState {
    UserWordState {
        lemma: lemma.to_owned(),
        surface_sample: Some(lemma.to_owned()),
        state,
        seen_count: seen,
        lookup_count: lookup,
        updated_at,
    }
}

#[test]
fn stale_upsert_word_state_is_rejected_without_error() {
    let (_dir, st) = open_storage();
    st.upsert_word_state(&ws("apple", WordFamiliarity::Known, 5, 2, 2_000))
        .unwrap();

    // Older timestamp arriving later must NOT overwrite newer state.
    st.upsert_word_state(&ws("apple", WordFamiliarity::Learning, 1, 9, 1_000))
        .unwrap();
    let got = st.get_word_state("apple").unwrap().expect("row exists");
    assert_eq!(got.state, WordFamiliarity::Known);
    assert_eq!(got.updated_at, 2_000);
    assert_eq!(got.seen_count, 5);
    assert_eq!(got.lookup_count, 2);

    // Equal timestamp still allowed; newer timestamp also updates.
    st.upsert_word_state(&ws("apple", WordFamiliarity::Learning, 6, 3, 2_000))
        .unwrap();
    let equal_ts = st.get_word_state("apple").unwrap().unwrap();
    assert_eq!(equal_ts.state, WordFamiliarity::Learning);
    assert_eq!(equal_ts.seen_count, 6);

    st.upsert_word_state(&ws("apple", WordFamiliarity::Ignored, 8, 4, 3_000))
        .unwrap();
    let newer = st.get_word_state("apple").unwrap().unwrap();
    assert_eq!(newer.state, WordFamiliarity::Ignored);
    assert_eq!(newer.updated_at, 3_000);

    // Uppercase incoming lemma normalizes to lowercase key.
    st.upsert_word_state(&ws("Apple", WordFamiliarity::Known, 9, 4, 2_500))
        .unwrap();
    assert!(st.get_word_state("apple").unwrap().is_some());
}

#[test]
fn set_word_familiarity_advances_monotonically_for_same_ms_and_clock_backstep() {
    let (_dir, st) = open_storage();
    let ws1 = st
        .set_word_familiarity(
            "banana",
            Some("Banana"),
            WordFamiliarity::Learning,
            true,
            false,
            5_000,
        )
        .unwrap();
    assert_eq!(ws1.updated_at, 5_000);

    // Same-millisecond rapid click must still apply and advance timestamp.
    let ws2 = st
        .set_word_familiarity(
            "banana",
            Some("Banana"),
            WordFamiliarity::Known,
            false,
            true,
            5_000,
        )
        .unwrap();
    assert_eq!(ws2.state, WordFamiliarity::Known);
    assert_eq!(ws2.lookup_count, 1);
    assert!(ws2.updated_at > ws1.updated_at);

    // Clock backstep passed by caller must NOT lose the update to the monotonic WHERE guard.
    let ws3 = st
        .set_word_familiarity(
            "banana",
            Some("Banana"),
            WordFamiliarity::Ignored,
            true,
            true,
            100,
        )
        .unwrap();
    assert_eq!(ws3.state, WordFamiliarity::Ignored);
    assert_eq!(ws3.seen_count, ws2.seen_count + 1);
    assert_eq!(ws3.lookup_count, ws2.lookup_count + 1);
    assert!(ws3.updated_at > ws2.updated_at);

    let persisted = st.get_word_state("banana").unwrap().unwrap();
    assert_eq!(persisted.state, WordFamiliarity::Ignored);
    assert_eq!(persisted.updated_at, ws3.updated_at);
}
