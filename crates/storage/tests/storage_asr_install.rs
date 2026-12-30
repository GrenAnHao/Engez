use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use english_storage::{
    AsrBundleFormat, AsrBundleLimits, GGML_FILE_MAGIC, StorageError, WHISPER_MODEL_FILENAME,
    WHISPER_SMALL_EN_FILENAME, WHISPER_TINY_EN_FILENAME, commit_prepared_whisper_bin,
    install_verified_whisper_model, prepare_whisper_bundle_from_archive,
};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;

fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut zw = zip::ZipWriter::new(f);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(bytes).unwrap();
    }
    zw.finish().unwrap();
}

fn has_staging_left(asr_root: &Path) -> bool {
    std::fs::read_dir(asr_root)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with(".asr-staging-"))
        })
        .unwrap_or(false)
}

#[test]
fn zip_bundle_whitelist_nested_prefix_and_atomic_second_install() {
    let dir = tempdir().unwrap();
    let asr_root = dir.path().join("assets/asr");
    let zip1 = dir.path().join("pack1.zip");
    write_zip(
        &zip1,
        &[
            ("Release/whisper-cli.exe", b"EXE-V1"),
            ("Release/ggml.dll", b"DLL-A-V1"),
            ("Release/whisper.dll", b"DLL-B-V1"),
            ("Release/bench.exe", b"BENCH-MUST-SKIP"),
            ("Release/test-vad.exe", b"TEST-MUST-SKIP"),
            ("Release/README.md", b"DOC-SKIP"),
        ],
    );
    let raw1 = std::fs::read(&zip1).unwrap();
    let limits = AsrBundleLimits::default();

    let mut prep = prepare_whisper_bundle_from_archive(
        &zip1,
        &asr_root,
        AsrBundleFormat::Zip,
        Some(&sha256_hex(&raw1)),
        Some(raw1.len() as u64),
        &limits,
        None,
    )
    .unwrap();
    // Old bin untouched during prepare.
    assert!(!asr_root.join("bin").exists());
    let exe = commit_prepared_whisper_bin(&asr_root, &mut prep).unwrap();
    assert_eq!(exe, asr_root.join("bin/whisper-cli.exe"));
    assert_eq!(std::fs::read(&exe).unwrap(), b"EXE-V1");
    assert!(asr_root.join("bin/ggml.dll").is_file());
    assert!(asr_root.join("bin/whisper.dll").is_file());
    assert!(
        !asr_root.join("bin/bench.exe").exists(),
        "non-whitelisted exe skipped"
    );
    assert!(!asr_root.join("bin/README.md").exists(), "docs skipped");
    assert!(!has_staging_left(&asr_root));
    assert!(!asr_root.join(".bin.prev-test").exists());
    assert_eq!(
        std::fs::read_dir(&asr_root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".prev-"))
            .count(),
        0
    );

    // Second install replaces old bin directory cleanly.
    let zip2 = dir.path().join("pack2.zip");
    write_zip(
        &zip2,
        &[("whisper-cli.exe", b"EXE-V2"), ("ggml.dll", b"DLL-V2")],
    );
    let mut prep2 = prepare_whisper_bundle_from_archive(
        &zip2,
        &asr_root,
        AsrBundleFormat::Zip,
        None,
        None,
        &limits,
        None,
    )
    .unwrap();
    let exe2 = commit_prepared_whisper_bin(&asr_root, &mut prep2).unwrap();
    assert_eq!(std::fs::read(&exe2).unwrap(), b"EXE-V2");
    assert_eq!(
        std::fs::read(asr_root.join("bin/ggml.dll")).unwrap(),
        b"DLL-V2"
    );
    assert!(
        !asr_root.join("bin/whisper.dll").exists(),
        "old DLL directory swapped out cleanly"
    );
    assert_eq!(
        std::fs::read_dir(&asr_root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".prev-"))
            .count(),
        0
    );
}

#[test]
fn bad_hash_size_zipslip_missing_exe_and_cancel_leave_old_bin_untouched() {
    let dir = tempdir().unwrap();
    let asr_root = dir.path().join("assets/asr");
    let limits = AsrBundleLimits::default();

    let good = dir.path().join("good.zip");
    write_zip(
        &good,
        &[
            ("Release/whisper-cli.exe", b"OLD-WORKING-EXE"),
            ("Release/a.dll", b"OLD-DLL"),
        ],
    );
    let raw = std::fs::read(&good).unwrap();
    let mut prep = prepare_whisper_bundle_from_archive(
        &good,
        &asr_root,
        AsrBundleFormat::Zip,
        None,
        None,
        &limits,
        None,
    )
    .unwrap();
    commit_prepared_whisper_bin(&asr_root, &mut prep).unwrap();
    assert!(asr_root.join("bin/whisper-cli.exe").is_file());

    // 1) Hash mismatch
    let bad = dir.path().join("bad.zip");
    write_zip(
        &bad,
        &[("whisper-cli.exe", b"NEW-EXE"), ("a.dll", b"NEW-DLL")],
    );
    assert!(matches!(
        prepare_whisper_bundle_from_archive(
            &bad,
            &asr_root,
            AsrBundleFormat::Zip,
            Some(&sha256_hex(&raw)),
            None,
            &limits,
            None
        ),
        Err(StorageError::InvalidAsrBundle(_))
    ));
    assert_eq!(
        std::fs::read(asr_root.join("bin/whisper-cli.exe")).unwrap(),
        b"OLD-WORKING-EXE"
    );
    assert!(!has_staging_left(&asr_root));

    // 2) Byte mismatch
    assert!(
        prepare_whisper_bundle_from_archive(
            &bad,
            &asr_root,
            AsrBundleFormat::Zip,
            None,
            Some(10_000),
            &limits,
            None
        )
        .is_err()
    );
    assert!(!has_staging_left(&asr_root));

    // 3) Zip-slip entry
    let slip = dir.path().join("slip.zip");
    write_zip(
        &slip,
        &[("whisper-cli.exe", b"NEW"), ("../escape.dll", b"BAD")],
    );
    assert!(matches!(
        prepare_whisper_bundle_from_archive(
            &slip,
            &asr_root,
            AsrBundleFormat::Zip,
            None,
            None,
            &limits,
            None
        ),
        Err(StorageError::InvalidAsrBundle(_))
    ));
    assert!(
        !dir.path().join("escape.dll").exists(),
        "zip-slip file never written"
    );
    assert_eq!(
        std::fs::read(asr_root.join("bin/whisper-cli.exe")).unwrap(),
        b"OLD-WORKING-EXE"
    );
    assert!(!has_staging_left(&asr_root));

    // 4) Missing whisper-cli exe (only DLLs)
    let noexe = dir.path().join("noexe.zip");
    write_zip(&noexe, &[("ggml.dll", b"DLL-ONLY")]);
    assert!(
        prepare_whisper_bundle_from_archive(
            &noexe,
            &asr_root,
            AsrBundleFormat::Zip,
            None,
            None,
            &limits,
            None
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(asr_root.join("bin/whisper-cli.exe")).unwrap(),
        b"OLD-WORKING-EXE"
    );
    assert!(!has_staging_left(&asr_root));

    // 5) Cancel flag set -> typed Cancelled error
    let flag = Arc::new(AtomicBool::new(true));
    assert!(matches!(
        prepare_whisper_bundle_from_archive(
            &bad,
            &asr_root,
            AsrBundleFormat::Zip,
            None,
            None,
            &limits,
            Some(flag)
        ),
        Err(StorageError::Cancelled)
    ));
    assert_eq!(
        std::fs::read(asr_root.join("bin/whisper-cli.exe")).unwrap(),
        b"OLD-WORKING-EXE"
    );
}

#[cfg(unix)]
#[test]
fn read_only_root_commit_failure_keeps_old_bin_directory_intact() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let asr_root = dir.path().join("assets/asr");
    let limits = AsrBundleLimits::default();
    let good = dir.path().join("g.zip");
    write_zip(
        &good,
        &[("whisper-cli.exe", b"OLD-EXE"), ("a.dll", b"OLD-A")],
    );
    let mut p1 = prepare_whisper_bundle_from_archive(
        &good,
        &asr_root,
        AsrBundleFormat::Zip,
        None,
        None,
        &limits,
        None,
    )
    .unwrap();
    commit_prepared_whisper_bin(&asr_root, &mut p1).unwrap();

    let next = dir.path().join("n.zip");
    write_zip(
        &next,
        &[("whisper-cli.exe", b"NEW-EXE"), ("b.dll", b"NEW-B")],
    );
    let mut p2 = prepare_whisper_bundle_from_archive(
        &next,
        &asr_root,
        AsrBundleFormat::Zip,
        None,
        None,
        &limits,
        None,
    )
    .unwrap();

    let mut perms = std::fs::metadata(&asr_root).unwrap().permissions();
    perms.set_mode(0o555);
    std::fs::set_permissions(&asr_root, perms).unwrap();

    let res = commit_prepared_whisper_bin(&asr_root, &mut p2);

    let mut restore = std::fs::metadata(&asr_root).unwrap().permissions();
    restore.set_mode(0o755);
    std::fs::set_permissions(&asr_root, restore).unwrap();

    assert!(res.is_err());
    assert_eq!(
        std::fs::read(asr_root.join("bin/whisper-cli.exe")).unwrap(),
        b"OLD-EXE"
    );
    assert_eq!(std::fs::read(asr_root.join("bin/a.dll")).unwrap(), b"OLD-A");
    assert!(asr_root.join("bin/a.dll").exists() && !asr_root.join("bin/b.dll").exists());
    drop(p2);
    assert!(!has_staging_left(&asr_root));
}

#[test]
fn model_magic_sha_size_and_atomic_rollback_preserve_old_model() {
    let dir = tempdir().unwrap();
    let asr_root = dir.path().join("assets/asr");
    let limits = AsrBundleLimits::default();

    let m1_bytes: Vec<u8> = [
        GGML_FILE_MAGIC.as_slice(),
        b"MODEL-ONE-PAYLOAD-0123456789".as_slice(),
    ]
    .concat();
    let m1 = dir.path().join("dl1.bin");
    std::fs::write(&m1, &m1_bytes).unwrap();

    let p1 = install_verified_whisper_model(
        &m1,
        &asr_root,
        "ggml-base.en.bin",
        Some(&sha256_hex(&m1_bytes)),
        Some(m1_bytes.len() as u64),
        &limits,
        None,
    )
    .unwrap();
    assert_eq!(std::fs::read(&p1).unwrap(), m1_bytes);

    // Bad magic HTML payload even with matching sha of that payload -> rejected, old intact.
    let html = dir.path().join("html.bin");
    let html_bytes = b"<html><body>Not Found ggml</body></html>".to_vec();
    std::fs::write(&html, &html_bytes).unwrap();
    assert!(
        install_verified_whisper_model(
            &html,
            &asr_root,
            "ggml-base.en.bin",
            Some(&sha256_hex(&html_bytes)),
            None,
            &limits,
            None
        )
        .is_err()
    );
    assert_eq!(std::fs::read(&p1).unwrap(), m1_bytes);

    // Wrong SHA -> old intact.
    let wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    assert!(
        install_verified_whisper_model(
            &m1,
            &asr_root,
            "ggml-base.en.bin",
            Some(wrong_sha),
            None,
            &limits,
            None
        )
        .is_err()
    );

    // Wrong byte count -> old intact.
    assert!(
        install_verified_whisper_model(
            &m1,
            &asr_root,
            "ggml-base.en.bin",
            None,
            Some(999_999),
            &limits,
            None
        )
        .is_err()
    );

    // Valid second model replaces atomically.
    let m2_bytes: Vec<u8> = [
        GGML_FILE_MAGIC.as_slice(),
        b"MODEL-TWO-NEW-PAYLOAD-ABCDEF".as_slice(),
    ]
    .concat();
    let m2 = dir.path().join("dl2.bin");
    std::fs::write(&m2, &m2_bytes).unwrap();
    let p2 = install_verified_whisper_model(
        &m2,
        &asr_root,
        "ggml-base.en.bin",
        Some(&sha256_hex(&m2_bytes)),
        Some(m2_bytes.len() as u64),
        &limits,
        None,
    )
    .unwrap();
    assert_eq!(p1, p2);
    assert_eq!(std::fs::read(&p2).unwrap(), m2_bytes);

    // No leftover .tmp or .prev files in models/.
    let leftovers: Vec<_> = std::fs::read_dir(asr_root.join("models"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.ends_with(".tmp") || n.starts_with('.')
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temp or hidden model artifacts left: {leftovers:?}"
    );
}

#[cfg(unix)]
#[test]
fn real_tar_gz_bundle_extracts_cli_with_exec_permissions_and_shared_libs() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let src_parent = dir.path().join("build");
    let pkg_dir = src_parent.join("whisper-bin-test");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(pkg_dir.join("whisper-cli"), b"#!/bin/sh\necho fake-cli\n").unwrap();
    std::fs::set_permissions(
        pkg_dir.join("whisper-cli"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(pkg_dir.join("libggml.so.0.18.1"), b"ELF-FAKE-LIB").unwrap();
    std::fs::write(pkg_dir.join("libwhisper.so.1"), b"ELF-FAKE-WHISPER").unwrap();
    std::fs::write(pkg_dir.join("README.md"), b"doc").unwrap();

    let tgz = dir.path().join("pack.tar.gz");
    let st = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&tgz)
        .arg("-C")
        .arg(&src_parent)
        .arg("whisper-bin-test")
        .status()
        .unwrap();
    assert!(st.success());

    let asr_root = dir.path().join("assets/asr");
    let limits = AsrBundleLimits::default();
    let sz = std::fs::metadata(&tgz).unwrap().len();
    let sha = sha256_hex(&std::fs::read(&tgz).unwrap());
    let mut prep = prepare_whisper_bundle_from_archive(
        &tgz,
        &asr_root,
        AsrBundleFormat::TarGz,
        Some(&sha),
        Some(sz),
        &limits,
        None,
    )
    .unwrap();
    assert_eq!(prep.exe_file_name, "whisper-cli");
    let installed = commit_prepared_whisper_bin(&asr_root, &mut prep).unwrap();
    assert_eq!(installed, asr_root.join("bin/whisper-cli"));
    let mode = std::fs::metadata(&installed).unwrap().permissions().mode();
    assert_ne!(
        mode & 0o111,
        0,
        "installed Linux CLI has executable permissions"
    );
    assert!(asr_root.join("bin/libggml.so.0.18.1").is_file());
    assert!(asr_root.join("bin/libwhisper.so.1").is_file());
    // Convenience soname symlinks were created without breaking regular files.
    assert!(std::fs::symlink_metadata(asr_root.join("bin/libggml.so")).is_ok());
    assert!(!asr_root.join("bin/README.md").exists());
    assert!(!has_staging_left(&asr_root));
}

#[test]
fn tier_model_filenames_coexist_and_failed_install_preserves_previous() {
    let dir = tempdir().unwrap();
    let asr_root = dir.path().join("assets/asr");
    let limits = AsrBundleLimits::default();

    let make_model = |tag: &str| {
        let mut bytes = GGML_FILE_MAGIC.to_vec();
        bytes.extend_from_slice(tag.as_bytes());
        bytes.resize(128, b'M');
        bytes
    };

    let base_bytes = make_model("BASE-MODEL");
    let tiny_bytes = make_model("TINY-MODEL");
    let small_bytes = make_model("SMALL-MODEL");

    let dl_base = dir.path().join("dl-base.bin");
    let dl_tiny = dir.path().join("dl-tiny.bin");
    let dl_small = dir.path().join("dl-small.bin");
    std::fs::write(&dl_base, &base_bytes).unwrap();
    std::fs::write(&dl_tiny, &tiny_bytes).unwrap();
    std::fs::write(&dl_small, &small_bytes).unwrap();

    // Install base, then tiny, then small: all three coexist without removing earlier tiers.
    let p_base = install_verified_whisper_model(
        &dl_base,
        &asr_root,
        WHISPER_MODEL_FILENAME,
        Some(&sha256_hex(&base_bytes)),
        Some(base_bytes.len() as u64),
        &limits,
        None,
    )
    .unwrap();
    let p_tiny = install_verified_whisper_model(
        &dl_tiny,
        &asr_root,
        WHISPER_TINY_EN_FILENAME,
        Some(&sha256_hex(&tiny_bytes)),
        Some(tiny_bytes.len() as u64),
        &limits,
        None,
    )
    .unwrap();
    let p_small = install_verified_whisper_model(
        &dl_small,
        &asr_root,
        WHISPER_SMALL_EN_FILENAME,
        Some(&sha256_hex(&small_bytes)),
        Some(small_bytes.len() as u64),
        &limits,
        None,
    )
    .unwrap();

    assert_eq!(std::fs::read(&p_base).unwrap(), base_bytes);
    assert_eq!(std::fs::read(&p_tiny).unwrap(), tiny_bytes);
    assert_eq!(std::fs::read(&p_small).unwrap(), small_bytes);

    // Bad hash / bad bytes / bad magic / preset cancel on small leave small & base intact.
    assert!(
        install_verified_whisper_model(
            &dl_small,
            &asr_root,
            WHISPER_SMALL_EN_FILENAME,
            Some(&"0".repeat(64)),
            Some(small_bytes.len() as u64),
            &limits,
            None,
        )
        .is_err()
    );
    assert!(
        install_verified_whisper_model(
            &dl_small,
            &asr_root,
            WHISPER_SMALL_EN_FILENAME,
            Some(&sha256_hex(&small_bytes)),
            Some(9999),
            &limits,
            None,
        )
        .is_err()
    );
    let html_bad = dir.path().join("html.bin");
    std::fs::write(&html_bad, b"<html>404 not found</html>").unwrap();
    assert!(
        install_verified_whisper_model(
            &html_bad,
            &asr_root,
            WHISPER_SMALL_EN_FILENAME,
            Some(&sha256_hex(b"<html>404 not found</html>")),
            Some(b"<html>404 not found</html>".len() as u64),
            &limits,
            None,
        )
        .is_err()
    );
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(matches!(
        install_verified_whisper_model(
            &dl_small,
            &asr_root,
            WHISPER_SMALL_EN_FILENAME,
            None,
            None,
            &limits,
            Some(cancelled),
        ),
        Err(StorageError::Cancelled)
    ));

    assert_eq!(std::fs::read(&p_base).unwrap(), base_bytes);
    assert_eq!(std::fs::read(&p_tiny).unwrap(), tiny_bytes);
    assert_eq!(std::fs::read(&p_small).unwrap(), small_bytes);
    let leftover_tmp: Vec<_> = std::fs::read_dir(asr_root.join("models"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftover_tmp.is_empty());
}

#[cfg(unix)]
#[test]
fn probe_whisper_cli_candidates_handles_symlink_exitcode_timeout_and_permissions() {
    use english_storage::probe_whisper_cli_candidates;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let dir = tempdir().unwrap();
    let cellar = dir.path().join("Cellar/whisper-cpp/1.9.2/bin");
    let brew_bin = dir.path().join("homebrew/bin");
    std::fs::create_dir_all(&cellar).unwrap();
    std::fs::create_dir_all(&brew_bin).unwrap();

    // 1. Non-executable file (0o644)
    let non_exec = brew_bin.join("non-exec-cli");
    std::fs::write(&non_exec, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

    // 2. Non-zero exit script
    let failing = brew_bin.join("failing-cli");
    std::fs::write(&failing, b"#!/bin/sh\nexit 2\n").unwrap();
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 3. Hanging script (exceeds 200ms probe timeout)
    let hanging = brew_bin.join("hanging-cli");
    std::fs::write(&hanging, b"#!/bin/sh\nsleep 30\n").unwrap();
    std::fs::set_permissions(&hanging, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 4. Good script behind a Homebrew-style symlink
    let real_good = cellar.join("whisper-cli");
    std::fs::write(&real_good, b"#!/bin/sh\necho usage\nexit 0\n").unwrap();
    std::fs::set_permissions(&real_good, std::fs::Permissions::from_mode(0o755)).unwrap();
    let good_symlink = brew_bin.join("whisper-cli");
    std::os::unix::fs::symlink(&real_good, &good_symlink).unwrap();

    // 5. Second good candidate to verify first-hit priority
    let second_good = brew_bin.join("whisper-cli-2");
    std::fs::write(&second_good, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&second_good, std::fs::Permissions::from_mode(0o755)).unwrap();

    let missing = brew_bin.join("does-not-exist");
    let start = Instant::now();
    let (hit, diag) = probe_whisper_cli_candidates(
        &[
            missing,
            non_exec,
            failing,
            hanging.clone(),
            good_symlink.clone(),
            second_good,
        ],
        Duration::from_millis(200),
        None,
    );
    let elapsed = start.elapsed();

    // Must return the stable symlink candidate path (NOT resolved Cellar path) and finish quickly.
    assert_eq!(hit, Some(good_symlink));
    assert!(
        elapsed < Duration::from_secs(5),
        "timeout must kill hanging child promptly, took {elapsed:?}"
    );
    assert!(diag.iter().any(|d| d.contains("缺少可执行权限")));
    assert!(diag.iter().any(|d| d.contains("非零")));
    assert!(diag.iter().any(|d| d.contains("超时")));

    // Cancel flag immediately aborts without hitting subsequent candidates.
    let cancel = AtomicBool::new(true);
    let (hit_cancel, diag_cancel) =
        probe_whisper_cli_candidates(&[hanging], Duration::from_secs(5), Some(&cancel));
    assert_eq!(hit_cancel, None);
    assert!(diag_cancel.iter().any(|d| d.contains("取消")));
}
