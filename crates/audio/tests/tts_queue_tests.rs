use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use english_audio::{
    LocalTtsFailure, LocalTtsService, LocalTtsServiceConfig, SpeakOrigin, TtsCommand, TtsEngine,
    TtsEnvelope, TtsWorkerEvent,
};
use rune::{FakeSpeech, Speech, SpeechVoice, SpeechVoiceQuality};

fn wait_for<F: Fn() -> bool>(timeout: Duration, desc: &str, pred: F) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(pred(), "timed out waiting for: {desc}");
}

fn spawn_fake_service(
    config: LocalTtsServiceConfig,
    fake: &FakeSpeech,
) -> (LocalTtsService, Arc<Mutex<Vec<TtsWorkerEvent>>>) {
    let events: Arc<Mutex<Vec<TtsWorkerEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let fake_worker = fake.clone();
    let svc = LocalTtsService::spawn(
        config,
        Box::new(move || TtsEngine::with_speech(Speech::fake(&fake_worker))),
        Arc::new(move |ev| {
            if let Ok(mut guard) = events_sink.lock() {
                guard.push(ev);
            }
        }),
    );
    (svc, events)
}

#[test]
fn rapid_speak_coalesces_to_latest_only() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-1", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    let cfg = LocalTtsServiceConfig {
        probe_delay_before_dispatch: Duration::from_millis(80),
        ..LocalTtsServiceConfig::default()
    };
    let (svc, events) = spawn_fake_service(cfg, &fake);
    let client = svc.client();

    // Send A, B, C rapidly while worker is still waking or preparing A.
    let _s1 = client.speak("Sentence A", Some(0), 1.0, None, SpeakOrigin::Single);
    let _s2 = client.speak("Sentence B", Some(1), 1.0, None, SpeakOrigin::Single);
    let s3 = client.speak("Sentence C", Some(2), 1.0, None, SpeakOrigin::Single);

    wait_for(Duration::from_secs(3), "latest speak C outcome", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == s3
            )
        })
    });

    let spoken: Vec<String> = fake.spoken().into_iter().map(|u| u.text).collect();
    assert_eq!(spoken, vec!["Sentence C".to_owned()]);
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn out_of_order_lower_seq_envelopes_are_ignored() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let (svc, events) = spawn_fake_service(LocalTtsServiceConfig::default(), &fake);
    let client1 = svc.client();
    let client2 = svc.client();

    let seq_old = client1.allocate_seq();
    let seq_new = client2.allocate_seq();
    assert!(seq_new > seq_old);

    // Deliver higher seq first and wait until executed.
    client2.send_envelope(TtsEnvelope {
        seq: seq_new,
        command: TtsCommand::Speak {
            text: "Newer sentence".to_owned(),
            line_idx: Some(2),
            rate: 1.0,
            voice: None,
            origin: SpeakOrigin::Single,
        },
    });
    wait_for(Duration::from_secs(3), "newer sentence spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq_new
            )
        })
    });

    // Late arrival of older seq must be ignored completely.
    client1.send_envelope(TtsEnvelope {
        seq: seq_old,
        command: TtsCommand::Speak {
            text: "Stale older sentence".to_owned(),
            line_idx: Some(0),
            rate: 1.0,
            voice: None,
            origin: SpeakOrigin::Single,
        },
    });
    // Send a sentinel stop so we know the worker processed past the stale envelope.
    let stop_seq = client2.stop();
    wait_for(Duration::from_secs(3), "sentinel stop applied", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::PlaybackState {
                    seq,
                    is_active: false,
                    ..
                } if *seq == stop_seq
            )
        })
    });

    let spoken: Vec<String> = fake.spoken().into_iter().map(|u| u.text).collect();
    assert_eq!(spoken, vec!["Newer sentence".to_owned()]);
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn stop_during_slow_prepare_prevents_stale_speak() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let cfg = LocalTtsServiceConfig {
        probe_delay_before_dispatch: Duration::from_millis(160),
        ..LocalTtsServiceConfig::default()
    };
    let (svc, events) = spawn_fake_service(cfg, &fake);
    let client = svc.client();

    // Case 1: Stop arrives while A is in slow prepare window -> A must NEVER speak.
    let _seq_a = client.speak("Slow A", Some(0), 1.0, None, SpeakOrigin::Single);
    std::thread::sleep(Duration::from_millis(25));
    let stop_seq = client.stop();

    wait_for(Duration::from_secs(3), "stop acknowledged", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::PlaybackState {
                    seq,
                    is_active: false,
                    ..
                } if *seq == stop_seq
            )
        })
    });
    assert!(
        fake.spoken().is_empty(),
        "stale sentence A must never be spoken after Stop during prepare: {:?}",
        fake.spoken()
    );

    // Case 2: New sentence C arrives while B is in slow prepare window -> only C speaks.
    let _seq_b = client.speak("Slow B", Some(1), 1.0, None, SpeakOrigin::Single);
    std::thread::sleep(Duration::from_millis(25));
    let seq_c = client.speak("Fresh C", Some(2), 1.0, None, SpeakOrigin::Single);

    wait_for(Duration::from_secs(3), "fresh C spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq_c
            )
        })
    });
    let spoken: Vec<String> = fake.spoken().into_iter().map(|u| u.text).collect();
    assert_eq!(spoken, vec!["Fresh C".to_owned()]);
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn stop_clears_queue_and_stops_active_with_matching_seq() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![SpeechVoice::new("en-1", "Zira", "en-US")]);
    let (svc, events) = spawn_fake_service(LocalTtsServiceConfig::default(), &fake);
    let client = svc.client();

    let lines_seq = client.enqueue_lines(
        vec!["Line one.".into(), "Line two.".into(), "Line three.".into()],
        1.0,
        None,
        SpeakOrigin::Lines,
    );
    wait_for(Duration::from_secs(3), "lines enqueued", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == lines_seq
            )
        })
    });
    assert_eq!(fake.spoken().len(), 1);
    assert_eq!(fake.spoken()[0].text, "Line one.");

    let stops_before = fake.stop_count();
    let stop_seq = client.stop();
    wait_for(Duration::from_secs(3), "stop clears active state", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::PlaybackState {
                    seq,
                    active_line_idx: None,
                    is_active: false,
                    ..
                } if *seq == stop_seq
            )
        })
    });
    assert!(fake.stop_count() > stops_before);
    // Remaining queued lines must have been cleared by stop().
    assert!(!fake.finish_active());
    assert_eq!(fake.spoken().len(), 1);
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn unavailable_negative_cache_throttles_probe_storm_and_force_refresh_bypasses() {
    let fake = FakeSpeech::new();
    fake.set_available(false);
    let (svc, events) = spawn_fake_service(LocalTtsServiceConfig::default(), &fake);
    let client = svc.client();

    // First implicit refresh probes once and caches unavailable for 30s.
    client.refresh_voices(false);
    wait_for(Duration::from_secs(3), "first unavailable catalog", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::CatalogUpdated {
                    available: false,
                    ..
                }
            )
        })
    });

    // 15 implicit speaks during negative cooldown must fail cleanly without re-probing.
    let mut last_seq = 0;
    for i in 0..15 {
        last_seq = client.speak(format!("Attempt {i}"), None, 1.0, None, SpeakOrigin::Single);
    }
    wait_for(
        Duration::from_secs(3),
        "last cooldown speak outcome",
        || {
            events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::SpeakOutcome {
                        seq,
                        result: Err(LocalTtsFailure::SpeechUnavailable),
                        ..
                    } if *seq == last_seq
                )
            })
        },
    );

    let catalog_updates_before_force = events
        .lock()
        .unwrap()
        .iter()
        .filter(|ev| matches!(ev, TtsWorkerEvent::CatalogUpdated { .. }))
        .count();
    assert_eq!(
        catalog_updates_before_force, 1,
        "negative cooldown must prevent repeated probes"
    );
    assert!(fake.spoken().is_empty());

    // Explicit force refresh bypasses negative cooldown.
    client.refresh_voices(true);
    wait_for(
        Duration::from_secs(3),
        "force refresh triggers second catalog update",
        || {
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|ev| matches!(ev, TtsWorkerEvent::CatalogUpdated { .. }))
                .count()
                >= 2
        },
    );

    // Service recovers -> force refresh updates catalog and subsequent speak succeeds.
    fake.set_available(true);
    fake.set_voices(vec![SpeechVoice::new("en-rec", "Aria", "en-US")]);
    client.refresh_voices(true);
    wait_for(
        Duration::from_secs(3),
        "recovered catalog available",
        || {
            events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::CatalogUpdated {
                        available: true,
                        english_voices,
                    } if english_voices.len() == 1
                )
            })
        },
    );

    let ok_seq = client.speak("Recovered!", None, 1.0, None, SpeakOrigin::Single);
    wait_for(Duration::from_secs(3), "recovered speak succeeds", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == ok_seq
            )
        })
    });
    assert_eq!(fake.spoken().len(), 1);
    assert_eq!(fake.spoken()[0].text, "Recovered!");
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn rate_and_voice_snapshots_do_not_bleed_across_callers() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-default", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
        SpeechVoice::new("en-alt", "Guy", "en-GB").quality(SpeechVoiceQuality::Standard),
    ]);
    let (svc, events) = spawn_fake_service(LocalTtsServiceConfig::default(), &fake);
    let client = svc.client();

    let seq1 = client.speak(
        "Drill word",
        None,
        0.75,
        Some("en-alt".to_owned()),
        SpeakOrigin::Drill,
    );
    wait_for(Duration::from_secs(3), "first snapshot spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq1
            )
        })
    });

    let seq2 = client.speak(
        "Normal lesson sentence",
        Some(1),
        1.2,
        None,
        SpeakOrigin::Single,
    );
    wait_for(Duration::from_secs(3), "second snapshot spoken", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq2
            )
        })
    });

    let spoken = fake.spoken();
    assert_eq!(spoken.len(), 2);
    assert!((spoken[0].options.rate_value() - 0.75).abs() < 1e-5);
    assert_eq!(spoken[0].options.voice_id(), Some("en-alt"));
    assert!((spoken[1].options.rate_value() - 1.2).abs() < 1e-5);
    assert_eq!(spoken[1].options.voice_id(), Some("en-default"));
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn shutdown_and_drop_while_slow_prepare_never_speak_late() {
    let fake1 = FakeSpeech::new();
    fake1.set_voices(vec![SpeechVoice::new("en-1", "Aria", "en-US")]);
    let cfg = LocalTtsServiceConfig {
        probe_delay_before_dispatch: Duration::from_millis(250),
        ..LocalTtsServiceConfig::default()
    };
    let (svc1, _) = spawn_fake_service(cfg, &fake1);
    let client1 = svc1.client();
    let stops_before = fake1.stop_count();
    let _ = client1.speak(
        "Must not speak on shutdown",
        None,
        1.0,
        None,
        SpeakOrigin::Single,
    );
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        svc1.shutdown_and_wait_timeout(Duration::from_secs(3)),
        "worker must stop promptly on shutdown"
    );
    assert!(fake1.spoken().is_empty());
    assert!(fake1.stop_count() > stops_before);

    // Non-blocking Drop during slow prepare returns immediately and never speaks late.
    let fake2 = FakeSpeech::new();
    fake2.set_voices(vec![SpeechVoice::new("en-1", "Aria", "en-US")]);
    let (svc2, _) = spawn_fake_service(cfg, &fake2);
    let client2 = svc2.client();
    let _ = client2.speak(
        "Must not speak on drop",
        None,
        1.0,
        None,
        SpeakOrigin::Single,
    );
    std::thread::sleep(Duration::from_millis(20));
    let drop_start = Instant::now();
    drop(svc2);
    assert!(
        drop_start.elapsed() < Duration::from_millis(100),
        "Drop must be non-blocking even during slow prepare"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        fake2.spoken().is_empty(),
        "dropped service must never emit late speech"
    );
}

#[test]
fn replace_engine_swaps_fake_engine_on_worker_thread() {
    let fake_old = FakeSpeech::new();
    fake_old.set_voices(vec![SpeechVoice::new("en-old", "OldVoice", "en-US")]);
    let (svc, events) = spawn_fake_service(LocalTtsServiceConfig::default(), &fake_old);
    let client = svc.client();

    let seq_old = client.speak("From old engine", None, 1.0, None, SpeakOrigin::Single);
    wait_for(Duration::from_secs(3), "old engine spoke", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq_old
            )
        })
    });
    assert_eq!(fake_old.spoken().len(), 1);

    // Swap in a brand new FakeSpeech engine on the worker thread.
    let fake_new = FakeSpeech::new();
    fake_new.set_voices(vec![SpeechVoice::new("en-new", "NewVoice", "en-GB")]);
    let stops_old_before = fake_old.stop_count();
    client.replace_engine(TtsEngine::with_speech(Speech::fake(&fake_new)));

    wait_for(Duration::from_secs(3), "new engine catalog emitted", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::CatalogUpdated {
                    available: true,
                    english_voices,
                } if english_voices.iter().any(|v| v.id == "en-new")
            )
        })
    });
    assert!(fake_old.stop_count() > stops_old_before);

    let seq_new = client.speak("From new engine", None, 1.1, None, SpeakOrigin::Single);
    wait_for(Duration::from_secs(3), "new engine spoke", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::SpeakOutcome {
                    seq,
                    result: Ok(()),
                    ..
                } if *seq == seq_new
            )
        })
    });
    assert_eq!(
        fake_old.spoken().len(),
        1,
        "old engine must not speak again"
    );
    assert_eq!(fake_new.spoken().len(), 1);
    assert_eq!(fake_new.spoken()[0].text, "From new engine");
    assert_eq!(fake_new.spoken()[0].options.voice_id(), Some("en-new"));
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}

#[test]
fn non_speaking_and_failing_commands_stop_prior_active_speech_and_emit_consistent_state() {
    let fake = FakeSpeech::new();
    fake.set_voices(vec![
        SpeechVoice::new("en-us-aria", "Aria", "en-US").quality(SpeechVoiceQuality::Enhanced),
    ]);
    let cfg = LocalTtsServiceConfig {
        active_poll_interval: Duration::from_millis(5),
        idle_poll_interval: Duration::from_millis(10),
        unavailable_cache_ttl: Duration::from_secs(30),
        probe_delay_before_dispatch: Duration::from_millis(25),
    };
    let (svc, events) = spawn_fake_service(cfg, &fake);
    let client = svc.client();

    // 1. Start an active utterance and wait until worker reports is_active: true.
    let seq1 = client.speak(
        "First active sentence.",
        Some(1),
        1.0,
        None,
        SpeakOrigin::Single,
    );
    wait_for(Duration::from_secs(3), "first utterance active", || {
        fake.spoken().len() == 1
            && events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::PlaybackState {
                        seq,
                        is_active: true,
                        ..
                    } if *seq == seq1
                )
            })
    });

    // 2. Coalesce [Stop, Speak("   ")] while active: prior speech MUST stop and no bogus active state may follow.
    let stops_before_empty = fake.stop_count();
    let _stop_seq = client.stop();
    let empty_speak_seq = client.speak("   ", Some(2), 1.0, None, SpeakOrigin::Single);
    wait_for(Duration::from_secs(3), "empty speak stops active", || {
        fake.stop_count() > stops_before_empty
            && events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::PlaybackState {
                        seq,
                        is_active: false,
                        active_line_idx: None,
                        ..
                    } if *seq == empty_speak_seq
                )
            })
    });
    assert!(
        !fake.finish_active(),
        "no active utterance should remain after empty speak"
    );
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        !events.lock().unwrap().iter().any(|ev| matches!(
            ev,
            TtsWorkerEvent::PlaybackState {
                seq,
                is_active: true,
                ..
            } if *seq == empty_speak_seq
        )),
        "empty speak must never emit is_active: true"
    );

    // 3. Start another active utterance, then force SpeechUnavailable failure on next Speak while engine is active.
    let seq2 = client.speak(
        "Second active sentence.",
        Some(3),
        1.0,
        None,
        SpeakOrigin::Single,
    );
    wait_for(Duration::from_secs(3), "second utterance active", || {
        fake.spoken().len() == 2
            && events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::PlaybackState {
                        seq,
                        is_active: true,
                        ..
                    } if *seq == seq2
                )
            })
    });

    // Mark backend unavailable and refresh catalog into negative cooldown, then send Speak.
    fake.set_available(false);
    client.refresh_voices(true);
    wait_for(Duration::from_secs(3), "unavailable catalog cached", || {
        events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                TtsWorkerEvent::CatalogUpdated {
                    available: false,
                    ..
                }
            )
        })
    });

    let stops_before_fail = fake.stop_count();
    let fail_speak_seq = client.speak("Should fail.", Some(4), 1.0, None, SpeakOrigin::Single);
    wait_for(
        Duration::from_secs(3),
        "failed speak stops prior speech",
        || {
            fake.stop_count() > stops_before_fail
                && events.lock().unwrap().iter().any(|ev| {
                    matches!(
                        ev,
                        TtsWorkerEvent::PlaybackState {
                            seq,
                            is_active: false,
                            active_line_idx: None,
                            ..
                        } if *seq == fail_speak_seq
                    )
                })
        },
    );
    assert!(
        !fake.finish_active(),
        "prior active speech must be stopped on failing speak"
    );
    std::thread::sleep(Duration::from_millis(30));
    assert!(
        !events.lock().unwrap().iter().any(|ev| matches!(
            ev,
            TtsWorkerEvent::PlaybackState {
                seq,
                is_active: true,
                ..
            } if *seq == fail_speak_seq
        )),
        "failing speak must never emit bogus is_active: true"
    );

    // 4. Recover backend, start active speech, then coalesce [Stop, EnqueueLines([])] -> stops prior speech cleanly.
    fake.set_available(true);
    client.refresh_voices(true);
    wait_for(Duration::from_secs(3), "catalog recovered", || {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::CatalogUpdated {
                        available: true,
                        ..
                    }
                )
            })
            .count()
            >= 2
    });
    let seq3 = client.speak(
        "Third active sentence.",
        Some(5),
        1.0,
        None,
        SpeakOrigin::Single,
    );
    wait_for(Duration::from_secs(3), "third utterance active", || {
        fake.spoken().len() == 3
            && events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    TtsWorkerEvent::PlaybackState {
                        seq,
                        is_active: true,
                        ..
                    } if *seq == seq3
                )
            })
    });
    let stops_before_empty_lines = fake.stop_count();
    let _stop_seq2 = client.stop();
    let empty_lines_seq = client.enqueue_lines(Vec::new(), 1.0, None, SpeakOrigin::Lines);
    wait_for(
        Duration::from_secs(3),
        "empty enqueue_lines stops active",
        || {
            fake.stop_count() > stops_before_empty_lines
                && events.lock().unwrap().iter().any(|ev| {
                    matches!(
                        ev,
                        TtsWorkerEvent::PlaybackState {
                            seq,
                            is_active: false,
                            active_line_idx: None,
                            ..
                        } if *seq == empty_lines_seq
                    )
                })
        },
    );
    assert!(!fake.finish_active());
    assert!(svc.shutdown_and_wait_timeout(Duration::from_secs(3)));
}
