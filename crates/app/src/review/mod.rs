pub mod executor;
pub mod recall;

use english_core::WarmupChallenge;

pub use executor::PersistRatingOutcome;
pub use recall::{
    DistractorPolicy, PendingRating, PromptSnapshot, RatingAdvanceTiming, RatingPersistJob,
    RecallContext, RecallEffect, RecallHost, RecallPolicy, RecallSession,
};

/// Domain-owned state for standalone active-recall review (daily queue & mistake-focused queue).
#[derive(Debug, Clone)]
pub struct ReviewDomainState {
    pub recall: RecallSession,
}

impl Default for ReviewDomainState {
    fn default() -> Self {
        Self {
            recall: RecallSession::new(RecallPolicy::standalone_default()),
        }
    }
}

impl ReviewDomainState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Fills missing phonetic symbol and part-of-speech from the bundled 29k ECDICT lexicon.
pub fn enrich_warmup_challenge_lexicon(challenge: &mut WarmupChallenge) {
    if (challenge.meta.phonetic.is_none() || challenge.meta.pos.is_none())
        && !challenge.meta.english_target.trim().is_empty()
        && let Some(ext) =
            english_storage::seeds::lookup_extended_lexicon(&challenge.meta.english_target)
    {
        if challenge.meta.phonetic.is_none() {
            challenge.meta.phonetic = ext.phonetic;
        }
        if challenge.meta.pos.is_none() {
            challenge.meta.pos = ext.pos;
        }
    }
}
