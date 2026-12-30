use super::common;

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use antd_rune::prelude::*;
use english_ai::AiConfig;
use english_app::events::{AppEvent, AsyncStatus, ErrorScope};
use english_app::paths::AppPaths;
use english_app::state::MyMaterialsTab;
use english_app::state_phonetics::PhoneticsSubTab;
use english_app::state_shadowing::ShadowingAsrStatus;
use english_app::{AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab};
use english_audio::PlaybackBackend;
use english_core::{
    Card, CardType, Item, ItemKind, ListeningCardFront, Material, MaterialSourceType, Rating,
    Review, ShadowingAttempt, ShadowingSourceKind, TtsMode,
};
use rune::FakeMicrophone;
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

fn mk_material(
    id: Uuid,
    title: &str,
    audio: Option<&std::path::Path>,
    raw: Option<&str>,
) -> Material {
    Material {
        id,
        title: title.to_owned(),
        source_type: if audio.is_some() {
            MaterialSourceType::Audio
        } else {
            MaterialSourceType::Article
        },
        source_uri: None,
        raw_text: raw.map(str::to_owned),
        audio_path: audio.map(|p| p.to_string_lossy().into_owned()),
        duration_ms: audio.map(|_| 2_000),
        created_at: 1_000,
        updated_at: 1_000,
    }
}

fn mk_item(id: Uuid, text: &str, kind: ItemKind, source_mat: Option<Uuid>) -> Item {
    Item {
        id,
        kind,
        text: text.to_owned(),
        translation: Some("译文".to_owned()),
        note: None,
        source_material_id: source_mat,
        source_segment_id: None,
        tags: None,
        created_at: 2_000,
    }
}

fn mk_card(id: Uuid, item_id: Uuid, card_type: CardType, front: String, back: &str) -> Card {
    Card {
        id,
        item_id,
        card_type,
        front,
        back: back.to_owned(),
        due: 0,
        stability: 1.0,
        difficulty: 5.0,
        reps: 0,
        lapses: 0,
        last_review: None,
        created_at: 3_000,
    }
}

fn write_silent_wav(path: &std::path::Path, secs: u32) {
    let sr = 16_000u32;
    let n = sr * secs;
    let data_bytes = n * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    buf.resize(44 + data_bytes as usize, 0);
    std::fs::write(path, buf).unwrap();
}

fn write_mock_script(
    dir: &std::path::Path,
    name: &str,
    unix_body: &str,
    win_body: &str,
) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let _ = unix_body;
        let p = dir.join(format!("{name}.cmd"));
        std::fs::write(&p, format!("@echo off\r\n{win_body}\r\n")).unwrap();
        p
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = win_body;
        let p = dir.join(format!("{name}.sh"));
        std::fs::write(&p, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

fn sample_mp3_bytes() -> Vec<u8> {
    let raw = include_bytes!("../../../assets/phonetics/phoneme_audio.zip");
    let cursor = std::io::Cursor::new(&raw[..]);
    let mut archive = zip::ZipArchive::new(cursor).unwrap();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        if f.name().unwrap().ends_with(".mp3") {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            return buf;
        }
    }
    panic!("phoneme_audio.zip must contain at least one mp3");
}

fn spawn_mp3_server() -> (String, Arc<Mutex<Vec<serde_json::Value>>>, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies_bg = Arc::clone(&bodies);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let mp3 = sample_mp3_bytes();

    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(25);
        while !stop_bg.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    sock.set_nonblocking(false).ok();
                    sock.set_read_timeout(Some(Duration::from_secs(3))).ok();
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    loop {
                        match sock.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                if header_end.is_none()
                                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    header_end = Some(pos + 4);
                                    let head = String::from_utf8_lossy(&buf[..pos]);
                                    for line in head.lines() {
                                        if let Some((k, v)) = line.split_once(':')
                                            && k.trim().eq_ignore_ascii_case("content-length")
                                        {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                                if let Some(h) = header_end
                                    && buf.len() >= h + content_len
                                {
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(h) = header_end
                        && let Ok(v) =
                            serde_json::from_slice::<serde_json::Value>(&buf[h..h + content_len])
                    {
                        bodies_bg.lock().unwrap().push(v);
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        mp3.len()
                    );
                    let _ = sock.write_all(resp.as_bytes());
                    let _ = sock.write_all(&mp3);
                    let _ = sock.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    (format!("http://{addr}/v1"), bodies, stop)
}

#[test]
fn online_tts_neutral_speed_isolated_voices_and_single_cache() {
    let dir = tempdir().unwrap();
    let (base_url, bodies, stop) = spawn_mp3_server();
    let mut state = new_test_state(dir.path());
    state.ai = Arc::new(
        english_ai::AiClient::from_config(AiConfig {
            base_url,
            api_key: "sk-tts-test".to_owned(),
            timeout_secs: 5,
            ..AiConfig::default()
        })
        .unwrap(),
    );

    // Rapid back-to-back preference setters (exercises monotonic updated_at ordering too).
    state.set_local_tts_voice_preference("Microsoft David Test".to_owned());
    state.set_tts_mode_preference(TtsMode::OpenAi);
    state.set_openai_tts_voice_preference("nova".to_owned());
    state.set_openai_tts_model_preference("tts-1-hd".to_owned());

    common::wait_until(&mut state, "all 4 TTS prefs persisted together", |s| {
        s.storage
            .lock()
            .ok()
            .and_then(|st| st.get_learner_profile().ok().flatten())
            .is_some_and(|p| {
                p.local_tts_voice.as_deref() == Some("Microsoft David Test")
                    && p.tts_mode == TtsMode::OpenAi
                    && p.openai_tts_voice == "nova"
                    && p.openai_tts_model == "tts-1-hd"
            })
    });
    assert_eq!(
        state.profile.local_tts_voice.as_deref(),
        Some("Microsoft David Test")
    );

    state.set_listening_material_rate(1.25);
    state.set_tts_rate(1.5);
    assert!(
        (state.practice.listening_material_rate - 1.25).abs() < 1e-6,
        "TTS rate change must not alter material rate"
    );
    state.speak_english("Rate isolation check sentence.");
    common::wait_until(
        &mut state,
        "online TTS synthesized and cache playback started",
        |s| {
            !bodies.lock().unwrap().is_empty()
                && s.hybrid_audio.lock().ok().and_then(|h| h.last_backend())
                    == Some(PlaybackBackend::CachedFile)
        },
    );

    {
        let reqs = bodies.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0]["speed"].as_f64(), Some(1.0));
        assert_eq!(reqs[0]["voice"].as_str(), Some("nova"));
        assert_eq!(reqs[0]["model"].as_str(), Some("tts-1-hd"));
        assert_ne!(
            reqs[0]["voice"].as_str(),
            Some("Microsoft David Test"),
            "local SAPI voice must never be sent to OpenAI"
        );
    }

    // Changing playback rate hits the SAME cached MP3 and applies new local player rate once.
    state.set_tts_rate(0.6);
    assert!((state.practice.listening_material_rate - 1.25).abs() < 1e-6);
    state.speak_english("Rate isolation check sentence.");
    state.drain_events();
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "rate change must reuse cached neutral MP3 without new HTTP synthesis"
    );
    let actual_rate = state.hybrid_audio.lock().unwrap().rate();
    assert!(
        (actual_rate - 0.6).abs() < 1e-6,
        "local player rate mismatch: actual={actual_rate}, profile.tts_rate={}, material={}, listening_material_rate={}",
        state.profile.tts_rate,
        state.profile.listening_material_rate,
        state.practice.listening_material_rate
    );
    let mp3_count = std::fs::read_dir(&state.paths.tts_cache_dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .map(|x| x.path().extension().is_some_and(|ext| ext == "mp3"))
                .unwrap_or(false)
        })
        .count();
    assert_eq!(mp3_count, 1);

    // Switching back to Local restores local voice identity without losing online preferences.
    state.set_tts_mode_preference(TtsMode::Local);
    common::wait_until(&mut state, "local mode persisted", |s| {
        s.storage
            .lock()
            .ok()
            .and_then(|st| st.get_learner_profile().ok().flatten())
            .is_some_and(|p| p.tts_mode == TtsMode::Local)
    });
    assert_eq!(
        state.profile.local_tts_voice.as_deref(),
        Some("Microsoft David Test")
    );
    assert_eq!(state.profile.openai_tts_voice, "nova");
    assert_eq!(state.profile.openai_tts_model, "tts-1-hd");
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn tts_cache_clear_runs_in_background_with_reentry_guard() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    std::fs::create_dir_all(&state.paths.tts_cache_dir).unwrap();
    for i in 0..12 {
        std::fs::write(
            state.paths.tts_cache_dir.join(format!("cache-{i}.mp3")),
            vec![b'x'; 2048],
        )
        .unwrap();
    }

    state.clear_tts_cache();
    assert!(
        state.settings.tts_cache_clearing,
        "flag set synchronously at dispatch"
    );
    // Second click while in-flight is ignored (flag remains owned by first task).
    state.clear_tts_cache();
    assert!(state.settings.tts_cache_clearing);

    common::wait_until(&mut state, "TtsCacheCleared applied", |s| {
        !s.settings.tts_cache_clearing
            && std::fs::read_dir(&s.paths.tts_cache_dir)
                .map(|it| it.count() == 0)
                .unwrap_or(true)
    });
}

#[test]
fn delete_material_item_card_and_audio_reclamation_follow_safety_rules() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let audio_dir = state.paths.audio_dir.clone();
    std::fs::create_dir_all(&audio_dir).unwrap();

    // 1. Text material (active_material_id) and audio material A with an owned unreferenced UUID mp3.
    let text_mat_id = Uuid::new_v4();
    let audio_a_id = Uuid::new_v4();
    let item_a_id = Uuid::new_v4();
    let file_a = audio_dir.join(format!("{}.mp3", Uuid::new_v4()));
    std::fs::write(&file_a, b"fake-mp3-a").unwrap();

    // 2. Material B with a shared UUID file also referenced by an unrelated listening card's front.
    let audio_b_id = Uuid::new_v4();
    let shared_file = audio_dir.join(format!("{}.mp3", Uuid::new_v4()));
    std::fs::write(&shared_file, b"fake-mp3-shared").unwrap();
    let item_keep_id = Uuid::new_v4();
    let card_keep_id = Uuid::new_v4();

    // 3. External original file outside audio_dir and human-named file inside audio_dir.
    let ext_mat_id = Uuid::new_v4();
    let external_file = dir.path().join("user-original.mp3");
    std::fs::write(&external_file, b"external-bytes").unwrap();
    let named_mat_id = Uuid::new_v4();
    let named_file = audio_dir.join("my-manual-clip.mp3");
    std::fs::write(&named_file, b"manual-bytes").unwrap();

    // 4. Item slated for full deletion (2 cards + reviews), used as current_review.
    let item_del_id = Uuid::new_v4();
    let card_del1 = Uuid::new_v4();
    let card_del2 = Uuid::new_v4();

    {
        let st = state.storage.lock().unwrap();
        st.insert_material(&mk_material(
            text_mat_id,
            "Article",
            None,
            Some("Hello world reading text."),
        ))
        .unwrap();
        st.insert_material(&mk_material(audio_a_id, "Audio A", Some(&file_a), None))
            .unwrap();
        st.replace_segments(
            audio_a_id,
            &[english_core::Segment {
                id: Uuid::new_v4(),
                material_id: audio_a_id,
                idx: 0,
                start_ms: 0,
                end_ms: 1_500,
                text: "Hello A".to_owned(),
                translation: None,
            }],
        )
        .unwrap();
        st.insert_item(&mk_item(
            item_a_id,
            "Hello A",
            ItemKind::ListeningClip,
            Some(audio_a_id),
        ))
        .unwrap();

        st.insert_material(&mk_material(
            audio_b_id,
            "Audio B",
            Some(&shared_file),
            None,
        ))
        .unwrap();
        st.insert_item(&mk_item(item_keep_id, "Keep item", ItemKind::Word, None))
            .unwrap();
        let front_keep = ListeningCardFront {
            material_id: audio_b_id,
            segment_id: None,
            audio_path: shared_file.to_string_lossy().into_owned(),
            start_ms: 0,
            end_ms: 1_000,
        }
        .to_json()
        .unwrap();
        st.insert_card(&mk_card(
            card_keep_id,
            item_keep_id,
            CardType::Listening,
            front_keep,
            "Keep",
        ))
        .unwrap();

        st.insert_material(&mk_material(
            ext_mat_id,
            "External",
            Some(&external_file),
            None,
        ))
        .unwrap();
        st.insert_material(&mk_material(named_mat_id, "Named", Some(&named_file), None))
            .unwrap();

        st.insert_item(&mk_item(item_del_id, "Delete me", ItemKind::Word, None))
            .unwrap();
        st.insert_card(&mk_card(
            card_del1,
            item_del_id,
            CardType::Word,
            "d1".into(),
            "d1b",
        ))
        .unwrap();
        st.insert_card(&mk_card(
            card_del2,
            item_del_id,
            CardType::Word,
            "d2".into(),
            "d2b",
        ))
        .unwrap();
        for cid in [card_del1, card_del2] {
            st.insert_review(&Review {
                id: Uuid::new_v4(),
                card_id: cid,
                rating: Rating::Good,
                reviewed_at: 5_000,
                elapsed_ms: Some(1_000),
            })
            .unwrap();
        }
    }

    common::refresh_and_wait(&mut state);

    // ── A: delete audio material A ──
    state.practice.listening_material_id = Some(audio_a_id);
    state.practice.listening_segments = vec![english_core::Segment {
        id: Uuid::new_v4(),
        material_id: audio_a_id,
        idx: 0,
        start_ms: 0,
        end_ms: 1_500,
        text: "Hello A".to_owned(),
        translation: None,
    }];
    state.request_delete_material(audio_a_id);
    common::wait_until(&mut state, "material A deleted in DB and memory", |s| {
        !s.practice.materials.iter().any(|m| m.id == audio_a_id)
            && !s
                .storage
                .lock()
                .ok()
                .and_then(|st| st.list_materials().ok())
                .is_some_and(|list| list.iter().any(|m| m.id == audio_a_id))
    });
    assert!(
        !file_a.exists(),
        "unreferenced UUID copy inside audio_dir is reclaimed"
    );
    {
        let st = state.storage.lock().unwrap();
        assert!(st.segments_by_material(audio_a_id).unwrap().is_empty());
        let ia = st
            .list_items(None, None)
            .unwrap()
            .into_iter()
            .find(|i| i.id == item_a_id)
            .unwrap();
        assert_eq!(
            ia.source_material_id, None,
            "linked item survives material deletion with SET NULL"
        );
    }
    assert_ne!(state.practice.listening_material_id, Some(audio_a_id));

    // ── B: shared card-referenced audio survives material deletion, then reclaimed when card deleted ──
    state.request_delete_material(audio_b_id);
    common::wait_until(&mut state, "material B deleted", |s| {
        !s.practice.materials.iter().any(|m| m.id == audio_b_id)
            && s.storage
                .lock()
                .ok()
                .and_then(|st| st.list_materials().ok())
                .is_some_and(|l| !l.iter().any(|m| m.id == audio_b_id))
    });
    assert!(
        shared_file.exists(),
        "audio still referenced by card_keep.front is kept"
    );

    state.request_delete_card(card_keep_id);
    common::wait_until(&mut state, "card_keep deleted", |s| {
        !s.lexicon.cards.iter().any(|c| c.id == card_keep_id)
            && s.storage.lock().ok().is_some_and(|st| {
                st.list_cards_by_item(item_keep_id)
                    .map(|l| l.is_empty())
                    .unwrap_or(false)
            })
    });
    assert!(
        !shared_file.exists(),
        "now-unreferenced shared file reclaimed after last card removed"
    );
    assert!(
        state
            .storage
            .lock()
            .unwrap()
            .list_items(None, None)
            .unwrap()
            .iter()
            .any(|i| i.id == item_keep_id),
        "single-card deletion preserves owning item"
    );

    // ── C & D: external and non-UUID files never deleted ──
    state.request_delete_material(ext_mat_id);
    state.request_delete_material(named_mat_id);
    common::wait_until(
        &mut state,
        "external and named material rows deleted",
        |s| {
            !s.practice
                .materials
                .iter()
                .any(|m| m.id == ext_mat_id || m.id == named_mat_id)
                && s.storage
                    .lock()
                    .ok()
                    .and_then(|st| st.list_materials().ok())
                    .is_some_and(|l| !l.iter().any(|m| m.id == ext_mat_id || m.id == named_mat_id))
        },
    );
    assert!(
        external_file.exists(),
        "external original file outside audio_dir preserved"
    );
    assert!(named_file.exists(), "non-UUID human-named file preserved");

    // ── Text material active selection cleanup ──
    state.practice.active_material_id = Some(text_mat_id);
    state.request_delete_material(text_mat_id);
    common::wait_until(&mut state, "text material deleted", |s| {
        !s.practice.materials.iter().any(|m| m.id == text_mat_id)
    });
    assert_ne!(state.practice.active_material_id, Some(text_mat_id));

    // ── Item cascade deletion prunes queue, selection, and DB reviews ──
    state.lexicon.selected_vocab_item_id = Some(item_del_id);
    state.set_standalone_review_queue(vec![mk_card(
        card_del1,
        item_del_id,
        CardType::Word,
        "d1".into(),
        "d1b",
    )]);
    state.request_delete_vocab_item(item_del_id);
    common::wait_until(
        &mut state,
        "item and its cards removed from DB and memory",
        |s| {
            !s.lexicon.items.iter().any(|i| i.id == item_del_id)
                && !s
                    .lexicon
                    .cards
                    .iter()
                    .any(|c| c.id == card_del1 || c.id == card_del2)
                && s.storage
                    .lock()
                    .ok()
                    .and_then(|st| st.list_items(None, None).ok())
                    .is_some_and(|l| !l.iter().any(|i| i.id == item_del_id))
                && s.storage.lock().ok().is_some_and(|st| {
                    st.list_cards_by_item(item_del_id)
                        .map(|l| l.is_empty())
                        .unwrap_or(false)
                })
        },
    );
    assert_eq!(state.lexicon.selected_vocab_item_id, None);
    assert!(
        state
            .review
            .recall
            .queue
            .iter()
            .all(|c| c.id != card_del1 && c.id != card_del2)
    );
    assert!(
        state
            .review
            .recall
            .current
            .as_ref()
            .map(|c| c.id != card_del1 && c.id != card_del2)
            .unwrap_or(true)
    );
    let remaining_reviews = state.storage.lock().unwrap().list_reviews_since(0).unwrap();
    assert!(
        remaining_reviews
            .iter()
            .all(|r| r.card_id != card_del1 && r.card_id != card_del2),
        "cascade delete removed reviews of deleted cards"
    );
    assert_eq!(state.backup.pending_deletions, 0);
}

#[test]
fn shadowing_history_deletion_reclaims_only_unreferenced_user_audio() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let audio_dir = state.paths.audio_dir.clone();
    std::fs::create_dir_all(&audio_dir).unwrap();

    // Even if ref_audio_path is a UUID-named file inside audio_dir, it MUST NOT be reclaimed.
    let ref_file = audio_dir.join(format!("{}.mp3", Uuid::new_v4()));
    std::fs::write(&ref_file, b"ref-mp3").unwrap();

    let user_a = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&user_a, b"user-a").unwrap();
    let shared_user = audio_dir.join(format!("{}.wav", Uuid::new_v4()));
    std::fs::write(&shared_user, b"shared-user").unwrap();

    let a1 = Uuid::new_v4();
    let a2 = Uuid::new_v4();
    let a3 = Uuid::new_v4();
    let mk_att = |id: Uuid, user: &std::path::Path| ShadowingAttempt {
        id,
        source_kind: ShadowingSourceKind::Custom,
        target_text: "shadow sentence".to_owned(),
        ref_audio_path: Some(ref_file.to_string_lossy().into_owned()),
        ref_start_ms: None,
        ref_end_ms: None,
        user_audio_path: user.to_string_lossy().into_owned(),
        contour_score: Some(80),
        duration_ratio: Some(1.0),
        voiced_ratio: Some(0.8),
        transcript: None,
        missed_words: Vec::new(),
        created_at: 1_000,
    };
    {
        let st = state.storage.lock().unwrap();
        st.insert_shadowing_attempt(&mk_att(a1, &user_a)).unwrap();
        st.insert_shadowing_attempt(&mk_att(a2, &shared_user))
            .unwrap();
        st.insert_shadowing_attempt(&mk_att(a3, &shared_user))
            .unwrap();
    }
    common::refresh_and_wait(&mut state);

    state.request_delete_shadowing_attempt(a1);
    common::wait_until(&mut state, "attempt a1 removed", |s| {
        s.practice
            .shadowing
            .recent_attempts
            .iter()
            .all(|a| a.id != a1)
            && s.storage
                .lock()
                .ok()
                .and_then(|st| st.list_recent_shadowing_attempts(20).ok())
                .is_some_and(|l| l.iter().all(|a| a.id != a1))
    });
    assert!(!user_a.exists(), "unreferenced user recording reclaimed");
    assert!(ref_file.exists(), "reference audio never deleted");

    state.request_delete_shadowing_attempt(a2);
    common::wait_until(&mut state, "attempt a2 removed", |s| {
        s.practice
            .shadowing
            .recent_attempts
            .iter()
            .all(|a| a.id != a2)
            && s.storage
                .lock()
                .ok()
                .and_then(|st| st.list_recent_shadowing_attempts(20).ok())
                .is_some_and(|l| l.iter().all(|a| a.id != a2))
    });
    assert!(
        shared_user.exists(),
        "shared user recording kept while a3 still references it"
    );

    state.request_delete_shadowing_attempt(a3);
    common::wait_until(&mut state, "attempt a3 removed", |s| {
        s.practice
            .shadowing
            .recent_attempts
            .iter()
            .all(|a| a.id != a3)
            && s.storage
                .lock()
                .ok()
                .and_then(|st| st.list_recent_shadowing_attempts(20).ok())
                .is_some_and(|l| l.iter().all(|a| a.id != a3))
    });
    assert!(
        !shared_user.exists(),
        "shared user recording reclaimed once last referrer removed"
    );
    assert!(ref_file.exists());
}

#[test]
fn transcribe_slot_sequence_guards_ignore_stale_events_and_preserve_scopes() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());

    // Review slot: two begin() calls -> first seq superseded.
    let (seq1, _) = state.review.recall.voice_slot.begin();
    let (seq2, _) = state.review.recall.voice_slot.begin();
    state.review.recall.voice_status = AsyncStatus::Loading("识别中".to_owned());

    let _ = state.event_tx.send(AppEvent::AsrCancelled {
        scope: ErrorScope::Review,
        seq: seq1,
    });
    state.drain_events();
    assert!(
        state.review.recall.voice_status.is_loading(),
        "stale seq cancellation must not clear newer loading status"
    );

    let _ = state.event_tx.send(AppEvent::AsrCancelled {
        scope: ErrorScope::Review,
        seq: seq2,
    });
    state.drain_events();
    assert!(matches!(
        state.review.recall.voice_status,
        AsyncStatus::Idle
    ));

    // Shadowing soft fallback vs failure scoping.
    let aid = Uuid::new_v4();
    state.practice.shadowing.active_attempt_id = Some(aid);
    state.practice.shadowing.asr_status = ShadowingAsrStatus::Loading;
    let (s1, _) = state.practice.asr_shadowing.begin();
    let (s2, _) = state.practice.asr_shadowing.begin();
    let _ = state.event_tx.send(AppEvent::Practice(
        english_app::practice::PracticeEvent::ShadowingAsrSoftFallback {
            attempt_id: aid,
            seq: s1,
            message: None,
        },
    ));
    state.drain_events();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::Loading
    ));

    // Timeout/cancel soft fallback -> OfflineSelfCheck, no error state.
    let _ = state.event_tx.send(AppEvent::Practice(
        english_app::practice::PracticeEvent::ShadowingAsrSoftFallback {
            attempt_id: aid,
            seq: s2,
            message: Some("timeout hint".to_owned()),
        },
    ));
    state.drain_events();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::OfflineSelfCheck
    ));
    assert!(!matches!(
        state.practice.speaking_status,
        AsyncStatus::Error { .. }
    ));

    // Non-timeout failure -> shadowing's own Error status; speaking_status untouched.
    state.practice.shadowing.asr_status = ShadowingAsrStatus::Loading;
    let (s3, _) = state.practice.asr_shadowing.begin();
    let _ = state.event_tx.send(AppEvent::Practice(
        english_app::practice::PracticeEvent::ShadowingAsrFailed {
            attempt_id: aid,
            seq: s3,
            message: "whisper exited 3".to_owned(),
        },
    ));
    state.drain_events();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::Error(_)
    ));
    assert!(!matches!(
        state.practice.speaking_status,
        AsyncStatus::Error { .. }
    ));

    // Cancel button immediately moves Loading to OfflineSelfCheck.
    state.practice.shadowing.asr_status = ShadowingAsrStatus::Loading;
    state.cancel_shadowing_transcription();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::OfflineSelfCheck
    ));
}

fn drive_one_shadowing_recording(state: &mut AppState) {
    rune::media::video::headless_reset();
    rune::media::recorder::headless_reset();
    state.open_shadowing_with_target(
        ShadowingSourceKind::Listening,
        "Think before you speak clearly.".to_owned(),
        Some("三思而后言。".to_owned()),
        None,
        None,
    );
    state
        .shadowing_start_recording_with_fake(FakeMicrophone::sine(210.0, 0.35))
        .unwrap();
    for i in 1..=10 {
        let t = i as f64 * 0.1;
        rune::media::video::headless_frame(t);
        rune::media::recorder::headless_frame(t);
    }
    state.shadowing_stop_recording().unwrap();
    assert!(
        matches!(
            state.practice.shadowing.asr_status,
            ShadowingAsrStatus::Loading
        ),
        "ASR backend configured so transcription enters Loading"
    );
}

#[test]
fn shadowing_real_subprocess_timeout_falls_back_to_offline_self_check() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());
    let script = write_mock_script(
        dir.path(),
        "hang_timeout",
        "exec sleep 30",
        "ping -n 30 127.0.0.1 >nul",
    );
    state.ai = Arc::new(
        english_ai::AiClient::from_config(AiConfig {
            whisper_cpp_bin: Some(script),
            whisper_timeout_secs: 1,
            timeout_secs: 30,
            ..AiConfig::default()
        })
        .unwrap(),
    );
    let t0 = Instant::now();
    drive_one_shadowing_recording(&mut state);
    common::wait_until(&mut state, "shadowing timeout soft fallback", |s| {
        matches!(
            s.practice.shadowing.asr_status,
            ShadowingAsrStatus::OfflineSelfCheck
        )
    });
    assert!(t0.elapsed() < Duration::from_secs(6));
    assert!(
        state.last_error.is_none(),
        "timeout must not raise error banner"
    );
    assert!(!matches!(
        state.practice.speaking_status,
        AsyncStatus::Error { .. }
    ));
    assert!(
        state.practice.shadowing.user_analysis.is_some(),
        "acoustic waveform analysis still completed"
    );
}

#[cfg(not(windows))]
#[test]
fn shadowing_real_subprocess_user_cancel_and_exit_failure_paths() {
    let dir = tempdir().unwrap();

    // User cancel via button on long-running child.
    let mut state = new_test_state(&dir.path().join("cancel"));
    let sleep_bin = write_mock_script(dir.path(), "hang_cancel", "exec sleep 30", "");
    state.ai = Arc::new(
        english_ai::AiClient::from_config(AiConfig {
            whisper_cpp_bin: Some(sleep_bin),
            whisper_timeout_secs: 30,
            ..AiConfig::default()
        })
        .unwrap(),
    );
    drive_one_shadowing_recording(&mut state);
    state.cancel_shadowing_transcription();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::OfflineSelfCheck
    ));
    std::thread::sleep(Duration::from_millis(350));
    state.drain_events();
    assert!(matches!(
        state.practice.shadowing.asr_status,
        ShadowingAsrStatus::OfflineSelfCheck
    ));
    assert!(state.last_error.is_none());

    // Non-zero exit shows ShadowingAsrStatus::Error card and never touches speaking_status.
    let mut state2 = new_test_state(&dir.path().join("fail"));
    let fail_bin = write_mock_script(dir.path(), "exit3", "echo 'model missing' >&2\nexit 3", "");
    state2.ai = Arc::new(
        english_ai::AiClient::from_config(AiConfig {
            whisper_cpp_bin: Some(fail_bin),
            whisper_timeout_secs: 10,
            ..AiConfig::default()
        })
        .unwrap(),
    );
    drive_one_shadowing_recording(&mut state2);
    common::wait_until(&mut state2, "shadowing ASR failure card", |s| {
        matches!(
            s.practice.shadowing.asr_status,
            ShadowingAsrStatus::Error(_)
        )
    });
    assert!(!matches!(
        state2.practice.speaking_status,
        AsyncStatus::Error { .. }
    ));
    assert!(state2.last_error.is_none());
}

#[test]
fn new_settings_and_delete_controls_render_without_duplicate_keys_or_panics() {
    let dir = tempdir().unwrap();
    let mut state = new_test_state(dir.path());

    let audio_path = state
        .paths
        .audio_dir
        .join(format!("{}.wav", Uuid::new_v4()));
    std::fs::create_dir_all(&state.paths.audio_dir).unwrap();
    write_silent_wav(&audio_path, 1);
    let mat_id = Uuid::new_v4();
    let text_mat_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let card_id = Uuid::new_v4();
    {
        let st = state.storage.lock().unwrap();
        st.insert_material(&mk_material(mat_id, "试听材料", Some(&audio_path), None))
            .unwrap();
        st.insert_material(&mk_material(
            text_mat_id,
            "阅读文章",
            None,
            Some("This is a reading article for the material library."),
        ))
        .unwrap();
        st.insert_item(&mk_item(item_id, "apple", ItemKind::Word, None))
            .unwrap();
        st.insert_card(&mk_card(
            card_id,
            item_id,
            CardType::Word,
            "apple".into(),
            "苹果",
        ))
        .unwrap();
        st.insert_shadowing_attempt(&ShadowingAttempt {
            id: Uuid::new_v4(),
            source_kind: ShadowingSourceKind::Custom,
            target_text: "A shadow line".to_owned(),
            ref_audio_path: None,
            ref_start_ms: None,
            ref_end_ms: None,
            user_audio_path: audio_path.to_string_lossy().into_owned(),
            contour_score: None,
            duration_ratio: None,
            voiced_ratio: None,
            transcript: None,
            missed_words: Vec::new(),
            created_at: 9_000,
        })
        .unwrap();
    }
    common::refresh_and_wait(&mut state);
    state.select_vocab_item(item_id);
    state.practice.listening_material_id = Some(mat_id);
    state.practice.active_material_id = Some(mat_id);

    let mut rt = rune::Runtime::new(
        state,
        english_app::views::root_view,
        (1440.0, 960.0),
        rune::Env::default(),
    );
    rt.set_chrome_insets({
        let mut i = rune::ChromeInsets::default();
        i.trailing = 138.0;
        i.height = english_app::TITLEBAR_H;
        i
    });
    rt.window_focus(true);

    let check_no_dup_custom_keys = |rt: &rune::Runtime<AppState>, label: &str| {
        let els = rt.elements();
        let prefixes = [
            "set-",
            "reader-delete",
            "listening-delete",
            "vocab-delete",
            "sh-hist-",
            "sh-asr-",
        ];
        let mut seen = HashSet::new();
        for e in els.iter().filter(|e| !e.exiting) {
            if let Some(k) = e.key.as_deref()
                && prefixes.iter().any(|p| k.starts_with(p))
            {
                assert!(
                    seen.insert(k.to_owned()),
                    "{label}: duplicate element key `{k}`"
                );
            }
        }
    };
    let has_key = |rt: &rune::Runtime<AppState>, needle: &str| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.contains(needle)))
    };

    // Settings: Local mode vs OpenAI mode controls.
    rt.update(|st, _| {
        st.route = NavRoute::GrowthSettings;
        st.growth_tab = GrowthTab::Settings;
        st.profile.tts_mode = TtsMode::Local;
    });
    rt.frame(0.0);
    rt.frame(0.2);
    check_no_dup_custom_keys(&rt, "settings local");
    assert!(has_key(&rt, "set-clear-tts-cache"));
    assert!(has_key(&rt, "set-whisper-timeout"));
    assert!(!has_key(&rt, "set-openai-tts-voice"));

    rt.update(|st, _| {
        st.profile.tts_mode = TtsMode::OpenAi;
    });
    rt.frame(0.3);
    rt.frame(0.5);
    check_no_dup_custom_keys(&rt, "settings openai");
    assert!(
        has_key(&rt, "set-openai-tts-voice"),
        "openai voice selector rendered"
    );
    assert!(
        has_key(&rt, "set-openai-tts-model"),
        "openai model selector rendered"
    );

    // My Materials: Reader and Listening delete buttons.
    rt.update(|st, _| {
        st.route = NavRoute::Practice(PracticeTab::MyMaterials);
        st.my_materials_tab = MyMaterialsTab::Reader;
        st.practice.active_material_id = Some(text_mat_id);
    });
    rt.frame(0.6);
    rt.frame(0.8);
    check_no_dup_custom_keys(&rt, "my materials reader");
    assert!(has_key(&rt, "reader-delete-material"));

    rt.update(|st, _| {
        st.my_materials_tab = MyMaterialsTab::Listening;
        st.practice.listening_material_id = Some(mat_id);
    });
    rt.frame(0.9);
    rt.frame(1.1);
    check_no_dup_custom_keys(&rt, "my materials listening");
    assert!(has_key(&rt, "listening-delete-material"));

    // Library SavedItems detail card: item and single-card delete buttons.
    rt.update(|st, _| {
        st.route = NavRoute::Library;
        st.library_tab = LibraryTab::SavedItems;
        st.select_vocab_item(item_id);
    });
    rt.frame(1.2);
    rt.frame(1.4);
    check_no_dup_custom_keys(&rt, "library saved items");
    assert!(
        has_key(&rt, "vocab-delete-item"),
        "item delete control present"
    );
    assert!(
        has_key(&rt, "vocab-delete-card"),
        "per-card delete row present"
    );

    // Phonetics Shadowing history delete controls.
    rt.update(|st, _| {
        st.route = NavRoute::Practice(PracticeTab::Phonetics);
        st.practice.phonetics.sub_tab = PhoneticsSubTab::Shadowing;
    });
    rt.frame(1.5);
    rt.frame(1.7);
    check_no_dup_custom_keys(&rt, "phonetics shadowing");
    assert!(
        has_key(&rt, "sh-hist-delete"),
        "shadowing history delete control present"
    );

    // Dark theme pass via build_shell & direct view across all touched screens.
    rt.update(|st, _| {
        let dark_theme = ConfigProvider::new().dark(true).resolve();
        let dark_ui = UiCtx::new(
            dark_theme,
            st.locale.clone(),
            st.store.clone(),
            Rc::clone(&st.host),
        );
        for route in [
            NavRoute::GrowthSettings,
            NavRoute::Library,
            NavRoute::Practice(PracticeTab::MyMaterials),
            NavRoute::Practice(PracticeTab::Phonetics),
        ] {
            st.route = route;
            st.growth_tab = GrowthTab::Settings;
            st.library_tab = LibraryTab::SavedItems;
            st.my_materials_tab = MyMaterialsTab::Reader;
            st.practice.phonetics.sub_tab = PhoneticsSubTab::Shadowing;
            let _ = english_app::views::build_shell(st, &dark_ui);
        }
        st.my_materials_tab = MyMaterialsTab::Listening;
        let _ = english_app::views::build_shell(st, &dark_ui);
        st.library_tab = LibraryTab::SavedItems;
        st.route = NavRoute::Library;
        let _ = english_app::views::vocabulary::view(st, &dark_ui);
    });
    rt.frame(1.8);
    rt.frame(2.0);
}
