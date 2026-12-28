use thiserror::Error;

pub type Result<T> = std::result::Result<T, AiError>;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("AI configuration missing: {0}")]
    ConfigMissing(String),

    #[error("invalid AI request input: {0}")]
    InvalidInput(String),

    #[error("AI request timed out after {timeout_secs}s")]
    Timeout { timeout_secs: u64 },

    #[error("AI network error: {0}")]
    Network(String),

    #[error("AI HTTP error {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("failed to parse AI JSON response: {message}")]
    JsonParse { message: String, raw: String },

    #[error("audio IO error: {0}")]
    Io(String),

    #[error("local whisper.cpp exited with code {code:?}: {stderr}")]
    ProcessFailed { code: Option<i32>, stderr: String },

    #[error("optional feature disabled: {0}")]
    FeatureDisabled(String),

    #[error("transcription cancelled")]
    Cancelled,
}

impl AiError {
    /// Returns whether retrying the request may succeed without modifying local input or config.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Timeout { .. } | Self::Network(_) => true,
            Self::HttpStatus { status, .. } => *status == 429 || *status >= 500,
            Self::ConfigMissing(_)
            | Self::InvalidInput(_)
            | Self::JsonParse { .. }
            | Self::Io(_)
            | Self::ProcessFailed { .. }
            | Self::FeatureDisabled(_)
            | Self::Cancelled => false,
        }
    }
}
