use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum CoreError {
    #[error("invalid {kind} value: {value}")]
    InvalidEnumValue { kind: &'static str, value: String },

    #[error("invalid rating: {0} (expected 1..=4)")]
    InvalidRating(i32),

    #[error("invalid desired retention: {0} (expected value in (0.0, 1.0))")]
    InvalidRetention(f64),

    #[error("scheduler error: {0}")]
    SchedulerError(String),

    #[error("subtitle parse error at line {line}: {message}")]
    SubtitleParseError { line: usize, message: String },

    #[error("invalid listening card front json: {0}")]
    InvalidCardFront(String),
}
