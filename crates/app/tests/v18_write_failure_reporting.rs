use super::common;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::AppState;
use english_app::events::{ErrorScope, MistakeFailureKind};
use english_app::paths::AppPaths;
use english_app::state_mistakes::new_mistake;
use english_app::state_shadowing::ShadowingAsrStatus;
use english_core::{
    MistakeErrorTag, MistakeSource, PhonemeMasteryStatus, RemediationDrillKind, ShadowingAttempt,
    ShadowingSourceKind, compare_dictation,
};
use rune::FakeMicrophone;
use rusqlite::Connection;
use tempfile::tempdir;
use uuid::Uuid;

fn new_test_state(root: &Path) -> AppState {
    let paths = AppPaths::from_root(root.to_path_buf());
    let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
    let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
    state.practice.speaking_seed_attempted = true;
    common::refresh_and_wait(&mut state);
    state
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn open_ddl_conn(db_path: &Path) -> Connection {
    let conn = Connection::open(db_path).expect("open second sqlite connection for trigger DDL");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("set busy_timeout on trigger connection");
    conn
}

/// Creates `BEFORE <event> ON <table> SELECT RAISE(FAIL, ...)` triggers so specific table
/// writes fail deterministically while other tables and reads keep working.
fn create_fail_triggers(db_path: &Path, table: &str, label: &str, events: &[&str]) -> Vec<String> {
    let conn = open_ddl_conn(db_path);
    let mut names = Vec::new();
    for ev in events {
        let name = format!("v18_fail_{label}_{ev}");
        let sql = format!(
            "CREATE TRIGGER IF NOT EXISTS {name} BEFORE {ev} ON {table} \
             BEGIN SELECT RAISE(FAIL, 'v18 forced write failure'); END;"
        );
        conn.execute_batch(&sql)
            .unwrap_or_else(|e| panic!("failed to create trigger {name}: {e}"));
        names.push(name);
    }
    names
}

fn drop_triggers(db_path: &Path, names: &[String]) {
    let conn = open_ddl_conn(db_path);
    for name in names {
        conn.execute_batch(&format!("DROP TRIGGER IF EXISTS {name};"))
            .unwrap_or_else(|e| panic!("failed to drop trigger {name}: {e}"));
    }
}

fn has_message_containing(state: &AppState, needle: &str) -> bool {
    state
        .messages
        .items
        .iter()
        .any(|m| m.content.contains(needle))
}

fn write_wav_tone(path: &Path, sample_rate: u32, duration_secs: f32, f0: f32) {
    let n = (duration_secs * sample_rate as f32).round() as usize;
    let data_bytes = (n * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..n {
        let t = i as f32 / sample_rate as f32;
        let s = ((t * f0 * std::f32::consts::TAU).sin() * 0.4 * i16::MAX as f32) as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, buf).unwrap();
}

fn sample_shadowing_attempt(id: Uuid, target: &str, user_audio: &Path) -> ShadowingAttempt {
    ShadowingAttempt {
        id,
        source_kind: ShadowingSourceKind::Custom,
        target_text: target.to_owned(),
        ref_audio_path: None,
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: user_audio.to_string_lossy().into_owned(),
        contour_score: None,
        duration_ratio: None,
        voiced_ratio: None,
        transcript: None,
        missed_words: Vec::new(),
        created_at: now_ms(),
    }
}

fn set_ready_asr_for_target(state: &mut AppState, target: &str, spoken: &str) -> Vec<String> {
    let diff = compare_dictation(target, spoken);
    let missing = diff.missing_words.clone();
    let keys: Vec<String> = missing.iter().map(|w| w.to_ascii_lowercase()).collect();
    state.practice.shadowing.target_text = target.to_owned();
    state.practice.shadowing.asr_status = ShadowingAsrStatus::Ready {
        transcript: spoken.to_owned(),
        diff,
        weak_phonemes: Vec::new(),
    };
    keys
}

#[test]
fn capture_mistake_write_failure_reports_error_and_recovers() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    let mistake_id = Uuid::new_v4();
    let mut m = new_mistake(
        "teh cat".to_owned(),
        "v18capturecat".to_owned(),
        Some("拼写错误".to_owned()),
        MistakeSource::Spelling,
        None,
        Some(MistakeErrorTag::SPELLING_TRANSPOSITION.to_owned()),
        None,
        None,
        now_ms(),
    );
    m.id = mistake_id;
    let seg_id = Uuid::new_v4();

    let triggers = create_fail_triggers(&db_path, "mistakes", "capture", &["INSERT", "UPDATE"]);
    state.capture_mistake_async(m.clone(), Some(4), Some(seg_id));

    common::wait_until(&mut state, "capture failure toast", |s| {
        has_message_containing(s, "写入错题本失败")
            && s.messages
                .items
                .iter()
                .any(|e| e.kind == NoticeKind::Error && e.content.contains("写入错题本失败"))
    });

    assert!(
        !state.mistakes.items.iter().any(|x| x.id == mistake_id),
        "failed capture must not insert a fake mistake into state.mistakes.items"
    );
    assert!(
        !state
            .mistakes
            .ui
            .last_graded_listening_mistake_id
            .contains_key(&4),
        "failed capture must not update listening mistake mapping"
    );
    assert!(
        !state
            .mistakes
            .ui
            .last_imported_listening_mistake_id
            .contains_key(&seg_id)
    );
    {
        let st = state.storage.lock().unwrap();
        assert!(st.get_mistake(mistake_id).unwrap().is_none());
    }

    // After dropping the failure trigger, the exact same capture succeeds and persists.
    drop_triggers(&db_path, &triggers);
    state.capture_mistake_async(m, Some(4), Some(seg_id));
    common::wait_until(&mut state, "capture recovered after drop trigger", |s| {
        s.mistakes.items.iter().any(|x| x.id == mistake_id)
            && s.mistakes
                .ui
                .last_graded_listening_mistake_id
                .get(&4)
                .is_some_and(|id| *id == mistake_id)
    });
    {
        let st = state.storage.lock().unwrap();
        let saved = st.get_mistake(mistake_id).unwrap().expect("row persisted");
        assert_eq!(saved.corrected, "v18capturecat");
    }
}

#[test]
fn tag_listening_mistake_failure_rolls_back_and_respects_newer_tags() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    let mut m = new_mistake(
        "gonna".to_owned(),
        "going to".to_owned(),
        Some("听力连读".to_owned()),
        MistakeSource::Listening,
        None,
        Some(MistakeErrorTag::LISTENING_WEAK_FORM.to_owned()),
        None,
        None,
        now_ms(),
    );
    m.id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.insert_mistake(&m).unwrap();
    }
    common::refresh_and_wait(&mut state);
    assert!(
        state.mistakes.items.iter().any(|x| x.id == m.id),
        "inserted mistake must be present in state.mistakes.items"
    );

    let triggers = create_fail_triggers(&db_path, "mistakes", "tag", &["UPDATE"]);
    state.tag_listening_mistake(m.id, MistakeErrorTag::LISTENING_LINKING);

    // Optimistic update happens synchronously before the background write completes.
    assert_eq!(
        state
            .mistakes
            .items
            .iter()
            .find(|x| x.id == m.id)
            .and_then(|x| x.error_tag.as_deref()),
        Some(MistakeErrorTag::LISTENING_LINKING)
    );
    assert_eq!(
        state
            .mistakes
            .ui
            .tagged_listening_causes
            .get(&m.id)
            .map(String::as_str),
        Some(MistakeErrorTag::LISTENING_LINKING)
    );

    common::wait_until(&mut state, "tag failure toast and rollback", |s| {
        has_message_containing(s, "标记听力错因保存失败")
    });

    assert_eq!(
        state
            .mistakes
            .items
            .iter()
            .find(|x| x.id == m.id)
            .and_then(|x| x.error_tag.as_deref()),
        Some(MistakeErrorTag::LISTENING_WEAK_FORM),
        "m.error_tag must roll back to previous_error_tag"
    );
    assert!(
        !state
            .mistakes
            .ui
            .tagged_listening_causes
            .contains_key(&m.id),
        "tagged_listening_causes must roll back to absent (previous_ui_tag was None)"
    );

    drop_triggers(&db_path, &triggers);
    state.tag_listening_mistake(m.id, MistakeErrorTag::LISTENING_LINKING);
    common::wait_until(&mut state, "tag recovered after drop trigger", |s| {
        s.mistakes
            .items
            .iter()
            .find(|x| x.id == m.id)
            .and_then(|x| x.error_tag.as_deref())
            == Some(MistakeErrorTag::LISTENING_LINKING)
            && s.storage
                .lock()
                .ok()
                .and_then(|st| st.get_mistake(m.id).ok().flatten())
                .and_then(|x| x.error_tag)
                .as_deref()
                == Some(MistakeErrorTag::LISTENING_LINKING)
    });

    // A late failure from an earlier click must not clobber a newer tag the user picked.
    if let Some(cur) = state.mistakes.items.iter_mut().find(|x| x.id == m.id) {
        cur.error_tag = Some(MistakeErrorTag::LISTENING_TOO_FAST.to_owned());
    }
    state
        .mistakes
        .ui
        .tagged_listening_causes
        .insert(m.id, MistakeErrorTag::LISTENING_TOO_FAST.to_owned());
    state.apply_mistake_write_failed(
        MistakeFailureKind::TagListening {
            mistake_id: m.id,
            attempted_tag: MistakeErrorTag::LISTENING_LINKING.to_owned(),
            previous_error_tag: Some(MistakeErrorTag::LISTENING_WEAK_FORM.to_owned()),
            previous_ui_tag: None,
        },
        "过期的听力错因写入失败".to_owned(),
    );
    assert_eq!(
        state
            .mistakes
            .items
            .iter()
            .find(|x| x.id == m.id)
            .and_then(|x| x.error_tag.as_deref()),
        Some(MistakeErrorTag::LISTENING_TOO_FAST)
    );
    assert_eq!(
        state
            .mistakes
            .ui
            .tagged_listening_causes
            .get(&m.id)
            .map(String::as_str),
        Some(MistakeErrorTag::LISTENING_TOO_FAST)
    );
    assert!(has_message_containing(&state, "过期的听力错因写入失败"));
}

#[test]
fn remediation_write_failure_rolls_back_fake_auto_resolve_preview() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    // correct_streak = 2 on an earlier day -> a passing answer previews auto-resolve (streak 3).
    let mut m = new_mistake(
        "recieve".to_owned(),
        "v18remediationreceive".to_owned(),
        Some("拼写错误".to_owned()),
        MistakeSource::Spelling,
        None,
        Some(MistakeErrorTag::SPELLING_TRANSPOSITION.to_owned()),
        None,
        None,
        now_ms(),
    );
    m.id = Uuid::new_v4();
    m.correct_streak = 2;
    m.last_practiced_day = Some("2020-01-01".to_owned());
    m.resolved = false;
    {
        let st = state.storage.lock().unwrap();
        st.insert_mistake(&m).unwrap();
    }
    common::refresh_and_wait(&mut state);

    state.start_offline_mistake_remediation(None, None);
    let (before_index, before_passed, before_answered) = {
        let sess = state
            .mistakes
            .ui
            .remediation
            .as_ref()
            .expect("remediation session built");
        assert!(
            sess.current().is_some(),
            "expected at least one remediation item"
        );
        (sess.index, sess.passed_count, sess.answered_count)
    };
    assert!(state.mistakes.ui.remediation_last_feedback.is_none());

    let submit_once = |state: &mut AppState| {
        let (kind, target, correct_idx) = {
            let item = state
                .mistakes
                .ui
                .remediation
                .as_ref()
                .and_then(|s| s.current())
                .expect("current remediation item");
            (item.drill_kind, item.target_text.clone(), item.correct_idx)
        };
        if kind == RemediationDrillKind::Choice {
            state.submit_remediation_choice(correct_idx);
        } else {
            state.mistakes.ui.remediation_input_edit = rune::TextEdit::new(target);
            state.submit_remediation_typing();
        }
    };

    let triggers = create_fail_triggers(&db_path, "mistakes", "remediation", &["UPDATE"]);
    submit_once(&mut state);

    // Optimistic preview is visible immediately (including auto_resolved), session advanced count.
    {
        let fb = state
            .mistakes
            .ui
            .remediation_last_feedback
            .as_ref()
            .expect("optimistic preview set synchronously");
        assert!(fb.passed);
        assert!(fb.auto_resolved);
        assert_eq!(fb.streak_after, Some(3));
    }
    assert_eq!(
        state
            .mistakes
            .ui
            .remediation
            .as_ref()
            .unwrap()
            .answered_count,
        before_answered + 1
    );

    common::wait_until(&mut state, "remediation failure toast", |s| {
        has_message_containing(s, "错题回炉结果保存失败")
    });

    assert!(
        state.mistakes.ui.remediation_last_feedback.is_none(),
        "failed remediation write must roll back fake auto-resolve feedback"
    );
    {
        let sess = state.mistakes.ui.remediation.as_ref().unwrap();
        assert_eq!(sess.index, before_index);
        assert_eq!(sess.passed_count, before_passed);
        assert_eq!(sess.answered_count, before_answered);
    }
    let cached = state.mistakes.items.iter().find(|x| x.id == m.id).unwrap();
    assert!(!cached.resolved);
    assert_eq!(cached.correct_streak, 2);
    assert!(
        !has_message_containing(&state, "自动标为已解决"),
        "must never show auto-resolved success toast for a failed write"
    );

    // Drop trigger and retry -> succeeds and persists the streak + resolved status.
    drop_triggers(&db_path, &triggers);
    submit_once(&mut state);
    common::wait_until(&mut state, "remediation persisted after retry", |s| {
        s.mistakes
            .items
            .iter()
            .any(|x| x.id == m.id && x.resolved && x.correct_streak == 3)
            && has_message_containing(s, "自动标为已解决")
    });
    {
        let st = state.storage.lock().unwrap();
        let db_row = st.get_mistake(m.id).unwrap().unwrap();
        assert!(db_row.resolved);
        assert_eq!(db_row.correct_streak, 3);
    }
}

#[test]
fn shadowing_insert_failure_does_not_publish_unsaved_attempt() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    let ref_wav: PathBuf = dir.path().join("ref_v18.wav");
    write_wav_tone(&ref_wav, 16_000, 0.6, 220.0);
    state.open_shadowing_with_target(
        ShadowingSourceKind::Listening,
        "Hello shadowing world".to_owned(),
        Some("你好跟读世界".to_owned()),
        Some(ref_wav),
        None,
    );

    let triggers = create_fail_triggers(&db_path, "shadowing_attempts", "insert", &["INSERT"]);

    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();
    state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(220.0, 0.35))
        .unwrap();
    for i in 1..=10 {
        let t = i as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    state.shadowing_stop_recording().unwrap();

    common::wait_until(&mut state, "shadowing insert failure error event", |s| {
        s.last_error.as_ref().is_some_and(|(scope, msg, _)| {
            *scope == ErrorScope::Speaking
                && msg.contains("跟读音频分析失败")
                && msg.contains("跟读记录写入数据库失败")
        })
    });

    assert!(
        state.practice.shadowing_attempts.is_empty(),
        "ShadowingAttemptSaved must not be emitted when DB insert failed"
    );
    assert!(state.practice.shadowing.recent_attempts.is_empty());
    assert!(
        state.practice.shadowing.user_analysis.is_none(),
        "ShadowingAnalysisReady must not be published for an attempt that failed to save"
    );
    assert!(!state.practice.shadowing.analysis_loading);
    assert!(has_message_containing(&state, "跟读记录写入数据库失败"));
    {
        let st = state.storage.lock().unwrap();
        assert!(st.list_all_shadowing_attempts().unwrap().is_empty());
    }

    drop_triggers(&db_path, &triggers);
}

#[test]
fn shadowing_transcript_persists_to_sqlite_and_syncs_local_attempts() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    let attempt_id = Uuid::new_v4();
    let audio_path = dir.path().join("shadowing_attempt.wav");
    let attempt = sample_shadowing_attempt(attempt_id, "hello world", &audio_path);
    {
        let st = state.storage.lock().unwrap();
        st.insert_shadowing_attempt(&attempt).unwrap();
        let row = st
            .list_all_shadowing_attempts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == attempt_id)
            .unwrap();
        assert!(row.transcript.is_none(), "initial transcript must be None");
        assert!(
            row.missed_words.is_empty(),
            "initial missed_words must be empty"
        );
    }
    common::refresh_and_wait(&mut state);

    state.practice.shadowing.active_attempt_id = Some(attempt_id);
    state.practice.shadowing.target_text = "hello world".to_owned();

    // Failure path: BEFORE UPDATE trigger causes the transcript write-back to fail loudly.
    let upd_triggers = create_fail_triggers(
        &db_path,
        "shadowing_attempts",
        "transcript_upd",
        &["UPDATE"],
    );
    state.apply_shadowing_transcript(attempt_id, "hello word".to_owned());
    common::wait_until(&mut state, "transcript save failure reported", |s| {
        s.last_error.as_ref().is_some_and(|(scope, msg, _)| {
            *scope == ErrorScope::Global && msg.contains("跟读转写文本保存到数据库失败")
        })
    });
    {
        let st = state.storage.lock().unwrap();
        let row = st
            .list_all_shadowing_attempts()
            .unwrap()
            .into_iter()
            .find(|a| a.id == attempt_id)
            .unwrap();
        assert!(
            row.transcript.is_none(),
            "failed write-back must not persist transcript"
        );
    }
    drop_triggers(&db_path, &upd_triggers);

    // Success path: local state updates immediately and SQLite row is updated in background.
    state.apply_shadowing_transcript(attempt_id, "hello word".to_owned());

    match &state.practice.shadowing.asr_status {
        ShadowingAsrStatus::Ready {
            transcript, diff, ..
        } => {
            assert_eq!(transcript, "hello word");
            assert!(diff.missing_words.iter().any(|w| w == "world"));
        }
        other => panic!("expected Ready asr_status, got {other:?}"),
    }
    let expected_missing = compare_dictation("hello world", "hello word").missing_words;
    for a in state
        .practice
        .shadowing_attempts
        .iter()
        .filter(|a| a.id == attempt_id)
        .chain(
            state
                .practice
                .shadowing
                .recent_attempts
                .iter()
                .filter(|a| a.id == attempt_id),
        )
    {
        assert_eq!(a.transcript.as_deref(), Some("hello word"));
        assert_eq!(a.missed_words, expected_missing);
    }
    assert!(
        state
            .practice
            .shadowing_attempts
            .iter()
            .any(|a| a.id == attempt_id)
    );
    assert!(
        state
            .practice
            .shadowing
            .recent_attempts
            .iter()
            .any(|a| a.id == attempt_id)
    );

    common::wait_until(&mut state, "transcript persisted to SQLite", |s| {
        s.storage
            .lock()
            .ok()
            .and_then(|st| st.list_all_shadowing_attempts().ok())
            .and_then(|rows| rows.into_iter().find(|a| a.id == attempt_id))
            .is_some_and(|row| {
                row.transcript.as_deref() == Some("hello word")
                    && row.missed_words == expected_missing
            })
    });

    // Non-active attempt_id is ignored by the guard.
    state.apply_shadowing_transcript(Uuid::new_v4(), "different".to_owned());
    match &state.practice.shadowing.asr_status {
        ShadowingAsrStatus::Ready { transcript, .. } => {
            assert_eq!(transcript, "hello word");
        }
        other => panic!("expected Ready asr_status after ignored call, got {other:?}"),
    }
}

#[test]
fn phoneme_write_failure_reports_error_and_recovers() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    let triggers = create_fail_triggers(
        &db_path,
        "phoneme_progress",
        "mastery",
        &["INSERT", "UPDATE"],
    );
    assert!(!state.practice.phonetics.progress_by_id.contains_key("th"));

    state.set_phoneme_mastery_status("th", PhonemeMasteryStatus::Mastered);
    common::wait_until(&mut state, "phoneme mastery failure reported", |s| {
        s.last_error
            .as_ref()
            .is_some_and(|(scope, msg, retryable)| {
                *scope == ErrorScope::Global && *retryable && msg.contains("音素掌握度保存失败")
            })
            && has_message_containing(s, "音素掌握度保存失败")
    });

    assert!(
        !state.practice.phonetics.progress_by_id.contains_key("th"),
        "failed phoneme write must not emit fake PhoneticsProgressUpdated into progress_by_id"
    );
    {
        let st = state.storage.lock().unwrap();
        assert!(st.get_phoneme_progress("th").unwrap().is_none());
    }

    drop_triggers(&db_path, &triggers);
    state.set_phoneme_mastery_status("th", PhonemeMasteryStatus::Mastered);
    common::wait_until(&mut state, "phoneme mastery saved after recovery", |s| {
        s.practice.phonetics.status_of("th") == PhonemeMasteryStatus::Mastered
    });
    {
        let st = state.storage.lock().unwrap();
        let prog = st.get_phoneme_progress("th").unwrap().unwrap();
        assert_eq!(prog.status, PhonemeMasteryStatus::Mastered);
    }
}

#[test]
fn missed_words_batch_reports_real_outcome_and_releases_failed_keys() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let db_path = state.paths.db_path.clone();

    // Part 1: happy path saves asynchronously; no premature success toast before DB write.
    let keys_ok = set_ready_asr_for_target(&mut state, "hello world again", "hello");
    assert_eq!(keys_ok.len(), 2, "expected two missing words");
    state.messages.destroy_all();

    state.shadowing_save_missed_words_to_mistakes();
    assert!(
        !has_message_containing(&state, "加入错题本"),
        "must not show premature success toast before DB write finishes"
    );
    for key in &keys_ok {
        assert!(state.practice.shadowing.saved_missed_words.contains(key));
    }

    common::wait_until(&mut state, "missed words saved batch", |s| {
        has_message_containing(s, "已将 2 个漏读/误读词加入错题本")
            && s.mistakes
                .items
                .iter()
                .filter(|m| m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD))
                .count()
                >= 2
    });
    for key in &keys_ok {
        assert!(state.practice.shadowing.saved_missed_words.contains(key));
        assert!(
            state.mistakes.items.iter().any(|m| {
                m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD)
                    && m.corrected.eq_ignore_ascii_case(key)
            }),
            "expected saved mistake in refreshed state.mistakes.items for {key}"
        );
    }

    // Part 2: all fail -> error toast, failed keys removed from saved_missed_words, retry works.
    let keys_all_fail = set_ready_asr_for_target(&mut state, "alpha beta gamma", "");
    assert_eq!(keys_all_fail.len(), 3);
    let fail_triggers =
        create_fail_triggers(&db_path, "mistakes", "missed_all", &["INSERT", "UPDATE"]);
    state.messages.destroy_all();

    state.shadowing_save_missed_words_to_mistakes();
    assert!(!has_message_containing(&state, "加入错题本"));

    common::wait_until(&mut state, "all missed words fail", |s| {
        s.messages
            .items
            .iter()
            .any(|m| m.kind == NoticeKind::Error && m.content.contains("将漏读词加入错题本失败"))
    });
    for key in &keys_all_fail {
        assert!(
            !state.practice.shadowing.saved_missed_words.contains(key),
            "failed key {key} must be released from saved_missed_words to allow retry"
        );
    }

    drop_triggers(&db_path, &fail_triggers);
    state.shadowing_save_missed_words_to_mistakes();
    common::wait_until(&mut state, "all failed words succeed on retry", |s| {
        has_message_containing(s, "已将 3 个漏读/误读词加入错题本")
            && keys_all_fail.iter().all(|key| {
                s.mistakes.items.iter().any(|m| {
                    m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD)
                        && m.corrected.eq_ignore_ascii_case(key)
                })
            })
    });

    // Part 3: partial failure -> warning toast, only failed key released; retry saves remainder.
    let keys_partial = set_ready_asr_for_target(&mut state, "delta echo foxtrot", "");
    assert_eq!(keys_partial.len(), 3);
    let failed_word = keys_partial[1].clone();
    {
        let conn = open_ddl_conn(&db_path);
        let sql = format!(
            "CREATE TRIGGER v18_fail_partial_word BEFORE INSERT ON mistakes \
             WHEN NEW.corrected = '{failed_word}' \
             BEGIN SELECT RAISE(FAIL, 'v18 forced partial failure'); END;"
        );
        conn.execute_batch(&sql).unwrap();
    }
    state.messages.destroy_all();

    state.shadowing_save_missed_words_to_mistakes();
    common::wait_until(&mut state, "partial failure warning and refresh", |s| {
        s.messages
            .items
            .iter()
            .any(|m| m.kind == NoticeKind::Warning && m.content.contains("成功 2 个，失败 1 个"))
            && [keys_partial[0].as_str(), keys_partial[2].as_str()]
                .into_iter()
                .all(|key| {
                    s.mistakes.items.iter().any(|m| {
                        m.corrected.eq_ignore_ascii_case(key)
                            && m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD)
                    })
                })
    });

    {
        let st = state.storage.lock().unwrap();
        let all = st.list_mistakes().unwrap();
        assert!(
            all.iter()
                .any(|m| m.corrected.eq_ignore_ascii_case(&keys_partial[0]))
        );
        assert!(
            all.iter()
                .any(|m| m.corrected.eq_ignore_ascii_case(&keys_partial[2]))
        );
        assert!(
            !all.iter()
                .any(|m| m.corrected.eq_ignore_ascii_case(&failed_word)),
            "failed word {failed_word} must not be in SQLite"
        );
    }
    assert!(
        !state
            .practice
            .shadowing
            .saved_missed_words
            .contains(&failed_word)
    );
    for key in [&keys_partial[0], &keys_partial[2]] {
        assert!(
            state.practice.shadowing.saved_missed_words.contains(key),
            "succeeded key {key} must stay in saved_missed_words for dedup"
        );
    }

    drop_triggers(&db_path, &["v18_fail_partial_word".to_owned()]);
    state.shadowing_save_missed_words_to_mistakes();
    common::wait_until(&mut state, "partial retry saves remaining word", |s| {
        has_message_containing(s, "已将 1 个漏读/误读词加入错题本")
            && s.mistakes.items.iter().any(|m| {
                m.corrected.eq_ignore_ascii_case(&failed_word)
                    && m.error_tag.as_deref() == Some(MistakeErrorTag::SPEAKING_MISSED_WORD)
            })
    });
    assert!(
        state
            .practice
            .shadowing
            .saved_missed_words
            .contains(&failed_word)
    );
}
