use std::collections::HashMap;
use std::path::Path;

use english_core::{
    Card, CardType, CefrLevel, DayBoundary, DialogueMode, DialogueRole, DialogueSession,
    DialogueTurn, Item, ItemKind, ListeningCardFront, Material, MaterialSourceType, Mistake,
    MistakeSource, Rating, Review, Segment, ShadowingAttempt, ShadowingSourceKind, SpeakingSession,
    compute_study_stats_from_aggregates, compute_study_stats_with_boundary,
    count_unresolved_mistakes_by_error_type,
};
use english_storage::v2::STARDICT_LOOKUP_EXACT_SQL;
use english_storage::{
    MAX_RETAINED_MIGRATION_BACKUPS, SCHEMA_VERSION, Storage, prune_old_migration_backups, schema,
    seeds,
};
use rusqlite::{Connection, params};
use tempfile::tempdir;
use uuid::Uuid;

const PROPER_EXTERNAL_GLOSS: &str = "外接 ECDICT：Zzqextproper 外接专有词条";
const BETA_EXTERNAL_GLOSS: &str = "外接 ECDICT：Zzqextbeta 外接普通词专属释义";
const GAMMA_EXTERNAL_GLOSS: &str = "外接 ECDICT：Zzqextgamma 外接双形式词条";
const DELTA_EXTERNAL_GLOSS: &str = "外接 ECDICT：Zzqextdelta 外接优先精确词条";
const APPLE_EXTERNAL_GLOSS: &str = "外接 ECDICT：apple 苹果专属释义（不应覆盖内置扩展层）";

const SECONDARY_INDEXES: &[(&str, &str, &[&str])] = &[
    ("idx_items_kind_text", "items", &["kind", "text"]),
    ("idx_cards_item_id", "cards", &["item_id"]),
    (
        "idx_cards_reps_created_at",
        "cards",
        &["reps", "created_at"],
    ),
    ("idx_reviews_card_id", "reviews", &["card_id"]),
    ("idx_reviews_reviewed_at", "reviews", &["reviewed_at"]),
    (
        "idx_speaking_sessions_item_id",
        "speaking_sessions",
        &["item_id"],
    ),
    ("idx_materials_audio_path", "materials", &["audio_path"]),
    (
        "idx_speaking_sessions_audio_path",
        "speaking_sessions",
        &["audio_path"],
    ),
    (
        "idx_shadowing_attempts_user_audio_path",
        "shadowing_attempts",
        &["user_audio_path"],
    ),
    (
        "idx_dialogue_turns_audio_path",
        "dialogue_turns",
        &["audio_path"],
    ),
];

fn create_stardict_fixture(path: &Path, rows: &[(&str, &str)]) {
    let mut conn = Connection::open(path).unwrap();
    conn.execute(
        "CREATE TABLE stardict (
            word TEXT PRIMARY KEY,
            phonetic TEXT,
            translation TEXT,
            definition TEXT,
            pos TEXT,
            frq INTEGER
        )",
        [],
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO stardict (word, phonetic, translation, definition, pos, frq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .unwrap();
        for (word, zh) in rows {
            stmt.execute(params![
                *word,
                "/fixture/",
                *zh,
                "fixture english definition",
                "n.",
                123_i32
            ])
            .unwrap();
        }
    }
    tx.commit().unwrap();
}

fn open_migrated_storage(dir: &Path) -> Storage {
    let storage = Storage::open(&dir.join("user-data.db")).unwrap();
    storage.migrate().unwrap();
    storage
}

fn explain_plan<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> String {
    let explain_sql = format!("EXPLAIN QUERY PLAN {sql}");
    let mut stmt = conn.prepare(&explain_sql).unwrap();
    let rows = stmt
        .query_map(params, |row| row.get::<_, String>(3))
        .unwrap();
    rows.map(|row| row.unwrap()).collect::<Vec<_>>().join("\n")
}

fn assert_secondary_indexes_present(conn: &Connection) {
    for (index_name, expected_table, expected_cols) in SECONDARY_INDEXES {
        let table_name: String = conn
            .query_row(
                "SELECT tbl_name FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index_name],
                |row| row.get(0),
            )
            .unwrap_or_else(|e| panic!("index {index_name} missing after migrate: {e}"));
        assert_eq!(
            &table_name, expected_table,
            "index {index_name} attached to wrong table"
        );

        let mut list_stmt = conn
            .prepare(&format!("PRAGMA index_list('{expected_table}')"))
            .unwrap();
        let listed: Vec<(String, i64)> = list_stmt
            .query_map([], |row| Ok((row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        let (_, unique_flag) = listed
            .iter()
            .find(|(name, _)| name == index_name)
            .unwrap_or_else(|| {
                panic!("PRAGMA index_list({expected_table}) missing {index_name}: {listed:?}")
            });
        assert_eq!(
            *unique_flag, 0,
            "new secondary index {index_name} must be non-UNIQUE"
        );

        let mut info_stmt = conn
            .prepare(&format!("PRAGMA index_info('{index_name}')"))
            .unwrap();
        let cols: Vec<String> = info_stmt
            .query_map([], |row| row.get::<_, String>(2))
            .unwrap()
            .map(|name| name.unwrap())
            .collect();
        let expected_cols: Vec<String> =
            expected_cols.iter().map(|col| (*col).to_owned()).collect();
        assert_eq!(
            cols, expected_cols,
            "index {index_name} column order mismatch"
        );
    }
}

fn assert_table_and_index_counts(conn: &Connection) {
    let table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(table_count, 21, "business table count must be 21 in v7");

    for (index_name, _, _) in SECONDARY_INDEXES {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index_name],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "index {index_name} duplicated or missing");
    }
}

#[test]
fn external_ecdict_case_variants_resolve_external_entries_without_cross_hits() {
    let dir = tempdir().unwrap();
    let dict_path = dir.path().join("ecdict-case.sqlite");
    create_stardict_fixture(
        &dict_path,
        &[
            ("Zzqextproper", PROPER_EXTERNAL_GLOSS),
            ("Zzqextbeta", BETA_EXTERNAL_GLOSS),
            ("Zzqextgamma", GAMMA_EXTERNAL_GLOSS),
            ("Zzqextdelta", DELTA_EXTERNAL_GLOSS),
            ("apple", APPLE_EXTERNAL_GLOSS),
        ],
    );

    let mut storage = open_migrated_storage(dir.path());
    storage.seed_builtin_assets(1_000).unwrap();
    // Synthetic headwords must be absent from all built-in layers so we exercise the external layer.
    for absent in [
        "zzqextproper",
        "Zzqextproper",
        "zzqextbeta",
        "zzqextgamma",
        "zzqextdelta",
    ] {
        assert!(
            storage.lookup_lexicon(absent).unwrap().is_none(),
            "{absent} must not exist in built-in layers"
        );
    }
    let bundled_apple = storage.lookup_lexicon("apple").unwrap().unwrap();
    assert_ne!(bundled_apple.zh_meaning, APPLE_EXTERNAL_GLOSS);

    storage.attach_external_ecdict(&dict_path).unwrap();
    assert_eq!(storage.external_ecdict_count(), Some(5));

    // Bundled curated extended entries keep priority over same-spelling external rows.
    assert_eq!(
        storage.lookup_lexicon("apple").unwrap().unwrap(),
        bundled_apple
    );

    // External-only headwords resolve across lower / Title / UPPER queries via index lookups.
    for query in ["Zzqextproper", "zzqextproper", "ZZQEXTPROPER"] {
        let entry = storage
            .lookup_lexicon(query)
            .unwrap()
            .unwrap_or_else(|| panic!("expected external Zzqextproper entry for {query}"));
        assert_eq!(entry.zh_meaning, PROPER_EXTERNAL_GLOSS, "query={query}");
        assert_eq!(entry.lemma, "zzqextproper");
    }
    for query in ["zzqextbeta", "Zzqextbeta", "ZZQEXTBETA"] {
        let entry = storage.lookup_lexicon(query).unwrap().unwrap();
        assert_eq!(entry.zh_meaning, BETA_EXTERNAL_GLOSS, "query={query}");
    }

    // When both cases physically exist in external DB, exact BINARY spelling wins over variants.
    {
        let writer = Connection::open(&dict_path).unwrap();
        writer
            .execute(
                "INSERT INTO stardict (word, phonetic, translation, definition, pos, frq)
                 VALUES ('zzqextgamma', '/lower/', '小写 zzqextgamma 独立词条', 'lowercase gamma', 'n.', 124)",
                [],
            )
            .unwrap();
    }
    assert_eq!(
        storage
            .lookup_lexicon("Zzqextgamma")
            .unwrap()
            .unwrap()
            .zh_meaning,
        GAMMA_EXTERNAL_GLOSS
    );
    assert_eq!(
        storage
            .lookup_lexicon("zzqextgamma")
            .unwrap()
            .unwrap()
            .zh_meaning,
        "小写 zzqextgamma 独立词条"
    );
    assert_eq!(
        storage
            .lookup_lexicon("ZZQEXTDELTA")
            .unwrap()
            .unwrap()
            .zh_meaning,
        DELTA_EXTERNAL_GLOSS
    );

    assert!(
        storage
            .lookup_lexicon("zzabsentecdictwordq")
            .unwrap()
            .is_none()
    );
    assert!(storage.lookup_lexicon("   ").unwrap().is_none());
}

#[test]
fn stardict_production_sql_uses_index_search_on_binary_primary_key_100k_rows() {
    let dir = tempdir().unwrap();
    let dict_path = dir.path().join("ecdict-100k.sqlite");
    create_stardict_fixture(&dict_path, &[("Zzqextproper", PROPER_EXTERNAL_GLOSS)]);
    {
        let mut conn = Connection::open(&dict_path).unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO stardict (word, phonetic, translation, definition, pos, frq)
                     VALUES (?1, NULL, '填充释义', NULL, 'n.', ?2)",
                )
                .unwrap();
            for i in 0..100_000_i32 {
                stmt.execute(params![format!("fillerword{i:06}"), i + 1])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    let conn = Connection::open(&dict_path).unwrap();
    let nocase_sql = "SELECT word, phonetic, translation, definition, pos, frq
                      FROM stardict WHERE word = ?1 COLLATE NOCASE LIMIT 1";
    let old_plan = explain_plan(&conn, nocase_sql, params!["fillerword099999"]);
    assert!(
        old_plan.contains("SCAN stardict"),
        "fixture must expose NOCASE regression as a scan, got: {old_plan}"
    );

    for probe in ["fillerword099999", "zznotfoundin100kq", "China"] {
        let plan = explain_plan(&conn, STARDICT_LOOKUP_EXACT_SQL, params![probe]);
        assert!(
            plan.contains("SEARCH") && !plan.contains("SCAN stardict"),
            "production stardict SQL must use SEARCH without scanning for {probe}: {plan}"
        );
    }
    drop(conn);

    let mut storage = open_migrated_storage(dir.path());
    storage.attach_external_ecdict(&dict_path).unwrap();
    assert_eq!(storage.external_ecdict_count(), Some(100_001));
    assert_eq!(
        storage
            .lookup_lexicon("fillerword099999")
            .unwrap()
            .unwrap()
            .zh_meaning,
        "填充释义"
    );
    assert_eq!(
        storage
            .lookup_lexicon("zzqextproper")
            .unwrap()
            .unwrap()
            .zh_meaning,
        PROPER_EXTERNAL_GLOSS
    );
    assert!(
        storage
            .lookup_lexicon("zznotfoundin100kq")
            .unwrap()
            .is_none()
    );
}

#[test]
fn broken_external_ecdict_never_blocks_builtin_core_extended_or_lemma_fallbacks() {
    let dir = tempdir().unwrap();
    let dict_path = dir.path().join("ecdict-breakable.sqlite");
    create_stardict_fixture(
        &dict_path,
        &[
            ("study", "外接 study 自定义释义（不应覆盖核心层）"),
            ("studyed", "外接 studyed 精确释义"),
            ("algorithms", "外接 algorithms 精确释义"),
            ("zzexternalonlywordq", "外接仅词形还原命中的生僻词"),
        ],
    );

    let mut storage = open_migrated_storage(dir.path());
    storage.seed_builtin_assets(1_000).unwrap();
    assert!(
        seeds::lookup_extended_lexicon_exact("studyed").is_none(),
        "studyed must be absent from bundled exact layers so fallback is genuinely lemmatized"
    );
    assert!(seeds::lookup_extended_lexicon_exact("algorithms").is_none());
    assert!(seeds::lookup_extended_lexicon_exact("algorithm").is_some());

    let expected_core_study = storage.lookup_lexicon_exact("study").unwrap().unwrap();
    assert_ne!(
        expected_core_study.zh_meaning,
        "外接 study 自定义释义（不应覆盖核心层）"
    );

    storage.attach_external_ecdict(&dict_path).unwrap();
    assert_eq!(storage.external_ecdict_count(), Some(4));

    // Warm up and populate rusqlite's prepared statement cache before schema destruction.
    assert_eq!(
        storage.lookup_lexicon("study").unwrap().unwrap(),
        expected_core_study,
        "curated SQLite core exact row wins over external same-spelling row"
    );
    assert_eq!(
        storage
            .lookup_lexicon("studyed")
            .unwrap()
            .unwrap()
            .zh_meaning,
        "外接 studyed 精确释义"
    );
    assert_eq!(
        storage
            .lookup_lexicon("algorithms")
            .unwrap()
            .unwrap()
            .zh_meaning,
        "外接 algorithms 精确释义"
    );
    assert_eq!(
        storage
            .lookup_lexicon("zzexternalonlywordqed")
            .unwrap()
            .unwrap()
            .zh_meaning,
        "外接仅词形还原命中的生僻词"
    );

    {
        let writer = Connection::open(&dict_path).unwrap();
        writer
            .execute_batch(
                "DROP TABLE stardict;
                 CREATE TABLE stardict (other_col TEXT);",
            )
            .unwrap();
    }

    // `external_ecdict_count` remains the attachment-time snapshot; lookup errors are non-fatal.
    assert!(storage.has_external_ecdict());
    assert_eq!(storage.external_ecdict_count(), Some(4));

    // 1. Curated core exact row is reached without external participation.
    let core_study_after = storage.lookup_lexicon("study").unwrap().unwrap();
    assert_eq!(core_study_after, expected_core_study);

    // 2. Exact external SQL error falls through to core lemmatization (`studyed` -> `study`).
    let studyed_after = storage
        .lookup_lexicon("studyed")
        .expect("broken external exact lookup must not return Err")
        .expect("studyed should resolve to built-in study");
    assert_eq!(studyed_after.lemma, "study");
    assert_ne!(studyed_after.zh_meaning, "外接 studyed 精确释义");

    // 3. Exact external SQL error also falls through to bundled extended lemmatization.
    let algorithms_after = storage
        .lookup_lexicon("algorithms")
        .expect("broken external exact lookup must not block extended lemmatization")
        .expect("algorithms should resolve to bundled extended algorithm");
    assert_eq!(algorithms_after.lemma, "algorithm");
    let expected_algorithm = seeds::lookup_extended_lexicon_exact("algorithm").unwrap();
    assert_eq!(algorithms_after, expected_algorithm);

    // 4. External lemmatized candidate queries also swallow SQL errors and finish as Ok(None).
    assert!(
        storage
            .lookup_lexicon("zzexternalonlywordqed")
            .expect("broken external lemmatized lookup must not return Err")
            .is_none()
    );
    assert!(
        storage
            .lookup_lexicon("zztotallyabsentwordq")
            .expect("nonexistent word with broken external DB returns Ok(None)")
            .is_none()
    );
}

#[test]
fn secondary_indexes_created_by_migrate_are_idempotent_non_unique_and_keep_v7() {
    assert_eq!(SCHEMA_VERSION, 7);
    assert_eq!(schema::SCHEMA_VERSION, 7);

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let storage = open_migrated_storage(dir.path());
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);

    let conn = Connection::open(&db_path).unwrap();
    assert_secondary_indexes_present(&conn);
    assert_table_and_index_counts(&conn);
    drop(conn);

    storage.migrate().unwrap();
    storage.migrate().unwrap();
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);

    let conn = Connection::open(&db_path).unwrap();
    assert_secondary_indexes_present(&conn);
    assert_table_and_index_counts(&conn);
    let cards_due_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_cards_due')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(cards_due_exists, "pre-existing indexes remain untouched");
    assert!(!dir.path().join("user-data.db.v6.bak").exists());
    assert!(!dir.path().join("user-data.db.v5.bak").exists());
}

#[test]
fn missing_indexes_are_backfilled_for_existing_v7_and_legacy_v5_databases() {
    // Existing v7 file whose user_version is already SCHEMA_VERSION and which lacks the new indexes.
    {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("user-data.db");
        let storage = open_migrated_storage(dir.path());
        {
            let raw = Connection::open(&db_path).unwrap();
            for (index_name, _, _) in SECONDARY_INDEXES {
                raw.execute(&format!("DROP INDEX IF EXISTS {index_name}"), [])
                    .unwrap();
            }
            raw.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))
                .unwrap();
        }
        storage.migrate().unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);

        let raw = Connection::open(&db_path).unwrap();
        assert_secondary_indexes_present(&raw);
        assert_table_and_index_counts(&raw);
        assert!(!dir.path().join("user-data.db.v6.bak").exists());
        assert!(!dir.path().join("user-data.db.v5.bak").exists());
    }

    // Genuine pre-migration v5 schema built from the historical V1..V4 DDL batches.
    {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("legacy-v5.db");
        let legacy_item_id = Uuid::new_v4().to_string();
        {
            let raw = Connection::open(&db_path).unwrap();
            raw.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
            raw.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
            raw.execute_batch(schema::MIGRATION_SQL_V3).unwrap();
            raw.execute_batch(schema::MIGRATION_SQL_V4).unwrap();
            raw.execute(
                "INSERT INTO items (id, kind, text, translation, created_at)
                 VALUES (?1, 'word', 'legacy_resilient', '旧库韧性释义', 100)",
                params![legacy_item_id],
            )
            .unwrap();
            raw.execute_batch("PRAGMA user_version = 5;").unwrap();
        }

        let storage = Storage::open(&db_path).unwrap();
        storage.migrate().unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        let item = storage
            .find_item_by_text(ItemKind::Word, "legacy_resilient")
            .unwrap()
            .expect("legacy v5 item survives index backfill");
        assert_eq!(item.translation.as_deref(), Some("旧库韧性释义"));

        let v5_backup = dir.path().join("legacy-v5.db.v5.bak");
        assert!(
            v5_backup.is_file(),
            "existing v5->v6 backup rule still applies"
        );
        assert!(!dir.path().join("legacy-v5.db.v6.bak").exists());
        let backup_bytes_before = std::fs::read(&v5_backup).unwrap();

        storage.migrate().unwrap();
        assert_eq!(std::fs::read(&v5_backup).unwrap(), backup_bytes_before);
        let raw = Connection::open(&db_path).unwrap();
        assert_secondary_indexes_present(&raw);
        assert_table_and_index_counts(&raw);
    }
}

#[test]
fn find_item_by_text_uses_new_composite_index_in_query_plan_and_results() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let storage = open_migrated_storage(dir.path());

    for i in 0..64 {
        storage
            .insert_item(&Item {
                id: Uuid::new_v4(),
                kind: if i % 2 == 0 {
                    ItemKind::Word
                } else {
                    ItemKind::Sentence
                },
                text: format!("filler-item-{i}"),
                translation: None,
                note: None,
                source_material_id: None,
                source_segment_id: None,
                tags: None,
                created_at: i64::from(i),
            })
            .unwrap();
    }

    let target_id = Uuid::new_v4();
    let sentence_id = Uuid::new_v4();
    let target_text = "index-probe-resilient-word";
    storage
        .insert_item(&Item {
            id: target_id,
            kind: ItemKind::Word,
            text: target_text.to_owned(),
            translation: Some("目标词条".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
    storage
        .insert_item(&Item {
            id: sentence_id,
            kind: ItemKind::Sentence,
            text: target_text.to_owned(),
            translation: Some("目标句子".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_001,
        })
        .unwrap();

    let found_word = storage
        .find_item_by_text(ItemKind::Word, target_text)
        .unwrap()
        .unwrap();
    assert_eq!(found_word.id, target_id);
    assert_eq!(found_word.translation.as_deref(), Some("目标词条"));
    let found_sentence = storage
        .find_item_by_text(ItemKind::Sentence, target_text)
        .unwrap()
        .unwrap();
    assert_eq!(found_sentence.id, sentence_id);

    let raw = Connection::open(&db_path).unwrap();
    let find_item_sql = "SELECT id, kind, text, translation, note, source_material_id, source_segment_id, tags, created_at
                         FROM items WHERE kind = ?1 AND text = ?2 LIMIT 1";
    let plan = explain_plan(
        &raw,
        find_item_sql,
        params![ItemKind::Word.as_str(), target_text],
    );
    assert!(
        plan.contains("SEARCH") && plan.contains("idx_items_kind_text"),
        "find_item_by_text must use idx_items_kind_text, got plan: {plan}"
    );
    assert!(
        !plan.contains("SCAN items"),
        "unexpected table scan: {plan}"
    );
}

#[test]
fn review_stats_aggregate_matches_full_in_memory_computation_across_boundaries_and_uses_index() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = open_migrated_storage(dir.path());

    // Create one item and one card per CardType.
    let mut cards = Vec::new();
    for ct in [
        CardType::Word,
        CardType::Listening,
        CardType::Speaking,
        CardType::Sentence,
    ] {
        let item_id = Uuid::new_v4();
        st.insert_item(&Item {
            id: item_id,
            kind: ItemKind::Word,
            text: format!("word-{ct}"),
            translation: None,
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        })
        .unwrap();
        let card = Card {
            id: Uuid::new_v4(),
            item_id,
            card_type: ct,
            front: format!("front-{ct}"),
            back: format!("back-{ct}"),
            due: 0,
            stability: 1.0,
            difficulty: 5.0,
            reps: 1,
            lapses: 0,
            last_review: None,
            created_at: 1_000,
        };
        st.insert_card(&card).unwrap();
        cards.push(card);
    }

    // Reference instant: 2026-12-29 10:00:00 UTC (18:00:00 Beijing, 05:00:00 New York).
    let now_ms: i64 = 1_798_538_400_000;
    let day_ms: i64 = 86_400_000;
    // Beijing 2026-12-29 03:59:59.999 vs 04:00:00.000 (UTC 2026-12-28 19:59:59.999 vs 20:00:00.000).
    let bj_boundary = DayBoundary::new(28_800, 4);
    let bj_today_start = bj_boundary.day_start_ms_for_ts(now_ms);
    let timestamps = [
        -1_000i64,             // pre-epoch negative ms
        0i64,                  // exact epoch
        now_ms - 400 * day_ms, // > 1 year old (outside 12-week heatmap window)
        now_ms - 100 * day_ms, // > 12 weeks old
        now_ms - 7 * day_ms,   // outside 7-day window
        now_ms - 6 * day_ms,   // inside 7-day window
        now_ms - 2 * day_ms,   // streak day -2
        now_ms - day_ms,       // streak day -1
        bj_today_start - 1,    // 03:59:59.999 Beijing -> belongs to yesterday!
        bj_today_start,        // 04:00:00.000 Beijing -> belongs to today!
        now_ms - 1_000,        // today
        now_ms + 2 * day_ms,   // future timestamp (should not inflate today/week)
    ];
    for (idx, ts) in timestamps.iter().enumerate() {
        st.insert_review(&Review {
            id: Uuid::new_v4(),
            card_id: cards[idx % cards.len()].id,
            rating: Rating::Good,
            reviewed_at: *ts,
            elapsed_ms: Some(1_200),
        })
        .unwrap();
    }

    // Add mistakes including whitespace-only and trimmed labels + resolved rows.
    for (err_type, resolved) in [
        (Some(" grammar "), false),
        (Some("\tgrammar\n"), false),
        (Some("   "), false),
        (None, false),
        (Some("grammar"), true),
    ] {
        st.insert_mistake(&Mistake {
            id: Uuid::new_v4(),
            original: "orig".to_owned(),
            corrected: "corr".to_owned(),
            error_type: err_type.map(str::to_owned),
            source: Some(MistakeSource::Grammar),
            material_id: None,
            created_at: now_ms,
            resolved,
            error_tag: None,
            phoneme_pair_key: None,
            detail_json: None,
            occurrence_count: 1,
            correct_streak: 0,
            last_practiced_day: None,
            last_drill_kind: None,
            updated_at: now_ms,
        })
        .unwrap();
    }

    let all_cards = st.list_cards().unwrap();
    let all_reviews = st.list_all_reviews().unwrap();
    let all_mistakes = st.list_mistakes().unwrap();
    let speaking = vec![SpeakingSession {
        id: Uuid::new_v4(),
        item_id: cards[0].item_id,
        audio_path: "audio/sp.wav".to_owned(),
        transcript: None,
        feedback_json: None,
        created_at: now_ms - 500,
    }];
    let mut durations = HashMap::new();
    durations.insert(speaking[0].id, 4_500);

    for boundary in [
        DayBoundary::UTC,
        DayBoundary::new(28_800, 4),
        DayBoundary::new(-18_000, 3),
    ] {
        let expected = compute_study_stats_with_boundary(
            now_ms,
            &all_cards,
            &all_reviews,
            &all_mistakes,
            &speaking,
            &durations,
            boundary,
        );
        let mut agg = st.review_stats_aggregate(now_ms, boundary).unwrap();
        agg.unresolved_mistakes_by_error_type =
            st.unresolved_mistake_counts_by_error_type().unwrap();
        assert_eq!(
            agg.unresolved_mistakes_by_error_type,
            count_unresolved_mistakes_by_error_type(&all_mistakes)
        );
        let actual =
            compute_study_stats_from_aggregates(now_ms, agg, &speaking, &durations, boundary);
        assert_eq!(actual, expected, "mismatch for boundary {boundary:?}");
    }

    // Confirm the SQL time-window query uses idx_reviews_reviewed_at.
    let raw = Connection::open(&db_path).unwrap();
    let (today_start, tomorrow_start, week_start) = bj_boundary.stats_window_bounds_ms(now_ms);
    let plan = explain_plan(
        &raw,
        "SELECT COALESCE(SUM(CASE WHEN reviewed_at >= ?2 THEN 1 ELSE 0 END), 0), COUNT(*)
         FROM reviews WHERE reviewed_at >= ?1 AND reviewed_at < ?3",
        params![week_start, today_start, tomorrow_start],
    );
    assert!(
        plan.contains("idx_reviews_reviewed_at"),
        "expected idx_reviews_reviewed_at in query plan, got: {plan}"
    );
}

#[test]
fn list_all_segments_and_batched_audio_reference_filter_match_single_queries() {
    let dir = tempdir().unwrap();
    let st = open_migrated_storage(dir.path());
    let audio_dir = dir.path().join("audio");
    std::fs::create_dir_all(&audio_dir).unwrap();

    let mat_audio = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let sp_audio = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let sh_audio = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let dlg_audio = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let card_audio = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let orphan_a = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    let orphan_b = audio_dir.join(format!("{}.wav", Uuid::new_v4()));

    let mat1_id = Uuid::new_v4();
    let mat2_id = Uuid::new_v4();
    for (mid, audio) in [
        (mat1_id, Some(mat_audio.to_string_lossy().into_owned())),
        (mat2_id, None),
    ] {
        st.insert_material(&Material {
            id: mid,
            title: format!("mat-{mid}"),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: Some("hello".to_owned()),
            audio_path: audio,
            duration_ms: None,
            created_at: 100,
            updated_at: 100,
        })
        .unwrap();
        let segs = vec![
            Segment {
                id: Uuid::new_v4(),
                material_id: mid,
                idx: 1,
                start_ms: 1000,
                end_ms: 2000,
                text: "second".to_owned(),
                translation: None,
            },
            Segment {
                id: Uuid::new_v4(),
                material_id: mid,
                idx: 0,
                start_ms: 0,
                end_ms: 1000,
                text: "first".to_owned(),
                translation: None,
            },
        ];
        st.replace_segments(mid, &segs).unwrap();
    }

    // list_all_segments returns every segment grouped in ascending (material_id, idx) order.
    let all_segs = st.list_all_segments().unwrap();
    assert_eq!(all_segs.len(), 4);
    let mut by_mat: HashMap<Uuid, Vec<Segment>> = HashMap::new();
    for seg in all_segs {
        by_mat.entry(seg.material_id).or_default().push(seg);
    }
    for mid in [mat1_id, mat2_id] {
        assert_eq!(by_mat[&mid], st.segments_by_material(mid).unwrap());
    }

    // Seed references across speaking_sessions, shadowing_attempts, dialogue_turns, and cards.front.
    let item_id = Uuid::new_v4();
    st.insert_item(&Item {
        id: item_id,
        kind: ItemKind::ListeningClip,
        text: "clip".to_owned(),
        translation: None,
        note: None,
        source_material_id: Some(mat1_id),
        source_segment_id: None,
        tags: None,
        created_at: 100,
    })
    .unwrap();
    st.insert_speaking_session(&SpeakingSession {
        id: Uuid::new_v4(),
        item_id,
        audio_path: sp_audio.to_string_lossy().into_owned(),
        transcript: None,
        feedback_json: None,
        created_at: 100,
    })
    .unwrap();
    st.insert_shadowing_attempt(&ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Custom,
        target_text: "hello".to_owned(),
        ref_audio_path: Some(orphan_b.to_string_lossy().into_owned()), // ref_audio_path does not pin user recordings
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: sh_audio.to_string_lossy().into_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: 100,
    })
    .unwrap();
    let dlg_session_id = Uuid::new_v4();
    st.insert_dialogue_session(&DialogueSession {
        id: dlg_session_id,
        scenario_id: "cafe".to_owned(),
        scenario_title: "Cafe".to_owned(),
        cefr: CefrLevel::B1,
        mode: DialogueMode::AiRoleplay,
        created_at: 100,
        updated_at: 100,
    })
    .unwrap();
    st.insert_dialogue_turn(&DialogueTurn {
        id: Uuid::new_v4(),
        session_id: dlg_session_id,
        turn_idx: 0,
        role: DialogueRole::User,
        text: "hi".to_owned(),
        translation: None,
        natural_rewrite: None,
        issues_json: None,
        hints_json: None,
        audio_path: Some(dlg_audio.to_string_lossy().into_owned()),
        created_at: 100,
    })
    .unwrap();
    let front_json = ListeningCardFront {
        material_id: mat1_id,
        segment_id: None,
        audio_path: card_audio.to_string_lossy().into_owned(),
        start_ms: 0,
        end_ms: 1000,
    }
    .to_json()
    .unwrap();
    st.insert_card(&Card {
        id: Uuid::new_v4(),
        item_id,
        card_type: CardType::Listening,
        front: front_json,
        back: "clip".to_owned(),
        due: 0,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 100,
    })
    .unwrap();

    let candidates = vec![
        String::new(),
        "   ".to_owned(),
        mat_audio.to_string_lossy().into_owned(),
        sp_audio.to_string_lossy().into_owned(),
        sh_audio.to_string_lossy().into_owned(),
        dlg_audio.to_string_lossy().into_owned(),
        card_audio.to_string_lossy().into_owned(),
        orphan_a.to_string_lossy().into_owned(),
        orphan_a.to_string_lossy().into_owned(), // duplicate must be deduped
        orphan_b.to_string_lossy().into_owned(),
    ];
    let batched = st.filter_unreferenced_audio_paths(&candidates).unwrap();
    let expected: Vec<String> = vec![
        orphan_a.to_string_lossy().into_owned(),
        orphan_b.to_string_lossy().into_owned(),
    ];
    assert_eq!(batched, expected);
    for c in &candidates {
        let trimmed = c.trim();
        let single_ref = st.is_audio_path_referenced(trimmed).unwrap();
        let in_batched = batched.iter().any(|p| p == trimmed);
        assert_eq!(
            !single_ref, in_batched,
            "batched result must agree with is_audio_path_referenced for {trimmed:?}"
        );
    }
}

#[test]
fn migrate_fast_path_vacuum_into_wal_backup_and_retention_pruning() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy-v5.db");
    let row1_id = Uuid::new_v4().to_string();
    let row2_id = Uuid::new_v4().to_string();

    // Build a v5 WAL database and hold an open read snapshot while committing row2 to WAL so a
    // naive `wal_checkpoint(PASSIVE)` + `fs::copy` would omit row2 from `.v5.bak`.
    let reader_conn = {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; PRAGMA foreign_keys = ON;",
        )
        .unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V1).unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V2).unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V3).unwrap();
        raw.execute_batch(schema::MIGRATION_SQL_V4).unwrap();
        raw.execute(
            "INSERT INTO items (id, kind, text, translation, created_at)
             VALUES (?1, 'word', 'row_one', '主文件行', 100)",
            params![row1_id],
        )
        .unwrap();
        raw.execute_batch("PRAGMA user_version = 5; PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();

        // Hold an active reader snapshot BEFORE inserting row2 into WAL.
        let reader = Connection::open(&db_path).unwrap();
        reader.execute_batch("BEGIN;").unwrap();
        let seen_by_reader: i64 = reader
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(seen_by_reader, 1);

        // Commit row2 exclusively to the uncheckpointed WAL file.
        raw.execute(
            "INSERT INTO items (id, kind, text, translation, created_at)
             VALUES (?1, 'word', 'row_two_in_wal', 'WAL 未刷盘行', 200)",
            params![row2_id],
        )
        .unwrap();
        reader
    };

    // Pre-populate older `.v1.bak`..`.v4.bak` and `.pre-import.bak` to verify post-migrate pruning.
    for v in 1..=4 {
        std::fs::write(dir.path().join(format!("legacy-v5.db.v{v}.bak")), b"old").unwrap();
    }
    let pre_import = dir.path().join("legacy-v5.db.pre-import.bak");
    std::fs::write(&pre_import, b"pre-import-keep").unwrap();

    let storage = Storage::open(&db_path).unwrap();
    storage.migrate().unwrap();
    drop(reader_conn);

    // `.v5.bak` created by VACUUM INTO must be standalone and contain BOTH row1 and row2.
    let v5_bak = dir.path().join("legacy-v5.db.v5.bak");
    assert!(
        v5_bak.is_file(),
        ".v5.bak must exist after v5->v6 migration"
    );
    let isolated_dir = tempdir().unwrap();
    let isolated_bak = isolated_dir.path().join("standalone.db");
    std::fs::copy(&v5_bak, &isolated_bak).unwrap();
    {
        let bak_conn = Connection::open(&isolated_bak).unwrap();
        let bak_ver: u32 = bak_conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            bak_ver, 5,
            "VACUUM INTO snapshot preserves pre-migration v5"
        );
        let count: i64 = bak_conn
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            count, 2,
            "VACUUM INTO migration backup must capture committed WAL rows even under active reader"
        );
    }

    // Retention policy keeps only the latest MAX_RETAINED_MIGRATION_BACKUPS (v4 & v5) + pre-import.
    assert_eq!(MAX_RETAINED_MIGRATION_BACKUPS, 2);
    assert!(!dir.path().join("legacy-v5.db.v1.bak").exists());
    assert!(!dir.path().join("legacy-v5.db.v2.bak").exists());
    assert!(!dir.path().join("legacy-v5.db.v3.bak").exists());
    assert!(dir.path().join("legacy-v5.db.v4.bak").is_file());
    assert!(v5_bak.is_file());
    assert!(pre_import.is_file());
    assert_eq!(
        prune_old_migration_backups(&db_path, MAX_RETAINED_MIGRATION_BACKUPS).unwrap(),
        0
    );

    // Second migrate() hits the read-only fast path without running any write transaction:
    // verify by opening an independent handle and checking data_version does not advance.
    let observer = Connection::open(&db_path).unwrap();
    let dv_before: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    storage.migrate().unwrap();
    let dv_after: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        dv_before, dv_after,
        "up-to-date migrate() fast path must not open a write transaction"
    );
}
