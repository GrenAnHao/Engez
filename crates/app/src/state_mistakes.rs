//! Compatibility re-exports; canonical implementation lives in `crate::mistakes`.
pub use crate::mistakes::{
    MistakesDomainState, MistakesUiState, RemediationFeedback, classify_speaking_issue_source,
    new_mistake,
};
