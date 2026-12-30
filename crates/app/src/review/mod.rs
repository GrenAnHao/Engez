pub mod executor;
pub mod recall;

use std::collections::HashSet;

use english_core::{DailyPlan, WarmupChallenge};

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

    /// Synchronizes the standalone review queue after `cards`/`plan` snapshots update:
    /// rebuilds the idle queue when not on `NavRoute::ReviewQueue`, no current card is active,
    /// and no rating is in flight; always prunes any cards absent from `ctx.cards`.
    pub fn sync_after_cards_snapshot(
        &mut self,
        on_review_route: bool,
        plan: &DailyPlan,
        ctx: &RecallContext<'_>,
    ) -> Vec<RecallEffect> {
        let mut effects = Vec::new();
        if !on_review_route
            && self.recall.current.is_none()
            && self.recall.pending_ratings.is_empty()
        {
            let mut seen = HashSet::new();
            let mut queue = Vec::new();
            for c in plan.due_cards.iter().chain(plan.new_cards.iter()) {
                if ctx.cards.iter().any(|existing| existing.id == c.id) && seen.insert(c.id) {
                    queue.push(c.clone());
                }
            }
            self.recall.queue = queue;
            self.recall.current = self.recall.queue.first().cloned();
            effects.extend(self.recall.refresh_challenge(ctx));
        }
        effects.extend(self.recall.prune_to_existing_cards(ctx));
        effects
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
