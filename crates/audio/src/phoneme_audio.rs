use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use zip::ZipArchive;

use crate::{AudioError, Result};

/// Embedded archive containing 48 CC-licensed human isolated phoneme MP3 clips + `manifest.json`.
pub const PHONEME_AUDIO_ZIP: &[u8] = include_bytes!("../../../assets/phonetics/phoneme_audio.zip");

const MANIFEST_MARKER_FILE: &str = ".manifest_marker";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionReport {
    pub target_dir: PathBuf,
    pub total_files: usize,
    pub extracted_files: usize,
    pub skipped_up_to_date: bool,
}

/// Manages lazy, idempotent extraction of bundled human phoneme MP3 clips to disk.
pub struct PhonemeAudioStore;

impl PhonemeAudioStore {
    pub fn clip_path(target_dir: &Path, phoneme_id: &str) -> PathBuf {
        let sanitized: String = phoneme_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        target_dir.join(format!("{sanitized}.mp3"))
    }

    /// Ensures all bundled MP3 clips exist under `target_dir`.
    /// Skips disk rewrites when `.manifest_marker` matches and every MP3 file is present and non-empty.
    pub fn ensure_extracted(target_dir: &Path) -> Result<ExtractionReport> {
        let mut archive = ZipArchive::new(Cursor::new(PHONEME_AUDIO_ZIP))
            .map_err(|e| AudioError::RecorderFailed(format!("invalid phoneme archive: {e}")))?;

        let marker = {
            let mut mf = archive.by_name("manifest.json").map_err(|e| {
                AudioError::RecorderFailed(format!("phoneme manifest missing: {e}"))
            })?;
            let mut text = String::new();
            mf.read_to_string(&mut text)?;
            extract_manifest_marker(&text)
                .unwrap_or_else(|| format!("len:{}", PHONEME_AUDIO_ZIP.len()))
        };

        let mp3_names: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                let name = archive.by_index(i).ok()?.name().ok()?.into_owned();
                if is_safe_mp3_name(&name) {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();

        let marker_path = target_dir.join(MANIFEST_MARKER_FILE);
        let marker_matches = marker_path.is_file()
            && std::fs::read_to_string(&marker_path)
                .map(|s| s.trim() == marker)
                .unwrap_or(false);
        if marker_matches
            && mp3_names.iter().all(|name| {
                target_dir
                    .join(name)
                    .metadata()
                    .map(|m| m.is_file() && m.len() > 0)
                    .unwrap_or(false)
            })
        {
            return Ok(ExtractionReport {
                target_dir: target_dir.to_path_buf(),
                total_files: mp3_names.len(),
                extracted_files: 0,
                skipped_up_to_date: true,
            });
        }

        std::fs::create_dir_all(target_dir)?;
        static TMP_FILE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut extracted_files = 0;
        for name in &mp3_names {
            let dst = target_dir.join(name);
            if marker_matches
                && let Ok(m) = dst.metadata()
                && m.is_file()
                && m.len() > 0
            {
                // Marker already matches this archive: only repair missing/zero-byte clips
                // and keep intact ones untouched. A changed marker (bundle upgrade) refreshes
                // every clip below so updated recordings are never skipped as stale files.
                continue;
            }
            let mut entry = archive.by_name(name).map_err(|e| {
                AudioError::RecorderFailed(format!("failed to read {name} from archive: {e}"))
            })?;
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf)?;
            if buf.is_empty() {
                continue;
            }
            let seq = TMP_FILE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = target_dir.join(format!(".{name}.{}-{seq}.tmp", std::process::id()));
            if let Err(e) = std::fs::write(&tmp, &buf) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
            if let Err(rename_err) = std::fs::rename(&tmp, &dst) {
                // Windows `rename` does not overwrite an existing target. `tmp` is already
                // fully written before touching `dst`, so only remove a stale target after
                // the replacement is on disk; clean `tmp` on failure for a clean next retry.
                let replaced = dst.exists()
                    && std::fs::remove_file(&dst).is_ok()
                    && std::fs::rename(&tmp, &dst).is_ok();
                if !replaced {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(rename_err.into());
                }
            }
            extracted_files += 1;
        }
        std::fs::write(&marker_path, &marker)?;

        Ok(ExtractionReport {
            target_dir: target_dir.to_path_buf(),
            total_files: mp3_names.len(),
            extracted_files,
            skipped_up_to_date: false,
        })
    }
}

fn is_safe_mp3_name(name: &str) -> bool {
    if !name.ends_with(".mp3") || name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }
    let stem = name.trim_end_matches(".mp3");
    !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn extract_manifest_marker(manifest_json: &str) -> Option<String> {
    let key = "\"sha256\"";
    let idx = manifest_json.find(key)?;
    let rest = &manifest_json[idx + key.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end_quote = after_quote.find('"')?;
    let hash = &after_quote[..end_quote];
    (!hash.is_empty()).then(|| format!("v1:{hash}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_all_48_mp3_clips_and_skips_when_up_to_date() {
        let dir = tempdir().unwrap();
        let first = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert_eq!(first.total_files, 48);
        assert_eq!(first.extracted_files, 48);
        assert!(!first.skipped_up_to_date);

        let th = PhonemeAudioStore::clip_path(dir.path(), "th");
        assert!(th.is_file());
        assert!(std::fs::metadata(&th).unwrap().len() > 500);

        let second = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert_eq!(second.total_files, 48);
        assert_eq!(second.extracted_files, 0);
        assert!(second.skipped_up_to_date);

        // Removing a single file triggers targeted repair of only that missing clip.
        std::fs::remove_file(&th).unwrap();
        let third = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert!(!third.skipped_up_to_date);
        assert_eq!(third.extracted_files, 1);
        assert!(th.is_file());
        assert_no_tmp_files(dir.path());
    }

    #[test]
    fn repairs_missing_and_zero_byte_clips_without_rewriting_intact_ones() {
        let dir = tempdir().unwrap();
        let first = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert_eq!(first.extracted_files, 48);
        assert!(!first.skipped_up_to_date);

        let mut mp3_paths: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "mp3"))
            .collect();
        mp3_paths.sort();
        assert_eq!(mp3_paths.len(), 48);

        // Delete 2 clips, zero-fill 1 clip, leave the other 45 untouched.
        let deleted = [&mp3_paths[0], &mp3_paths[1]];
        let zeroed = &mp3_paths[2];
        for p in deleted {
            std::fs::remove_file(p).unwrap();
        }
        std::fs::write(zeroed, b"").unwrap();

        let intact_snapshot: Vec<(PathBuf, u64, std::time::SystemTime, Vec<u8>)> = mp3_paths[3..]
            .iter()
            .map(|p| {
                let meta = std::fs::metadata(p).unwrap();
                (
                    p.clone(),
                    meta.len(),
                    meta.modified().unwrap(),
                    std::fs::read(p).unwrap(),
                )
            })
            .collect();

        let report = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert!(!report.skipped_up_to_date);
        assert_eq!(report.total_files, 48);
        assert_eq!(report.extracted_files, 3);
        assert_no_tmp_files(dir.path());

        // Compare repaired files byte-for-byte with a fresh reference extraction.
        let ref_dir = tempdir().unwrap();
        PhonemeAudioStore::ensure_extracted(ref_dir.path()).unwrap();
        for p in mp3_paths.iter().take(3) {
            let name = p.file_name().unwrap();
            let expected = std::fs::read(ref_dir.path().join(name)).unwrap();
            assert!(!expected.is_empty());
            assert_eq!(std::fs::read(p).unwrap(), expected);
        }

        // The 45 intact files must not have been rewritten or touched.
        for (p, len, mtime, bytes) in &intact_snapshot {
            let meta = std::fs::metadata(p).unwrap();
            assert_eq!(meta.len(), *len);
            assert_eq!(meta.modified().unwrap(), *mtime);
            assert_eq!(&std::fs::read(p).unwrap(), bytes);
        }

        let again = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert!(again.skipped_up_to_date);
        assert_eq!(again.extracted_files, 0);
        assert_no_tmp_files(dir.path());
    }

    #[test]
    fn marker_change_refreshes_stale_nonempty_clips_and_recovers_on_retry() {
        let dir = tempdir().unwrap();
        PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();

        // Simulate stale non-empty clips from an older bundle (marker differs, files non-empty).
        let mut mp3_paths: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "mp3"))
            .collect();
        mp3_paths.sort();
        std::fs::write(&mp3_paths[0], b"stale-nonempty-0").unwrap();
        std::fs::write(&mp3_paths[1], b"stale-nonempty-1").unwrap();
        std::fs::write(dir.path().join(MANIFEST_MARKER_FILE), "stale-marker").unwrap();

        let refreshed = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert!(!refreshed.skipped_up_to_date);
        assert_eq!(refreshed.extracted_files, 48);
        assert_no_tmp_files(dir.path());

        let ref_dir = tempdir().unwrap();
        PhonemeAudioStore::ensure_extracted(ref_dir.path()).unwrap();
        for p in [&mp3_paths[0], &mp3_paths[1]] {
            let name = p.file_name().unwrap();
            assert_eq!(
                std::fs::read(p).unwrap(),
                std::fs::read(ref_dir.path().join(name)).unwrap()
            );
        }
    }

    fn assert_no_tmp_files(dir: &Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(
                !name.ends_with(".tmp") && !name.contains(".tmp."),
                "leftover temp file: {name}"
            );
        }
    }
}
