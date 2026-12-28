use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use english_storage::{
    EcdictInstallOptions, Storage, StorageError, prepare_ecdict_candidate_from_zip,
};
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn build_mock_ecdict_zip(
    dir: &std::path::Path,
    words: &[(&str, &str)],
    entry_name: &str,
) -> std::path::PathBuf {
    let db_file = dir.join(format!("mock-{}.sqlite", Uuid::new_v4()));
    {
        let conn = Connection::open(&db_file).unwrap();
        conn.execute(
            "CREATE TABLE stardict (word TEXT PRIMARY KEY, phonetic TEXT, definition TEXT, translation TEXT, pos TEXT, frq INTEGER)",
            [],
        )
        .unwrap();
        for (w, zh) in words {
            conn.execute(
                "INSERT INTO stardict (word, phonetic, definition, translation, pos, frq) VALUES (?1, '/t/', 'def', ?2, 'n', 1)",
                rusqlite::params![w, zh],
            )
            .unwrap();
        }
    }
    zip_single_file(
        &dir.join(format!("pack-{}.zip", Uuid::new_v4())),
        entry_name,
        &std::fs::read(&db_file).unwrap(),
    )
}

fn zip_single_file(
    zip_path: &std::path::Path,
    entry_name: &str,
    bytes: &[u8],
) -> std::path::PathBuf {
    let f = std::fs::File::create(zip_path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zw.start_file(entry_name, opts).unwrap();
    zw.write_all(bytes).unwrap();
    zw.finish().unwrap();
    zip_path.to_path_buf()
}

fn test_opts(min_entries: usize) -> EcdictInstallOptions {
    EcdictInstallOptions {
        min_entries,
        ..EcdictInstallOptions::default()
    }
}

fn setup_old_dict(dir: &std::path::Path) -> (Storage, std::path::PathBuf, Vec<u8>) {
    let old_zip = build_mock_ecdict_zip(
        dir,
        &[("zzolduniquewordq", "旧词"), ("zzoldsecondwordq", "旧词二")],
        "stardict.db",
    );
    let dict_dir = dir.join("dict");
    std::fs::create_dir_all(&dict_dir).unwrap();
    let dest = dict_dir.join("ecdict.sqlite");
    // Install via prepare+install directly as old baseline.
    let mut st_main = Storage::open(&dir.join("user-data.db")).unwrap();
    st_main.migrate().unwrap();
    {
        let archive_file = std::fs::File::open(&old_zip).unwrap();
        let mut z = zip::ZipArchive::new(archive_file).unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut z.by_index(0).unwrap(), &mut bytes).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
    }
    st_main.attach_external_ecdict(&dest).unwrap();
    assert_eq!(st_main.external_ecdict_count(), Some(2));
    assert!(
        st_main
            .lookup_lexicon("zzolduniquewordq")
            .unwrap()
            .is_some()
    );
    let old_bytes = std::fs::read(&dest).unwrap();
    (st_main, dest, old_bytes)
}

fn assert_old_still_attached_and_intact(st: &Storage, dest: &std::path::Path, old_bytes: &[u8]) {
    assert_eq!(
        std::fs::read(dest).unwrap(),
        old_bytes,
        "old dict file bytes untouched"
    );
    assert_eq!(
        st.external_ecdict_count(),
        Some(2),
        "old entry count unchanged"
    );
    assert!(st.has_external_ecdict());
    assert!(
        st.lookup_lexicon("zzolduniquewordq").unwrap().is_some(),
        "old word still resolves via attached old dict"
    );
    assert!(
        st.lookup_lexicon("zznewuniquewordq").unwrap().is_none(),
        "new word not present"
    );
}

#[test]
fn validated_candidate_swaps_atomically_and_cleans_prev() {
    let dir = tempdir().unwrap();
    let (mut st, dest, _) = setup_old_dict(dir.path());

    let new_zip = build_mock_ecdict_zip(
        dir.path(),
        &[
            ("zznewuniquewordq", "新词"),
            ("zznewsecondwordq", "新词二"),
            ("zznewthirdwordq", "新词三"),
        ],
        "stardict.db",
    );
    let zip_sha = sha256_hex_of_file(&new_zip);
    let zip_size = std::fs::metadata(&new_zip).unwrap().len();

    let mut opts = test_opts(3);
    opts.expected_sha256 = Some(zip_sha);
    opts.expected_zip_bytes = Some(zip_size);

    // Phase 1: prepare without touching attachment (runs without Storage lock).
    let mut cand = prepare_ecdict_candidate_from_zip(&new_zip, &dest, &opts).unwrap();
    assert_eq!(cand.entry_count, 3);
    assert!(cand.temp_path.is_file());
    // Old attachment STILL active before install step!
    assert!(st.lookup_lexicon("zzolduniquewordq").unwrap().is_some());
    assert_eq!(st.external_ecdict_count(), Some(2));

    // Phase 2: atomic install under short lock.
    let installed = st
        .install_validated_ecdict_candidate(&mut cand, &dest)
        .unwrap();
    assert_eq!(installed, 3);
    assert!(!cand.temp_path.exists(), "candidate temp moved away");
    assert!(st.lookup_lexicon("zznewuniquewordq").unwrap().is_some());
    assert_eq!(st.external_ecdict_count(), Some(3));
    assert!(
        !dest.with_file_name("ecdict.sqlite.prev").exists(),
        ".prev cleaned after success"
    );

    // Ensure no leftover candidate tmp files in dict dir.
    let leftovers: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn failure_modes_preserve_old_file_and_attachment_and_clean_temp() {
    // A) Hash mismatch
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let z = build_mock_ecdict_zip(dir.path(), &[("zznewuniquewordq", "新词")], "stardict.db");
        let mut opts = test_opts(1);
        opts.expected_sha256 =
            Some("0000000000000000000000000000000000000000000000000000000000000000".to_owned());
        let err = prepare_ecdict_candidate_from_zip(&z, &dest, &opts).unwrap_err();
        assert!(err.to_string().contains("SHA-256"));
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
    }

    // B) Byte size mismatch
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let z = build_mock_ecdict_zip(dir.path(), &[("zznewuniquewordq", "新词")], "stardict.db");
        let mut opts = test_opts(1);
        opts.expected_zip_bytes = Some(std::fs::metadata(&z).unwrap().len() + 1);
        assert!(prepare_ecdict_candidate_from_zip(&z, &dest, &opts).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
    }

    // C) Non-SQLite payload inside .db entry
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let bad_zip = zip_single_file(
            &dir.path().join("corrupt.zip"),
            "stardict.db",
            b"this is not a sqlite database at all",
        );
        let opts = test_opts(1);
        assert!(prepare_ecdict_candidate_from_zip(&bad_zip, &dest, &opts).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
        assert_no_candidate_temps(&dest);
    }

    // D) Missing sqlite entry in zip
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let no_db_zip = zip_single_file(&dir.path().join("nodb.zip"), "readme.txt", b"hello");
        assert!(prepare_ecdict_candidate_from_zip(&no_db_zip, &dest, &test_opts(1)).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
    }

    // E) Wrong schema (SQLite valid but no stardict table)
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let wrong_db = dir.path().join("wrong.sqlite");
        {
            let c = Connection::open(&wrong_db).unwrap();
            c.execute("CREATE TABLE other_table (x INTEGER)", [])
                .unwrap();
        }
        let wrong_zip = zip_single_file(
            &dir.path().join("wrong.zip"),
            "other.sqlite",
            &std::fs::read(&wrong_db).unwrap(),
        );
        assert!(prepare_ecdict_candidate_from_zip(&wrong_zip, &dest, &test_opts(0)).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
        assert_no_candidate_temps(&dest);
    }

    // F) Uncompressed cap exceeded (zip bomb guard)
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let z = build_mock_ecdict_zip(dir.path(), &[("zznewuniquewordq", "新词")], "stardict.db");
        let mut opts = test_opts(1);
        opts.max_uncompressed_bytes = 100; // way below sqlite page size
        assert!(prepare_ecdict_candidate_from_zip(&z, &dest, &opts).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
        assert_no_candidate_temps(&dest);
    }

    // G) Min entries below threshold
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let z = build_mock_ecdict_zip(dir.path(), &[("zznewuniquewordq", "新词")], "stardict.db");
        assert!(prepare_ecdict_candidate_from_zip(&z, &dest, &test_opts(500)).is_err());
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
        assert_no_candidate_temps(&dest);
    }

    // H) Cancel flag pre-set aborts with typed Cancelled error
    {
        let dir = tempdir().unwrap();
        let (st, dest, old_bytes) = setup_old_dict(dir.path());
        let z = build_mock_ecdict_zip(dir.path(), &[("zznewuniquewordq", "新词")], "stardict.db");
        let flag = Arc::new(AtomicBool::new(true));
        let opts = test_opts(1).with_cancel_flag(Some(flag));
        assert!(matches!(
            prepare_ecdict_candidate_from_zip(&z, &dest, &opts),
            Err(StorageError::Cancelled)
        ));
        assert_old_still_attached_and_intact(&st, &dest, &old_bytes);
    }
}

#[cfg(unix)]
#[test]
fn install_rename_failure_keeps_old_attached_and_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let (mut st, dest, old_bytes) = setup_old_dict(dir.path());
    let new_zip = build_mock_ecdict_zip(
        dir.path(),
        &[("zznewuniquewordq", "新词"), ("w2", "词2")],
        "stardict.db",
    );
    let mut cand = prepare_ecdict_candidate_from_zip(&new_zip, &dest, &test_opts(2)).unwrap();

    // Make dict dir read-only so rename old->prev fails.
    let dict_dir = dest.parent().unwrap();
    let mut p = std::fs::metadata(dict_dir).unwrap().permissions();
    p.set_mode(0o555);
    std::fs::set_permissions(dict_dir, p).unwrap();

    let res = st.install_validated_ecdict_candidate(&mut cand, &dest);

    let mut restore = std::fs::metadata(dict_dir).unwrap().permissions();
    restore.set_mode(0o755);
    std::fs::set_permissions(dict_dir, restore).unwrap();

    assert!(res.is_err(), "rename failure must return error");
    // Old attachment restored (detach ran before rename, then rollback re-attached old file).
    assert_eq!(st.external_ecdict_count(), Some(2));
    assert!(st.lookup_lexicon("zzolduniquewordq").unwrap().is_some());
    assert_eq!(std::fs::read(&dest).unwrap(), old_bytes);
}

fn assert_no_candidate_temps(dest: &std::path::Path) {
    let leftovers: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("candidate-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "candidate temp files leaked: {leftovers:?}"
    );
}

fn sha256_hex_of_file(p: &std::path::Path) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(std::fs::read(p).unwrap());
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
