use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const DEFAULT_TTS_MODEL: &str = "tts-1";
pub const DEFAULT_TTS_VOICE: &str = "alloy";

/// Returns a deterministic SHA-256 hex cache key for normalized synthesis inputs.
pub fn tts_cache_key(mode: &str, voice: &str, rate: f64, text: &str) -> String {
    let norm_mode = mode.trim().to_ascii_lowercase();
    let norm_voice = voice.trim().to_ascii_lowercase();
    let norm_rate = if rate.is_finite() && rate > 0.0 {
        format!("{:.2}", rate.clamp(0.5, 1.5))
    } else {
        "1.00".to_owned()
    };
    let norm_text = text.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut hasher = Sha256::new();
    hasher.update(norm_mode.as_bytes());
    hasher.update(b"\0");
    hasher.update(norm_voice.as_bytes());
    hasher.update(b"\0");
    hasher.update(norm_rate.as_bytes());
    hasher.update(b"\0");
    hasher.update(norm_text.as_bytes());

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn tts_cache_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_dir.join(format!("{key}.mp3"))
}

#[cfg(feature = "edge-tts")]
pub async fn synthesize_edge_placeholder(
    _text: &str,
    _voice: Option<&str>,
    _rate: f64,
) -> crate::error::Result<Vec<u8>> {
    Err(crate::error::AiError::FeatureDisabled(
        "edge-tts online bridge is not configured; switch to local or openai TTS".to_owned(),
    ))
}
