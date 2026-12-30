pub mod executor;
pub mod recall;
pub mod standalone;

use std::collections::HashSet;
use std::path::PathBuf;

use english_core::{Card, DailyPlan, Mistake, WarmupChallenge};
use uuid::Uuid;

pub use executor::PersistRatingOutcome;
pub use recall::{
    DistractorPolicy, PendingRating, PromptSnapshot, RatingAdvanceTiming, RatingPersistJob,
    RecallContext, RecallEffect, RecallHost, RecallPolicy, RecallSession,
};

use crate::state::{AppState, NavRoute};

/// Domain-owned events for active-recall rating settlement, voice transcription, and mistake queues.
#[derive(Debug, Clone)]
pub enum ReviewEvent {
    CardRated {
        card_id: Uuid,
        next_due_ms: i64,
        requeue_card: Option<Card>,
        from_review_queue: bool,
        captured_mistake: Option<Mistake>,
    },
    CardRatingFailed {
        card_id: Uuid,
        message: String,
    },
    RatingSettled {
        host: RecallHost,
        card_id: Uuid,
        session_epoch: u64,
        attempt_id: u64,
        applied_optimistically: bool,
        captured_mistake: Option<Mistake>,
        result: Result<i64, String>,
    },
    RecallVoiceTranscribed {
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
    },
    RecallAsrCancelled {
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
    },
    RecallVoiceTranscribeFailed {
        host: RecallHost,
        session_epoch: u64,
        seq: u64,
        card_id: Uuid,
        message: String,
        retryable: bool,
    },
    MistakeQueueReady {
        cards: Vec<Card>,
    },
    ReviewVoiceTranscribed {
        card_id: Uuid,
        audio_path: PathBuf,
        transcript: String,
        asr_seq: u64,
    },
}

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

impl AppState {
    pub(crate) fn handle_review_event(&mut self, event: ReviewEvent) {
        match event {
            ReviewEvent::CardRated {
                card_id,
                next_due_ms,
                requeue_card,
                from_review_queue,
                captured_mistake,
            } => {
                self.apply_legacy_card_rated(
                    card_id,
                    next_due_ms,
                    requeue_card,
                    from_review_queue,
                    captured_mistake,
                );
            }
            ReviewEvent::CardRatingFailed { card_id, message } => {
                self.apply_legacy_card_rating_failed(card_id, message);
            }
            ReviewEvent::RatingSettled {
                host,
                card_id,
                session_epoch,
                attempt_id,
                applied_optimistically: _,
                captured_mistake,
                result,
            } => {
                self.apply_recall_rating_settled(
                    host,
                    card_id,
                    session_epoch,
                    attempt_id,
                    captured_mistake,
                    result,
                );
            }
            ReviewEvent::RecallVoiceTranscribed {
                host,
                session_epoch,
                seq,
                card_id,
                audio_path,
                transcript,
            } => {
                self.apply_recall_voice_transcribed(
                    host,
                    session_epoch,
                    seq,
                    card_id,
                    audio_path,
                    transcript,
                );
            }
            ReviewEvent::RecallAsrCancelled {
                host,
                session_epoch,
                seq,
            } => {
                self.apply_recall_asr_cancelled(host, session_epoch, seq);
            }
            ReviewEvent::RecallVoiceTranscribeFailed {
                host,
                session_epoch,
                seq,
                card_id,
                message,
                retryable,
            } => {
                self.apply_recall_voice_failed(
                    host,
                    session_epoch,
                    seq,
                    card_id,
                    message,
                    retryable,
                );
            }
            ReviewEvent::MistakeQueueReady { cards } => {
                self.set_standalone_review_queue(cards);
                self.navigate(NavRoute::ReviewQueue);
                self.messages.success("已加载未解决错题专项复习队列");
            }
            ReviewEvent::ReviewVoiceTranscribed {
                card_id,
                audio_path,
                transcript,
                asr_seq,
            } => {
                if !self.review.recall.voice_slot.is_active(asr_seq) {
                    self.reclaim_unreferenced_owned_recordings([audio_path]);
                    return;
                }
                self.apply_review_voice_transcript(card_id, audio_path, transcript);
            }
        }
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

#[cfg(test)]
mod tests {
    use english_core::{Card, CardType, DailyPlan, Item, ItemKind, Rating};
    use uuid::Uuid;

    use super::*;

    fn mk_word_card(word: &str, meaning: &str) -> (Item, Card) {
        let item_id = Uuid::new_v4();
        let item = Item {
            id: item_id,
            kind: ItemKind::Word,
            text: word.to_owned(),
            translation: Some(meaning.to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 1_000,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id,
            card_type: CardType::Word,
            front: word.to_owned(),
            back: meaning.to_owned(),
            due: 1_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: 1_000,
        };
        (item, card)
    }

    fn plan_with(due_cards: Vec<Card>, new_cards: Vec<Card>) -> DailyPlan {
        DailyPlan {
            due_cards,
            new_cards,
            listening_segments: Vec::new(),
            speaking_prompts: Vec::new(),
        }
    }

    #[test]
    fn sync_after_cards_snapshot_guards_route_current_pending_and_filters_deleted_cards() {
        let (item_a, card_a) = mk_word_card("habit", "习惯");
        let (item_b, card_b) = mk_word_card("routine", "日常");
        let (item_deleted, card_deleted) = mk_word_card("vanished", "已删");
        let items = vec![item_a, item_b, item_deleted];
        let live_cards = vec![card_a.clone(), card_b.clone()];
        let ctx = RecallContext {
            items: &items,
            cards: &live_cards,
            builtin_lexicon: &[],
            curriculum_units: &[],
            current_unit_id: None,
            desired_retention: 0.9,
            now_ms: 2_000,
        };

        // Plan contains a deleted card and a duplicate of `card_a` across due/new.
        let plan = plan_with(
            vec![card_deleted.clone(), card_a.clone()],
            vec![card_a.clone(), card_b.clone()],
        );

        // Guard 1: when already on `NavRoute::ReviewQueue`, idle queue is NOT rebuilt.
        let mut domain = ReviewDomainState::new();
        domain.sync_after_cards_snapshot(true, &plan, &ctx);
        assert!(domain.recall.queue.is_empty());
        assert!(domain.recall.current.is_none());

        // Guard 2: off ReviewQueue with idle state rebuilds deduplicated live cards only (skips deleted).
        domain.sync_after_cards_snapshot(false, &plan, &ctx);
        let ids: Vec<Uuid> = domain.recall.queue.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![card_a.id, card_b.id]);
        assert_eq!(
            domain.recall.current.as_ref().map(|c| c.id),
            Some(card_a.id)
        );

        // Guard 3: when `current.is_some()`, another snapshot does NOT overwrite the active queue.
        let plan_b_only = plan_with(vec![card_b.clone()], vec![]);
        domain.sync_after_cards_snapshot(false, &plan_b_only, &ctx);
        let ids_after: Vec<Uuid> = domain.recall.queue.iter().map(|c| c.id).collect();
        assert_eq!(ids_after, vec![card_a.id, card_b.id]);

        // Guard 4: when `current.is_none()` but a rating is in flight (`!pending_ratings.is_empty()`),
        // snapshot does NOT rebuild the queue until the pending rating settles.
        let _ = domain.recall.request_rate(Rating::Good, &ctx);
        assert!(!domain.recall.pending_ratings.is_empty());
        domain.recall.current = None;
        domain.recall.queue.clear();
        domain.sync_after_cards_snapshot(false, &plan, &ctx);
        assert!(domain.recall.queue.is_empty());
        assert!(domain.recall.current.is_none());

        // Always prunes cards missing from `ctx.cards` even when `on_review_route == true`.
        let mut active_domain = ReviewDomainState::new();
        active_domain
            .recall
            .start_queue(vec![card_deleted, card_b.clone()], 1, &ctx);
        active_domain.sync_after_cards_snapshot(true, &plan, &ctx);
        let pruned_ids: Vec<Uuid> = active_domain.recall.queue.iter().map(|c| c.id).collect();
        assert_eq!(pruned_ids, vec![card_b.id]);
        assert_eq!(
            active_domain.recall.current.as_ref().map(|c| c.id),
            Some(card_b.id)
        );
    }
}
