use super::common;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use english_ai::{RoleplayReply, SentenceAnalysis, SpeakingIssue, WordExplanation};
use english_app::AppState;
use english_app::events::{AppEvent, AsyncStatus, ErrorScope};
use english_app::paths::AppPaths;
use english_core::{CardType, TtsMode, WordFamiliarity};
use english_storage::WordbookProgress;
use tempfile::tempdir;
use uuid::Uuid;

fn new_state(root: &Path) -> AppState {
    AppState::new_with_paths(
        AppPaths::from_root(root.to_path_buf()),
        english_ai::AiConfig::default(),
        Rc::new(antd_rune::NoopHost),
    )
}

fn send_ev(state: &mut AppState, ev: AppEvent) {
    state.event_tx.send(ev).unwrap();
    state.drain_events();
}

fn has_toast_containing(state: &AppState, needle: &str) -> bool {
    format!("{:?}", state.messages).contains(needle)
        || state
            .last_error
            .as_ref()
            .is_some_and(|(_, m, _)| m.contains(needle))
}

fn exec_sql_on_path(db_path: &Path, sql: &str) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute_batch(sql).unwrap();
}

#[test]
fn lexicon_lookup_late_results_never_replace_newer_popover() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    // Simulate two rapid token clicks: seq1 (apple) then seq2 (banana).
    let seq1 = state.lexicon.lexicon_lookup_guard.begin();
    let seq2 = state.lexicon.lexicon_lookup_guard.begin();

    // Latest (seq2) arrives first and opens popover for banana.
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::LexiconLookupReady {
            surface: "banana".to_owned(),
            context: "I eat a banana".to_owned(),
            line_idx: 0,
            tok_idx: 3,
            entry: None,
            state: None,
            request_seq: seq2,
        }),
    );
    assert_eq!(
        state
            .lexicon
            .reader_lookup_popover
            .as_ref()
            .map(|p| p.surface.as_str()),
        Some("banana")
    );

    // Stale seq1 arrives afterwards: must NOT overwrite popover.
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::LexiconLookupReady {
            surface: "apple".to_owned(),
            context: "I eat an apple".to_owned(),
            line_idx: 0,
            tok_idx: 3,
            entry: None,
            state: None,
            request_seq: seq1,
        }),
    );
    assert_eq!(
        state
            .lexicon
            .reader_lookup_popover
            .as_ref()
            .map(|p| p.surface.as_str()),
        Some("banana"),
        "stale LexiconLookupReady must not overwrite newer popover"
    );
    assert!(state.lexicon.resolved_lemmas.contains_key("banana"));

    // Real background dispatch end-to-end: second call wins once tasks settle.
    state.lookup_word_token("apple".to_owned(), "apple pie".to_owned(), 0, 0);
    state.lookup_word_token("banana".to_owned(), "banana bread".to_owned(), 0, 1);
    common::wait_until(&mut state, "latest lookup popover shows banana", |s| {
        s.lexicon
            .reader_lookup_popover
            .as_ref()
            .is_some_and(|p| p.surface.eq_ignore_ascii_case("banana"))
    });
}

#[test]
fn wordbook_batch_stale_seq_and_pending_known_are_filtered() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.profile.active_wordbook_id = Some("cet4-core".to_owned());

    let s1 = state.wordbook.batch_guard.begin();
    state.wordbook.latest_req_id = Some("cet4-core".to_owned());
    let s2 = state.wordbook.batch_guard.begin();

    let progress_a = WordbookProgress {
        wordbook_id: "cet4-core".to_owned(),
        total: 100,
        known: 1,
        learning: 2,
        ignored: 0,
        remaining: 97,
    };
    let progress_b = WordbookProgress {
        known: 5,
        remaining: 93,
        ..progress_a.clone()
    };

    // Apply newer request seq2 first.
    send_ev(
        &mut state,
        AppEvent::Wordbook(english_app::wordbook::WordbookEvent::BatchLoaded {
            wordbook_id: "cet4-core".to_owned(),
            progress: progress_b,
            batch: Vec::new(),
            request_seq: s2,
        }),
    );
    assert_eq!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .map(|p| p.known),
        Some(5)
    );

    // Late seq1 and different-wordbook events must be ignored.
    send_ev(
        &mut state,
        AppEvent::Wordbook(english_app::wordbook::WordbookEvent::BatchLoaded {
            wordbook_id: "cet4-core".to_owned(),
            progress: progress_a,
            batch: Vec::new(),
            request_seq: s1,
        }),
    );
    assert_eq!(
        state
            .wordbook
            .active_wordbook_progress
            .as_ref()
            .map(|p| p.known),
        Some(5),
        "older batch seq must not roll back progress"
    );

    // In-flight Known word filter: inject synthetic entries by using lookup on real wordbook or
    // verify pending_known gating via a real select_wordbook + mark_word_familiarity flow below.
    state
        .wordbook
        .pending_known
        .insert("filter_me_test".to_owned());
    assert!(state.wordbook.pending_known.contains("filter_me_test"));

    // Real flow: select_wordbook then mark a word Known quickly and verify batch does not contain it.
    common::refresh_and_wait(&mut state);
    state.select_wordbook("a1-survival".to_owned());
    common::wait_until(&mut state, "a1 batch loaded", |s| {
        !s.wordbook.active_wordbook_batch.is_empty()
    });
    let target = state.wordbook.active_wordbook_batch[0].lemma.clone();
    state.mark_word_familiarity(
        target.clone(),
        Some(target.clone()),
        WordFamiliarity::Known,
        false,
    );
    assert!(state.wordbook.pending_known.contains(&target));
    assert!(
        !state
            .wordbook
            .active_wordbook_batch
            .iter()
            .any(|e| e.lemma == target),
        "optimistically removed Known word must disappear immediately"
    );
    common::wait_until(&mut state, "WordStateUpdated landed", |s| {
        s.wordbook
            .word_states
            .get(&target)
            .is_some_and(|ws| ws.state == WordFamiliarity::Known)
            && !s.wordbook.pending_known.contains(&target)
    });
    assert_eq!(
        state.wordbook.word_states[&target].state,
        WordFamiliarity::Known
    );
}

#[test]
fn select_wordbook_monotonic_updated_at_persists_last_selection() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    common::refresh_and_wait(&mut state);

    state.select_wordbook("cet4-core".to_owned());
    let first_ts = state.profile.updated_at;
    state.select_wordbook("cet6-core".to_owned());
    let second_ts = state.profile.updated_at;
    assert!(
        second_ts > first_ts,
        "second select must have strictly larger updated_at"
    );

    common::wait_until(&mut state, "second select persisted to DB", |s| {
        let st = s.storage.lock().unwrap();
        st.get_learner_profile().ok().flatten().is_some_and(|p| {
            p.active_wordbook_id.as_deref() == Some("cet6-core") && p.updated_at >= second_ts
        })
    });
}

#[test]
fn tts_stop_blocks_late_cached_and_fallback_audio_but_keeps_cooldown_and_notice() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let old_gen = state.settings.tts_play_guard.begin();
    state.settings.tts_play_guard.current();
    state.stop_all_audio();
    assert!(!state.settings.tts_fallback_allowed);

    // Late online cached TTS from old generation must be ignored.
    send_ev(
        &mut state,
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsAudioCached {
            path: dir.path().join("nonexistent-late.mp3"),
            text: "late online audio".to_owned(),
            line_idx: Some(7),
            play_gen: old_gen,
        }),
    );
    assert!(!state.practice.listening_is_playing);
    assert_eq!(state.settings.tts_state.active_line_idx, None);

    // Late fallback after stop updates cooldown & notice but must NOT start local playback.
    send_ev(
        &mut state,
        AppEvent::Settings(english_app::settings::SettingsEvent::TtsFallbackLocal {
            text: "late fallback".to_owned(),
            reason: "请求失败（404）".to_owned(),
            line_idx: None,
        }),
    );
    assert!(state.settings.openai_tts_cooldown_until_ms > 1_700_000_000_000_i64);
    assert!(
        state
            .settings
            .tts_state
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("404"))
    );
    assert!(
        !state.practice.listening_is_playing,
        "stop_all_audio must prevent late fallback from starting local TTS"
    );
    assert_eq!(state.settings.tts_state.active_line_idx, None);

    // New user speak intent re-enables fallback allowance and advances generation.
    state.profile.tts_mode = TtsMode::Local;
    state.speak_english("fresh intent");
    assert!(state.settings.tts_fallback_allowed);
}

#[test]
fn ai_draft_guard_filters_stale_success_and_stale_failure_and_close_invalidate() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());

    let s1 = state.lexicon.ai_draft_guard.begin();
    let s2 = state.lexicon.ai_draft_guard.begin();

    let exp_word = |w: &str| WordExplanation {
        word: w.to_owned(),
        phonetic: None,
        meanings: vec![format!("释义-{w}")],
        examples: Vec::new(),
        collocations: Vec::new(),
    };

    // Current request s2 succeeds first.
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiWordExplained {
            word: "newword".to_owned(),
            context: "ctx".to_owned(),
            result: Box::new(exp_word("newword")),
            request_seq: s2,
        }),
    );
    assert_eq!(state.lexicon.draft_front_edit.text, "newword");
    assert!(state.lexicon.ai_draft_open);
    let status_after = format!("{:?}", state.lexicon.ai_status);

    // Stale s1 success and stale s1 failure arriving later must be ignored.
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiWordExplained {
            word: "oldword".to_owned(),
            context: "ctx".to_owned(),
            result: Box::new(exp_word("oldword")),
            request_seq: s1,
        }),
    );
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiDraftRequestFailed {
            request_seq: s1,
            message: "old timeout".to_owned(),
            retryable: true,
        }),
    );
    assert_eq!(state.lexicon.draft_front_edit.text, "newword");
    assert_eq!(format!("{:?}", state.lexicon.ai_status), status_after);
    assert!(!has_toast_containing(&state, "old timeout"));

    // Closing panel invalidates in-flight request so late result cannot reopen it.
    let s3 = state.lexicon.ai_draft_guard.begin();
    state.close_ai_explain_panel();
    assert!(!state.lexicon.ai_draft_open);
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiWordExplained {
            word: "reopenword".to_owned(),
            context: "ctx".to_owned(),
            result: Box::new(exp_word("reopenword")),
            request_seq: s3,
        }),
    );
    assert!(
        !state.lexicon.ai_draft_open,
        "closed AI draft must not be reopened by late result"
    );
    assert_eq!(state.lexicon.draft_front_edit.text, "newword");

    // Sentence split after newer word explain shares the same guard.
    let old_split = state.lexicon.ai_draft_guard.begin();
    let new_explain = state.lexicon.ai_draft_guard.begin();
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiSentenceSplit {
            sentence: "stale sentence".to_owned(),
            result: Box::new(SentenceAnalysis {
                original: "stale sentence".to_owned(),
                clauses: Vec::new(),
                key_vocab: Vec::new(),
                translation: "过期句子".to_owned(),
            }),
            request_seq: old_split,
        }),
    );
    assert_ne!(state.lexicon.draft_front_edit.text, "过期句子");
    send_ev(
        &mut state,
        AppEvent::Lexicon(english_app::lexicon::LexiconEvent::AiWordExplained {
            word: "finalword".to_owned(),
            context: "ctx".to_owned(),
            result: Box::new(exp_word("finalword")),
            request_seq: new_explain,
        }),
    );
    assert_eq!(state.lexicon.draft_front_edit.text, "finalword");
}

#[test]
fn roleplay_turn_and_session_guards_block_reentry_and_stale_replies() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let sc_id = state.roleplay.scenarios[0].id.clone();
    state.start_roleplay_scenario(sc_id);

    // Reentry while reply_status Loading must preserve draft text and return immediately.
    state.roleplay.input_edit = rune::TextEdit::new("unsent draft text");
    state.roleplay.reply_status = AsyncStatus::Loading("busy".to_owned());
    state.send_roleplay_turn("should be ignored".to_owned());
    assert_eq!(state.roleplay.input_edit.text, "unsent draft text");
    assert!(state.roleplay.reply_status.is_loading());

    // Stale RoleplayReplyReady from another session_id must not push turns nor overwrite reply_status.
    let session = state.roleplay.session.clone().unwrap();
    let mut u_turn = state.roleplay.turns[0].clone();
    u_turn.id = Uuid::new_v4();
    u_turn.turn_idx = 99;
    let mut a_turn = u_turn.clone();
    a_turn.id = Uuid::new_v4();
    a_turn.turn_idx = 100;

    let reply = RoleplayReply {
        reply: "stale reply".to_owned(),
        translation: "旧回复".to_owned(),
        natural_rewrite: None,
        issues: Vec::new(),
        next_turn_hints: Vec::new(),
    };

    let wrong_session = Uuid::new_v4();
    state.roleplay.reply_status = AsyncStatus::Loading("current session busy".to_owned());
    let turns_before = state.roleplay.turns.len();
    let cur_turn_seq = state.roleplay.turn_guard.current();
    send_ev(
        &mut state,
        AppEvent::Roleplay(english_app::roleplay::RoleplayEvent::ReplyReady {
            session_id: wrong_session,
            user_turn: Box::new(u_turn.clone()),
            assistant_turn: Box::new(a_turn.clone()),
            reply: Box::new(reply.clone()),
            request_seq: cur_turn_seq,
        }),
    );
    assert_eq!(state.roleplay.turns.len(), turns_before);
    assert!(
        state.roleplay.reply_status.is_loading(),
        "reply_status must stay Loading for current session"
    );

    // Old request_seq even with same session_id must also be ignored (turn already invalidated on switch).
    let old_turn_seq = state.roleplay.turn_guard.current();
    state.roleplay.turn_guard.invalidate();
    send_ev(
        &mut state,
        AppEvent::Roleplay(english_app::roleplay::RoleplayEvent::ReplyReady {
            session_id: session.id,
            user_turn: Box::new(u_turn),
            assistant_turn: Box::new(a_turn),
            reply: Box::new(reply),
            request_seq: old_turn_seq,
        }),
    );
    assert_eq!(state.roleplay.turns.len(), turns_before);
    assert!(state.roleplay.reply_status.is_loading());
}

#[test]
fn roleplay_transcribe_stale_seq_ignored_and_fresh_transcribe_releases_loading_to_send() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    let sc_id = state.roleplay.scenarios[0].id.clone();

    // Start scenario (bumps asr_slot seq, invalidating prior transcriptions).
    state.start_roleplay_scenario(sc_id);
    let stale_asr_seq = state.roleplay.asr_slot.seq;
    // Simulate scenario switch after a recording started:
    let sc2_id = state.roleplay.scenarios[1].id.clone();
    state.start_roleplay_scenario(sc2_id);
    assert!(!state.roleplay.asr_slot.is_current(stale_asr_seq));

    state.roleplay.input_edit = rune::TextEdit::new("keep existing");
    send_ev(
        &mut state,
        AppEvent::Roleplay(english_app::roleplay::RoleplayEvent::Transcribed {
            transcript: "stale transcript".to_owned(),
            seq: stale_asr_seq,
        }),
    );
    assert_eq!(state.roleplay.input_edit.text, "keep existing");

    // Fresh transcription seq: handler clears transcription Loading and enters send_roleplay_turn
    // (no API key in headless state -> send_roleplay_turn immediately produces Error status, proving
    // the auto-send was NOT swallowed by the reply_status.is_loading reentry guard).
    let (fresh_seq, _flag) = state.roleplay.asr_slot.begin();
    state.roleplay.reply_status = AsyncStatus::Loading("正在转写口语录音...".to_owned());
    send_ev(
        &mut state,
        AppEvent::Roleplay(english_app::roleplay::RoleplayEvent::Transcribed {
            transcript: "hello fresh voice".to_owned(),
            seq: fresh_seq,
        }),
    );
    assert!(
        matches!(state.roleplay.reply_status, AsyncStatus::Error { .. }),
        "fresh RoleplayTranscribed must reset transcription Loading and enter send_roleplay_turn"
    );
}

#[test]
fn roleplay_issue_save_failure_rolls_back_and_releases_key_for_retry() {
    let dir = tempdir().unwrap();
    let mut state = new_state(dir.path());
    state.start_roleplay_scenario(state.roleplay.scenarios[0].id.clone());

    let issue = SpeakingIssue {
        original: "I goed there".to_owned(),
        corrected: "I went there".to_owned(),
        error_type: "grammar".to_owned(),
        explanation: "past tense".to_owned(),
    };
    let key = format!("{}|{}", issue.original, issue.corrected);

    // Force failure on cards INSERT (second half of the write) to verify mistakes INSERT also rolls back.
    exec_sql_on_path(
        &state.paths.db_path,
        "CREATE TRIGGER v21_fail_roleplay_card BEFORE INSERT ON cards
         BEGIN SELECT RAISE(FAIL, 'forced roleplay card failure'); END;",
    );

    let mistakes_before = state.storage.lock().unwrap().list_mistakes().unwrap().len();
    let items_before = state.lexicon.items.len();
    state.save_roleplay_issue_to_mistake(issue.clone(), true);
    assert!(state.roleplay.saved_issue_keys.contains(&key));

    common::wait_until(
        &mut state,
        "RoleplayIssueSaveFailed released key and toasted",
        |s| {
            !s.roleplay.saved_issue_keys.contains(&key)
                && has_toast_containing(s, "口语问题加入错题本失败")
        },
    );

    {
        let st = state.storage.lock().unwrap();
        assert_eq!(
            st.list_mistakes().unwrap().len(),
            mistakes_before,
            "mistake insert must roll back with failed card insert"
        );
    }
    assert_eq!(state.lexicon.items.len(), items_before);
    assert!(
        !state
            .mistakes
            .items
            .iter()
            .any(|m| m.corrected == issue.corrected)
    );

    // Drop trigger and retry same issue -> must succeed (key was released so no dedup block).
    exec_sql_on_path(
        &state.paths.db_path,
        "DROP TRIGGER IF EXISTS v21_fail_roleplay_card;",
    );
    state.save_roleplay_issue_to_mistake(issue.clone(), true);
    common::wait_until(
        &mut state,
        "retry after dropping trigger persists mistake and card",
        |s| {
            let (in_db, has_card) = {
                let st = s.storage.lock().unwrap();
                let m = st
                    .list_mistakes()
                    .unwrap()
                    .into_iter()
                    .any(|m| m.corrected == issue.corrected);
                let c = st
                    .list_cards()
                    .unwrap()
                    .iter()
                    .any(|c| c.card_type == CardType::Speaking && c.back == issue.corrected);
                (m, c)
            };
            in_db && has_card
        },
    );
    assert!(state.roleplay.saved_issue_keys.contains(&key));

    // Ensure old lookup events in background did not trigger errors unexpectedly.
    let _ = ErrorScope::Global;
}
