use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use english_core::{Material, MaterialSourceType};
use english_storage::{
    DEFAULT_JSON_IMPORT_MAX_BYTES, Storage, StorageError, ZipBackupLimits, ZipTransferProgress,
    atomic_replace_file, parse_backup_json_from_reader, prepare_backup_zip_import,
    write_user_data_zip_from_export,
};
use rusqlite::Connection;
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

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

struct OneByteReader<R>(R);

impl<R: Read> Read for OneByteReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.0.read(&mut buf[..1])
    }
}

#[test]
fn streaming_json_parser_handles_one_byte_utf8_chunks_and_rejects_truncated_utf8() {
    let (_dir, st) = open_storage();
    let mat_id = Uuid::new_v4();
    st.insert_material(&Material {
        id: mat_id,
        title: "中文标题🚀边界测试".to_owned(),
        source_type: MaterialSourceType::Article,
        source_uri: None,
        raw_text: Some("多字节汉字与 emoji 🎯".to_owned()),
        audio_path: None,
        duration_ms: None,
        created_at: 100,
        updated_at: 100,
    })
    .unwrap();
    let json_bytes = st
        .export_user_data_json(1_700_000_000_000)
        .unwrap()
        .into_bytes();

    // Feed 1 byte per read() to stress every 2/3/4-byte UTF-8 sequence split across chunk boundaries.
    let parsed =
        parse_backup_json_from_reader(OneByteReader(Cursor::new(json_bytes.clone())), 1024 * 1024)
            .unwrap();
    assert_eq!(parsed.materials.len(), 1);
    assert_eq!(parsed.materials[0].title, "中文标题🚀边界测试");

    // Truncated multi-byte UTF-8 sequence at EOF must be rejected as InvalidBackup.
    let truncated = vec![b'{', b'"', 0xE4, 0xB8];
    let err =
        parse_backup_json_from_reader(OneByteReader(Cursor::new(truncated)), 1024).unwrap_err();
    assert!(matches!(err, StorageError::InvalidBackup(_)), "got: {err}");
}

#[test]
fn zip_export_uses_stored_for_mp3_deflated_for_wav_and_supports_cancel_and_progress() {
    let (dir, st) = open_storage();
    let audio_dir = dir.path().join("audio");
    std::fs::create_dir_all(&audio_dir).unwrap();
    let mp3_path = audio_dir.join("clip.mp3");
    let wav_path = audio_dir.join("voice.wav");
    // Write > 128 KiB each so chunked 64 KiB copy exercises multiple progress callbacks.
    std::fs::write(&mp3_path, vec![0xAAu8; 160 * 1024]).unwrap();
    std::fs::write(&wav_path, vec![0x11u8; 160 * 1024]).unwrap();

    let export = st.export_user_data(1_700_000_000_000).unwrap();
    let zip_out = dir.path().join("packed.zip");
    let mut progress_log: Vec<ZipTransferProgress> = Vec::new();
    let rep = write_user_data_zip_from_export(&export, dir.path(), &zip_out, None, |p| {
        progress_log.push(p);
    })
    .unwrap();
    assert_eq!(rep.audio_files, 2);
    assert_eq!(rep.audio_bytes, 320 * 1024);
    assert!(!progress_log.is_empty());
    let last = *progress_log.last().unwrap();
    assert_eq!(last.files_done, 2);
    assert_eq!(last.files_total, 2);
    assert_eq!(last.bytes_done, 320 * 1024);
    assert_eq!(last.bytes_total, 320 * 1024);

    // Inspect ZIP compression methods: mp3 must be Stored, wav and backup.json Deflated.
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_out).unwrap()).unwrap();
    assert_eq!(
        archive.by_name("backup.json").unwrap().compression(),
        zip::CompressionMethod::Deflated
    );
    assert_eq!(
        archive.by_name("audio/clip.mp3").unwrap().compression(),
        zip::CompressionMethod::Stored
    );
    assert_eq!(
        archive.by_name("audio/voice.wav").unwrap().compression(),
        zip::CompressionMethod::Deflated
    );

    // Mid-transfer cooperative cancellation leaves existing target untouched and cleans temp file.
    let before_bytes = std::fs::read(&zip_out).unwrap();
    let cancel = AtomicBool::new(false);
    let err = write_user_data_zip_from_export(&export, dir.path(), &zip_out, Some(&cancel), |p| {
        if p.bytes_done > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap_err();
    assert!(matches!(err, StorageError::Cancelled), "got: {err}");
    assert_eq!(std::fs::read(&zip_out).unwrap(), before_bytes);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
}

#[test]
fn two_phase_zip_import_stages_lock_free_cancels_cleanly_and_rolls_back_audio_on_db_failure() {
    // 1. Build a source ZIP with 1 material and 2 audio files.
    let (src_dir, src_st) = open_storage();
    let src_audio = src_dir.path().join("audio");
    std::fs::create_dir_all(&src_audio).unwrap();
    let keep_name = format!("{}.wav", Uuid::new_v4());
    let new_name = format!("{}.mp3", Uuid::new_v4());
    std::fs::write(src_audio.join(&keep_name), vec![0x33u8; 96 * 1024]).unwrap();
    std::fs::write(src_audio.join(&new_name), vec![0x44u8; 96 * 1024]).unwrap();
    let mat_id = Uuid::new_v4();
    src_st
        .insert_material(&Material {
            id: mat_id,
            title: "Two-phase backup material".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(src_audio.join(&new_name).to_string_lossy().into_owned()),
            duration_ms: Some(1_000),
            created_at: 1_000,
            updated_at: 1_000,
        })
        .unwrap();
    let zip_path = src_dir.path().join("bundle.zip");
    src_st
        .export_user_data_zip(&zip_path, 1_700_000_000_000)
        .unwrap();

    // 2. Destination has `keep_name` already; prepare Phase 1 lock-free while checking staging isolation.
    let (dst_dir, dst_st) = open_storage();
    let dst_audio = dst_dir.path().join("audio");
    std::fs::create_dir_all(&dst_audio).unwrap();
    std::fs::write(dst_audio.join(&keep_name), b"LOCAL-KEEP").unwrap();

    // Mid-extraction cancel cleans staging dir and touches nothing in dst_audio.
    let cancel = AtomicBool::new(false);
    let cancel_err = prepare_backup_zip_import(
        &zip_path,
        dst_dir.path(),
        &ZipBackupLimits::default(),
        Some(&cancel),
        |p| {
            if p.bytes_done > 0 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .err()
    .expect("must cancel");
    assert!(matches!(cancel_err, StorageError::Cancelled));
    assert!(!dst_audio.join(&new_name).exists());
    let staging_leftovers: Vec<_> = std::fs::read_dir(&dst_audio)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".zip-import-"))
        .collect();
    assert!(staging_leftovers.is_empty());

    // Prepare without committing: new file lives ONLY inside staging dir; drop cleans it up.
    {
        let prepared = prepare_backup_zip_import(
            &zip_path,
            dst_dir.path(),
            &ZipBackupLimits::default(),
            None,
            |_| {},
        )
        .unwrap();
        assert_eq!(prepared.staged_audio_count(), 1);
        assert_eq!(prepared.skipped_existing_count(), 1);
        assert!(prepared.staging_dir().is_some_and(Path::is_dir));
        assert!(
            !dst_audio.join(&new_name).exists(),
            "Phase 1 must not place files into audio/ before Phase 2 commit"
        );
    }
    let staging_after_drop: Vec<_> = std::fs::read_dir(&dst_audio)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".zip-import-"))
        .collect();
    assert!(staging_after_drop.is_empty());

    // 3. Simulate a SQLite failure during Phase 2 commit: newly promoted audio MUST roll back!
    {
        let raw = Connection::open(dst_dir.path().join("user-data.db")).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER fail_mat_insert BEFORE INSERT ON materials
             BEGIN SELECT RAISE(ABORT, 'simulated db tx failure'); END;",
        )
        .unwrap();
    }
    let prepared_fail = prepare_backup_zip_import(
        &zip_path,
        dst_dir.path(),
        &ZipBackupLimits::default(),
        None,
        |_| {},
    )
    .unwrap();
    let commit_err = dst_st
        .commit_prepared_zip_import(prepared_fail)
        .unwrap_err();
    assert!(
        commit_err.to_string().contains("simulated db tx failure"),
        "unexpected error: {commit_err}"
    );
    assert!(
        !dst_audio.join(&new_name).exists(),
        "newly promoted audio must be rolled back when DB commit fails"
    );
    assert_eq!(
        std::fs::read(dst_audio.join(&keep_name)).unwrap(),
        b"LOCAL-KEEP",
        "pre-existing local audio must never be removed on rollback"
    );

    // 4. Remove trigger and commit cleanly: new audio promoted, existing kept, staging cleaned.
    {
        let raw = Connection::open(dst_dir.path().join("user-data.db")).unwrap();
        raw.execute_batch("DROP TRIGGER fail_mat_insert;").unwrap();
    }
    let prepared_ok = prepare_backup_zip_import(
        &zip_path,
        dst_dir.path(),
        &ZipBackupLimits::default(),
        None,
        |_| {},
    )
    .unwrap();
    let rep = dst_st.commit_prepared_zip_import(prepared_ok).unwrap();
    assert_eq!(rep.extracted_audio_files, 1);
    assert_eq!(rep.skipped_existing_audio_files, 1);
    assert!(dst_audio.join(&new_name).is_file());
    assert_eq!(
        std::fs::read(dst_audio.join(&keep_name)).unwrap(),
        b"LOCAL-KEEP"
    );
    assert!(dst_st.get_material(mat_id).unwrap().is_some());
}
