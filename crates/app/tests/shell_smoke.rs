use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::paths::AppPaths;
use english_app::state_v2::WordLookupState;
use english_app::views::build_shell;
use english_app::{AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab};
use english_core::{
    CefrLevel, CurriculumUnit, LexiconEntry, UnitKeyExpression, UnitLine, UnitOrigin, UnitPayload,
    UserWordState, WordFamiliarity,
};
use tempfile::tempdir;

#[test]
fn builds_shell_for_every_route_and_inline_panel_state() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    for route in [
        NavRoute::Onboarding,
        NavRoute::Learn,
        NavRoute::GuidedSession,
        NavRoute::Practice(PracticeTab::Phonetics),
        NavRoute::Practice(PracticeTab::Wordbook),
        NavRoute::Practice(PracticeTab::GradedReader),
        NavRoute::Practice(PracticeTab::Listening),
        NavRoute::Practice(PracticeTab::Speaking),
        NavRoute::Practice(PracticeTab::MyMaterials),
        NavRoute::Library,
        NavRoute::GrowthSettings,
        NavRoute::ReviewQueue,
    ] {
        state.route = route;
        state.lexicon.ai_draft_open = false;
        let _ = build_shell(&state, &ui);
        state.lexicon.ai_draft_open = true;
        let _ = build_shell(&state, &ui);
    }

    state.route = NavRoute::Library;
    for tab in [
        LibraryTab::WordStates,
        LibraryTab::SavedItems,
        LibraryTab::Mistakes,
    ] {
        state.library_tab = tab;
        let _ = build_shell(&state, &ui);
    }

    state.route = NavRoute::GrowthSettings;
    for tab in [GrowthTab::Overview, GrowthTab::Settings] {
        state.growth_tab = tab;
        let _ = build_shell(&state, &ui);
    }

    assert!(!state.practice.listening_is_playing);
    assert!(state.paths.db_path.exists());
    assert!(state.paths.audio_dir.is_dir());
}

#[test]
fn builds_views_with_long_dynamic_copy_and_popover_phrases() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    let theme = state.theme();
    let ui = UiCtx::new(
        theme,
        state.locale.clone(),
        state.store.clone(),
        Rc::clone(&state.host),
    );

    let long_summary = "本课模拟跨时区团队在周会与差旅安排中的高频英语沟通：如何确认会议时间与日程变更、礼貌提出改期请求、说明航班延误后的衔接方案，以及在地铁换乘和酒店入住时清楚表达需求。重点复习 please 的拼写、No, thank you. 的标点与常见礼貌回应方式，并在真实情景中练习自然停顿、语调变化与完整句型表达。";
    let unit = CurriculumUnit {
        id: "ai-long-unit".to_owned(),
        slug: "ai-long-unit".to_owned(),
        title: "Weekly Product Review & Travel Schedule Coordination in Real Everyday Work (A1)"
            .to_owned(),
        cefr: CefrLevel::A1,
        goal_tag: "daily".to_owned(),
        ord: 1,
        est_minutes: 10,
        origin: UnitOrigin::AiGenerated,
        summary: long_summary.to_owned(),
        payload: UnitPayload {
            lines: vec![UnitLine {
                speaker: Some("You".to_owned()),
                text: "Excuse me, where is the nearest subway station?".to_owned(),
                translation: "打扰一下，请问最近的地铁站在哪里？".to_owned(),
            }],
            key_vocab: vec![UnitKeyExpression {
                lemma: "subway station".to_owned(),
                phrase: "the nearest subway station right around the corner".to_owned(),
                meaning: "就在拐角处最近的地铁站，用于问路时表达具体目标位置。".to_owned(),
                note: Some("搭配：at / near / to the subway station".to_owned()),
            }],
            exercises: Vec::new(),
            speaking_prompts: Vec::new(),
        },
        created_at: 0,
    };
    state.curriculum.curriculum_units.push(unit.clone());
    state.practice.graded_reader_unit_id = Some(unit.id.clone());
    state.wordbook.word_states.insert(
        "supercalifragilistic".to_owned(),
        UserWordState {
            lemma: "supercalifragilistic".to_owned(),
            surface_sample: Some("supercalifragilistic".to_owned()),
            state: WordFamiliarity::Learning,
            seen_count: 12,
            lookup_count: 5,
            updated_at: 1,
        },
    );
    state.wordbook.active_wordbook_batch.push(LexiconEntry {
        lemma: "station".to_owned(),
        phonetic: Some("/ˈsteɪʃn/".to_owned()),
        pos: Some("n.".to_owned()),
        zh_meaning:
            "车站；地铁站；电台；岗位；驻地；在某处安置或驻扎（含非常长的补充释义用于验证换行）"
                .to_owned(),
        en_brief: Some("a regular stopping place on a public transportation route".to_owned()),
        cefr: Some(CefrLevel::A1),
        freq_rank: Some(42),
        example_en: Some(
            "Walk straight ahead and the nearest subway station is right around the corner."
                .to_owned(),
        ),
        example_zh: Some("一直往前走，最近的地铁站就在拐角处。".to_owned()),
        tag: None,
        exchange: None,
    });
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "station".to_owned(),
        context: "Excuse me, where is the nearest subway station?".to_owned(),
        line_idx: 0,
        tok_idx: 7,
        entry: state.wordbook.active_wordbook_batch.first().cloned(),
        state: None,
    });
    state.roleplay.active_scenario_id = state.roleplay.scenarios.first().map(|sc| sc.id.clone());
    state.start_guided_session(&unit.id);

    for (route, lib_tab, growth_tab) in [
        (NavRoute::Learn, LibraryTab::WordStates, GrowthTab::Overview),
        (
            NavRoute::Practice(PracticeTab::GradedReader),
            LibraryTab::WordStates,
            GrowthTab::Overview,
        ),
        (
            NavRoute::GuidedSession,
            LibraryTab::WordStates,
            GrowthTab::Overview,
        ),
        (
            NavRoute::Library,
            LibraryTab::WordStates,
            GrowthTab::Overview,
        ),
        (
            NavRoute::Practice(PracticeTab::Wordbook),
            LibraryTab::WordStates,
            GrowthTab::Overview,
        ),
        (
            NavRoute::GrowthSettings,
            LibraryTab::WordStates,
            GrowthTab::Settings,
        ),
        (
            NavRoute::Practice(PracticeTab::Speaking),
            LibraryTab::WordStates,
            GrowthTab::Overview,
        ),
    ] {
        state.route = route;
        state.library_tab = lib_tab;
        state.growth_tab = growth_tab;
        let _ = build_shell(&state, &ui);
    }
}

#[test]
fn root_view_uses_rune_native_titlebar_insets_drag_and_focus() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_root(dir.path().to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let state = AppState::new_with_paths(paths, AiConfig::default(), host);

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

    let els = rt.elements();
    let find = |k: &str| {
        els.iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(k))
            .unwrap_or_else(|| panic!("expected element `{k}`"))
    };

    assert!((find("main-titlebar").rect[3] - english_app::TITLEBAR_H).abs() < 0.5);
    assert!((find("main-titlebar/chrome-trailing-inset").rect[2] - 138.0).abs() < 0.5);
    assert!(
        !els.iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("main-titlebar/minimize"))
    );
    assert!(
        !els.iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("main-titlebar/maximize"))
    );
    assert!(
        !els.iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("main-titlebar/close"))
    );
    assert_eq!(find("main-window").border_color, None);

    let spacer_r = find("main-titlebar/drag-spacer").rect;
    let (sx, sy) = (
        spacer_r[0] + spacer_r[2] * 0.5,
        spacer_r[1] + spacer_r[3] * 0.5,
    );

    rt.pointer_down(sx, sy);
    let drag_act = rt.take_titlebar_action().or_else(|| {
        rt.pointer_move(sx + 12.0, sy);
        rt.take_titlebar_action()
    });
    assert_eq!(drag_act, Some(rune::TitlebarAction::Drag));
    rt.pointer_up(sx + 12.0, sy);

    rt.frame(0.6);
    rt.pointer_down(sx, sy);
    let _ = rt.take_titlebar_action();
    rt.pointer_up(sx, sy);
    rt.frame(0.05);
    rt.pointer_down(sx, sy);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::DoubleClick)
    );
    rt.pointer_up(sx, sy);

    let active_bg = find("main-titlebar").fill;
    rt.window_focus(false);
    rt.frame(0.0);
    let inactive_bg = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("main-titlebar"))
        .unwrap()
        .fill;
    assert_ne!(active_bg, inactive_bg);

    antd_rune::desktop::sync_rune_caption_labels(&AntLocale::zh_cn());
    assert_eq!(rune::labels::label(rune::Label::Minimize), "最小化");
    assert_eq!(rune::labels::label(rune::Label::Maximize), "最大化");
    assert_eq!(rune::labels::label(rune::Label::Restore), "还原");
    assert_eq!(rune::labels::label(rune::Label::Close), "关闭");
}
