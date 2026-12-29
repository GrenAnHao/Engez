use std::io::Cursor;
use std::path::Path;

use english_storage::{DEFAULT_JSON_IMPORT_MAX_BYTES, Storage, StorageError, atomic_replace_file};
use tempfile::{TempDir, tempdir};

fn open_storage() -> (TempDir, Storage) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open(&db_path).unwrap();
    st.migrate().unwrap();
    (dir, st)
}

#[test]
fn atomic_replace_overwrites_existing_target_and_never_deletes_old_on_failure() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("backup.json");
    std::fs::write(&target, b"OLD_BACKUP_BYTES").unwrap();

    // 1. Failure with missing temp file must leave old target bytes 100% untouched.
    let missing_tmp = dir.path().join(".missing-tmp.tmp");
    assert!(atomic_replace_file(&missing_tmp, &target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"OLD_BACKUP_BYTES");

    // 2. Successful replacement swaps content and removes temp.
    let tmp = dir.path().join(".valid-tmp.tmp");
    std::fs::write(&tmp, b"NEW_BACKUP_BYTES").unwrap();
    atomic_replace_file(&tmp, &target).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"NEW_BACKUP_BYTES");
    assert!(!tmp.exists());

    // Target never vanished during replacement (checked by existence + non-empty content).
    assert!(target.is_file());
}

#[test]
fn pre_import_backup_and_zip_export_overwrite_existing_files_atomically() {
    let (dir, st) = open_storage();
    let bak = st
        .create_pre_import_backup()
        .unwrap()
        .expect("pre-import bak path");
    assert!(bak.is_file());
    let first_bak_len = std::fs::metadata(&bak).unwrap().len();
    assert!(first_bak_len > 0);

    // Call again: overwrites existing `.pre-import.bak` via atomic replace without error.
    let bak2 = st.create_pre_import_backup().unwrap().unwrap();
    assert_eq!(bak, bak2);
    assert!(std::fs::metadata(&bak2).unwrap().len() > 0);
    assert!(!dir.path().join(".pre-import-leftover").exists());

    let zip_out = dir.path().join("export.zip");
    std::fs::write(&zip_out, b"OLD_ZIP_PLACEHOLDER").unwrap();
    let rep = st
        .export_user_data_zip(&zip_out, 1_700_000_000_000)
        .unwrap();
    assert!(rep.zip_bytes > 0);
    assert_eq!(std::fs::metadata(&zip_out).unwrap().len(), rep.zip_bytes);
    // Hidden temp files cleaned up after replacement.
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".") && n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

#[test]
fn streaming_json_export_writes_valid_json_and_preserves_old_on_error() {
    let (dir, st) = open_storage();
    let out = dir.path().join("nested/sub/user-backup.json");
    let written = st
        .write_user_data_json_to_path(&out, 1_700_000_000_000)
        .unwrap();
    assert_eq!(written, std::fs::metadata(&out).unwrap().len());
    let raw = std::fs::read_to_string(&out).unwrap();
    let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(val.get("schema_version").is_some());

    // Overwrite same file again -> atomic replace leaves valid complete JSON.
    let written2 = st
        .write_user_data_json_to_path(&out, 1_700_000_000_123)
        .unwrap();
    assert_eq!(written2, std::fs::metadata(&out).unwrap().len());
    let val2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(val2["exported_at_ms"], 1_700_000_000_123_i64);

    // Full JSON export method also works and is bounded-valid JSON.
    let full_out = dir.path().join("full-backup.json");
    st.write_all_json_to_path(&full_out, 1_700_000_000_500)
        .unwrap();
    assert!(full_out.is_file() && Path::new(&full_out).metadata().unwrap().len() > 0);
}

#[test]
fn bounded_json_reader_rejects_oversized_and_invalid_utf8_before_snapshot() {
    let (dir, st) = open_storage();
    let bak = dir.path().join("user-data.db.pre-import.bak");

    // Tiny limit: payload larger than max_bytes rejected, no pre-import snapshot created, DB untouched.
    let big_payload = vec![b'x'; 4096];
    let err = st
        .import_backup_json_from_reader(Cursor::new(big_payload), 128)
        .unwrap_err();
    assert!(
        matches!(err, StorageError::InvalidBackup(_)),
        "unexpected err: {err}"
    );
    assert!(
        !bak.exists(),
        "oversized payload must fail before pre-import snapshot"
    );

    // Invalid UTF-8 rejected cleanly.
    let bad_utf8 = vec![0xff, 0xfe, 0xfd];
    let err2 = st
        .import_backup_json_from_reader(Cursor::new(bad_utf8), 1024)
        .unwrap_err();
    assert!(matches!(err2, StorageError::InvalidBackup(_)));
    assert!(!bak.exists());

    // Default constant sanity (512 MiB).
    assert_eq!(DEFAULT_JSON_IMPORT_MAX_BYTES, 512 * 1024 * 1024);
}
