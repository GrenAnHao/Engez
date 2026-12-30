use english_core::{
    CefrLevel, LearnerGoal, LearnerProfile, UnitProgress, UnitStage, select_next_recommended_unit,
};
use english_storage::{SCHEMA_VERSION, Storage};
use tempfile::tempdir;

#[test]
fn sqlite_unit_progress_coalesce_and_max_semantics_support_rotation() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("user-data.db");
    let st = Storage::open_with_user_dir(&db_path, dir.path()).expect("open storage");
    st.migrate().expect("migrate");
    assert_eq!(st.schema_version().expect("schema version"), SCHEMA_VERSION);

    st.seed_builtin_assets(1_000).expect("seed builtin assets");
    let units = st.list_curriculum_units(None, None).expect("list units");
    assert!(units.len() >= 26);

    let profile = LearnerProfile {
        cefr_level: CefrLevel::B1,
        goals: vec![LearnerGoal::Career],
        ..LearnerProfile::default()
    };

    // Select 6 tolerance-band (A2/B1/B2) units and mark all 6 completed.
    let subset: Vec<_> = units
        .iter()
        .filter(|u| (u.cefr.index() as i32 - profile.cefr_level.index() as i32).abs() <= 1)
        .take(6)
        .cloned()
        .collect();
    assert_eq!(subset.len(), 6);

    // First unit is unmastered (70) with oldest completed_at=1000.
    for (idx, u) in subset.iter().enumerate() {
        let ts = 1_000 + (idx as i64) * 500;
        let score = if idx == 0 { 70 } else { 90 };
        st.upsert_unit_progress(&UnitProgress {
            unit_id: u.id.clone(),
            stage: UnitStage::Completed,
            best_score: Some(score),
            last_step_idx: 5,
            completed_at: Some(ts),
            updated_at: ts,
        })
        .expect("seed unit progress");
    }

    let before_progress = st.list_unit_progress().expect("list progress before");
    let first_pick = select_next_recommended_unit(&subset, &before_progress, &profile)
        .expect("must recommend a review unit");
    assert_eq!(
        first_pick.id, subset[0].id,
        "oldest unmastered unit outside recent-3 window must be picked first"
    );

    // Pure read-only guarantee: calling recommendation does not alter DB rows or schema version.
    let after_readonly = st.list_unit_progress().expect("list progress after");
    assert_eq!(before_progress, after_readonly);
    assert_eq!(st.schema_version().expect("schema version"), SCHEMA_VERSION);

    // Simulate replaying the recommended unit: upsert newer updated_at, higher score=90, newer completed_at.
    let replay_ts = 9_999_000i64;
    st.upsert_unit_progress(&UnitProgress {
        unit_id: first_pick.id.clone(),
        stage: UnitStage::Completed,
        best_score: Some(90),
        last_step_idx: 5,
        completed_at: Some(replay_ts),
        updated_at: replay_ts,
    })
    .expect("upsert replay progress");

    let updated_progress = st.list_unit_progress().expect("list progress after replay");
    let replayed_row = updated_progress
        .iter()
        .find(|p| p.unit_id == first_pick.id)
        .expect("replayed row exists");
    assert_eq!(replayed_row.stage, UnitStage::Completed);
    assert_eq!(
        replayed_row.completed_at,
        Some(1_000),
        "COALESCE must preserve original first completed_at"
    );
    assert_eq!(
        replayed_row.best_score,
        Some(90),
        "MAX must retain higher best_score"
    );
    assert_eq!(
        replayed_row.updated_at, replay_ts,
        "MAX must advance updated_at to latest replay time"
    );

    let second_pick = select_next_recommended_unit(&subset, &updated_progress, &profile)
        .expect("must recommend next review unit");
    assert_ne!(
        second_pick.id, first_pick.id,
        "advancing updated_at on replay must rotate recommendation to another unit"
    );
    assert_eq!(st.schema_version().expect("schema version"), SCHEMA_VERSION);
}
