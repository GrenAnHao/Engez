use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use uuid::Uuid;

pub const APP_DIR_NAME: &str = "english-studio";
pub const DB_FILE_NAME: &str = "english-studio.db";
pub const AUDIO_DIR_NAME: &str = "audio";
pub const TTS_CACHE_DIR_NAME: &str = "tts_cache";
pub const DICT_DIR_NAME: &str = "dict";
pub const ECDICT_DB_FILE_NAME: &str = "ecdict.sqlite";
pub const CONFIG_FILE_NAME: &str = "config.toml";

static DATA_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Overrides the application data directory for this process (used by `--data-dir`).
pub fn set_data_dir_override(path: PathBuf) {
    let _ = DATA_DIR_OVERRIDE.set(path);
}

/// Filesystem paths under the application data directory.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub audio_dir: PathBuf,
    pub tts_cache_dir: PathBuf,
    pub dict_dir: PathBuf,
    pub config_path: PathBuf,
}

impl AppPaths {
    pub fn from_root(data_dir: PathBuf) -> Self {
        let db_path = data_dir.join(DB_FILE_NAME);
        let audio_dir = data_dir.join(AUDIO_DIR_NAME);
        let tts_cache_dir = audio_dir.join(TTS_CACHE_DIR_NAME);
        let dict_dir = data_dir.join(DICT_DIR_NAME);
        let config_path = data_dir.join(CONFIG_FILE_NAME);
        Self {
            data_dir,
            db_path,
            audio_dir,
            tts_cache_dir,
            dict_dir,
            config_path,
        }
    }

    pub fn default_ecdict_path(&self) -> PathBuf {
        self.dict_dir.join(ECDICT_DB_FILE_NAME)
    }

    /// Resolves `<data_local_dir>/english-studio/` (or `--data-dir`) so runtime data never scatters into CWD.
    pub fn default_app_dirs() -> Self {
        if let Some(root) = DATA_DIR_OVERRIDE.get() {
            return Self::from_root(root.clone());
        }
        let base = dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .unwrap_or_else(std::env::temp_dir);
        Self::from_root(base.join(APP_DIR_NAME))
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.audio_dir)?;
        std::fs::create_dir_all(&self.tts_cache_dir)?;
        std::fs::create_dir_all(&self.dict_dir)?;
        Ok(())
    }

    /// Copies an external audio file into `<audio_dir>/<uuid>.<ext>` and returns the destination path.
    pub fn copy_audio_into_app_dir(&self, src: &Path) -> io::Result<PathBuf> {
        self.ensure_dirs()?;
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "wav".to_owned());
        let dest = self.audio_dir.join(format!("{}.{ext}", Uuid::new_v4()));
        std::fs::copy(src, &dest)?;
        Ok(dest)
    }

    /// Allocates a unique WAV recording path under `<audio_dir>/<uuid>.wav`.
    pub fn next_recording_path(&self) -> PathBuf {
        self.audio_dir.join(format!("{}.wav", Uuid::new_v4()))
    }
}

/// Parses a standard RIFF/WAVE file header to compute duration in milliseconds.
/// Returns `None` on missing, truncated, or non-WAV files without panicking.
pub fn wav_duration_ms(path: &Path) -> Option<i64> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }

    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u64> = None;
    let mut chunk_hdr = [0u8; 8];

    loop {
        if file.read_exact(&mut chunk_hdr).is_err() {
            break;
        }
        let id = &chunk_hdr[0..4];
        let size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let padded_skip = u64::from(size) + u64::from(size % 2);

        if id == b"fmt " && size >= 16 {
            let mut fmt_buf = [0u8; 16];
            file.read_exact(&mut fmt_buf).ok()?;
            byte_rate = Some(u32::from_le_bytes([
                fmt_buf[8],
                fmt_buf[9],
                fmt_buf[10],
                fmt_buf[11],
            ]));
            let rem = padded_skip.saturating_sub(16);
            if rem > 0 {
                file.seek(SeekFrom::Current(rem as i64)).ok()?;
            }
        } else if id == b"data" {
            data_size = Some(u64::from(size));
            if padded_skip > 0 {
                let _ = file.seek(SeekFrom::Current(padded_skip as i64));
            }
        } else if padded_skip > 0 {
            file.seek(SeekFrom::Current(padded_skip as i64)).ok()?;
        }

        if let (Some(br), Some(ds)) = (byte_rate, data_size)
            && br > 0
        {
            return Some(((ds.saturating_mul(1000)) / u64::from(br)) as i64);
        }
    }

    let (br, ds) = (byte_rate?, data_size?);
    (br > 0).then(|| ((ds.saturating_mul(1000)) / u64::from(br)) as i64)
}
