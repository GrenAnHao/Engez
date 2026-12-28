use english_core::{CefrLevel, LearnerGoal, UnitProgress, UnitStage};
use english_storage::Storage;
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn all_25_cefr_goal_combinations_present_in_sqlite_and_reseed_preserves_progress() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("user-data.db");
    let st = Storage::open(&db).unwrap();
    st.migrate().unwrap();

    // Seed first time -> 26 builtin units.
    let rep1 = st.seed_builtin_assets(1_000).unwrap();
    assert_eq!(rep1.units_inserted, 26);
    let all_units = st.list_curriculum_units(None, None).unwrap();
    assert_eq!(
        all_units
            .iter()
            .filter(|u| u.origin == english_core::UnitOrigin::Builtin)
            .count(),
        26
    );

    for lvl in CefrLevel::ALL {
        for goal in LearnerGoal::ALL {
            let matched = st
                .list_curriculum_units(Some(lvl), Some(goal.as_str()))
                .unwrap();
            assert!(
                matched
                    .iter()
                    .any(|u| u.origin == english_core::UnitOrigin::Builtin),
                "SQLite missing builtin unit for {lvl:?} x {goal:?}"
            );
        }
    }

    // Pick an existing original unit and give it user progress + marks its content as stale.
    let target = all_units
        .iter()
        .find(|u| u.slug == "a1-first-cafe")
        .unwrap()
        .clone();
    let original_id = target.id.clone();
    st.upsert_unit_progress(&UnitProgress {
        unit_id: original_id.clone(),
        stage: UnitStage::InProgress,
        best_score: Some(77),
        last_step_idx: 3,
        completed_at: None,
        updated_at: 5_000,
    })
    .unwrap();

    // Simulate an old DB that only had the original 15 units (delete the 11 newly added unit rows
    // together with their none-progress) and stale payload on an original row.
    {
        let conn = Connection::open(&db).unwrap();
        let originals = [
            "a1-first-cafe",
            "a1-asking-way",
            "a1-hotel-checkin",
            "a2-morning-habit",
            "a2-flight-delay",
            "a2-reschedule-call",
            "b1-commute-input",
            "b1-team-standup",
            "b1-exam-opinion",
            "b2-tradeoff-meeting",
            "b2-recognition-recall",
            "b2-remote-culture",
            "c1-local-first-arch",
            "c1-plateau-paradox",
            "c1-nuanced-writing",
        ];
        let placeholders = originals
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(",");
        conn.execute(
            &format!("DELETE FROM curriculum_units WHERE slug NOT IN ({placeholders})"),
            [],
        )
        .unwrap();
        conn.execute("UPDATE curriculum_units SET payload_json = '{\"stale\":true}' WHERE slug = 'a1-first-cafe'", []).unwrap();
        let cnt_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM curriculum_units", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt_before, 15);
    }

    // Re-run seed (simulating app upgrade re-seeding on startup).
    let rep2 = st.seed_builtin_assets(20_000).unwrap();
    assert_eq!(
        rep2.units_inserted, 11,
        "only the 11 missing units should be inserted, not all 26"
    );

    let units_after = st.list_curriculum_units(None, None).unwrap();
    assert_eq!(units_after.len(), 26);
    let t_after = units_after
        .iter()
        .find(|u| u.slug == "a1-first-cafe")
        .unwrap();
    assert_eq!(
        t_after.id, original_id,
        "unit id preserved so FK unit_progress survives"
    );
    assert!(
        t_after.payload.lines.len() == 7,
        "stale payload_json refreshed in place"
    );

    // Progress row preserved intact.
    let prog = st.get_unit_progress(&original_id).unwrap().unwrap();
    assert_eq!(prog.stage, UnitStage::InProgress);
    assert_eq!(prog.best_score, Some(77));
    assert_eq!(prog.updated_at, 5_000);

    // Third run idempotent — zero new rows inserted.
    let rep3 = st.seed_builtin_assets(30_000).unwrap();
    assert_eq!(rep3.units_inserted, 0);
    assert_eq!(st.list_curriculum_units(None, None).unwrap().len(), 26);
}
