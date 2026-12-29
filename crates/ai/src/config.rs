use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml::Value;

use crate::error::{AiError, Result};

pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/v1";
pub const DEFAULT_CHAT_PATH: &str = "/chat/completions";
pub const DEFAULT_MODEL: &str = "deepseek-chat";
pub const DEFAULT_WHISPER_MODEL: &str = "whisper-1";
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_WHISPER_TIMEOUT_SECS: u64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub chat_path: &'static str,
    pub model: &'static str,
    pub default_api_key_placeholder: Option<&'static str>,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "deepseek-chat",
        label: "DeepSeek（默认）",
        base_url: "https://api.deepseek.com/v1",
        chat_path: "/chat/completions",
        model: "deepseek-chat",
        default_api_key_placeholder: None,
    },
    ProviderPreset {
        id: "deepseek-reasoner",
        label: "DeepSeek R1",
        base_url: "https://api.deepseek.com/v1",
        chat_path: "/chat/completions",
        model: "deepseek-reasoner",
        default_api_key_placeholder: None,
    },
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        chat_path: "/chat/completions",
        model: "gpt-4o-mini",
        default_api_key_placeholder: None,
    },
    ProviderPreset {
        id: "siliconflow",
        label: "硅基流动",
        base_url: "https://api.siliconflow.cn/v1",
        chat_path: "/chat/completions",
        model: "deepseek-ai/DeepSeek-V3",
        default_api_key_placeholder: None,
    },
    ProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        chat_path: "/chat/completions",
        model: "deepseek/deepseek-chat",
        default_api_key_placeholder: None,
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama 本地",
        base_url: "http://127.0.0.1:11434/v1",
        chat_path: "/chat/completions",
        model: "qwen2.5:7b",
        default_api_key_placeholder: Some("ollama"),
    },
];

/// Resolves the final OpenAI Chat Completions endpoint URL from a base URL and chat path.
/// Handles full URLs in either field, avoids duplicating the chat suffix, and preserves the base
/// query string (such as Azure's `?api-version=...`). When `chat_path` carries its own `?query`,
/// that query takes precedence over the base query.
pub fn resolve_chat_url(base_url: &str, chat_path: &str) -> String {
    let chat_path = chat_path.trim();
    if starts_with_http(chat_path) {
        return chat_path.to_owned();
    }

    let raw_base = base_url.trim();
    let base = if raw_base.is_empty() {
        DEFAULT_BASE_URL
    } else {
        raw_base
    };
    let (rel_part, chat_query) = chat_path
        .split_once('?')
        .map_or((chat_path, None), |(p, q)| (p, Some(q)));

    if let Ok(mut url) = reqwest::Url::parse(base)
        && matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
    {
        let new_path = resolve_chat_path(url.path(), rel_part);
        if new_path != url.path() {
            url.set_path(&new_path);
        }
        if let Some(query) = chat_query {
            url.set_query(if query.is_empty() { None } else { Some(query) });
        }
        return url.to_string();
    }

    // Non-URL custom strings fall back to plain string joining that never slices UTF-8 boundaries.
    let (base_path, base_query) = base
        .split_once('?')
        .map_or((base, None), |(p, q)| (p, Some(q)));
    let new_path = resolve_chat_path(base_path, rel_part);
    match chat_query.or(base_query).filter(|q| !q.is_empty()) {
        Some(query) => format!("{new_path}?{query}"),
        None => new_path,
    }
}

fn resolve_chat_path(base_path: &str, rel_part: &str) -> String {
    let base_trimmed = base_path.trim_end_matches('/');
    let rel_for_default = rel_part.trim_matches('/');
    if rel_for_default.is_empty() || rel_for_default.eq_ignore_ascii_case("chat/completions") {
        if base_trimmed.ends_with("/chat/completions") {
            return base_path.to_owned();
        }
        if base_trimmed.is_empty() {
            return DEFAULT_CHAT_PATH.to_owned();
        }
        return format!("{base_trimmed}{DEFAULT_CHAT_PATH}");
    }

    let rel = rel_part.trim_start_matches('/');
    let suffix = format!("/{rel}");
    if base_trimmed.ends_with(suffix.trim_end_matches('/')) {
        base_path.to_owned()
    } else {
        format!("{base_trimmed}{suffix}")
    }
}

/// Resolves the API root URL for sibling endpoints such as `/audio/speech` and `/audio/transcriptions`.
pub fn resolve_api_root(base_url: &str) -> String {
    let raw = base_url.trim();
    if raw.is_empty() {
        return DEFAULT_BASE_URL.to_owned();
    }
    let no_query = raw.split_once('?').map(|(p, _)| p).unwrap_or(raw);
    let trimmed = no_query.trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.is_empty() {
        DEFAULT_BASE_URL.to_owned()
    } else {
        stripped.to_owned()
    }
}

/// Returns `false` for known chat-only providers that do not expose OpenAI-compatible
/// `/audio/transcriptions` or `/audio/speech` endpoints.
pub fn provider_supports_remote_audio(base_url: &str) -> bool {
    let trimmed = base_url.trim().to_ascii_lowercase();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(&trimmed);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let host_only = authority.split(':').next().unwrap_or("");

    if host_only == "api.deepseek.com" || host_only.ends_with(".deepseek.com") {
        return false;
    }
    if host_only == "openrouter.ai" || host_only.ends_with(".openrouter.ai") {
        return false;
    }
    if matches!(authority, "127.0.0.1:11434" | "localhost:11434") {
        return false;
    }
    true
}

fn starts_with_http(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || bytes
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfigValueSource {
    Env,
    File,
    #[default]
    Default,
}

impl ConfigValueSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::File => "file",
            Self::Default => "default",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Env => "环境变量覆盖",
            Self::File => "配置文件",
            Self::Default => "默认值",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AiConfigSources {
    pub base_url: ConfigValueSource,
    pub chat_path: ConfigValueSource,
    pub api_key: ConfigValueSource,
    pub model: ConfigValueSource,
    pub whisper_model: ConfigValueSource,
    pub whisper_cpp_bin: ConfigValueSource,
    pub whisper_cpp_model: ConfigValueSource,
    pub timeout_secs: ConfigValueSource,
    pub whisper_timeout_secs: ConfigValueSource,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FileConfig {
    #[serde(default)]
    ai: AiFileSection,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AiFileSection {
    base_url: Option<String>,
    chat_path: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    whisper_model: Option<String>,
    whisper_cpp_bin: Option<PathBuf>,
    whisper_cpp_model: Option<PathBuf>,
    timeout_secs: Option<u64>,
    whisper_timeout_secs: Option<u64>,
}

/// External AI/ASR configuration loaded from environment variables or a local TOML file.
/// Credentials are never persisted to SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConfig {
    pub base_url: String,
    pub chat_path: String,
    pub api_key: String,
    pub model: String,
    pub whisper_model: String,
    pub whisper_cpp_bin: Option<PathBuf>,
    pub whisper_cpp_model: Option<PathBuf>,
    pub timeout_secs: u64,
    pub whisper_timeout_secs: u64,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_owned(),
            chat_path: DEFAULT_CHAT_PATH.to_owned(),
            api_key: String::new(),
            model: DEFAULT_MODEL.to_owned(),
            whisper_model: DEFAULT_WHISPER_MODEL.to_owned(),
            whisper_cpp_bin: None,
            whisper_cpp_model: None,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            whisper_timeout_secs: DEFAULT_WHISPER_TIMEOUT_SECS,
        }
    }
}

impl AiConfig {
    /// Loads configuration with precedence: environment variables > TOML config file > defaults.
    pub fn load(config_path: Option<&Path>) -> Self {
        Self::load_with_sources(config_path).0
    }

    /// Loads configuration and reports whether each field came from `Env`, `File`, or `Default`.
    pub fn load_with_sources(config_path: Option<&Path>) -> (Self, AiConfigSources) {
        Self::load_with_lookup(config_path, env_non_empty)
    }

    /// Loads configuration using a caller-supplied environment lookup function.
    pub fn load_with_lookup(
        config_path: Option<&Path>,
        env_lookup: impl Fn(&str) -> Option<String>,
    ) -> (Self, AiConfigSources) {
        let file_cfg = config_path
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| toml::from_str::<FileConfig>(&raw).ok())
            .unwrap_or_default()
            .ai;

        let (base_url, base_url_src) = resolve_string(
            &env_lookup,
            &[
                "ENGLISH_STUDIO_AI_BASE_URL",
                "DEEPSEEK_BASE_URL",
                "OPENAI_BASE_URL",
            ],
            file_cfg.base_url,
            DEFAULT_BASE_URL,
        );
        let (chat_path, chat_path_src) = resolve_string(
            &env_lookup,
            &["ENGLISH_STUDIO_AI_CHAT_PATH"],
            file_cfg.chat_path,
            DEFAULT_CHAT_PATH,
        );
        let (api_key, api_key_src) = resolve_string(
            &env_lookup,
            &[
                "ENGLISH_STUDIO_AI_API_KEY",
                "DEEPSEEK_API_KEY",
                "OPENAI_API_KEY",
            ],
            file_cfg.api_key,
            "",
        );
        let (model, model_src) = resolve_string(
            &env_lookup,
            &["ENGLISH_STUDIO_AI_MODEL", "DEEPSEEK_MODEL"],
            file_cfg.model,
            DEFAULT_MODEL,
        );
        let (whisper_model, whisper_model_src) = resolve_string(
            &env_lookup,
            &["ENGLISH_STUDIO_WHISPER_MODEL"],
            file_cfg.whisper_model,
            DEFAULT_WHISPER_MODEL,
        );
        let (whisper_cpp_bin, whisper_cpp_bin_src) = resolve_path(
            &env_lookup,
            "ENGLISH_STUDIO_WHISPER_BIN",
            file_cfg.whisper_cpp_bin,
        );
        let (whisper_cpp_model, whisper_cpp_model_src) = resolve_path(
            &env_lookup,
            "ENGLISH_STUDIO_WHISPER_MODEL_PATH",
            file_cfg.whisper_cpp_model,
        );
        let (timeout_secs, timeout_src) = resolve_timeout(
            &env_lookup,
            "ENGLISH_STUDIO_AI_TIMEOUT_SECS",
            file_cfg.timeout_secs,
            DEFAULT_TIMEOUT_SECS,
        );
        let (whisper_timeout_secs, whisper_timeout_src) = resolve_timeout(
            &env_lookup,
            "ENGLISH_STUDIO_WHISPER_TIMEOUT_SECS",
            file_cfg.whisper_timeout_secs,
            DEFAULT_WHISPER_TIMEOUT_SECS,
        );

        let cfg = Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            chat_path: chat_path.trim().to_owned(),
            api_key: api_key.trim().to_owned(),
            model: model.trim().to_owned(),
            whisper_model: whisper_model.trim().to_owned(),
            whisper_cpp_bin,
            whisper_cpp_model,
            timeout_secs,
            whisper_timeout_secs,
        };
        let sources = AiConfigSources {
            base_url: base_url_src,
            chat_path: chat_path_src,
            api_key: api_key_src,
            model: model_src,
            whisper_model: whisper_model_src,
            whisper_cpp_bin: whisper_cpp_bin_src,
            whisper_cpp_model: whisper_cpp_model_src,
            timeout_secs: timeout_src,
            whisper_timeout_secs: whisper_timeout_src,
        };
        (cfg, sources)
    }

    /// Updates only the `[ai]` section in `config_path`, preserving any unrelated TOML sections.
    pub fn save_to_file(&self, config_path: &Path) -> Result<()> {
        if let Some(parent) = config_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| AiError::Io(format!("failed to create config dir: {e}")))?;
        }

        let mut root: toml::map::Map<String, Value> = if config_path.is_file() {
            let raw = std::fs::read_to_string(config_path)
                .map_err(|e| AiError::Io(format!("failed to read config: {e}")))?;
            toml::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v.as_table().cloned())
                .unwrap_or_default()
        } else {
            toml::map::Map::new()
        };

        let mut ai = root
            .get("ai")
            .and_then(Value::as_table)
            .cloned()
            .unwrap_or_default();

        let base_url = self.base_url.trim().trim_end_matches('/');
        if base_url.is_empty() {
            ai.remove("base_url");
        } else {
            ai.insert("base_url".to_owned(), Value::String(base_url.to_owned()));
        }
        let chat_path = self.chat_path.trim();
        if chat_path.is_empty() {
            ai.remove("chat_path");
        } else {
            ai.insert("chat_path".to_owned(), Value::String(chat_path.to_owned()));
        }
        let key = self.api_key.trim();
        if key.is_empty() {
            ai.remove("api_key");
        } else {
            ai.insert("api_key".to_owned(), Value::String(key.to_owned()));
        }
        let model = self.model.trim();
        if model.is_empty() {
            ai.remove("model");
        } else {
            ai.insert("model".to_owned(), Value::String(model.to_owned()));
        }
        ai.insert(
            "whisper_model".to_owned(),
            Value::String(self.whisper_model.trim().to_owned()),
        );
        match &self.whisper_cpp_bin {
            Some(p) if !p.as_os_str().is_empty() => {
                ai.insert(
                    "whisper_cpp_bin".to_owned(),
                    Value::String(p.to_string_lossy().into_owned()),
                );
            }
            _ => {
                ai.remove("whisper_cpp_bin");
            }
        }
        match &self.whisper_cpp_model {
            Some(p) if !p.as_os_str().is_empty() => {
                ai.insert(
                    "whisper_cpp_model".to_owned(),
                    Value::String(p.to_string_lossy().into_owned()),
                );
            }
            _ => {
                ai.remove("whisper_cpp_model");
            }
        }
        ai.insert(
            "timeout_secs".to_owned(),
            Value::Integer(self.timeout_secs.max(1) as i64),
        );
        ai.insert(
            "whisper_timeout_secs".to_owned(),
            Value::Integer(self.whisper_timeout_secs.max(1) as i64),
        );

        root.insert("ai".to_owned(), Value::Table(ai));
        let rendered = toml::to_string_pretty(&Value::Table(root))
            .map_err(|e| AiError::Io(format!("failed to serialize config: {e}")))?;
        std::fs::write(config_path, rendered)
            .map_err(|e| AiError::Io(format!("failed to write config: {e}")))?;
        Ok(())
    }
}

fn resolve_string(
    env_lookup: &impl Fn(&str) -> Option<String>,
    env_keys: &[&str],
    file_val: Option<String>,
    default_val: &str,
) -> (String, ConfigValueSource) {
    for key in env_keys {
        if let Some(val) = env_lookup(key)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            return (val, ConfigValueSource::Env);
        }
    }
    if let Some(val) = file_val
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return (val, ConfigValueSource::File);
    }
    (default_val.to_owned(), ConfigValueSource::Default)
}

fn resolve_path(
    env_lookup: &impl Fn(&str) -> Option<String>,
    env_key: &str,
    file_val: Option<PathBuf>,
) -> (Option<PathBuf>, ConfigValueSource) {
    if let Some(val) = env_lookup(env_key)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return (Some(PathBuf::from(val)), ConfigValueSource::Env);
    }
    if let Some(path) = file_val.filter(|p| !p.as_os_str().is_empty()) {
        return (Some(path), ConfigValueSource::File);
    }
    (None, ConfigValueSource::Default)
}

fn resolve_timeout(
    env_lookup: &impl Fn(&str) -> Option<String>,
    env_key: &str,
    file_val: Option<u64>,
    default_secs: u64,
) -> (u64, ConfigValueSource) {
    if let Some(secs) = env_lookup(env_key)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
    {
        return (secs, ConfigValueSource::Env);
    }
    if let Some(secs) = file_val.filter(|&v| v > 0) {
        return (secs, ConfigValueSource::File);
    }
    (default_secs, ConfigValueSource::Default)
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Patches ONLY `whisper_cpp_bin` and `whisper_cpp_model` in `[ai]` of `config.toml`, preserving
/// every other key/section verbatim (`api_key`, `base_url`, `custom` keys, `[audio]`, etc.).
/// Atomic replacement via sibling temp file and `.prev` backup rename (Windows-safe).
pub fn patch_whisper_paths_in_config(config_path: &Path, bin: &Path, model: &Path) -> Result<()> {
    let mut root: toml::map::Map<String, Value> = if config_path.is_file() {
        let raw = std::fs::read_to_string(config_path)
            .map_err(|e| AiError::Io(format!("failed to read config: {e}")))?;
        toml::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_table().cloned())
            .unwrap_or_default()
    } else {
        toml::map::Map::new()
    };

    let mut ai = root
        .get("ai")
        .and_then(Value::as_table)
        .cloned()
        .unwrap_or_default();
    ai.insert(
        "whisper_cpp_bin".to_owned(),
        Value::String(bin.to_string_lossy().into_owned()),
    );
    ai.insert(
        "whisper_cpp_model".to_owned(),
        Value::String(model.to_string_lossy().into_owned()),
    );
    root.insert("ai".to_owned(), Value::Table(ai));

    let rendered = toml::to_string_pretty(&Value::Table(root))
        .map_err(|e| AiError::Io(format!("failed to serialize config: {e}")))?;
    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| AiError::Io(format!("failed to create config dir: {e}")))?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let tmp = config_path.with_file_name(format!(".config-tmp-{pid}-{stamp}.toml"));
    let prev = config_path.with_file_name(format!(".config-prev-{pid}-{stamp}.toml"));

    if let Err(e) = std::fs::write(&tmp, rendered.as_bytes()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AiError::Io(format!("failed to write temp config: {e}")));
    }

    let had_old = config_path.exists();
    if had_old && let Err(e) = std::fs::rename(config_path, &prev) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AiError::Io(format!("failed to backup config.toml: {e}")));
    }

    if let Err(e) = std::fs::rename(&tmp, config_path) {
        if had_old {
            let _ = std::fs::rename(&prev, config_path);
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(AiError::Io(format!("failed to replace config.toml: {e}")));
    }
    if had_old {
        let _ = std::fs::remove_file(&prev);
    }
    Ok(())
}

#[cfg(test)]
mod url_tests {
    use super::{resolve_chat_url, starts_with_http};

    #[test]
    fn starts_with_http_handles_multibyte_boundaries_and_case() {
        assert!(starts_with_http("http://example.com"));
        assert!(starts_with_http("HTTPS://example.com/v1"));
        assert!(!starts_with_http("ftp://example.com"));
        // Byte index 7 lands inside `文` (bytes 5..8), which used to panic on `s[..7]`.
        assert!(!starts_with_http("ab中文http://example.com"));
        assert!(!starts_with_http("中文路径"));
        assert!(!starts_with_http("é中"));
        let resolved = resolve_chat_url("https://ignored.example/v1", "ab中文http://example.com");
        assert!(resolved.starts_with("https://ignored.example/v1/ab"));
        assert!(reqwest::Url::parse(&resolved).is_ok());
    }
}
