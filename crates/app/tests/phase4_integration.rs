use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use chrono::Utc;
use english_ai::AiConfig;
use english_app::events::{AsyncStatus, ErrorScope};
use english_app::paths::AppPaths;
use english_app::views::build_shell;
use english_app::{AppState, NavRoute};
use english_core::{
    Card, CardType, Item, ItemKind, Material, MaterialSourceType, Mistake, MistakeSource, Rating,
    Review, Segment, SpeakingSession,
};
use tempfile::tempdir;
use uuid::Uuid;

fn write_wav(path: &Path, duration_secs: u32, sample_rate: u32) {
    let num_samples = duration_secs * sample_rate;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut buf = Vec::with_capacity((44 + data_bytes) as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    std::fs::write(path, buf).unwrap();
}

fn wait_for_events(state: &mut AppState, expected_min: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen = 0;
    while seen < expected_min && std::time::Instant::now() < deadline {
        seen += state.drain_events();
        if seen < expected_min {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    assert!(
        seen >= expected_min,
        "expected >= {expected_min} events, got {seen}"
    );
}

#[test]
fn phase4_today_plan_streak_export_and_error_states() {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let secret_key = "sk-super-secret-never-export";
    let ai_cfg = AiConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        api_key: secret_key.to_owned(),
        timeout_secs: 2,
        ..AiConfig::default()
    };

    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, ai_cfg, host);

    let now_ms = Utc::now().timestamp_millis();
    let yesterday_ms = now_ms - 86_400_000;
    let audio_file = state.paths.audio_dir.join("phase4_demo.wav");
    write_wav(&audio_file, 6, 8_000);

    let audio_mat_id = Uuid::new_v4();
    let seg_id = Uuid::new_v4();
    let prompt_id = Uuid::new_v4();
    let pending_prompt_id = Uuid::new_v4();
    let word_item_id = Uuid::new_v4();
    let due_card_id = Uuid::new_v4();
    let new_card_id = Uuid::new_v4();

    {
        let st = state.storage.lock().unwrap();
        st.insert_material(&Material {
            id: audio_mat_id,
            title: "Morning Briefing".to_owned(),
            source_type: MaterialSourceType::Audio,
            source_uri: None,
            raw_text: None,
            audio_path: Some(audio_file.to_string_lossy().into_owned()),
            duration_ms: Some(6_000),
            created_at: now_ms,
            updated_at: now_ms,
        })
        .unwrap();
        st.replace_segments(
            audio_mat_id,
            &[Segment {
                id: seg_id,
                material_id: audio_mat_id,
                idx: 0,
                start_ms: 0,
                end_ms: 4_000,
                text: "Let us begin our daily English review.".to_owned(),
                translation: None,
            }],
        )
        .unwrap();
        st.insert_item(&Item {
            id: prompt_id,
            kind: ItemKind::SpeakingPrompt,
            text: "How did you spend your morning?".to_owned(),
            translation: Some("你早上是怎么度过的？".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: Some("daily".to_owned()),
            created_at: now_ms,
        })
        .unwrap();
        st.insert_item(&Item {
            id: pending_prompt_id,
            kind: ItemKind::SpeakingPrompt,
            text: "Describe one habit you want to build this month.".to_owned(),
            translation: Some("描述一个你本月想养成的习惯。".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: Some("daily".to_owned()),
            created_at: now_ms,
        })
        .unwrap();
        st.insert_item(&Item {
            id: word_item_id,
            kind: ItemKind::Word,
            text: "resilient".to_owned(),
            translation: Some("有韧性的".to_owned()),
            note: None,
            source_material_id: None,
            source_segment_id: None,
            tags: Some("core".to_owned()),
            created_at: now_ms,
        })
        .unwrap();
        st.insert_card(&Card {
            id: due_card_id,
            item_id: word_item_id,
            card_type: CardType::Word,
            front: "resilient".to_owned(),
            back: "有韧性的".to_owned(),
            due: now_ms - 10_000,
            stability: 1.5,
            difficulty: 4.5,
            reps: 1,
            lapses: 0,
            last_review: Some(yesterday_ms),
            created_at: yesterday_ms,
        })
        .unwrap();
        st.insert_card(&Card {
            id: new_card_id,
            item_id: word_item_id,
            card_type: CardType::Sentence,
            front: "有韧性的".to_owned(),
            back: "She stayed resilient under pressure.".to_owned(),
            due: now_ms + 60_000,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        })
        .unwrap();
        // Reviews across yesterday and today -> streak >= 2.
        st.insert_review(&Review {
            id: Uuid::new_v4(),
            card_id: due_card_id,
            rating: Rating::Good,
            reviewed_at: yesterday_ms,
            elapsed_ms: Some(1_800),
        })
        .unwrap();
        st.insert_review(&Review {
            id: Uuid::new_v4(),
            card_id: due_card_id,
            rating: Rating::Easy,
            reviewed_at: now_ms,
            elapsed_ms: Some(1_200),
        })
        .unwrap();
        st.insert_mistake(&Mistake {
            id: Uuid::new_v4(),
            original: "he don't know".to_owned(),
            corrected: "he doesn't know".to_owned(),
            error_type: Some("grammar".to_owned()),
            source: Some(MistakeSource::Speaking),
            material_id: None,
            created_at: now_ms,
            resolved: false,
            error_tag: None,
            phoneme_pair_key: None,
            detail_json: None,
            occurrence_count: 1,
            correct_streak: 0,
            last_practiced_day: None,
            last_drill_kind: None,
            updated_at: now_ms,
        })
        .unwrap();
        st.insert_speaking_session(&SpeakingSession {
            id: Uuid::new_v4(),
            item_id: prompt_id,
            audio_path: audio_file.to_string_lossy().into_owned(),
            transcript: Some("I had a quiet morning.".to_owned()),
            feedback_json: None,
            created_at: now_ms,
        })
        .unwrap();
    }

    // 1. Refresh snapshot and verify Today's Plan + Stats metrics.
    state.refresh_all();
    wait_for_events(&mut state, 1); // SnapshotLoaded
    assert_eq!(state.plan.due_cards.len(), 1);
    assert_eq!(state.plan.new_cards.len(), 1);
    assert_eq!(state.plan.listening_segments.len(), 1);
    assert_eq!(state.plan.speaking_prompts.len(), 1);
    assert_eq!(state.plan.speaking_prompts[0].id, pending_prompt_id);
    assert_eq!(state.stats.reviews_today, 1);
    assert_eq!(state.stats.reviews_this_week, 2);
    assert!(
        state.stats.streak_days >= 2,
        "streak={}",
        state.stats.streak_days
    );
    assert!(
        state.stats.speaking_duration_ms_today >= 5_500,
        "dur={}",
        state.stats.speaking_duration_ms_today
    );
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_playing());

    // 2. Plan navigation links must switch routes & pre-select without autoplaying.
    state.open_listening_from_plan(audio_mat_id, seg_id);
    assert_eq!(
        state.route,
        NavRoute::Practice(english_app::PracticeTab::MyMaterials)
    );
    assert_eq!(state.listening_material_id, Some(audio_mat_id));
    assert_eq!(state.listening_active_segment_id, Some(seg_id));
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_playing());

    state.open_speaking_from_plan(pending_prompt_id);
    assert_eq!(
        state.route,
        NavRoute::Practice(english_app::PracticeTab::Speaking)
    );
    assert_eq!(state.speaking_selected_item_id, Some(pending_prompt_id));
    assert!(!state.hybrid_audio.lock().unwrap().audio().is_playing());

    // 3. Export all 7 tables to JSON and verify validity + no leaked API key.
    let export_path = dir.path().join("backup").join("english-studio-export.json");
    state.export_all_data_to_path(export_path.clone());
    wait_for_events(&mut state, 1); // DataExported
    assert!(matches!(&state.export_status, AsyncStatus::Ready(p) if p == &export_path));

    let raw_json = std::fs::read_to_string(&export_path).unwrap();
    assert!(!raw_json.contains(secret_key));
    let parsed: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
    for (table, expected_min) in [
        ("materials", 1),
        ("segments", 1),
        ("items", 3),
        ("cards", 2),
        ("reviews", 2),
        ("mistakes", 1),
        ("speaking_sessions", 1),
    ] {
        let arr = parsed.get(table).and_then(|v| v.as_array()).unwrap();
        assert!(
            arr.len() >= expected_min,
            "table {table}: expected >= {expected_min}, got {}",
            arr.len()
        );
    }

    // 4. Render smoke across all 7 routes, all 4 right-panel tabs, loading & error states.
    state.loading_hint = Some("正在加载数据...".to_owned());
    state.last_error = Some((ErrorScope::Global, "模拟全局错误".to_owned(), true));
    state.ai_status = AsyncStatus::Error {
        message: "AI 请求超时".to_owned(),
        retryable: true,
    };
    state.speaking_status = AsyncStatus::Loading("正在转写...".to_owned());
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    state.ai_draft_open = true;
    for route in [
        NavRoute::Onboarding,
        NavRoute::Learn,
        NavRoute::GuidedSession,
        NavRoute::Practice(english_app::PracticeTab::Wordbook),
        NavRoute::Practice(english_app::PracticeTab::GradedReader),
        NavRoute::Practice(english_app::PracticeTab::Listening),
        NavRoute::Practice(english_app::PracticeTab::Speaking),
        NavRoute::Practice(english_app::PracticeTab::MyMaterials),
        NavRoute::Library,
        NavRoute::GrowthSettings,
        NavRoute::ReviewQueue,
    ] {
        state.route = route;
        let _ = build_shell(&state, &ui);
    }
}
