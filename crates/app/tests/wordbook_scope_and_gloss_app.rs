use super::common;

use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::paths::AppPaths;
use english_app::state_quick_dict::QuickDictResult;
use english_app::state_v2::WordLookupState;
use english_app::views;
use english_core::{
    EXAM_WORDBOOK_CET4_FULL_COUNT, EXAM_WORDBOOK_CET6_FULL_COUNT, EXAM_WORDBOOK_CORE_CAP,
    ExamWordbookScope, LexiconEntry, UserWordState, WordFamiliarity, entry_has_tag,
};
use rune::{el, row};
use tempfile::tempdir;

fn ui_of(s: &AppState) -> UiCtx {
    UiCtx::new(
        s.theme(),
        s.locale.clone(),
        s.store.clone(),
        Rc::clone(&s.host),
    )
}

fn new_state_with_preset_config(root: &Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    std::fs::create_dir_all(paths.config_path.parent().unwrap()).unwrap();
    if !paths.config_path.exists() {
        std::fs::write(
            &paths.config_path,
            "[ai]\napi_key = \"sk-secret-keep\"\nbase_url = \"https://api.example.com/v1\"\nmodel = \"deepseek-chat\"\n\n[audio]\ninput_device_id = \"mic-keep-42\"\n",
        )
        .unwrap();
    }
    let mut state =
        AppState::new_with_paths(paths, AiConfig::default(), Rc::new(antd_rune::NoopHost));
    state.practice.speaking_seed_attempted = true;
    state
}

fn query_wb_link_count(db_path: &Path, slug: &str) -> usize {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM wordbook_words WHERE wordbook_id = ?1",
            [slug],
            |r| r.get(0),
        )
        .unwrap();
    n as usize
}

#[test]
fn app_scope_switch_roundtrip_preserves_word_states_and_config_sections() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);

    state.select_wordbook("cet4-core".to_owned());
    common::wait_until(&mut state, "cet4-core selected", |s| {
        s.profile.active_wordbook_id.as_deref() == Some("cet4-core")
            && s.wordbook
                .active_wordbook_progress
                .as_ref()
                .is_some_and(|p| p.total == EXAM_WORDBOOK_CORE_CAP)
    });

    // Seed a user word state before switching scopes.
    {
        let st = state.storage.lock().unwrap();
        st.upsert_word_state(&UserWordState {
            lemma: "abandon".to_owned(),
            surface_sample: Some("abandon".to_owned()),
            state: WordFamiliarity::Known,
            seen_count: 4,
            lookup_count: 1,
            updated_at: 10_000,
        })
        .unwrap();
    }
    let daily_new_before = state.profile.daily_new_words;

    // Switch cet4-core -> Full.
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    assert!(state.wordbook.wordbook_scope_applying);
    common::wait_until(&mut state, "cet4-core full applied", |s| {
        !s.wordbook.wordbook_scope_applying
            && s.wordbook.wordbooks.iter().any(|w| {
                w.slug == "cet4-core" && w.word_count as usize == EXAM_WORDBOOK_CET4_FULL_COUNT
            })
    });

    assert_eq!(
        state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .unwrap()
            .total,
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
    assert_eq!(
        state.profile.active_wordbook_id.as_deref(),
        Some("cet4-core")
    );
    assert_eq!(state.profile.daily_new_words, daily_new_before);
    assert!(state.last_error.is_none());
    assert!(
        !state.wordbook.active_wordbook_batch.is_empty()
            && state
                .wordbook
                .active_wordbook_batch
                .iter()
                .all(|w| entry_has_tag(w, "cet4"))
    );

    // Check config.toml preserves [ai] and [audio] sections verbatim.
    let cfg_raw = std::fs::read_to_string(&state.paths.config_path).unwrap();
    let cfg: toml::Value = toml::from_str(&cfg_raw).unwrap();
    assert_eq!(
        cfg["study"]["exam_wordbook_scope"]["cet4-core"].as_str(),
        Some("full")
    );
    assert_eq!(cfg["ai"]["api_key"].as_str(), Some("sk-secret-keep"));
    assert_eq!(
        cfg["audio"]["input_device_id"].as_str(),
        Some("mic-keep-42")
    );

    // Switch cet4-core back to Core -> 2,000, word state preserved.
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Core);
    common::wait_until(&mut state, "cet4-core core applied", |s| {
        !s.wordbook.wordbook_scope_applying
            && s.wordbook
                .wordbooks
                .iter()
                .any(|w| w.slug == "cet4-core" && w.word_count as usize == EXAM_WORDBOOK_CORE_CAP)
    });
    assert_eq!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .unwrap()
            .total,
        EXAM_WORDBOOK_CORE_CAP
    );
    let ws = state
        .storage
        .lock()
        .unwrap()
        .get_word_state("abandon")
        .unwrap()
        .expect("abandon word state must survive scope roundtrip");
    assert_eq!(ws.state, WordFamiliarity::Known);
    assert_eq!(ws.seen_count, 4);
}

#[test]
fn app_scope_switch_persists_across_restart_and_applies_before_first_batch() {
    let dir = tempdir().unwrap();
    {
        let mut state = new_state_with_preset_config(dir.path());
        common::refresh_and_wait(&mut state);
        state.select_wordbook("cet6-core".to_owned());
        common::wait_until(&mut state, "cet6-core active", |s| {
            s.profile.active_wordbook_id.as_deref() == Some("cet6-core")
        });
        state.set_exam_wordbook_scope("cet6-core".to_owned(), ExamWordbookScope::Full);
        common::wait_until(&mut state, "cet6-core full persisted", |s| {
            !s.wordbook.wordbook_scope_applying
                && s.wordbook.wordbooks.iter().any(|w| {
                    w.slug == "cet6-core" && w.word_count as usize == EXAM_WORDBOOK_CET6_FULL_COUNT
                })
        });
    }

    // Restart with a brand-new AppState pointing at the same AppPaths.
    let mut restarted = new_state_with_preset_config(dir.path());
    assert_eq!(
        restarted.effective_exam_wordbook_scope("cet6-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        restarted.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Core
    );
    common::refresh_and_wait(&mut restarted);

    let cet6 = restarted
        .wordbook
        .wordbooks
        .iter()
        .find(|w| w.slug == "cet6-core")
        .unwrap();
    let cet4 = restarted
        .wordbook
        .wordbooks
        .iter()
        .find(|w| w.slug == "cet4-core")
        .unwrap();
    assert_eq!(cet6.word_count as usize, EXAM_WORDBOOK_CET6_FULL_COUNT);
    assert_eq!(cet4.word_count as usize, EXAM_WORDBOOK_CORE_CAP);
    assert_eq!(
        restarted
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .unwrap()
            .total,
        EXAM_WORDBOOK_CET6_FULL_COUNT
    );
}

#[test]
fn app_rapid_scope_toggles_converge_to_last_request() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);
    state.select_wordbook("cet4-core".to_owned());
    common::wait_until(&mut state, "cet4-core ready", |s| {
        s.profile.active_wordbook_id.as_deref() == Some("cet4-core")
    });

    // Dispatch 4 rapid alternating toggles ending in Full.
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Core);
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Core);
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);

    common::wait_until(&mut state, "rapid toggles converged", |s| {
        !s.wordbook.wordbook_scope_applying
    });

    assert_eq!(
        state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet4-core"),
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
    let cfg: toml::Value =
        toml::from_str(&std::fs::read_to_string(&state.paths.config_path).unwrap()).unwrap();
    assert_eq!(
        cfg["study"]["exam_wordbook_scope"]["cet4-core"].as_str(),
        Some("full")
    );
    assert_eq!(
        state
            .wordbook
            .wordbooks
            .iter()
            .find(|w| w.slug == "cet4-core")
            .unwrap()
            .word_count as usize,
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
}

#[test]
fn app_corrupt_config_aborts_scope_switch_without_db_change_or_config_overwrite() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);
    state.select_wordbook("cet4-core".to_owned());
    common::wait_until(&mut state, "cet4-core baseline", |s| {
        s.profile.active_wordbook_id.as_deref() == Some("cet4-core")
            && s.wordbook
                .wordbooks
                .iter()
                .any(|w| w.slug == "cet4-core" && w.word_count as usize == EXAM_WORDBOOK_CORE_CAP)
    });

    // Corrupt config.toml on disk before switching.
    let corrupt_bytes = b"not = [valid";
    std::fs::write(&state.paths.config_path, corrupt_bytes).unwrap();

    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    common::wait_until(&mut state, "corrupt config failure handled", |s| {
        !s.wordbook.wordbook_scope_applying
    });

    // Must preserve corrupt bytes verbatim, leave DB at baseline Core, roll back scope, and set retryable error.
    assert_eq!(
        std::fs::read(&state.paths.config_path).unwrap(),
        corrupt_bytes
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet4-core"),
        EXAM_WORDBOOK_CORE_CAP
    );
    assert_eq!(
        state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Core
    );
    let (_, msg, retryable) = state
        .last_error
        .as_ref()
        .expect("retryable error should be reported");
    assert!(retryable);
    assert!(msg.contains("切换词书范围失败"));
}

#[test]
fn scope_preference_never_appears_in_sqlite_or_backups_and_backup_import_keeps_local_scope() {
    let dir_a = tempdir().unwrap();
    let mut state_a = new_state_with_preset_config(dir_a.path());
    common::refresh_and_wait(&mut state_a);
    state_a.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    common::wait_until(&mut state_a, "machine A cet4 full", |s| {
        !s.wordbook.wordbook_scope_applying
            && s.wordbook.wordbooks.iter().any(|w| {
                w.slug == "cet4-core" && w.word_count as usize == EXAM_WORDBOOK_CET4_FULL_COUNT
            })
    });

    let zip_path = dir_a.path().join("backup-a.zip");
    let (user_json, all_json) = {
        let st = state_a.storage.lock().unwrap();
        let u = st.export_user_data_json(50_000).unwrap();
        let a = st.export_all_json(50_000).unwrap();
        st.export_user_data_zip(&zip_path, 50_000).unwrap();
        (u, a)
    };
    assert!(
        !user_json.contains("exam_wordbook_scope"),
        "user JSON backup must not contain exam_wordbook_scope"
    );
    assert!(
        !all_json.contains("exam_wordbook_scope"),
        "full DB JSON export must not contain exam_wordbook_scope"
    );

    let zip_file = std::fs::File::open(&zip_path).unwrap();
    let mut archive = zip::ZipArchive::new(zip_file).unwrap();
    let mut backup_json_inside_zip = String::new();
    archive
        .by_name("backup.json")
        .unwrap()
        .read_to_string(&mut backup_json_inside_zip)
        .unwrap();
    assert!(
        !backup_json_inside_zip.contains("exam_wordbook_scope"),
        "ZIP backup.json must not contain exam_wordbook_scope"
    );

    // Import Machine A's backup into Machine B whose local scope is Core (default).
    let dir_b = tempdir().unwrap();
    let mut state_b = new_state_with_preset_config(dir_b.path());
    common::refresh_and_wait(&mut state_b);
    let cfg_b_before = std::fs::read_to_string(&state_b.paths.config_path).unwrap();
    {
        let st_b = state_b.storage.lock().unwrap();
        st_b.import_backup_json(&user_json).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&state_b.paths.config_path).unwrap(),
        cfg_b_before
    );
    assert_eq!(
        state_b.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Core
    );
    assert_eq!(
        query_wb_link_count(&state_b.paths.db_path, "cet4-core"),
        EXAM_WORDBOOK_CORE_CAP
    );
}

#[test]
fn wordbook_scope_bar_renders_for_exam_books_only_and_buttons_dispatch_without_sqlite_on_ui() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);
    state.select_wordbook("cet4-core".to_owned());
    common::wait_until(&mut state, "cet4-core selected for UI", |s| {
        s.profile.active_wordbook_id.as_deref() == Some("cet4-core")
    });

    let db_path = state.paths.db_path.clone();
    let links_before_render = query_wb_link_count(&db_path, "cet4-core");
    assert_eq!(links_before_render, EXAM_WORDBOOK_CORE_CAP);

    let mut rt = rune::Runtime::new(
        state,
        |s, _cx| views::wordbook::view(s, &ui_of(s)),
        (1360.0, 900.0),
        rune::Env::default(),
    );
    rt.frame(0.0);
    rt.frame(0.2);

    assert!(rt.presented("wb-scope-bar-cet4-core").is_some());
    assert!(rt.presented("wb-scope-core-cet4-core").is_some());
    assert!(rt.presented("wb-scope-full-cet4-core").is_some());
    assert!(rt.presented("wb-scope-badge-cet4-core").is_some());
    assert!(rt.presented("wb-scope-badge-a2-daily").is_none());

    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("3,846")),
        "full syllabus button should show 3,846: {texts:?}"
    );
    assert_eq!(
        query_wb_link_count(&db_path, "cet4-core"),
        links_before_render,
        "rendering must not touch SQLite wordbook_words"
    );

    // Click the Full syllabus button via pointer events (real UI dispatch).
    let full_rect = rt
        .presented("wb-scope-full-cet4-core")
        .expect("full scope button presented")
        .0;
    let cx = full_rect[0] + full_rect[2] * 0.5;
    let cy = full_rect[1] + full_rect[3] * 0.5;
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.05);

    // Optimistic state updates immediately without blocking on background SQLite work.
    assert_eq!(
        rt.state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Full
    );

    // Wait for async background switch to complete cleanly.
    common::wait_until(&mut rt.state, "UI click full switch complete", |s| {
        !s.wordbook.wordbook_scope_applying
            && s.wordbook.wordbooks.iter().any(|w| {
                w.slug == "cet4-core" && w.word_count as usize == EXAM_WORDBOOK_CET4_FULL_COUNT
            })
    });

    // Switch active wordbook to non-exam a2-daily -> scope bar disappears on fresh render.
    let mut state_a2 = rt.state;
    state_a2.profile.active_wordbook_id = Some("a2-daily".to_owned());
    let mut rt_a2 = rune::Runtime::new(
        state_a2,
        |s, _cx| views::wordbook::view(s, &ui_of(s)),
        (1360.0, 900.0),
        rune::Env::default(),
    );
    rt_a2.frame(0.0);
    rt_a2.frame(0.2);
    assert!(rt_a2.presented("wb-scope-bar-a2-daily").is_none());
    assert!(rt_a2.presented("wb-scope-bar-cet4-core").is_none());
}

#[test]
fn extended_hit_examples_render_chinese_in_popover_wordbook_and_quick_lookup() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);

    let peanut = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("peanut")
        .unwrap()
        .expect("peanut in extended lexicon");
    let coat = state
        .storage
        .lock()
        .unwrap()
        .lookup_lexicon("coat")
        .unwrap()
        .expect("coat in extended lexicon");
    assert_eq!(
        peanut.example_en.as_deref(),
        Some("I am allergic to peanuts.")
    );
    assert_eq!(
        coat.example_en.as_deref(),
        Some("What is the price of this coat?")
    );
    let peanut_zh = peanut.example_zh.clone().expect("peanut has reviewed zh");
    let coat_zh = coat.example_zh.clone().expect("coat has reviewed zh");
    assert!(!peanut_zh.trim().is_empty() && !coat_zh.trim().is_empty());

    // 1. Reader lookup popover for extended-only peanut.
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "peanut".to_owned(),
        context: "I am allergic to peanuts.".to_owned(),
        line_idx: 0,
        tok_idx: 4,
        entry: Some(peanut.clone()),
        state: None,
    });
    let mut rt_pop = rune::Runtime::new(
        state,
        |s, _cx| {
            row().w_full().child(el().w(380.0).child(
                views::word_lookup::build_lookup_popover_body(
                    s,
                    &ui_of(s),
                    s.lexicon.reader_lookup_popover.as_ref().unwrap(),
                ),
            ))
        },
        (420.0, 900.0),
        rune::Env::default(),
    );
    rt_pop.frame(0.0);
    rt_pop.frame(0.2);
    assert!(rt_pop.presented("pop-ex-zh-peanut").is_some());
    let pop_texts: Vec<String> = rt_pop
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        pop_texts.iter().any(|t| t.contains(&peanut_zh)),
        "popover missing peanut zh {peanut_zh:?}"
    );

    // 2. Wordbook active word card (revealed) for extended-only peanut.
    let mut state = rt_pop.state;
    state.wordbook.active_wordbook_batch = vec![peanut.clone()];
    state.wordbook_study.active_lemma = Some("peanut".to_owned());
    state.wordbook_study.revealed = true;
    let mut rt_wb = rune::Runtime::new(
        state,
        |s, _cx| views::wordbook::view(s, &ui_of(s)),
        (1360.0, 1200.0),
        rune::Env::default(),
    );
    rt_wb.frame(0.0);
    rt_wb.frame(0.2);
    assert!(rt_wb.presented("wb-example-zh-peanut").is_some());
    let wb_texts: Vec<String> = rt_wb
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        wb_texts.iter().any(|t| t.contains(&peanut_zh)),
        "wordbook card missing peanut zh {peanut_zh:?}"
    );

    // 3. Quick dict drawer (mounted inside root_view OverlayHost) for extended-only coat.
    let mut state = rt_wb.state;
    state.lexicon.quick_dict.open = true;
    state.lexicon.quick_dict.loading = false;
    state.lexicon.quick_dict.result = Some(QuickDictResult {
        query: "coat".to_owned(),
        entry: Some(coat),
        matched_via_lemma: None,
        word_state: None,
        cmu: None,
        intonation_guide: None,
        phrases: Vec::new(),
    });
    let mut rt_qd = rune::Runtime::new(
        state,
        views::root_view,
        (1360.0, 900.0),
        rune::Env::default(),
    );
    rt_qd.frame(0.0);
    rt_qd.frame(0.35);
    let qd_texts: Vec<String> = rt_qd
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(
        qd_texts.iter().any(|t| t.contains(&coat_zh)),
        "quick dict missing coat zh {coat_zh:?}, texts={qd_texts:?}"
    );
}

#[test]
fn uncovered_or_blank_examples_never_render_empty_chinese_lines() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);

    let unmapped_sentence = "Zqxw unmapped sentence 987654 for negative test only.";
    let blank_entry = LexiconEntry {
        lemma: "zqxwtest".to_owned(),
        phonetic: Some("/test/".to_owned()),
        pos: Some("n.".to_owned()),
        zh_meaning: "测试词".to_owned(),
        en_brief: None,
        cefr: None,
        freq_rank: None,
        example_en: Some(unmapped_sentence.to_owned()),
        example_zh: Some("   \t  ".to_owned()),
        tag: None,
        exchange: None,
    };

    // 1. Popover must NOT render pop-ex-zh-zqxwtest.
    state.lexicon.reader_lookup_popover = Some(WordLookupState {
        surface: "zqxwtest".to_owned(),
        context: unmapped_sentence.to_owned(),
        line_idx: 0,
        tok_idx: 0,
        entry: Some(blank_entry.clone()),
        state: None,
    });
    let mut rt_pop = rune::Runtime::new(
        state,
        |s, _cx| {
            row().w_full().child(el().w(380.0).child(
                views::word_lookup::build_lookup_popover_body(
                    s,
                    &ui_of(s),
                    s.lexicon.reader_lookup_popover.as_ref().unwrap(),
                ),
            ))
        },
        (420.0, 900.0),
        rune::Env::default(),
    );
    rt_pop.frame(0.0);
    rt_pop.frame(0.2);
    assert!(rt_pop.presented("pop-ex-zqxwtest").is_some());
    assert!(rt_pop.presented("pop-ex-zh-zqxwtest").is_none());

    // 2. Wordbook card renders wb-example-en-zqxwtest but NOT wb-example-zh-zqxwtest.
    let mut state = rt_pop.state;
    let none_entry = LexiconEntry {
        example_zh: None,
        ..blank_entry.clone()
    };
    state.wordbook.active_wordbook_batch = vec![none_entry];
    state.wordbook_study.active_lemma = Some("zqxwtest".to_owned());
    state.wordbook_study.revealed = true;
    let mut rt_wb = rune::Runtime::new(
        state,
        |s, _cx| views::wordbook::view(s, &ui_of(s)),
        (1360.0, 1200.0),
        rune::Env::default(),
    );
    rt_wb.frame(0.0);
    rt_wb.frame(0.2);
    assert!(rt_wb.presented("wb-example-en-zqxwtest").is_some());
    assert!(rt_wb.presented("wb-example-zh-zqxwtest").is_none());

    // 3. Quick dict drawer (mounted inside root_view OverlayHost) renders English example without whitespace-only Chinese text node.
    let mut state = rt_wb.state;
    state.lexicon.quick_dict.open = true;
    state.lexicon.quick_dict.loading = false;
    state.lexicon.quick_dict.result = Some(QuickDictResult {
        query: "zqxwtest".to_owned(),
        entry: Some(blank_entry),
        matched_via_lemma: None,
        word_state: None,
        cmu: None,
        intonation_guide: None,
        phrases: Vec::new(),
    });
    let mut rt_qd = rune::Runtime::new(
        state,
        views::root_view,
        (1360.0, 900.0),
        rune::Env::default(),
    );
    rt_qd.frame(0.0);
    rt_qd.frame(0.35);
    let qd_raw_texts: Vec<String> = rt_qd
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    assert!(qd_raw_texts.iter().any(|t| t.contains(unmapped_sentence)));
    assert!(
        !qd_raw_texts.iter().any(|t| t == "   \t  "),
        "blank example_zh must not render empty text node"
    );
}

#[test]
fn app_cross_wordbook_consecutive_switches_and_subsequent_error_rollback_stay_consistent() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);

    // Rapidly enqueue switches across TWO distinct exam wordbooks back-to-back.
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    state.set_exam_wordbook_scope("cet6-core".to_owned(), ExamWordbookScope::Full);

    common::wait_until(&mut state, "both exam wordbooks switched to full", |s| {
        !s.wordbook.wordbook_scope_applying
    });

    assert_eq!(
        state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        state.effective_exam_wordbook_scope("cet6-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet4-core"),
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet6-core"),
        EXAM_WORDBOOK_CET6_FULL_COUNT
    );
    let cfg: toml::Value =
        toml::from_str(&std::fs::read_to_string(&state.paths.config_path).unwrap()).unwrap();
    assert_eq!(
        cfg["study"]["exam_wordbook_scope"]["cet4-core"].as_str(),
        Some("full")
    );
    assert_eq!(
        cfg["study"]["exam_wordbook_scope"]["cet6-core"].as_str(),
        Some("full")
    );

    // Now corrupt config.toml and try switching cet6-core back to Core:
    // rollback MUST keep BOTH cet4-core and cet6-core at Full (never drift back to stale Core).
    let corrupt_bytes = b"[study\nbroken = ";
    std::fs::write(&state.paths.config_path, corrupt_bytes).unwrap();
    state.set_exam_wordbook_scope("cet6-core".to_owned(), ExamWordbookScope::Core);
    common::wait_until(&mut state, "cet6 failed switch rolled back", |s| {
        !s.wordbook.wordbook_scope_applying
    });

    assert_eq!(
        std::fs::read(&state.paths.config_path).unwrap(),
        corrupt_bytes
    );
    assert_eq!(
        state.effective_exam_wordbook_scope("cet4-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        state.effective_exam_wordbook_scope("cet6-core"),
        ExamWordbookScope::Full
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet4-core"),
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
    assert_eq!(
        query_wb_link_count(&state.paths.db_path, "cet6-core"),
        EXAM_WORDBOOK_CET6_FULL_COUNT
    );
}

#[test]
fn app_selecting_exam_wordbook_mid_scope_switch_refreshes_new_total() {
    let dir = tempdir().unwrap();
    let mut state = new_state_with_preset_config(dir.path());
    common::refresh_and_wait(&mut state);

    // Start on a non-exam wordbook so `cet4-core` is NOT active when scope switch starts.
    state.select_wordbook("a2-daily".to_owned());
    common::wait_until(&mut state, "a2-daily active", |s| {
        s.profile.active_wordbook_id.as_deref() == Some("a2-daily")
    });

    // Dispatch scope switch for `cet4-core`, then immediately select `cet4-core` mid-flight.
    state.set_exam_wordbook_scope("cet4-core".to_owned(), ExamWordbookScope::Full);
    state.select_wordbook("cet4-core".to_owned());

    common::wait_until(
        &mut state,
        "mid-flight selected cet4-core shows full total",
        |s| {
            !s.wordbook.wordbook_scope_applying
                && s.profile.active_wordbook_id.as_deref() == Some("cet4-core")
                && s.wordbook
                    .active_wordbook_progress
                    .as_ref()
                    .is_some_and(|p| p.total == EXAM_WORDBOOK_CET4_FULL_COUNT)
        },
    );
    assert_eq!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .unwrap()
            .total,
        EXAM_WORDBOOK_CET4_FULL_COUNT
    );
}
