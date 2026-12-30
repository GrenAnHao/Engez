use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::curriculum::{CurriculumUnit, ExerciseKind, UnitProgress, UnitStage};
use crate::model::{Card, DailyPlan};
use crate::profile::{CefrLevel, LearnerProfile, ListeningDrillKind, StageProfile};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuidedStep {
    WarmupReview,
    UnitListenRead,
    UnitVocab,
    UnitDrill,
    UnitSpeaking,
    Summary,
}

impl GuidedStep {
    pub const fn label_zh(&self) -> &'static str {
        match self {
            Self::WarmupReview => "热身复习",
            Self::UnitListenRead => "听读输入",
            Self::UnitVocab => "核心词组",
            Self::UnitDrill => "阶梯练习",
            Self::UnitSpeaking => "开口表达",
            Self::Summary => "本课结算",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuidedSession {
    pub unit_id: Option<String>,
    pub unit_title: String,
    pub cefr: CefrLevel,
    pub steps: Vec<GuidedStep>,
    pub current_step_idx: usize,
    pub warmup_cards: Vec<Card>,
    pub drill_indices: Vec<usize>,
    pub drill_correct: usize,
    pub drill_total: usize,
    pub started_at_ms: i64,
}

impl GuidedSession {
    pub fn current_step(&self) -> Option<&GuidedStep> {
        self.steps.get(self.current_step_idx)
    }

    pub fn advance(&mut self) -> bool {
        if self.current_step_idx + 1 < self.steps.len() {
            self.current_step_idx += 1;
            true
        } else {
            false
        }
    }

    pub fn is_complete(&self) -> bool {
        matches!(self.current_step(), Some(GuidedStep::Summary))
    }

    pub fn score_percent(&self) -> i32 {
        if self.drill_total == 0 {
            100
        } else {
            ((self.drill_correct as f64 / self.drill_total as f64) * 100.0).round() as i32
        }
    }
}

/// Builds a distraction-free guided session combining due/new review cards and the active unit.
/// Skips `WarmupReview` gracefully when no cards are due or queued.
pub fn build_guided_session(
    plan: &DailyPlan,
    unit: Option<&CurriculumUnit>,
    cefr: CefrLevel,
    warmup_cap: usize,
    now_ms: i64,
) -> GuidedSession {
    let mut seen = HashSet::new();
    let mut warmup_cards = Vec::new();
    for card in plan.due_cards.iter().chain(plan.new_cards.iter()) {
        if warmup_cards.len() >= warmup_cap {
            break;
        }
        if seen.insert(card.id) {
            warmup_cards.push(card.clone());
        }
    }

    let mut steps = Vec::new();
    if !warmup_cards.is_empty() {
        steps.push(GuidedStep::WarmupReview);
    }

    let (unit_id, unit_title, drill_indices) = if let Some(u) = unit {
        steps.push(GuidedStep::UnitListenRead);
        if !u.payload.key_vocab.is_empty() {
            steps.push(GuidedStep::UnitVocab);
        }
        let stage = StageProfile::for_level(cefr);
        let preferred: Vec<usize> = u
            .payload
            .exercises
            .iter()
            .enumerate()
            .filter(|(_, ex)| match stage.listening_drill {
                ListeningDrillKind::Choice | ListeningDrillKind::Cloze => matches!(
                    ex.kind,
                    ExerciseKind::MultipleChoice | ExerciseKind::Cloze | ExerciseKind::WordOrder
                ),
                ListeningDrillKind::ShortDictation | ListeningDrillKind::FullDictation => true,
            })
            .map(|(idx, _)| idx)
            .collect();
        let drill_indices = if preferred.is_empty() {
            (0..u.payload.exercises.len()).collect()
        } else {
            preferred
        };
        if !drill_indices.is_empty() {
            steps.push(GuidedStep::UnitDrill);
        }
        if !u.payload.speaking_prompts.is_empty() {
            steps.push(GuidedStep::UnitSpeaking);
        }
        (Some(u.id.clone()), u.title.clone(), drill_indices)
    } else {
        (None, "每日复习".to_owned(), Vec::new())
    };
    steps.push(GuidedStep::Summary);

    GuidedSession {
        unit_id,
        unit_title,
        cefr,
        steps,
        current_step_idx: 0,
        warmup_cards,
        drill_total: drill_indices.len(),
        drill_indices,
        drill_correct: 0,
        started_at_ms: now_ms,
    }
}

use crate::dictation::normalize_tokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakingPromptCheck {
    pub word_count: usize,
    pub matched_keywords: Vec<String>,
    pub missing_keywords: Vec<String>,
    pub coverage_pct: u8,
    pub passed: bool,
}

/// Evaluates a learner's spoken or typed response offline using word count and
/// case-insensitive keyword/phrase coverage.
pub fn evaluate_speaking_response(
    response: &str,
    keywords: &[String],
    _template: &str,
) -> SpeakingPromptCheck {
    let tokens = normalize_tokens(response);
    let word_count = tokens.len();
    let normalized_text = tokens.join(" ");

    let mut matched_keywords = Vec::new();
    let mut missing_keywords = Vec::new();
    for raw_kw in keywords {
        let kw = raw_kw.trim();
        if kw.is_empty() {
            continue;
        }
        let kw_norm = normalize_tokens(kw).join(" ");
        let hit = if kw_norm.is_empty() {
            false
        } else if kw_norm.contains(' ') {
            normalized_text.contains(&kw_norm)
        } else {
            tokens.iter().any(|t| t == &kw_norm)
        };
        if hit {
            matched_keywords.push(kw.to_owned());
        } else {
            missing_keywords.push(kw.to_owned());
        }
    }

    let total_kw = matched_keywords.len() + missing_keywords.len();
    let empty_pct = if word_count >= 3 { 100 } else { 0 };
    let coverage_pct =
        crate::stats::percent_ratio(matched_keywords.len(), total_kw, empty_pct) as u8;
    let passed = word_count >= 3 && (total_kw == 0 || !matched_keywords.is_empty());

    SpeakingPromptCheck {
        word_count,
        matched_keywords,
        missing_keywords,
        coverage_pct,
        passed,
    }
}

/// Default number of most-recently-studied units de-prioritized during post-completion rotation.
pub const POST_COMPLETION_RECENT_WINDOW: usize = 3;

/// Best-score threshold at or above which a completed unit is considered mastered.
pub const UNIT_MASTERY_SCORE: i32 = 80;

/// Selects the next recommended unit for the learner.
///
/// Priority order among not-completed units:
/// 1. `far_band` (`0` when `level_dist <= 1`, `1` when more than 1 CEFR level away) — units within
///    one level of the learner's CEFR always come before far-away units.
/// 2. Within that band, `goal_rank` (preferred goal match first) beats `level_dist`.
/// 3. `in_progress_rank` (`InProgress` before `NotStarted`), then `level_dist`, then `u.ord`.
///
/// When every candidate unit is already `Completed`, deterministically rotates review units within
/// the `level_dist <= 1` tolerance pool (falling back to all units if the tolerance pool is empty)
/// using `(recent_rank, unmastered_rank, last_activity_ms, goal_rank, level_dist, u.ord, u.id)`
/// with [`POST_COMPLETION_RECENT_WINDOW`].
pub fn select_next_recommended_unit<'a>(
    units: &'a [CurriculumUnit],
    progress: &[UnitProgress],
    profile: &LearnerProfile,
) -> Option<&'a CurriculumUnit> {
    select_next_recommended_unit_with_recent_window(
        units,
        progress,
        profile,
        POST_COMPLETION_RECENT_WINDOW,
    )
}

/// Pure, configurable-window variant of [`select_next_recommended_unit`].
pub fn select_next_recommended_unit_with_recent_window<'a>(
    units: &'a [CurriculumUnit],
    progress: &[UnitProgress],
    profile: &LearnerProfile,
    recent_window: usize,
) -> Option<&'a CurriculumUnit> {
    if units.is_empty() {
        return None;
    }
    let progress_map: HashMap<&str, &UnitProgress> =
        progress.iter().map(|p| (p.unit_id.as_str(), p)).collect();
    select_next_recommended_unit_by_progress_with_recent_window(
        units,
        |id| progress_map.get(id).copied(),
        profile,
        recent_window,
    )
}

/// Zero-allocation variant of [`select_next_recommended_unit`] accepting a `UnitProgress` lookup.
pub fn select_next_recommended_unit_by_progress<'a, 'p, F: Fn(&str) -> Option<&'p UnitProgress>>(
    units: &'a [CurriculumUnit],
    progress_of: F,
    profile: &LearnerProfile,
) -> Option<&'a CurriculumUnit> {
    select_next_recommended_unit_by_progress_with_recent_window(
        units,
        progress_of,
        profile,
        POST_COMPLETION_RECENT_WINDOW,
    )
}

/// Zero-allocation, configurable-window variant accepting a `UnitProgress` lookup.
pub fn select_next_recommended_unit_by_progress_with_recent_window<
    'a,
    'p,
    F: Fn(&str) -> Option<&'p UnitProgress>,
>(
    units: &'a [CurriculumUnit],
    progress_of: F,
    profile: &LearnerProfile,
    recent_window: usize,
) -> Option<&'a CurriculumUnit> {
    if units.is_empty() {
        return None;
    }
    let goal_match = |tag: &str| profile.goals.iter().any(|g| g.as_str() == tag);
    let level_dist =
        |u: &CurriculumUnit| (u.cefr.index() as i32 - profile.cefr_level.index() as i32).abs();
    let stage_of = |id: &str| {
        progress_of(id)
            .map(|p| p.stage)
            .unwrap_or(UnitStage::NotStarted)
    };

    if let Some(pick) = units
        .iter()
        .filter(|u| stage_of(&u.id) != UnitStage::Completed)
        .min_by_key(|u| {
            let level_dist = level_dist(u);
            let far_band = i32::from(level_dist > 1);
            let goal_rank = i32::from(!goal_match(&u.goal_tag));
            let in_progress_rank = i32::from(stage_of(&u.id) != UnitStage::InProgress);
            (far_band, goal_rank, in_progress_rank, level_dist, u.ord)
        })
    {
        return Some(pick);
    }

    // All candidate units are Completed: rotate deterministically within tolerance pool.
    let tolerance_pool: Vec<&CurriculumUnit> = units
        .iter()
        .filter(|u| stage_of(&u.id) == UnitStage::Completed && level_dist(u) <= 1)
        .collect();
    let pool: Vec<&CurriculumUnit> = if tolerance_pool.is_empty() {
        units.iter().collect()
    } else {
        tolerance_pool
    };

    let last_activity_ms = |p: Option<&UnitProgress>| -> i64 {
        p.map(|p| p.completed_at.unwrap_or(0).max(p.updated_at).max(0))
            .unwrap_or(0)
    };
    let unmastered_rank = |p: Option<&UnitProgress>| -> i32 {
        // 0 = unmastered (best_score None or < UNIT_MASTERY_SCORE), 1 = mastered (>= UNIT_MASTERY_SCORE)
        i32::from(
            p.and_then(|p| p.best_score)
                .is_some_and(|s| s >= UNIT_MASTERY_SCORE),
        )
    };

    let recent_ids: HashSet<&str> = if recent_window == 0 {
        HashSet::new()
    } else {
        let mut by_recency = pool.clone();
        by_recency.sort_by_key(|u| {
            let activity = last_activity_ms(progress_of(&u.id));
            (std::cmp::Reverse(activity), u.ord, u.id.as_str())
        });
        by_recency
            .into_iter()
            .take(recent_window.min(pool.len()))
            .map(|u| u.id.as_str())
            .collect()
    };

    pool.into_iter().min_by_key(|u| {
        let p = progress_of(&u.id);
        (
            i32::from(recent_ids.contains(u.id.as_str())),
            unmastered_rank(p),
            last_activity_ms(p),
            i32::from(!goal_match(&u.goal_tag)),
            level_dist(u),
            u.ord,
            u.id.as_str(),
        )
    })
}

/// Selects the next recommended unit using a caller-provided unit-stage lookup.
pub fn select_next_recommended_unit_by<'a, F: Fn(&str) -> UnitStage>(
    units: &'a [CurriculumUnit],
    stage_of: F,
    profile: &LearnerProfile,
) -> Option<&'a CurriculumUnit> {
    if units.is_empty() {
        return None;
    }
    let goal_match = |tag: &str| profile.goals.iter().any(|g| g.as_str() == tag);

    units
        .iter()
        .filter(|u| stage_of(&u.id) != UnitStage::Completed)
        .min_by_key(|u| {
            let level_dist = (u.cefr.index() as i32 - profile.cefr_level.index() as i32).abs();
            let far_band = i32::from(level_dist > 1);
            let goal_rank = i32::from(!goal_match(&u.goal_tag));
            let in_progress_rank = i32::from(stage_of(&u.id) != UnitStage::InProgress);
            (far_band, goal_rank, in_progress_rank, level_dist, u.ord)
        })
        .or_else(|| units.iter().find(|u| u.cefr == profile.cefr_level))
        .or_else(|| units.first())
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::curriculum::{
        UnitExercise, UnitKeyExpression, UnitLine, UnitOrigin, UnitPayload, UnitSpeakingPrompt,
    };
    use crate::model::CardType;

    fn dummy_unit(id: &str, cefr: CefrLevel, goal: &str, ord: i32) -> CurriculumUnit {
        CurriculumUnit {
            id: id.into(),
            slug: id.into(),
            title: format!("Unit {id}"),
            cefr,
            goal_tag: goal.into(),
            ord,
            est_minutes: 10,
            origin: UnitOrigin::Builtin,
            summary: "summary".into(),
            payload: UnitPayload {
                lines: vec![UnitLine {
                    speaker: Some("A".into()),
                    text: "Hello there.".into(),
                    translation: "你好。".into(),
                }],
                key_vocab: vec![UnitKeyExpression {
                    lemma: "hello".into(),
                    phrase: "hello there".into(),
                    meaning: "你好".into(),
                    note: None,
                }],
                exercises: vec![
                    UnitExercise {
                        id: "e1".into(),
                        kind: ExerciseKind::MultipleChoice,
                        prompt: "Pick".into(),
                        audio_text: None,
                        options: vec!["a".into(), "b".into()],
                        answer: "a".into(),
                        explanation: None,
                    },
                    UnitExercise {
                        id: "e2".into(),
                        kind: ExerciseKind::Dictation,
                        prompt: "Type".into(),
                        audio_text: Some("Hello there.".into()),
                        options: Vec::new(),
                        answer: "Hello there.".into(),
                        explanation: None,
                    },
                ],
                speaking_prompts: vec![UnitSpeakingPrompt {
                    prompt_zh: "打个招呼".into(),
                    prompt_en: "Greet a friend".into(),
                    template_a1: "Hello there!".into(),
                    keywords_a2: vec!["hello".into()],
                    hint_b1: "Keep it warm.".into(),
                }],
            },
            created_at: 0,
        }
    }

    #[test]
    fn guided_session_skips_empty_warmup_and_adapts_drills() {
        let empty_plan = DailyPlan {
            due_cards: Vec::new(),
            new_cards: Vec::new(),
            listening_segments: Vec::new(),
            speaking_prompts: Vec::new(),
        };
        let unit = dummy_unit("u1", CefrLevel::A1, "daily", 1);
        let s = build_guided_session(&empty_plan, Some(&unit), CefrLevel::A1, 10, 0);
        assert_eq!(s.steps[0], GuidedStep::UnitListenRead);
        assert!(!s.steps.contains(&GuidedStep::WarmupReview));
        assert_eq!(s.drill_indices, vec![0]);

        let with_card = DailyPlan {
            due_cards: vec![Card {
                id: Uuid::new_v4(),
                item_id: Uuid::new_v4(),
                card_type: CardType::Word,
                front: "hi".into(),
                back: "你好".into(),
                due: 0,
                stability: 0.0,
                difficulty: 0.0,
                reps: 0,
                lapses: 0,
                last_review: None,
                created_at: 0,
            }],
            new_cards: Vec::new(),
            listening_segments: Vec::new(),
            speaking_prompts: Vec::new(),
        };
        let s2 = build_guided_session(&with_card, Some(&unit), CefrLevel::B2, 10, 0);
        assert_eq!(s2.steps[0], GuidedStep::WarmupReview);
        assert_eq!(s2.drill_indices, vec![0, 1]);
    }

    #[test]
    fn recommended_unit_prefers_level_and_skips_completed() {
        let u1 = dummy_unit("a1-1", CefrLevel::A1, "daily", 1);
        let u2 = dummy_unit("b1-1", CefrLevel::B1, "daily", 1);
        let u3 = dummy_unit("b1-2", CefrLevel::B1, "career", 2);
        let units = vec![u1, u2, u3];
        let progress = vec![UnitProgress {
            unit_id: "b1-1".into(),
            stage: UnitStage::Completed,
            best_score: Some(90),
            last_step_idx: 4,
            completed_at: Some(10),
            updated_at: 10,
        }];
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };

        let pick = select_next_recommended_unit(&units, &progress, &profile).unwrap();
        assert_eq!(pick.id, "b1-2");
    }

    #[test]
    fn a1_and_a2_filter_keeps_cloze_and_word_order_and_drops_dictation() {
        let empty_plan = DailyPlan {
            due_cards: Vec::new(),
            new_cards: Vec::new(),
            listening_segments: Vec::new(),
            speaking_prompts: Vec::new(),
        };
        let mut unit = dummy_unit("u-mix", CefrLevel::A2, "daily", 1);
        unit.payload.exercises = vec![
            UnitExercise {
                id: "mc".into(),
                kind: ExerciseKind::MultipleChoice,
                prompt: "mc".into(),
                audio_text: None,
                options: vec!["a".into(), "b".into()],
                answer: "a".into(),
                explanation: None,
            },
            UnitExercise {
                id: "cl".into(),
                kind: ExerciseKind::Cloze,
                prompt: "____".into(),
                audio_text: None,
                options: vec!["a".into(), "b".into()],
                answer: "a".into(),
                explanation: None,
            },
            UnitExercise {
                id: "wo".into(),
                kind: ExerciseKind::WordOrder,
                prompt: "wo".into(),
                audio_text: None,
                options: vec!["a".into(), "b".into()],
                answer: "a b".into(),
                explanation: None,
            },
            UnitExercise {
                id: "di".into(),
                kind: ExerciseKind::Dictation,
                prompt: "di".into(),
                audio_text: Some("hello".into()),
                options: Vec::new(),
                answer: "hello".into(),
                explanation: None,
            },
        ];
        let a1 = build_guided_session(&empty_plan, Some(&unit), CefrLevel::A1, 8, 0);
        assert_eq!(a1.drill_indices, vec![0, 1, 2]);
        let a2 = build_guided_session(&empty_plan, Some(&unit), CefrLevel::A2, 8, 0);
        assert_eq!(a2.drill_indices, vec![0, 1, 2]);
        let b1 = build_guided_session(&empty_plan, Some(&unit), CefrLevel::B1, 8, 0);
        assert_eq!(b1.drill_indices, vec![0, 1, 2, 3]);
    }

    #[test]
    fn evaluate_speaking_response_checks_word_count_and_keywords() {
        let kws = vec![
            "small".to_owned(),
            "please".to_owned(),
            "pay by card".to_owned(),
        ];
        let good = evaluate_speaking_response(
            "Hi, a small coffee, please. Can I pay by card?",
            &kws,
            "Hello, a small hot tea, please. Can I pay by card?",
        );
        assert!(good.passed);
        assert_eq!(good.coverage_pct, 100);
        assert!(good.missing_keywords.is_empty());

        let partial = evaluate_speaking_response("I want a small hot latte.", &kws, "");
        assert!(partial.passed);
        assert_eq!(partial.matched_keywords, vec!["small"]);
        assert_eq!(partial.missing_keywords, vec!["please", "pay by card"]);

        let too_short = evaluate_speaking_response("small please", &kws, "");
        assert!(!too_short.passed);
    }
    #[test]
    fn goal_match_beats_level_dist_within_one_level_tolerance_both_directions() {
        // B1 career learner: exact-level non-goal daily unit (ord 1) vs one-level-away goal career unit (ord 5).
        let u_same_non_goal = dummy_unit("b1-daily", CefrLevel::B1, "daily", 1);
        let u_above_goal = dummy_unit("b2-career", CefrLevel::B2, "career", 5);
        let u_below_goal = dummy_unit("a2-career", CefrLevel::A2, "career", 6);
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units_up = vec![u_same_non_goal.clone(), u_above_goal.clone()];
        let pick_up = select_next_recommended_unit(&units_up, &[], &profile).unwrap();
        assert_eq!(
            pick_up.id, "b2-career",
            "B2 goal match beats B1 non-goal within tolerance"
        );

        let units_down = vec![u_same_non_goal, u_below_goal];
        let pick_down = select_next_recommended_unit(&units_down, &[], &profile).unwrap();
        assert_eq!(
            pick_down.id, "a2-career",
            "A2 goal match beats B1 non-goal within tolerance"
        );
    }

    #[test]
    fn far_band_prevents_jumping_two_levels_and_in_progress_breaks_goal_ties() {
        // B1 career learner: A1 career (dist 2, far_band=1) must lose to B2 daily (dist 1, far_band=0) and B1 daily (dist 0).
        let a1_far_goal = dummy_unit("a1-career-far", CefrLevel::A1, "career", 1);
        let b2_near_non_goal = dummy_unit("b2-daily-near", CefrLevel::B2, "daily", 2);
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units_far = vec![a1_far_goal.clone(), b2_near_non_goal.clone()];
        let pick_far = select_next_recommended_unit(&units_far, &[], &profile).unwrap();
        assert_eq!(
            pick_far.id, "b2-daily-near",
            "dist-1 non-goal beats dist-2 goal because far_band dominates"
        );

        // Tie-break within goal-matching band: InProgress wins over NotStarted even if ord is larger.
        let b1_goal_started = dummy_unit("b1-career-started", CefrLevel::B1, "career", 9);
        let b1_goal_fresh = dummy_unit("b1-career-fresh", CefrLevel::B1, "career", 1);
        let progress = vec![UnitProgress {
            unit_id: "b1-career-started".into(),
            stage: UnitStage::InProgress,
            best_score: Some(40),
            last_step_idx: 2,
            completed_at: None,
            updated_at: 100,
        }];
        let units_tie = vec![b1_goal_fresh, b1_goal_started];
        let pick_tie = select_next_recommended_unit(&units_tie, &progress, &profile).unwrap();
        assert_eq!(
            pick_tie.id, "b1-career-started",
            "InProgress beats NotStarted on equal goal & band"
        );

        // Completed goal-matching unit is skipped.
        let mut progress_completed = progress.clone();
        progress_completed[0].stage = UnitStage::Completed;
        let b1_goal_fresh2 = dummy_unit("b1-career-fresh", CefrLevel::B1, "career", 1);
        let units_comp = vec![b1_goal_started_from_id(), b1_goal_fresh2];
        let pick_comp =
            select_next_recommended_unit(&units_comp, &progress_completed, &profile).unwrap();
        assert_eq!(
            pick_comp.id, "b1-career-fresh",
            "Completed units skipped even if InProgress tiebreaker previously favored them"
        );
    }

    fn b1_goal_started_from_id() -> CurriculumUnit {
        dummy_unit("b1-career-started", CefrLevel::B1, "career", 9)
    }

    #[test]
    fn recommended_unit_by_stage_lookup_matches_progress_slice_lookup() {
        let units = vec![
            dummy_unit("u-a", CefrLevel::A2, "daily", 3),
            dummy_unit("u-b", CefrLevel::B1, "career", 2),
            dummy_unit("u-c", CefrLevel::B1, "career", 1),
        ];
        let progress = vec![UnitProgress {
            unit_id: "u-c".into(),
            stage: UnitStage::InProgress,
            best_score: Some(50),
            last_step_idx: 2,
            completed_at: None,
            updated_at: 1,
        }];
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let from_progress = select_next_recommended_unit(&units, &progress, &profile);
        let from_lookup = select_next_recommended_unit_by(
            &units,
            |id| match id {
                "u-c" => UnitStage::InProgress,
                _ => UnitStage::NotStarted,
            },
            &profile,
        );
        assert_eq!(from_progress.map(|u| &u.id), from_lookup.map(|u| &u.id));
        assert_eq!(from_lookup.map(|u| u.id.as_str()), Some("u-c"));

        let all_done = select_next_recommended_unit_by(&units, |_| UnitStage::Completed, &profile);
        assert_eq!(all_done.map(|u| u.id.as_str()), Some("u-b"));
    }

    fn completed_progress(
        unit_id: &str,
        best_score: Option<i32>,
        completed_at: Option<i64>,
        updated_at: i64,
    ) -> UnitProgress {
        UnitProgress {
            unit_id: unit_id.to_owned(),
            stage: UnitStage::Completed,
            best_score,
            last_step_idx: 5,
            completed_at,
            updated_at,
        }
    }

    #[test]
    fn core_recommendation_empty_and_non_completed_rules_unchanged() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        assert!(select_next_recommended_unit(&[], &[], &profile).is_none());
        assert!(select_next_recommended_unit_with_recent_window(&[], &[], &profile, 0).is_none());

        // When even one non-completed unit exists (even far away), rotation must not trigger.
        let units = vec![
            dummy_unit("b1-done-low", CefrLevel::B1, "career", 1),
            dummy_unit("b1-done-old", CefrLevel::B1, "career", 2),
            dummy_unit("c1-far-todo", CefrLevel::C1, "daily", 9),
        ];
        let progress = vec![
            completed_progress("b1-done-low", Some(50), Some(10), 10),
            completed_progress("b1-done-old", Some(50), Some(20), 20),
        ];
        let pick = select_next_recommended_unit(&units, &progress, &profile).unwrap();
        assert_eq!(pick.id, "c1-far-todo");

        // Tolerance-pool preference and non-empty fallback when tolerance pool is empty.
        let far_only_units = vec![
            dummy_unit("a1-far-1", CefrLevel::A1, "career", 1),
            dummy_unit("c1-far-2", CefrLevel::C1, "career", 2),
        ];
        let far_progress = vec![
            completed_progress("a1-far-1", Some(90), Some(200), 200),
            completed_progress("c1-far-2", Some(70), Some(100), 100),
        ];
        let far_pick = select_next_recommended_unit_with_recent_window(
            &far_only_units,
            &far_progress,
            &profile,
            1,
        )
        .unwrap();
        assert_eq!(far_pick.id, "c1-far-2");

        // When tolerance pool is non-empty, far completed units are never picked even if unmastered/older.
        let mixed_band_units = vec![
            dummy_unit("a1-far-unmastered", CefrLevel::A1, "career", 1),
            dummy_unit("b1-near-mastered", CefrLevel::B1, "daily", 2),
        ];
        let mixed_band_progress = vec![
            completed_progress("a1-far-unmastered", Some(40), Some(10), 10),
            completed_progress("b1-near-mastered", Some(95), Some(500), 500),
        ];
        let near_pick =
            select_next_recommended_unit(&mixed_band_units, &mixed_band_progress, &profile)
                .unwrap();
        assert_eq!(near_pick.id, "b1-near-mastered");
    }

    #[test]
    fn all_completed_rotates_by_window_unmastered_and_oldest_activity() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units = vec![
            dummy_unit("u-recent-low", CefrLevel::B1, "career", 1),
            dummy_unit("u-out-mastered", CefrLevel::B1, "career", 2),
            dummy_unit("u-out-low-newer", CefrLevel::B1, "career", 3),
            dummy_unit("u-out-low-older", CefrLevel::B1, "career", 4),
        ];
        let progress = vec![
            completed_progress("u-recent-low", Some(60), Some(400), 400),
            completed_progress("u-out-mastered", Some(90), Some(100), 100),
            completed_progress("u-out-low-newer", Some(70), Some(300), 300),
            completed_progress("u-out-low-older", Some(75), Some(200), 200),
        ];
        let pick = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 1)
            .unwrap();
        assert_eq!(pick.id, "u-out-low-older");
    }

    #[test]
    fn rotation_unmastered_threshold_none_79_80_and_null_timestamps() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units = vec![
            dummy_unit("u-80", CefrLevel::B1, "career", 1),
            dummy_unit("u-95", CefrLevel::B1, "career", 2),
            dummy_unit("u-79", CefrLevel::B1, "daily", 3),
            dummy_unit("u-none", CefrLevel::B1, "daily", 4),
        ];
        let progress = vec![
            completed_progress("u-80", Some(80), Some(100), 100),
            completed_progress("u-95", Some(95), Some(100), 100),
            completed_progress("u-79", Some(79), Some(150), 150),
            completed_progress("u-none", None, Some(200), 200),
        ];
        // Window 0: unmastered (79 and None) beat mastered (80 and 95); between 79 and None, 79 is older.
        let pick = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 0)
            .unwrap();
        assert_eq!(pick.id, "u-79");

        // Missing/zero/negative timestamps clamp to 0 and tie-break by goal -> level_dist -> ord -> id.
        let units_ts = vec![
            dummy_unit("u-daily-zero", CefrLevel::B1, "daily", 1),
            dummy_unit("u-career-far", CefrLevel::A2, "career", 2),
            dummy_unit("u-career-exact", CefrLevel::B1, "career", 3),
        ];
        let progress_ts = vec![
            completed_progress("u-daily-zero", Some(90), None, 0),
            completed_progress("u-career-far", Some(90), Some(-50), -10),
            completed_progress("u-career-exact", Some(90), None, -5),
        ];
        let pick_ts =
            select_next_recommended_unit_with_recent_window(&units_ts, &progress_ts, &profile, 0)
                .unwrap();
        assert_eq!(pick_ts.id, "u-career-exact");
    }

    #[test]
    fn rotation_recency_uses_max_of_completed_and_updated_at() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Daily],
            ..LearnerProfile::default()
        };
        let units = vec![
            dummy_unit("u-a-replayed", CefrLevel::B1, "daily", 1),
            dummy_unit("u-b-stale", CefrLevel::B1, "daily", 2),
        ];
        // A has older completed_at (10) but very recent updated_at (900) from replay.
        // B has newer completed_at (100) but untouched updated_at (100).
        let progress = vec![
            completed_progress("u-a-replayed", Some(70), Some(10), 900),
            completed_progress("u-b-stale", Some(70), Some(100), 100),
        ];
        let pick = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 0)
            .unwrap();
        assert_eq!(pick.id, "u-b-stale");
    }

    #[test]
    fn rotation_window_priority_precedes_unmastered_and_relaxes_safely() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units = vec![
            dummy_unit("u-a-recent-unmastered", CefrLevel::B1, "career", 1),
            dummy_unit("u-b-older-mastered", CefrLevel::B1, "career", 2),
        ];
        let mut progress = vec![
            completed_progress("u-a-recent-unmastered", Some(60), Some(500), 500),
            completed_progress("u-b-older-mastered", Some(95), Some(100), 100),
        ];
        // Window 1: A is inside the recent window, so B (outside window, even though mastered) wins.
        let pick = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 1)
            .unwrap();
        assert_eq!(pick.id, "u-b-older-mastered");

        // Pool size 2 with window 3 or 10 relaxes gracefully (never returns None) and alternates when updated_at advances.
        let p3 = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 3)
            .unwrap();
        let p10 = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 10)
            .unwrap();
        assert_eq!(p3.id, "u-a-recent-unmastered");
        assert_eq!(p10.id, "u-a-recent-unmastered");

        // Master A and advance its updated_at -> next pick rotates to B.
        progress[0].best_score = Some(90);
        progress[0].updated_at = 600;
        let next = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 3)
            .unwrap();
        assert_eq!(next.id, "u-b-older-mastered");
        // Advance B past A -> rotates back to A.
        progress[1].updated_at = 700;
        let next2 = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 3)
            .unwrap();
        assert_eq!(next2.id, "u-a-recent-unmastered");

        // Window 0 excludes nothing.
        let p0 = select_next_recommended_unit_with_recent_window(&units, &progress, &profile, 0)
            .unwrap();
        assert_eq!(p0.id, "u-a-recent-unmastered");
    }

    #[test]
    fn rotation_default_window_3_cycles_without_repeating_recent_three() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Daily],
            ..LearnerProfile::default()
        };
        let units: Vec<CurriculumUnit> = (1..=6)
            .map(|i| dummy_unit(&format!("u-{i}"), CefrLevel::B1, "daily", i))
            .collect();
        let mut progress: Vec<UnitProgress> = (1..=6)
            .map(|i| {
                let ts = (i as i64) * 100;
                completed_progress(&format!("u-{i}"), Some(90), Some(ts), ts)
            })
            .collect();

        let mut clock = 700i64;
        let mut chosen = Vec::new();
        for step in 0..12 {
            // Compute the 3 most recent units before selection.
            let mut ranked: Vec<(&str, i64)> = progress
                .iter()
                .map(|p| {
                    (
                        p.unit_id.as_str(),
                        p.completed_at.unwrap_or(0).max(p.updated_at),
                    )
                })
                .collect();
            ranked.sort_by_key(|(id, ts)| (std::cmp::Reverse(*ts), *id));
            let recent3: HashSet<String> = ranked
                .iter()
                .take(POST_COMPLETION_RECENT_WINDOW)
                .map(|(id, _)| (*id).to_owned())
                .collect();

            let pick = select_next_recommended_unit(&units, &progress, &profile).unwrap();
            if step == 0 {
                assert_eq!(pick.id, "u-1");
            }
            assert!(
                !recent3.contains(&pick.id),
                "step {step}: picked {} which is inside recent-3 window {:?}",
                pick.id,
                recent3
            );
            chosen.push(pick.id.clone());
            clock += 100;
            progress
                .iter_mut()
                .find(|p| p.unit_id == pick.id)
                .unwrap()
                .updated_at = clock;
        }
        let first_four: HashSet<&str> = chosen.iter().take(4).map(String::as_str).collect();
        assert_eq!(
            first_four.len(),
            4,
            "first 4 rounds must pick 4 distinct units"
        );
    }

    #[test]
    fn rotation_is_pure_and_invariant_to_input_permutations() {
        let profile = LearnerProfile {
            cefr_level: CefrLevel::B1,
            goals: vec![crate::profile::LearnerGoal::Career],
            ..LearnerProfile::default()
        };
        let units = vec![
            dummy_unit("u-1", CefrLevel::A2, "career", 2),
            dummy_unit("u-2", CefrLevel::B1, "daily", 1),
            dummy_unit("u-3", CefrLevel::B1, "career", 3),
            dummy_unit("u-4", CefrLevel::B2, "career", 4),
            dummy_unit("u-5", CefrLevel::B1, "career", 5),
        ];
        let progress = vec![
            completed_progress("u-1", Some(75), Some(100), 100),
            completed_progress("u-2", Some(75), Some(100), 100),
            completed_progress("u-3", Some(90), Some(300), 300),
            completed_progress("u-4", Some(60), Some(400), 400),
            completed_progress("u-5", Some(85), Some(500), 500),
        ];
        let units_before = units.clone();
        let progress_before = progress.clone();
        let baseline = select_next_recommended_unit(&units, &progress, &profile)
            .unwrap()
            .id
            .clone();
        assert_eq!(units, units_before);
        assert_eq!(progress, progress_before);

        // Reverse and rotate both slices independently.
        let mut units_rev = units.clone();
        units_rev.reverse();
        let mut prog_rev = progress.clone();
        prog_rev.reverse();
        assert_eq!(
            select_next_recommended_unit(&units_rev, &prog_rev, &profile)
                .unwrap()
                .id,
            baseline
        );
        for shift in 1..units.len() {
            let mut u_rot = units.clone();
            u_rot.rotate_left(shift);
            let mut p_rot = progress.clone();
            p_rot.rotate_right(shift);
            assert_eq!(
                select_next_recommended_unit(&u_rot, &p_rot, &profile)
                    .unwrap()
                    .id,
                baseline
            );
        }
    }
}
