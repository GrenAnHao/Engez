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
                let name = archive.by_index(i).ok()?.name().to_owned();
                if is_safe_mp3_name(&name) {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();

        let marker_path = target_dir.join(MANIFEST_MARKER_FILE);
        if marker_path.is_file()
            && std::fs::read_to_string(&marker_path)
                .map(|s| s.trim() == marker)
                .unwrap_or(false)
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
        let mut extracted_files = 0;
        for name in &mp3_names {
            let mut entry = archive.by_name(name).map_err(|e| {
                AudioError::RecorderFailed(format!("failed to read {name} from archive: {e}"))
            })?;
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf)?;
            if buf.is_empty() {
                continue;
            }
            let dst = target_dir.join(name);
            let tmp = target_dir.join(format!("{name}.tmp"));
            std::fs::write(&tmp, &buf)?;
            std::fs::rename(&tmp, &dst)?;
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
    !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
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

        // Removing a single file triggers clean re-extraction.
        std::fs::remove_file(&th).unwrap();
        let third = PhonemeAudioStore::ensure_extracted(dir.path()).unwrap();
        assert!(!third.skipped_up_to_date);
        assert_eq!(third.extracted_files, 48);
        assert!(th.is_file());
    }
}
