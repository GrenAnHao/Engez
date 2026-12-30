#![forbid(unsafe_code)]

pub mod client;
pub mod config;
pub mod download;
pub mod error;
pub mod tts;
pub mod types;

pub use client::AiClient;
pub use config::{
    AiConfig, AiConfigSources, ConfigValueSource, DEFAULT_BASE_URL, DEFAULT_CHAT_PATH,
    DEFAULT_MODEL, DEFAULT_TIMEOUT_SECS, DEFAULT_WHISPER_MODEL, DEFAULT_WHISPER_TIMEOUT_SECS,
    PROVIDER_PRESETS, ProviderPreset, patch_whisper_model_in_config, patch_whisper_paths_in_config,
    provider_supports_remote_audio, read_config_string_subtable, resolve_api_root,
    resolve_chat_url, update_config_toml,
};
pub use download::{DownloadOutcome, DownloadRequest, download_to_file_with_progress};
pub use error::{AiError, Result};
pub use tts::{DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE, tts_cache_key, tts_cache_path};
pub use types::{
    Clause, ConnectionTestResult, GeneratedExercise, GeneratedKeyExpression,
    GeneratedSpeakingPrompt, GeneratedUnit, GeneratedUnitLine, RoleplayContext, RoleplayReply,
    RoleplayTurnInput, SentenceAnalysis, SpeakingFeedback, SpeakingIssue, WordExplanation,
};
