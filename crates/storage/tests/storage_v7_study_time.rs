use std::collections::BTreeSet;
use std::io::Read as _;

use english_core::{
    Card, CardType, Item, ItemKind, LearnerProfile, Rating, Review, StudyActiveDay, UserWordState,
    WordFamiliarity,
};
use english_storage::{DatabaseExport, SCHEMA_VERSION, Storage, schema};
use rusqlite::{Connection, params};
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn study_active_batch_accumulates_and_validates_keys() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    {
        let st = Storage::open(&db_path).unwrap();
        st.migrate().unwrap();

        // Missing day returns 0.
        assert_eq!(st.get_study_active_ms("2026-12-28").unwrap(), 0);
        assert!(st.list_study_active_days().unwrap().is_empty());

        // Accumulate across multiple batches without overwriting.
        let r1 = st
            .add_study_active_batch(
                &[
                    ("2026-12-28".to_owned(), 90_000),
                    ("2026-12-29".to_owned(), 30_000),
                ],
                1_000,
            )
            .unwrap();
        assert_eq!(r1.get("2026-12-28").copied(), Some(90_000));
        assert_eq!(r1.get("2026-12-29").copied(), Some(30_000));

        let r2 = st
            .add_study_active_batch(&[("2026-12-28".to_owned(), 60_000)], 2_000)
            .unwrap();
        assert_eq!(r2.get("2026-12-28").copied(), Some(150_000));

        // Zero / negative increments are ignored and do not modify existing totals.
        let r_nonpos = st
            .add_study_active_batch(
                &[
                    ("2026-12-28".to_owned(), 0),
                    ("2026-12-29".to_owned(), -5_000),
                    ("2026-12-30".to_owned(), -10),
                ],
                3_000,
            )
            .unwrap();
        assert!(r_nonpos.is_empty());
        assert_eq!(st.get_study_active_ms("2026-12-28").unwrap(), 150_000);
        assert_eq!(st.get_study_active_ms("2026-12-29").unwrap(), 30_000);
        assert_eq!(st.get_study_active_ms("2026-12-30").unwrap(), 0);

        // Invalid day keys fail and write zero rows (even if paired with valid keys in same batch).
        assert!(
            st.add_study_active_batch(
                &[
                    ("2026-12-30".to_owned(), 10_000),
                    ("not-a-date".to_owned(), 5_000),
                ],
                4_000,
            )
            .is_err()
        );
        assert!(
            st.add_study_active_batch(&[("2026-13-45".to_owned(), 5_000)], 4_000)
                .is_err()
        );
        assert_eq!(st.get_study_active_ms("2026-12-30").unwrap(), 0);

        let all = st.list_study_active_days().unwrap();
        assert_eq!(
            all,
            vec![
                StudyActiveDay {
                    study_day: "2026-12-28".to_owned(),
                    active_ms: 150_000,
                    updated_at: 2_000,
                },
                StudyActiveDay {
                    study_day: "2026-12-29".to_owned(),
                    active_ms: 30_000,
                    updated_at: 1_000,
                },
            ]
        );
    }

    // Reopen fresh connection: persisted rows survive restart intact.
    let st2 = Storage::open(&db_path).unwrap();
    st2.migrate().unwrap();
    assert_eq!(st2.get_study_active_ms("2026-12-28").unwrap(), 150_000);
    assert_eq!(st2.get_study_active_ms("2026-12-29").unwrap(), 30_000);
}

#[test]
fn true_v6_migrates_with_v6_bak_preserves_rows_and_repeated_migrate_is_idempotent() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");

    // Create a genuine v6 database (20 tables, no study_active_days, user_version = 6) with user rows.
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    let rev_id = Uuid::new_v4();
    {
        let st = Storage::open(&db_path).unwrap();
        st.migrate().unwrap();
        st.upsert_learner_profile(&LearnerProfile {
            daily_minutes: 25,
            day_rollover_hour: 5,
            updated_at: 9_000,
            ..LearnerProfile::default()
        })
        .unwrap();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: "resilient".to_owned(),
            translation: Some("有韧性的".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
        st.insert_card(&Card {
            id: card_id,
            item_id,
            card_type: CardType::Word,
            front: "resilient".to_owned(),
            back: "有韧性的".to_owned(),
            due: 5_000,
            stability: 2.0,
            difficulty: 4.0,
            reps: 1,
            lapses: 0,
            last_review: Some(2_000),
            created_at: 1_000,
        })
        .unwrap();
        st.insert_review(&Review {
            id: rev_id,
            card_id,
            rating: Rating::Good,
            reviewed_at: 2_000,
            elapsed_ms: Some(12_000),
        })
        .unwrap();
        st.upsert_word_state(&UserWordState {
            lemma: "resilient".to_owned(),
            surface_sample: Some("resilient".to_owned()),
            state: WordFamiliarity::Learning,
            seen_count: 2,
            lookup_count: 1,
            updated_at: 2_500,
        })
        .unwrap();
    }
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(
            "DROP TABLE IF EXISTS study_active_days;
             PRAGMA user_version = 6;",
        )
        .unwrap();
        let tables_v6: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables_v6, 20, "pre-migration v6 DB has exactly 20 tables");
    }

    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 7);

    // .v6.bak exists, is non-empty, has user_version = 6, and lacks study_active_days.
    let bak_path = dir.path().join("user-data.db.v6.bak");
    assert!(bak_path.is_file() && bak_path.metadata().unwrap().len() > 0);
    let bak_bytes = std::fs::read(&bak_path).unwrap();
    {
        let bak_conn = Connection::open(&bak_path).unwrap();
        let bak_ver: u32 = bak_conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bak_ver, 6);
        let has_active_in_bak: bool = bak_conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'study_active_days')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!has_active_in_bak);
    }

    // Post-migration DB has 21 tables and all original rows preserved.
    {
        let conn = Connection::open(&db_path).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .unwrap();
        let tables: BTreeSet<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(tables.len(), 21);
        assert!(tables.contains("study_active_days"));
    }
    let prof = st.get_learner_profile().unwrap().unwrap();
    assert_eq!(prof.daily_minutes, 25);
    assert_eq!(prof.day_rollover_hour, 5);
    assert_eq!(st.list_all_reviews().unwrap().len(), 1);
    assert_eq!(st.list_word_states(None).unwrap().len(), 1);

    // Repeated migrate is idempotent and never overwrites .v6.bak.
    st.migrate().unwrap();
    assert_eq!(std::fs::read(&bak_path).unwrap(), bak_bytes);
}

#[test]
fn v1_direct_to_v7_creates_v1_bak_only_and_preserves_rows() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy-v1.db");
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        raw.execute(
            "INSERT INTO items (id, kind, text, translation, created_at)
             VALUES (?1, 'word', 'anchor', '锚', 100)",
            params![Uuid::new_v4().to_string()],
        )
        .unwrap();
        raw.execute_batch("PRAGMA user_version = 1;").unwrap();
    }
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(dir.path().join("legacy-v1.db.v1.bak").is_file());
    assert!(!dir.path().join("legacy-v1.db.v6.bak").exists());
    assert!(
        st.find_item_by_text(ItemKind::Word, "anchor")
            .unwrap()
            .is_some()
    );
}

#[test]
fn user_data_json_and_zip_roundtrip_study_active_days_and_merge_by_max() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    std::fs::create_dir_all(user_a.join("audio")).unwrap();
    std::fs::create_dir_all(user_b.join("audio")).unwrap();

    let st_a = Storage::open_with_user_dir(&user_a.join("user-data.db"), &user_a).unwrap();
    st_a.migrate().unwrap();
    st_a.add_study_active_batch(
        &[
            ("2026-12-28".to_owned(), 1_200_000),
            ("2026-12-29".to_owned(), 600_000),
        ],
        10_000,
    )
    .unwrap();

    // Full export (dev) & UserData export both include study_active_days and schema_version == 7.
    let full = st_a.export_all(20_000).unwrap();
    assert_eq!(full.schema_version, SCHEMA_VERSION);
    assert_eq!(full.study_active_days.len(), 2);

    let json = st_a.export_user_data_json(20_000).unwrap();
    assert!(json.contains("study_active_days"));
    assert!(json.contains("2026-12-28"));
    assert!(!json.contains("api_key"));
    assert!(!json.contains(&user_a.to_string_lossy().into_owned()));

    // ZIP export contains backup.json with study_active_days too.
    let zip_path = dir.path().join("backup-v7.zip");
    st_a.export_user_data_zip(&zip_path, 20_000).unwrap();
    {
        let f = std::fs::File::open(&zip_path).unwrap();
        let mut za = zip::ZipArchive::new(f).unwrap();
        let mut entry = za.by_name("backup.json").unwrap();
        let mut zip_json = String::new();
        entry.read_to_string(&mut zip_json).unwrap();
        let parsed: DatabaseExport = serde_json::from_str(&zip_json).unwrap();
        assert_eq!(parsed.schema_version, SCHEMA_VERSION);
        assert_eq!(parsed.study_active_days.len(), 2);
    }

    // Machine B already has LARGER active_ms for 2026-12-28 (3_600_000) and nothing for 2026-12-29.
    let st_b = Storage::open_with_user_dir(&user_b.join("user-data.db"), &user_b).unwrap();
    st_b.migrate().unwrap();
    st_b.add_study_active_batch(&[("2026-12-28".to_owned(), 3_600_000)], 5_000)
        .unwrap();

    // Import twice: MAX merge keeps 3_600_000 for 12-28 and 600_000 for 12-29 (never doubles or rolls back).
    let rep1 = st_b.import_backup_json(&json).unwrap();
    assert_eq!(rep1.study_active_days, 2);
    assert!(rep1.summary_zh().contains("2 天活跃时长"));
    assert!(user_b.join("user-data.db.pre-import.bak").is_file());

    let rep2 = st_b.import_backup_zip(&zip_path).unwrap();
    assert_eq!(rep2.records.study_active_days, 2);
    assert_eq!(st_b.get_study_active_ms("2026-12-28").unwrap(), 3_600_000);
    assert_eq!(st_b.get_study_active_ms("2026-12-29").unwrap(), 600_000);

    // Enabling external audio packaging must still include study_active_days in the same snapshot.
    let (export_with_ext, _refs) = st_a
        .export_user_data_with_external_refs(25_000, true)
        .unwrap();
    assert_eq!(export_with_ext.study_active_days.len(), 2);
    assert_eq!(export_with_ext.schema_version, SCHEMA_VERSION);
}

#[test]
fn legacy_v1_to_v6_json_without_active_days_defaults_and_keeps_local_rows() {
    let dir = tempdir().unwrap();
    let user_a = dir.path().join("userA");
    let user_b = dir.path().join("userB");
    std::fs::create_dir_all(user_a.join("audio")).unwrap();
    std::fs::create_dir_all(user_b.join("audio")).unwrap();

    let st_a = Storage::open_with_user_dir(&user_a.join("user-data.db"), &user_a).unwrap();
    st_a.migrate().unwrap();
    let export = st_a.export_user_data(10_000).unwrap();
    let mut val = serde_json::to_value(&export).unwrap();
    val["schema_version"] = serde_json::json!(6);
    val.as_object_mut().unwrap().remove("study_active_days");
    let legacy_v6_json = serde_json::to_string(&val).unwrap();

    let st_b = Storage::open_with_user_dir(&user_b.join("user-data.db"), &user_b).unwrap();
    st_b.migrate().unwrap();
    st_b.add_study_active_batch(&[("2026-12-28".to_owned(), 120_000)], 5_000)
        .unwrap();

    st_b.import_backup_json(&legacy_v6_json).unwrap();
    assert_eq!(
        st_b.get_study_active_ms("2026-12-28").unwrap(),
        120_000,
        "legacy v6 backup without study_active_days must preserve local rows"
    );
    let reexported = st_b.export_user_data(20_000).unwrap();
    assert_eq!(reexported.study_active_days.len(), 1);
    assert_eq!(reexported.study_active_days[0].active_ms, 120_000);
}
