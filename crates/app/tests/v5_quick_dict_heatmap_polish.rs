use super::common;

use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::AsyncStatus;
use english_app::paths::{AppPaths, load_input_device_id};
use english_app::state_phonetics::{PhonemeChartTab, PhoneticsSubTab};
use english_app::state_quick_dict::QuickDictResult;
use english_app::views::build_shell;
use english_app::views::common::format_wordbook_option_label;
use english_app::views::growth_charts::activity_heatmap_canvas;
use english_app::{AppState, GrowthTab, NavRoute, PracticeTab};
use english_audio::AudioInputDevice;
use english_core::{
    CefrLevel, Mistake, MistakeSource, Rating, Review, ShadowingAttempt, ShadowingSourceKind,
    SpeakingSession, UnitProgress, UnitStage, WordFamiliarity, compute_activity_heatmap,
    goal_tag_label_zh, utc_date_from_ms,
};
use rune::{Key, KeyEvent, Mods, Tx};
use tempfile::tempdir;
use uuid::Uuid;

fn new_test_state(dir: &std::path::Path) -> AppState {
    let paths = AppPaths::from_root(dir.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    state
}

#[test]
fn quick_dict_shortcuts_lookup_states_review_shadowing_and_stale_seq() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    state.route = NavRoute::Practice(PracticeTab::Wordbook);

    let mut tx = Tx::default();
    let ctrl_k = KeyEvent {
        key: Key::Command('k'),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    let esc = KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    };
    let space = KeyEvent {
        key: Key::Text(" ".to_owned()),
        mods: Mods::default(),
    };

    // Ctrl+K opens quick dict drawer.
    assert!(state.handle_global_key(&ctrl_k, &mut tx));
    assert!(state.lexicon.quick_dict.open);
    // While drawer is open, background single-key shortcuts are blocked.
    assert!(!state.handle_global_key(&space, &mut tx));
    // Esc closes drawer.
    assert!(state.handle_global_key(&esc, &mut tx));
    assert!(!state.lexicon.quick_dict.open);

    // Re-open with Ctrl+Text('k') chord as sent by some backends.
    let ctrl_text_k = KeyEvent {
        key: Key::Text("k".to_owned()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    assert!(state.handle_global_key(&ctrl_text_k, &mut tx));
    assert!(state.lexicon.quick_dict.open);

    // 1. Exact word lookup with CMUdict stress info.
    state.quick_dict_search_term("habit");
    common::wait_until(&mut state, "quick dict result habit", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "habit")
    });
    let res = state
        .lexicon
        .quick_dict
        .result
        .as_ref()
        .expect("habit result");
    assert_eq!(res.entry.as_ref().unwrap().lemma, "habit");
    assert!(res.cmu.is_some());
    assert!(res.matched_via_lemma.is_none());

    // 2. Inflected word lookup (studies -> study).
    state.quick_dict_search_term("studies");
    common::wait_until(&mut state, "quick dict result studies", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "studies")
    });
    let res = state
        .lexicon
        .quick_dict
        .result
        .as_ref()
        .expect("studies result");
    assert_eq!(res.entry.as_ref().unwrap().lemma, "study");
    assert_eq!(res.matched_via_lemma.as_deref(), Some("study"));

    // 3. Multi-word phrase lookup (pay by card).
    state.quick_dict_search_term("pay by card");
    common::wait_until(&mut state, "quick dict result pay by card", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "pay by card")
    });
    let res = state
        .lexicon
        .quick_dict
        .result
        .as_ref()
        .expect("phrase result");
    assert!(
        res.phrases
            .iter()
            .any(|p| p.phrase.eq_ignore_ascii_case("pay by card"))
    );
    assert!(res.intonation_guide.is_some());

    // 4. Not-found lookup renders friendly empty state cleanly.
    state.quick_dict_search_term("zxqvbnm");
    common::wait_until(&mut state, "quick dict result zxqvbnm", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "zxqvbnm")
    });
    let res = state
        .lexicon
        .quick_dict
        .result
        .as_ref()
        .expect("missing result");
    assert!(res.entry.is_none());
    assert!(res.phrases.is_empty());

    let ui = UiCtx::new(
        state.theme(),
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = build_shell(&state, &ui);

    // 5. Stale request_seq responses are dropped cleanly.
    let current_seq = state.lexicon.quick_dict.request_seq;
    state.apply_quick_dict_ready(
        current_seq.saturating_sub(1),
        QuickDictResult {
            query: "stale".to_owned(),
            entry: None,
            matched_via_lemma: None,
            word_state: None,
            cmu: None,
            intonation_guide: None,
            phrases: Vec::new(),
        },
    );
    assert_eq!(
        state.lexicon.quick_dict.result.as_ref().unwrap().query,
        "zxqvbnm"
    );

    // 6. LingQ 4-state switching & FSRS review enrollment sync with quick dict result.
    state.quick_dict_search_term("habit");
    common::wait_until(&mut state, "quick dict reload habit", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "habit")
    });
    state.mark_word_familiarity(
        "habit".to_owned(),
        Some("habit".to_owned()),
        WordFamiliarity::Known,
        true,
    );
    common::wait_until(&mut state, "habit marked Known", |s| {
        let mem_ok = s
            .lexicon
            .quick_dict
            .result
            .as_ref()
            .and_then(|r| r.word_state.as_ref())
            .is_some_and(|ws| ws.state == WordFamiliarity::Known);
        let db_ok = s
            .storage
            .lock()
            .unwrap()
            .list_word_states(None)
            .ok()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|ws| ws.lemma == "habit" && ws.state == WordFamiliarity::Known)
            });
        mem_ok && db_ok
    });
    assert_eq!(
        state
            .lexicon
            .quick_dict
            .result
            .as_ref()
            .unwrap()
            .word_state
            .as_ref()
            .unwrap()
            .state,
        WordFamiliarity::Known
    );
    state.add_word_to_review(
        "habit".to_owned(),
        "习惯".to_owned(),
        None,
        Some("quick_dict".to_owned()),
    );
    common::wait_until(&mut state, "habit added to review", |s| {
        let mem_ok = s
            .wordbook
            .word_states
            .get("habit")
            .is_some_and(|ws| ws.state == WordFamiliarity::Learning)
            && s.lexicon
                .cards
                .iter()
                .any(|c| c.front.eq_ignore_ascii_case("habit"));
        let db_ok = s
            .storage
            .lock()
            .unwrap()
            .list_word_states(None)
            .ok()
            .is_some_and(|rows| {
                rows.iter()
                    .any(|ws| ws.lemma == "habit" && ws.state == WordFamiliarity::Learning)
            });
        mem_ok && db_ok
    });
    assert_eq!(
        state.wordbook.word_states.get("habit").unwrap().state,
        WordFamiliarity::Learning
    );
    let _ = build_shell(&state, &ui);

    // 7. Send to shadowing closes drawer and routes straight to Phonetics -> Shadowing.
    state.quick_dict_send_to_shadowing("pay by card".to_owned(), Some("刷卡付款".to_owned()));
    assert!(!state.lexicon.quick_dict.open);
    assert_eq!(state.route, NavRoute::Practice(PracticeTab::Phonetics));
    assert_eq!(state.practice.phonetics.sub_tab, PhoneticsSubTab::Shadowing);
    assert_eq!(state.practice.shadowing.target_text, "pay by card");
}

#[test]
fn heatmap_growth_overview_central_mic_settings_and_ui_polish_smoke() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let now_ms = english_app::state::now_utc_ms();

    // Populate all 4 activity sources for heatmap & daily goal loop.
    state.reviews.push(Review {
        id: Uuid::new_v4(),
        card_id: Uuid::new_v4(),
        rating: Rating::Good,
        reviewed_at: now_ms,
        elapsed_ms: Some(20_000),
    });
    state.practice.speaking_sessions.push(SpeakingSession {
        id: Uuid::new_v4(),
        item_id: Uuid::new_v4(),
        audio_path: "a.wav".to_owned(),
        transcript: Some("hello".to_owned()),
        feedback_json: None,
        created_at: now_ms,
    });
    state.practice.shadowing_attempts.push(ShadowingAttempt {
        id: Uuid::new_v4(),
        source_kind: ShadowingSourceKind::Unit,
        target_text: "Good morning.".to_owned(),
        ref_audio_path: None,
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: "u.wav".to_owned(),
        contour_score: Some(86),
        duration_ratio: Some(1.02),
        voiced_ratio: Some(0.74),
        transcript: None,
        missed_words: Vec::new(),
        created_at: now_ms,
    });
    state.curriculum.unit_progress.insert(
        "a1-cafe".to_owned(),
        UnitProgress {
            unit_id: "a1-cafe".to_owned(),
            stage: UnitStage::Completed,
            best_score: Some(92),
            last_step_idx: 5,
            completed_at: Some(now_ms),
            updated_at: now_ms,
        },
    );
    state.mistakes.items.push(Mistake {
        id: Uuid::new_v4(),
        original: "he go".to_owned(),
        corrected: "he goes".to_owned(),
        error_type: Some("grammar".to_owned()),
        source: Some(MistakeSource::Grammar),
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
    });

    // Verify heatmap aggregates today's 4 events across all 4 sources.
    let unit_prog_vec: Vec<_> = state.curriculum.unit_progress.values().cloned().collect();
    let hm = compute_activity_heatmap(
        now_ms,
        12,
        &state.reviews,
        &state.practice.speaking_sessions,
        &state.practice.shadowing_attempts,
        &unit_prog_vec,
    );
    let today = utc_date_from_ms(now_ms).unwrap();
    let today_cell = hm
        .cells
        .iter()
        .flatten()
        .find(|d| d.date == today)
        .expect("today cell present");
    assert_eq!(today_cell.review_count, 1);
    assert_eq!(today_cell.speaking_count, 1);
    assert_eq!(today_cell.shadowing_count, 1);
    assert_eq!(today_cell.unit_events, 1);
    assert_eq!(today_cell.total_events, 4);

    // Light & dark theme heatmap canvas rendering smoke.
    let light_ui = UiCtx::new(
        state.theme(),
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = activity_heatmap_canvas(&hm, &light_ui);
    let dark_theme = ConfigProvider::new()
        .dark(true)
        .primary(hex(0x3B5BDB))
        .resolve();
    let dark_ui = UiCtx::new(
        dark_theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );
    let _ = activity_heatmap_canvas(&hm, &dark_ui);

    // Wordbook option label dedup check.
    assert_eq!(
        format_wordbook_option_label("日常基础词书（A2）", "A2"),
        "日常基础词书（A2）"
    );
    assert_eq!(
        format_wordbook_option_label("雅思核心进阶（B2–C1）", "B2-C1"),
        "雅思核心进阶（B2–C1）"
    );
    assert_eq!(
        format_wordbook_option_label("通用高频词书", "B1"),
        "通用高频词书（B1）"
    );
    assert_eq!(goal_tag_label_zh("daily"), "日常交流");

    // Centralized microphone settings persist only to config.toml, never in exported backup JSON.
    let cfg_path = state.paths.config_path.clone();
    state.settings.audio_input_devices = vec![
        AudioInputDevice::new(
            "virt-id-1",
            "麦克风 (ToDesk Virtual Audio)",
            true,
            1,
            44_100,
        ),
        AudioInputDevice::new("phys-id-1", "麦克风阵列 (Realtek Audio)", false, 2, 48_000),
    ];
    let suggested = state.suggested_physical_input_device().unwrap();
    assert_eq!(suggested.id(), "phys-id-1");

    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Settings;
    let _ = build_shell(&state, &light_ui);

    state.select_audio_input_device(Some("phys-id-1".to_owned()));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while load_input_device_id(&cfg_path).as_deref() != Some("phys-id-1")
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        load_input_device_id(&cfg_path).as_deref(),
        Some("phys-id-1")
    );

    let export_path = dir.path().join("backup-user.json");
    state.export_user_data_to_path(export_path.clone());
    common::wait_until(&mut state, "backup-user.json exported", |s| {
        matches!(&s.backup.export_status, AsyncStatus::Ready(p) if p == &export_path)
            && export_path.is_file()
    });
    let raw_backup = std::fs::read_to_string(&export_path).unwrap();
    assert!(!raw_backup.contains("phys-id-1"));
    assert!(!raw_backup.contains("input_device_id"));

    // Smoke render all polished pages.
    state.route = NavRoute::GrowthSettings;
    state.growth_tab = GrowthTab::Overview;
    let _ = build_shell(&state, &light_ui);

    state.route = NavRoute::Onboarding;
    state.onboarding.step = 1;
    state.onboarding.mode_test = false;
    let _ = build_shell(&state, &light_ui);
    state.onboarding.step = 2;
    let _ = build_shell(&state, &light_ui);

    state.profile.cefr_level = CefrLevel::B1;
    state.profile.phonetics_onboarding_done = true;
    state.route = NavRoute::Learn;
    let _ = build_shell(&state, &light_ui);

    state.route = NavRoute::Practice(PracticeTab::Wordbook);
    let _ = build_shell(&state, &light_ui);

    state.route = NavRoute::Practice(PracticeTab::Phonetics);
    state.practice.phonetics.sub_tab = PhoneticsSubTab::Chart;
    state.practice.phonetics.chart_tab = PhonemeChartTab::Vowels;
    state.practice.phonetics.cn_priority_only = false;
    let _ = build_shell(&state, &light_ui);
    state.practice.phonetics.cn_priority_only = true;
    let _ = build_shell(&state, &light_ui);
    state.practice.phonetics.sub_tab = PhoneticsSubTab::Shadowing;
    let _ = build_shell(&state, &light_ui);
}

#[test]
fn quick_dict_drawer_clears_titlebar_and_swaps_results_without_ghosting() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    state.route = NavRoute::Learn;
    state.lexicon.quick_dict.open = true;
    state.quick_dict_search_term("zzzzzz");
    common::wait_until(&mut state, "quick dict zzzzzz", |s| {
        s.lexicon
            .quick_dict
            .result
            .as_ref()
            .is_some_and(|r| r.query == "zzzzzz")
    });
    assert!(
        state
            .lexicon
            .quick_dict
            .result
            .as_ref()
            .unwrap()
            .entry
            .is_none()
    );

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1360.0, 860.0),
        rune::Env::default(),
    );
    let mut insets = rune::ChromeInsets::default();
    insets.trailing = 138.0;
    insets.height = english_app::TITLEBAR_H;
    rt.set_chrome_insets(insets);
    rt.window_focus(true);
    rt.frame(0.0);
    rt.frame(0.35);

    let els = rt.elements();
    let mask = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("quick-dict-drawer/mask"))
        .expect("expected quick-dict-drawer/mask");
    let drawer = els
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("quick-dict-drawer"))
        .expect("expected quick-dict-drawer");
    assert!(
        mask.rect[1] >= english_app::TITLEBAR_H - 0.5,
        "drawer mask top {} must clear titlebar height {}",
        mask.rect[1],
        english_app::TITLEBAR_H
    );
    assert!(
        drawer.rect[1] >= english_app::TITLEBAR_H - 0.5,
        "drawer panel top {} must clear titlebar height {}",
        drawer.rect[1],
        english_app::TITLEBAR_H
    );
    assert!(
        els.iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("quick-dict-not-found")),
        "expected not-found alert for zzzzzz"
    );

    // Switch query from not-found `zzzzzz` to multi-word phrase `pay by card`.
    rt.update(|st, _| {
        st.quick_dict_search_term("pay by card");
        common::wait_until(st, "quick dict swap to pay by card", |s| {
            s.lexicon
                .quick_dict
                .result
                .as_ref()
                .is_some_and(|r| r.query == "pay by card")
        });
    });
    rt.frame(0.016);

    let after = rt.elements();
    assert!(
        !after
            .iter()
            .any(|e| e.key.as_deref() == Some("quick-dict-not-found")),
        "old not-found alert must not ghost/linger during result swap (including exiting nodes)"
    );
    assert!(
        after
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("quick-dict-phrase-meaning")),
        "expected promoted primary phrase meaning card for pay by card"
    );
    assert!(
        !after
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("quick-dict-phrase-speak-0")),
        "exact matched phrase pay by card must not be duplicated in related phrases card"
    );
}

#[test]
fn ai_error_scope_does_not_cross_clobber_lexicon_and_curriculum_drafts() {
    use english_app::curriculum::CurriculumEvent;
    use english_app::events::{AppEvent, AsyncStatus, ErrorScope};
    use english_app::lexicon::LexiconEvent;
    use english_app::{NavRoute, PracticeTab};

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));

    // Stay on MyMaterials where old ErrorScope::Ai code unconditionally forced ai_draft_open = true.
    state.route = NavRoute::Practice(PracticeTab::MyMaterials);

    // Case 1: Custom unit generation failure goes strictly to curriculum.custom_unit_status,
    // leaving lexicon.ai_status untouched and never forcing ai_draft_open = true.
    state.lexicon.ai_status = AsyncStatus::Idle;
    state.lexicon.ai_draft_open = false;
    state.curriculum.custom_unit_status = AsyncStatus::Loading("正在生成定制微课...".to_owned());
    state
        .event_tx
        .send(AppEvent::Curriculum(
            CurriculumEvent::CustomUnitGenerateFailed {
                message: "custom unit quota exceeded".to_owned(),
                retryable: true,
            },
        ))
        .unwrap();
    state.drain_events();

    assert!(
        matches!(
            &state.curriculum.custom_unit_status,
            AsyncStatus::Error { message, retryable: true } if message == "custom unit quota exceeded"
        ),
        "CustomUnitGenerateFailed must update curriculum.custom_unit_status"
    );
    assert!(
        matches!(state.lexicon.ai_status, AsyncStatus::Idle),
        "Custom unit failure must never clobber lexicon.ai_status"
    );
    assert!(
        !state.lexicon.ai_draft_open,
        "Custom unit failure must never force lexicon.ai_draft_open on MyMaterials"
    );

    // Case 2: Legacy ErrorScope::Ai while lexicon.ai_status is Idle and custom_unit_status is Loading
    // must NOT clobber curriculum.custom_unit_status and must NOT force ai_draft_open = true.
    state.curriculum.custom_unit_status = AsyncStatus::Loading("再次生成定制微课...".to_owned());
    state.lexicon.ai_status = AsyncStatus::Idle;
    state.lexicon.ai_draft_open = false;
    state
        .event_tx
        .send(AppEvent::Error {
            scope: ErrorScope::Ai,
            message: "stale generic ai error".to_owned(),
            retryable: false,
        })
        .unwrap();
    state.drain_events();

    assert!(
        matches!(state.curriculum.custom_unit_status, AsyncStatus::Loading(_)),
        "ErrorScope::Ai must never clobber curriculum.custom_unit_status"
    );
    assert!(
        matches!(state.lexicon.ai_status, AsyncStatus::Idle),
        "Idle lexicon.ai_status must stay Idle on unrelated ErrorScope::Ai"
    );
    assert!(
        !state.lexicon.ai_draft_open,
        "ErrorScope::Ai with idle lexicon request must not force ai_draft_open"
    );

    // Case 3: Active lexicon AI explain failure updates ONLY lexicon.ai_status (and opens draft
    // on MyMaterials), without clobbering curriculum.custom_unit_status.
    let active_seq = state.lexicon.ai_draft_guard.begin();
    state.lexicon.ai_status = AsyncStatus::Loading("正在解释单词...".to_owned());
    state.lexicon.ai_draft_open = false;
    state
        .event_tx
        .send(AppEvent::Lexicon(LexiconEvent::AiDraftRequestFailed {
            request_seq: active_seq,
            message: "word explain timeout".to_owned(),
            retryable: true,
        }))
        .unwrap();
    state.drain_events();

    assert!(
        matches!(
            &state.lexicon.ai_status,
            AsyncStatus::Error { message, retryable: true } if message == "word explain timeout"
        ),
        "Active AiDraftRequestFailed must update lexicon.ai_status"
    );
    assert!(
        state.lexicon.ai_draft_open,
        "Active lexicon draft error on MyMaterials should keep/open ai_draft_open"
    );
    assert!(
        matches!(state.curriculum.custom_unit_status, AsyncStatus::Loading(_)),
        "Lexicon draft error must never clobber curriculum.custom_unit_status"
    );
}
