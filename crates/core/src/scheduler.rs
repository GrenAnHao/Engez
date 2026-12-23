use fsrs::{FSRS, MemoryState};

use crate::error::CoreError;
use crate::model::{Card, Rating, ReviewOutcome};

pub const DEFAULT_DESIRED_RETENTION: f64 = 0.90;
pub const MS_PER_DAY: i64 = 86_400_000;
const MIN_INTERVAL_MS: i64 = 60_000;

/// FSRS v6 scheduler wrapper (scheduling only; no optimizer training).
#[derive(Debug, Clone)]
pub struct Scheduler {
    fsrs: FSRS,
    desired_retention: f64,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new(DEFAULT_DESIRED_RETENTION).expect("default desired retention is valid")
    }
}

impl Scheduler {
    pub fn new(desired_retention: f64) -> Result<Self, CoreError> {
        if !desired_retention.is_finite() || !(0.0 < desired_retention && desired_retention < 1.0) {
            return Err(CoreError::InvalidRetention(desired_retention));
        }
        let fsrs = FSRS::new(&[]).map_err(|e| CoreError::SchedulerError(e.to_string()))?;
        Ok(Self {
            fsrs,
            desired_retention,
        })
    }

    pub fn desired_retention(&self) -> f64 {
        self.desired_retention
    }

    pub fn schedule(
        &self,
        card: &Card,
        rating: Rating,
        now_ms: i64,
    ) -> Result<ReviewOutcome, CoreError> {
        let is_new = card.reps == 0 || card.last_review.is_none();
        let (memory_state, elapsed_days) = if is_new {
            (None, 0u32)
        } else {
            let last = card.last_review.unwrap_or(now_ms);
            let elapsed_ms = now_ms.saturating_sub(last).max(0);
            let days = (elapsed_ms / MS_PER_DAY) as u32;
            (
                Some(MemoryState {
                    stability: card.stability as f32,
                    difficulty: card.difficulty as f32,
                }),
                days,
            )
        };

        let next = self
            .fsrs
            .next_states(memory_state, self.desired_retention as f32, elapsed_days)
            .map_err(|e| CoreError::SchedulerError(e.to_string()))?;

        let selected = match rating {
            Rating::Again => next.again,
            Rating::Hard => next.hard,
            Rating::Good => next.good,
            Rating::Easy => next.easy,
        };

        let interval_days = f64::from(selected.interval.max(0.0));
        let delta_ms = ((interval_days * MS_PER_DAY as f64).round() as i64).max(MIN_INTERVAL_MS);
        let next_due_ms = now_ms.saturating_add(delta_ms);

        let reps = card.reps.saturating_add(1);
        let lapses = if !is_new && rating == Rating::Again {
            card.lapses.saturating_add(1)
        } else {
            card.lapses
        };

        Ok(ReviewOutcome {
            card_id: card.id,
            rating,
            next_due_ms,
            stability: f64::from(selected.memory.stability),
            difficulty: f64::from(selected.memory.difficulty),
            reps,
            lapses,
            last_review: now_ms,
            interval_days,
        })
    }
}

/// Convenience helper using default FSRS v6 parameters and caller-supplied `desired_retention`.
pub fn schedule(
    card: &Card,
    rating: Rating,
    now_ms: i64,
    desired_retention: f64,
) -> Result<ReviewOutcome, CoreError> {
    Scheduler::new(desired_retention)?.schedule(card, rating, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CardType;
    use uuid::Uuid;

    fn make_new_card(now_ms: i64) -> Card {
        Card {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            card_type: CardType::Word,
            front: "ephemeral".to_owned(),
            back: "lasting for a very short time".to_owned(),
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        }
    }

    fn apply_outcome(card: &mut Card, outcome: &ReviewOutcome) {
        card.due = outcome.next_due_ms;
        card.stability = outcome.stability;
        card.difficulty = outcome.difficulty;
        card.reps = outcome.reps;
        card.lapses = outcome.lapses;
        card.last_review = Some(outcome.last_review);
    }

    #[test]
    fn rejects_invalid_desired_retention() {
        assert!(Scheduler::new(0.0).is_err());
        assert!(Scheduler::new(1.0).is_err());
        assert!(Scheduler::new(-0.5).is_err());
        assert!(Scheduler::new(f64::NAN).is_err());
    }

    #[test]
    fn new_card_initial_scheduling_matches_fsrs_reference() {
        let now_ms = 1_700_000_000_000;
        let card = make_new_card(now_ms);
        let scheduler = Scheduler::default();
        let raw_fsrs = FSRS::new(&[]).unwrap();
        let expected = raw_fsrs
            .next_states(None, DEFAULT_DESIRED_RETENTION as f32, 0)
            .unwrap();

        for (rating, exp) in [
            (Rating::Again, &expected.again),
            (Rating::Hard, &expected.hard),
            (Rating::Good, &expected.good),
            (Rating::Easy, &expected.easy),
        ] {
            let out = scheduler.schedule(&card, rating, now_ms).unwrap();
            assert!((out.stability - f64::from(exp.memory.stability)).abs() < 1e-6);
            assert!((out.difficulty - f64::from(exp.memory.difficulty)).abs() < 1e-6);
            assert!((out.interval_days - f64::from(exp.interval.max(0.0))).abs() < 1e-6);
            assert!(out.next_due_ms > now_ms);
            assert_eq!(out.reps, 1);
            assert_eq!(out.lapses, 0);
            assert_eq!(out.last_review, now_ms);
        }
    }

    #[test]
    fn review_card_after_one_day_matches_fsrs_reference() {
        let t0 = 1_700_000_000_000;
        let t1 = t0 + MS_PER_DAY;
        let mut card = make_new_card(t0);
        let scheduler = Scheduler::default();

        let first = scheduler.schedule(&card, Rating::Good, t0).unwrap();
        apply_outcome(&mut card, &first);

        let raw_fsrs = FSRS::new(&[]).unwrap();
        let expected = raw_fsrs
            .next_states(
                Some(MemoryState {
                    stability: card.stability as f32,
                    difficulty: card.difficulty as f32,
                }),
                DEFAULT_DESIRED_RETENTION as f32,
                1,
            )
            .unwrap()
            .good;

        let second = scheduler.schedule(&card, Rating::Good, t1).unwrap();
        assert!((second.stability - f64::from(expected.memory.stability)).abs() < 1e-6);
        assert!((second.difficulty - f64::from(expected.memory.difficulty)).abs() < 1e-6);
        assert!((second.interval_days - f64::from(expected.interval.max(0.0))).abs() < 1e-6);
        assert_eq!(second.reps, 2);
        assert_eq!(second.lapses, 0);
        assert_eq!(second.last_review, t1);
        assert!(second.next_due_ms > t1);
    }

    #[test]
    fn lapse_increments_lapses_and_relearning_advances_from_memory_state() {
        let t0 = 1_700_000_000_000;
        let mut card = make_new_card(t0);
        let scheduler = Scheduler::default();

        let first = scheduler.schedule(&card, Rating::Good, t0).unwrap();
        apply_outcome(&mut card, &first);

        let t_review = t0 + 3 * MS_PER_DAY;
        let raw_fsrs = FSRS::new(&[]).unwrap();
        let expected_lapse = raw_fsrs
            .next_states(
                Some(MemoryState {
                    stability: card.stability as f32,
                    difficulty: card.difficulty as f32,
                }),
                DEFAULT_DESIRED_RETENTION as f32,
                3,
            )
            .unwrap()
            .again;

        let lapse = scheduler.schedule(&card, Rating::Again, t_review).unwrap();
        assert_eq!(lapse.lapses, 1);
        assert_eq!(lapse.reps, 2);
        assert!((lapse.stability - f64::from(expected_lapse.memory.stability)).abs() < 1e-6);
        assert!((lapse.difficulty - f64::from(expected_lapse.memory.difficulty)).abs() < 1e-6);
        assert!(lapse.stability < first.stability);
        assert!(lapse.interval_days < first.interval_days);

        apply_outcome(&mut card, &lapse);
        let t_relearn = t_review + MS_PER_DAY;
        let expected_relearn = raw_fsrs
            .next_states(
                Some(MemoryState {
                    stability: card.stability as f32,
                    difficulty: card.difficulty as f32,
                }),
                DEFAULT_DESIRED_RETENTION as f32,
                1,
            )
            .unwrap()
            .good;

        let relearn = scheduler.schedule(&card, Rating::Good, t_relearn).unwrap();
        assert_eq!(relearn.lapses, 1);
        assert_eq!(relearn.reps, 3);
        assert!((relearn.stability - f64::from(expected_relearn.memory.stability)).abs() < 1e-6);
        assert!((relearn.difficulty - f64::from(expected_relearn.memory.difficulty)).abs() < 1e-6);
        assert_eq!(relearn.last_review, t_relearn);
    }
}
