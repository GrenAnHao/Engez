use super::common;

use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::paths::AppPaths;
use english_core::{CefrLevel, LearnerGoal, UnitProgress, UnitStage};
use tempfile::tempdir;

#[test]
fn app_recommended_unit_rotates_all_26_completed_and_preserves_in_progress_rules() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;

    common::refresh_and_wait(&mut state);
    state.toggle_onboarding_goal(LearnerGoal::Career);
    state.onboarding.selected_cefr = CefrLevel::B1;
    state.onboarding.daily_minutes = 15;
    common::complete_onboarding_and_wait(&mut state);

    assert!(state.curriculum.curriculum_units.len() >= 26);

    // Determine the old naive fallback: first B1 unit in curriculum_units.
    let first_b1_id = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| u.cefr == CefrLevel::B1)
        .expect("at least one B1 unit")
        .id
        .clone();

    // Mark all 26 units completed in SQLite and memory:
    // Make `first_b1_id` mastered & very recent, and give another tolerance-band unit the oldest
    // timestamp with an unmastered score (65) so rotation must select it instead of `first_b1_id`.
    let target_oldest_id = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| {
            u.id != first_b1_id
                && (u.cefr.index() as i32 - state.profile.cefr_level.index() as i32).abs() <= 1
        })
        .expect("another tolerance-band unit")
        .id
        .clone();

    {
        let st = state.storage.lock().unwrap();
        for (idx, u) in state.curriculum.curriculum_units.iter().enumerate() {
            let (score, ts) = if u.id == target_oldest_id {
                (Some(65), 10_000)
            } else if u.id == first_b1_id {
                (Some(98), 9_000_000)
            } else {
                (Some(90), 500_000 + (idx as i64) * 1_000)
            };
            st.upsert_unit_progress(&UnitProgress {
                unit_id: u.id.clone(),
                stage: UnitStage::Completed,
                best_score: score,
                last_step_idx: 5,
                completed_at: Some(ts),
                updated_at: ts,
            })
            .unwrap();
        }
    }
    common::refresh_and_wait(&mut state);

    let mem_before = state.curriculum.unit_progress.clone();
    let db_before = state.storage.lock().unwrap().list_unit_progress().unwrap();

    let rec1 = state
        .recommended_unit()
        .expect("all-completed must still recommend a review unit")
        .clone();
    assert_eq!(rec1.id, target_oldest_id);
    assert_ne!(rec1.id, first_b1_id);
    assert!(
        (rec1.cefr.index() as i32 - state.profile.cefr_level.index() as i32).abs() <= 1,
        "recommended review unit must stay in tolerance pool"
    );

    // Pure read-only: memory and DB progress unchanged after repeated recommendation calls.
    let _ = state.recommended_unit();
    assert_eq!(state.curriculum.unit_progress, mem_before);
    assert_eq!(
        state.storage.lock().unwrap().list_unit_progress().unwrap(),
        db_before
    );

    // Replaying the selected unit via `start_guided_session` advances `updated_at` in memory and DB
    // while preserving `stage = Completed`, so the next recommendation rotates to another unit.
    let old_updated_at = state.curriculum.unit_progress[&rec1.id].updated_at;
    state.start_guided_session(&rec1.id);
    common::wait_until(
        &mut state,
        "replayed unit updated_at persisted to DB",
        |s| {
            s.curriculum
                .unit_progress
                .get(&rec1.id)
                .is_some_and(|p| p.updated_at > old_updated_at)
                && s.storage
                    .lock()
                    .ok()
                    .and_then(|st| st.list_unit_progress().ok())
                    .is_some_and(|rows| {
                        rows.iter()
                            .any(|p| p.unit_id == rec1.id && p.updated_at > old_updated_at)
                    })
        },
    );
    assert_eq!(
        state.curriculum.unit_progress[&rec1.id].stage,
        UnitStage::Completed
    );

    let rec2 = state
        .recommended_unit()
        .expect("post-replay recommendation must exist")
        .clone();
    assert_ne!(
        rec2.id, rec1.id,
        "after replaying recommended unit, next recommendation must rotate away from it"
    );

    // If any tolerance-band unit is InProgress, non-completed recommendation rules take over immediately.
    let in_progress_id = state
        .curriculum
        .curriculum_units
        .iter()
        .find(|u| {
            u.id != rec2.id
                && u.goal_tag == "career"
                && (u.cefr.index() as i32 - state.profile.cefr_level.index() as i32).abs() <= 1
        })
        .expect("career tolerance-band unit")
        .id
        .clone();
    state
        .curriculum
        .unit_progress
        .get_mut(&in_progress_id)
        .unwrap()
        .stage = UnitStage::InProgress;
    assert_eq!(
        state.recommended_unit().map(|u| u.id.as_str()),
        Some(in_progress_id.as_str()),
        "InProgress unit must take priority over completed rotation"
    );

    // Restoring Completed re-enables deterministic post-completion rotation.
    state
        .curriculum
        .unit_progress
        .get_mut(&in_progress_id)
        .unwrap()
        .stage = UnitStage::Completed;
    assert_eq!(
        state.recommended_unit().map(|u| u.id.as_str()),
        Some(rec2.id.as_str())
    );
}
