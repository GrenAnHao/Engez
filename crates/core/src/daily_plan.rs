use std::collections::HashSet;

use rand::Rng;
use rand::seq::SliceRandom;
use uuid::Uuid;

use crate::model::{Card, DailyPlan, Item, ItemKind, Segment};

pub const MAX_DUE_CARDS: usize = 50;
pub const MAX_NEW_CARDS: usize = 20;
pub const MAX_LISTENING_MATERIALS: usize = 2;
pub const MAX_SEGMENTS_PER_MATERIAL: usize = 5;
pub const MAX_SPEAKING_PROMPTS: usize = 3;

#[derive(Debug, Clone)]
pub struct DailyPlanInput {
    pub now_ms: i64,
    pub due_cards: Vec<Card>,
    pub new_cards: Vec<Card>,
    /// Ordered list of `(material_id, segments)` preserving material selection order.
    pub segments_by_material: Vec<(Uuid, Vec<Segment>)>,
    pub completed_segment_ids: HashSet<Uuid>,
    pub speaking_prompts: Vec<Item>,
    pub completed_speaking_item_ids_today: HashSet<Uuid>,
}

pub fn build_daily_plan(input: DailyPlanInput) -> DailyPlan {
    let mut rng = rand::thread_rng();
    build_daily_plan_with_rng(input, &mut rng)
}

pub fn build_daily_plan_with_rng<R: Rng + ?Sized>(input: DailyPlanInput, rng: &mut R) -> DailyPlan {
    let mut due_cards: Vec<Card> = input
        .due_cards
        .into_iter()
        .filter(|c| c.due <= input.now_ms)
        .collect();
    due_cards.sort_by_key(|c| (c.due, c.created_at, c.id));
    due_cards.truncate(MAX_DUE_CARDS);

    let mut new_cards: Vec<Card> = input
        .new_cards
        .into_iter()
        .filter(|c| c.reps == 0)
        .collect();
    new_cards.sort_by_key(|c| (c.created_at, c.id));
    new_cards.truncate(MAX_NEW_CARDS);

    let mut listening_segments = Vec::new();
    let mut picked_materials = 0usize;
    for (_mat_id, mut segs) in input.segments_by_material {
        if picked_materials >= MAX_LISTENING_MATERIALS {
            break;
        }
        segs.sort_by_key(|s| s.idx);
        let pending: Vec<Segment> = segs
            .into_iter()
            .filter(|s| !input.completed_segment_ids.contains(&s.id))
            .take(MAX_SEGMENTS_PER_MATERIAL)
            .collect();
        if !pending.is_empty() {
            listening_segments.extend(pending);
            picked_materials += 1;
        }
    }

    let mut speaking_prompts: Vec<Item> = input
        .speaking_prompts
        .into_iter()
        .filter(|item| {
            item.kind == ItemKind::SpeakingPrompt
                && !input.completed_speaking_item_ids_today.contains(&item.id)
        })
        .collect();
    speaking_prompts.shuffle(rng);
    speaking_prompts.truncate(MAX_SPEAKING_PROMPTS);

    DailyPlan {
        due_cards,
        new_cards,
        listening_segments,
        speaking_prompts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CardType;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn card(due: i64, created_at: i64, reps: i32) -> Card {
        Card {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            card_type: CardType::Word,
            front: "f".to_owned(),
            back: "b".to_owned(),
            due,
            stability: 0.0,
            difficulty: 0.0,
            reps,
            lapses: 0,
            last_review: None,
            created_at,
        }
    }

    fn seg(material_id: Uuid, idx: i32) -> Segment {
        Segment {
            id: Uuid::new_v4(),
            material_id,
            idx,
            start_ms: i64::from(idx) * 1000,
            end_ms: i64::from(idx + 1) * 1000,
            text: format!("seg {idx}"),
            translation: None,
        }
    }

    fn prompt(idx: usize) -> Item {
        Item {
            id: Uuid::new_v4(),
            kind: ItemKind::SpeakingPrompt,
            text: format!("prompt {idx}"),
            translation: None,
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: idx as i64,
        }
    }

    #[test]
    fn applies_caps_ordering_grouping_and_completion_filters() {
        let now_ms = 10_000;
        let due_cards: Vec<Card> = (0..65)
            .map(|i| card(now_ms - i * 10, i, 1))
            .chain(std::iter::once(card(now_ms + 500, 999, 1)))
            .collect();
        let new_cards: Vec<Card> = (0..30)
            .map(|i| card(now_ms, 1_000 - i, 0))
            .chain(std::iter::once(card(now_ms, 1, 2)))
            .collect();

        let m1 = Uuid::new_v4();
        let m2 = Uuid::new_v4();
        let m3 = Uuid::new_v4();
        let m1_segs: Vec<Segment> = (0..7).map(|i| seg(m1, i)).collect();
        let m2_segs: Vec<Segment> = (0..6).map(|i| seg(m2, i)).collect();
        let m3_segs: Vec<Segment> = (0..5).map(|i| seg(m3, i)).collect();
        let mut completed_segment_ids = HashSet::new();
        // Complete all of m1 so m2 and m3 become the first 2 pending materials.
        for s in &m1_segs {
            completed_segment_ids.insert(s.id);
        }

        let prompts: Vec<Item> = (0..5).map(prompt).collect();
        let mut completed_speaking = HashSet::new();
        completed_speaking.insert(prompts[0].id);

        let mut rng = StdRng::seed_from_u64(42);
        let plan = build_daily_plan_with_rng(
            DailyPlanInput {
                now_ms,
                due_cards,
                new_cards,
                segments_by_material: vec![(m1, m1_segs), (m2, m2_segs), (m3, m3_segs)],
                completed_segment_ids,
                speaking_prompts: prompts.clone(),
                completed_speaking_item_ids_today: completed_speaking,
            },
            &mut rng,
        );

        assert_eq!(plan.due_cards.len(), 50);
        assert!(plan.due_cards.iter().all(|c| c.due <= now_ms));
        assert!(plan.due_cards.windows(2).all(|w| w[0].due <= w[1].due));

        assert_eq!(plan.new_cards.len(), 20);
        assert!(plan.new_cards.iter().all(|c| c.reps == 0));
        assert!(
            plan.new_cards
                .windows(2)
                .all(|w| w[0].created_at <= w[1].created_at)
        );

        assert_eq!(plan.listening_segments.len(), 10);
        assert_eq!(
            plan.listening_segments
                .iter()
                .filter(|s| s.material_id == m2)
                .count(),
            5
        );
        assert_eq!(
            plan.listening_segments
                .iter()
                .filter(|s| s.material_id == m3)
                .count(),
            5
        );
        assert!(plan.listening_segments.iter().all(|s| s.material_id != m1));

        assert_eq!(plan.speaking_prompts.len(), 3);
        assert!(plan.speaking_prompts.iter().all(|p| p.id != prompts[0].id));
    }
}
