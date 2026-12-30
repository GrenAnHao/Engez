use std::collections::VecDeque;
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rune::{SpeechEvent, SpeechVoice, Waker};

use crate::tts::{english_voices_from, preferred_english_voice_from};
use crate::{AudioError, TtsEngine};

/// Caller origin attached to a local TTS command so the UI can keep each entry point's
/// notice lifecycle and error copy intact after asynchronous execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakOrigin {
    Single,
    Lines,
    Drill,
    OnlineFallback { online_reason: String },
    BadCacheFallback { base_notice: String },
}

/// Cloneable failure reason returned by the background local TTS worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalTtsFailure {
    NoEnglishVoice,
    SpeechUnavailable,
    Failed(String),
}

impl From<AudioError> for LocalTtsFailure {
    fn from(err: AudioError) -> Self {
        match err {
            AudioError::NoEnglishVoice => Self::NoEnglishVoice,
            AudioError::SpeechUnavailable => Self::SpeechUnavailable,
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Commands accepted by the dedicated background local TTS thread.
pub enum TtsCommand {
    SetVoice {
        voice: Option<String>,
    },
    SetRate {
        rate: f64,
    },
    Speak {
        text: String,
        line_idx: Option<usize>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    },
    EnqueueLines {
        lines: Vec<String>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    },
    RefreshVoices {
        force: bool,
    },
    Stop,
    ReplaceEngine {
        engine: TtsEngine,
    },
    Shutdown,
}

impl fmt::Debug for TtsCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SetVoice { voice } => f.debug_struct("SetVoice").field("voice", voice).finish(),
            Self::SetRate { rate } => f.debug_struct("SetRate").field("rate", rate).finish(),
            Self::Speak {
                line_idx,
                rate,
                voice,
                origin,
                ..
            } => f
                .debug_struct("Speak")
                .field("line_idx", line_idx)
                .field("rate", rate)
                .field("voice", voice)
                .field("origin", origin)
                .finish(),
            Self::EnqueueLines {
                lines,
                rate,
                voice,
                origin,
            } => f
                .debug_struct("EnqueueLines")
                .field("len", &lines.len())
                .field("rate", rate)
                .field("voice", voice)
                .field("origin", origin)
                .finish(),
            Self::RefreshVoices { force } => f
                .debug_struct("RefreshVoices")
                .field("force", force)
                .finish(),
            Self::Stop => write!(f, "Stop"),
            Self::ReplaceEngine { .. } => write!(f, "ReplaceEngine(<TtsEngine>)"),
            Self::Shutdown => write!(f, "Shutdown"),
        }
    }
}

/// Sequenced command wrapper delivered over the mpsc channel to the local TTS worker.
#[derive(Debug)]
pub struct TtsEnvelope {
    pub seq: u64,
    pub command: TtsCommand,
}

/// Events emitted by the background local TTS worker back to the application/UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsWorkerEvent {
    CatalogUpdated {
        available: bool,
        english_voices: Vec<SpeechVoice>,
    },
    PlaybackState {
        seq: u64,
        active_line_idx: Option<usize>,
        active_word: Option<Range<usize>>,
        active_sentence: Option<Range<usize>>,
        is_active: bool,
    },
    SpeakOutcome {
        seq: u64,
        origin: SpeakOrigin,
        result: std::result::Result<(), LocalTtsFailure>,
    },
    PlaybackFailed {
        seq: u64,
        message: String,
    },
}

/// Timing and test-hook configuration for [`LocalTtsService`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTtsServiceConfig {
    pub unavailable_cache_ttl: Duration,
    pub active_poll_interval: Duration,
    pub idle_poll_interval: Duration,
    /// Optional delay inserted after preparing speech options and before dispatching to the
    /// underlying speech backend; used by deterministic tests to inject `Stop`/`Speak`/`Shutdown`
    /// while a slow probe is in flight.
    pub probe_delay_before_dispatch: Duration,
}

impl Default for LocalTtsServiceConfig {
    fn default() -> Self {
        Self {
            unavailable_cache_ttl: Duration::from_secs(30),
            active_poll_interval: Duration::from_millis(30),
            idle_poll_interval: Duration::from_millis(200),
            probe_delay_before_dispatch: Duration::ZERO,
        }
    }
}

/// Non-blocking, cloneable handle for posting sequenced commands to the background local TTS thread.
#[derive(Clone)]
pub struct LocalTtsClient {
    cmd_tx: mpsc::Sender<TtsEnvelope>,
    seq_counter: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
}

impl LocalTtsClient {
    /// Allocates the next strictly increasing non-zero command sequence number.
    pub fn allocate_seq(&self) -> u64 {
        let prev = self.seq_counter.fetch_add(1, Ordering::SeqCst);
        prev.wrapping_add(1).max(1)
    }

    /// Sends a pre-built envelope without blocking; ignores channel disconnection.
    pub fn send_envelope(&self, envelope: TtsEnvelope) {
        let _ = self.cmd_tx.send(envelope);
    }

    /// Allocates a new sequence number, sends `command`, and returns the assigned sequence number.
    pub fn send(&self, command: TtsCommand) -> u64 {
        let seq = self.allocate_seq();
        let _ = self.cmd_tx.send(TtsEnvelope { seq, command });
        seq
    }

    pub fn speak(
        &self,
        text: impl Into<String>,
        line_idx: Option<usize>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    ) -> u64 {
        self.send(TtsCommand::Speak {
            text: text.into(),
            line_idx,
            rate,
            voice,
            origin,
        })
    }

    pub fn enqueue_lines(
        &self,
        lines: Vec<String>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    ) -> u64 {
        self.send(TtsCommand::EnqueueLines {
            lines,
            rate,
            voice,
            origin,
        })
    }

    pub fn set_voice(&self, voice: Option<String>) -> u64 {
        self.send(TtsCommand::SetVoice { voice })
    }

    pub fn set_rate(&self, rate: f64) -> u64 {
        self.send(TtsCommand::SetRate { rate })
    }

    pub fn refresh_voices(&self, force: bool) -> u64 {
        self.send(TtsCommand::RefreshVoices { force })
    }

    pub fn stop(&self) -> u64 {
        self.send(TtsCommand::Stop)
    }

    pub fn replace_engine(&self, engine: TtsEngine) -> u64 {
        self.send(TtsCommand::ReplaceEngine { engine })
    }

    pub fn request_shutdown(&self) -> u64 {
        self.shutdown.store(true, Ordering::SeqCst);
        self.send(TtsCommand::Shutdown)
    }
}

/// Dedicated background local TTS service that owns [`TtsEngine`] exclusively on a named OS thread.
///
/// Dropping [`LocalTtsService`] signals shutdown non-blockingly and detaches the worker thread so
/// UI teardown never blocks waiting on slow platform speech backends (SSIP/SAPI).
pub struct LocalTtsService {
    client: LocalTtsClient,
    worker_handle: Option<JoinHandle<()>>,
    stopped_rx: mpsc::Receiver<()>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
}

impl LocalTtsService {
    /// Spawns a dedicated `english-local-tts` thread that constructs [`TtsEngine`] inside the
    /// worker via `factory` and forwards all worker events to `event_sink`.
    pub fn spawn(
        config: LocalTtsServiceConfig,
        factory: Box<dyn FnOnce() -> TtsEngine + Send>,
        event_sink: Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<TtsEnvelope>();
        let (stopped_tx, stopped_rx) = mpsc::channel::<()>();
        let seq_counter = Arc::new(AtomicU64::new(0));
        let shutdown = Arc::new(AtomicBool::new(false));
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));

        let worker_shutdown = Arc::clone(&shutdown);
        let worker_waker_slot = Arc::clone(&waker_slot);

        let handle = std::thread::Builder::new()
            .name("english-local-tts".to_owned())
            .spawn(move || {
                run_worker_loop(
                    config,
                    factory,
                    cmd_rx,
                    worker_shutdown,
                    stopped_tx,
                    event_sink,
                    worker_waker_slot,
                );
            })
            .ok();

        Self {
            client: LocalTtsClient {
                cmd_tx,
                seq_counter,
                shutdown,
            },
            worker_handle: handle,
            stopped_rx,
            waker_slot,
        }
    }

    pub fn client(&self) -> LocalTtsClient {
        self.client.clone()
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut guard) = self.waker_slot.lock() {
            *guard = Some(waker);
        }
    }

    /// Signals shutdown and waits up to `timeout` for the worker thread to stop and release its
    /// [`TtsEngine`]. Intended for deterministic cleanup assertions in tests.
    pub fn shutdown_and_wait_timeout(mut self, timeout: Duration) -> bool {
        let _ = self.client.request_shutdown();
        if self.stopped_rx.recv_timeout(timeout).is_ok() {
            if let Some(handle) = self.worker_handle.take() {
                let _ = handle.join();
            }
            true
        } else {
            // Detach handle on timeout so Drop never blocks.
            let _ = self.worker_handle.take();
            false
        }
    }
}

impl Drop for LocalTtsService {
    fn drop(&mut self) {
        let _ = self.client.request_shutdown();
        // Detach worker handle intentionally: never block UI thread on shutdown.
        let _ = self.worker_handle.take();
    }
}

#[derive(Default)]
struct WorkerCache {
    available: Option<bool>,
    unavailable_at: Option<Instant>,
    english_voices: Vec<SpeechVoice>,
    has_any_voices: bool,
    preferred_english_voice_id: Option<String>,
}

impl WorkerCache {
    fn in_negative_cooldown(&self, ttl: Duration) -> bool {
        self.available == Some(false)
            && self
                .unavailable_at
                .is_some_and(|at| !ttl.is_zero() && at.elapsed() < ttl)
    }
}

enum WinningAction {
    Stop {
        seq: u64,
    },
    Speak {
        seq: u64,
        text: String,
        line_idx: Option<usize>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    },
    EnqueueLines {
        seq: u64,
        lines: Vec<String>,
        rate: f64,
        voice: Option<String>,
        origin: SpeakOrigin,
    },
}

type PlaybackSnapshotKey = (
    u64,
    Option<usize>,
    Option<Range<usize>>,
    Option<Range<usize>>,
    bool,
);

fn emit_event(
    event_sink: &Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
    ev: TtsWorkerEvent,
) {
    (event_sink)(ev);
    if let Some(waker) = waker_slot.lock().ok().and_then(|g| g.clone()) {
        waker();
    }
}

fn probe_catalog(
    engine: &mut TtsEngine,
    cache: &mut WorkerCache,
    force_async_refresh: bool,
    event_sink: &Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
) {
    let available = engine.is_available();
    if available {
        let all = engine.voices();
        cache.available = Some(true);
        cache.unavailable_at = None;
        cache.has_any_voices = !all.is_empty();
        cache.english_voices = english_voices_from(&all);
        cache.preferred_english_voice_id =
            preferred_english_voice_from(&cache.english_voices).map(|v| v.id);
        if force_async_refresh {
            engine.refresh_voices();
        }
        emit_event(
            event_sink,
            waker_slot,
            TtsWorkerEvent::CatalogUpdated {
                available: true,
                english_voices: cache.english_voices.clone(),
            },
        );
    } else {
        cache.available = Some(false);
        cache.unavailable_at = Some(Instant::now());
        cache.has_any_voices = false;
        cache.english_voices.clear();
        cache.preferred_english_voice_id = None;
        emit_event(
            event_sink,
            waker_slot,
            TtsWorkerEvent::CatalogUpdated {
                available: false,
                english_voices: Vec::new(),
            },
        );
    }
}

fn is_superseding_command(cmd: &TtsCommand) -> bool {
    matches!(
        cmd,
        TtsCommand::Shutdown
            | TtsCommand::Stop
            | TtsCommand::Speak { .. }
            | TtsCommand::EnqueueLines { .. }
            | TtsCommand::ReplaceEngine { .. }
    )
}

/// Waits for `delay` (if non-zero) while watching `cmd_rx` and `shutdown`, then drains any
/// newly arrived envelopes. Returns `true` if the prepared speak was superseded or shutdown was
/// requested (the caller MUST NOT dispatch to `engine` in that case).
fn check_superseded_before_dispatch(
    delay: Duration,
    last_consumed_seq: u64,
    cmd_rx: &mpsc::Receiver<TtsEnvelope>,
    shutdown: &AtomicBool,
    pending_envelopes: &mut VecDeque<TtsEnvelope>,
) -> bool {
    if shutdown.load(Ordering::SeqCst) {
        return true;
    }

    let mut superseded = false;
    if !delay.is_zero() {
        let deadline = Instant::now() + delay;
        loop {
            if shutdown.load(Ordering::SeqCst) {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match cmd_rx.recv_timeout(remaining.min(Duration::from_millis(10))) {
                Ok(env) => {
                    if env.seq > last_consumed_seq && is_superseding_command(&env.command) {
                        superseded = true;
                    }
                    pending_envelopes.push_back(env);
                    if superseded {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return true,
            }
        }
    }

    while let Ok(env) = cmd_rx.try_recv() {
        if env.seq > last_consumed_seq && is_superseding_command(&env.command) {
            superseded = true;
        }
        pending_envelopes.push_back(env);
    }

    superseded || shutdown.load(Ordering::SeqCst)
}

fn run_worker_loop(
    config: LocalTtsServiceConfig,
    factory: Box<dyn FnOnce() -> TtsEngine + Send>,
    cmd_rx: mpsc::Receiver<TtsEnvelope>,
    shutdown: Arc<AtomicBool>,
    stopped_tx: mpsc::Sender<()>,
    event_sink: Arc<dyn Fn(TtsWorkerEvent) + Send + Sync>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
) {
    let mut engine = factory();
    let mut cache = WorkerCache::default();
    let mut last_consumed_seq: u64 = 0;
    let mut active_playback_seq: u64 = 0;
    let mut was_active = false;
    let mut last_emitted_state: Option<PlaybackSnapshotKey> = None;
    let mut pending_envelopes: VecDeque<TtsEnvelope> = VecDeque::new();

    'worker: loop {
        if shutdown.load(Ordering::SeqCst) {
            break 'worker;
        }

        let mut batch: Vec<TtsEnvelope> = Vec::new();
        if !pending_envelopes.is_empty() {
            batch.extend(pending_envelopes.drain(..));
            while let Ok(more) = cmd_rx.try_recv() {
                batch.push(more);
            }
        } else {
            let timeout = if was_active {
                config.active_poll_interval
            } else {
                config.idle_poll_interval
            };
            match cmd_rx.recv_timeout(timeout) {
                Ok(first) => {
                    batch.push(first);
                    while let Ok(more) = cmd_rx.try_recv() {
                        batch.push(more);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break 'worker,
            }
        }

        let mut refresh_req: Option<bool> = None;
        let mut winning_action: Option<WinningAction> = None;

        for env in batch {
            if shutdown.load(Ordering::SeqCst) {
                break 'worker;
            }
            if env.seq <= last_consumed_seq {
                continue;
            }
            last_consumed_seq = env.seq;
            match env.command {
                TtsCommand::Shutdown => {
                    break 'worker;
                }
                TtsCommand::ReplaceEngine { engine: new_engine } => {
                    engine.stop();
                    engine = new_engine;
                    cache = WorkerCache::default();
                    refresh_req = Some(true);
                    winning_action = None;
                    active_playback_seq = env.seq;
                    was_active = false;
                    last_emitted_state = None;
                }
                TtsCommand::SetVoice { voice } => {
                    engine.set_voice(voice);
                }
                TtsCommand::SetRate { rate } => {
                    engine.set_rate(rate);
                }
                TtsCommand::RefreshVoices { force } => {
                    refresh_req = Some(refresh_req.unwrap_or(false) || force);
                }
                TtsCommand::Stop => {
                    winning_action = Some(WinningAction::Stop { seq: env.seq });
                }
                TtsCommand::Speak {
                    text,
                    line_idx,
                    rate,
                    voice,
                    origin,
                } => {
                    winning_action = Some(WinningAction::Speak {
                        seq: env.seq,
                        text,
                        line_idx,
                        rate,
                        voice,
                        origin,
                    });
                }
                TtsCommand::EnqueueLines {
                    lines,
                    rate,
                    voice,
                    origin,
                } => {
                    winning_action = Some(WinningAction::EnqueueLines {
                        seq: env.seq,
                        lines,
                        rate,
                        voice,
                        origin,
                    });
                }
            }
        }

        if shutdown.load(Ordering::SeqCst) {
            break 'worker;
        }

        if let Some(force) = refresh_req {
            let should_probe = force
                || match cache.available {
                    None => true,
                    Some(true) => false,
                    Some(false) => !cache.in_negative_cooldown(config.unavailable_cache_ttl),
                };
            if should_probe {
                probe_catalog(&mut engine, &mut cache, force, &event_sink, &waker_slot);
            }
        }

        if let Some(action) = winning_action {
            match action {
                WinningAction::Stop { seq } => {
                    engine.stop();
                    active_playback_seq = seq;
                    was_active = false;
                    let snap_key = (seq, None, None, None, false);
                    last_emitted_state = Some(snap_key);
                    emit_event(
                        &event_sink,
                        &waker_slot,
                        TtsWorkerEvent::PlaybackState {
                            seq,
                            active_line_idx: None,
                            active_word: None,
                            active_sentence: None,
                            is_active: false,
                        },
                    );
                }
                WinningAction::Speak {
                    seq,
                    text,
                    line_idx,
                    rate,
                    voice,
                    origin,
                } => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        engine.stop();
                        active_playback_seq = seq;
                        was_active = false;
                        last_emitted_state = Some((seq, None, None, None, false));
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::SpeakOutcome {
                                seq,
                                origin,
                                result: Err(LocalTtsFailure::Failed(
                                    "empty utterance text".to_owned(),
                                )),
                            },
                        );
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::PlaybackState {
                                seq,
                                active_line_idx: None,
                                active_word: None,
                                active_sentence: None,
                                is_active: false,
                            },
                        );
                    } else if cache.in_negative_cooldown(config.unavailable_cache_ttl) {
                        engine.stop();
                        active_playback_seq = seq;
                        was_active = false;
                        last_emitted_state = Some((seq, None, None, None, false));
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::SpeakOutcome {
                                seq,
                                origin,
                                result: Err(LocalTtsFailure::SpeechUnavailable),
                            },
                        );
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::PlaybackState {
                                seq,
                                active_line_idx: None,
                                active_word: None,
                                active_sentence: None,
                                is_active: false,
                            },
                        );
                    } else {
                        if cache.available != Some(true) {
                            probe_catalog(&mut engine, &mut cache, false, &event_sink, &waker_slot);
                        }
                        let prepared = if cache.available == Some(false) {
                            Err(AudioError::SpeechUnavailable)
                        } else if voice.is_none()
                            && cache.preferred_english_voice_id.is_none()
                            && cache.has_any_voices
                        {
                            Err(AudioError::NoEnglishVoice)
                        } else {
                            engine.prepare_speech_options(
                                rate,
                                voice,
                                true,
                                cache.preferred_english_voice_id.as_deref(),
                            )
                        };

                        if check_superseded_before_dispatch(
                            config.probe_delay_before_dispatch,
                            last_consumed_seq,
                            &cmd_rx,
                            &shutdown,
                            &mut pending_envelopes,
                        ) {
                            continue 'worker;
                        }

                        match prepared {
                            Ok(opts) => {
                                let _ = engine.speak_prepared(trimmed, line_idx, &opts);
                                active_playback_seq = seq;
                                let is_active = engine.is_active();
                                was_active = is_active;
                                let active_line = engine.active_line_idx();
                                last_emitted_state =
                                    Some((seq, active_line, None, None, is_active));
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::SpeakOutcome {
                                        seq,
                                        origin,
                                        result: Ok(()),
                                    },
                                );
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::PlaybackState {
                                        seq,
                                        active_line_idx: active_line,
                                        active_word: None,
                                        active_sentence: None,
                                        is_active,
                                    },
                                );
                            }
                            Err(err) => {
                                engine.stop();
                                if matches!(err, AudioError::SpeechUnavailable) {
                                    cache.available = Some(false);
                                    cache.unavailable_at = Some(Instant::now());
                                }
                                active_playback_seq = seq;
                                was_active = false;
                                last_emitted_state = Some((seq, None, None, None, false));
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::SpeakOutcome {
                                        seq,
                                        origin,
                                        result: Err(LocalTtsFailure::from(err)),
                                    },
                                );
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::PlaybackState {
                                        seq,
                                        active_line_idx: None,
                                        active_word: None,
                                        active_sentence: None,
                                        is_active: false,
                                    },
                                );
                            }
                        }
                    }
                }
                WinningAction::EnqueueLines {
                    seq,
                    lines,
                    rate,
                    voice,
                    origin,
                } => {
                    if lines.is_empty() || !lines.iter().any(|l| !l.trim().is_empty()) {
                        engine.stop();
                        active_playback_seq = seq;
                        was_active = false;
                        last_emitted_state = Some((seq, None, None, None, false));
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::SpeakOutcome {
                                seq,
                                origin,
                                result: Ok(()),
                            },
                        );
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::PlaybackState {
                                seq,
                                active_line_idx: None,
                                active_word: None,
                                active_sentence: None,
                                is_active: false,
                            },
                        );
                    } else if cache.in_negative_cooldown(config.unavailable_cache_ttl) {
                        engine.stop();
                        active_playback_seq = seq;
                        was_active = false;
                        last_emitted_state = Some((seq, None, None, None, false));
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::SpeakOutcome {
                                seq,
                                origin,
                                result: Err(LocalTtsFailure::SpeechUnavailable),
                            },
                        );
                        emit_event(
                            &event_sink,
                            &waker_slot,
                            TtsWorkerEvent::PlaybackState {
                                seq,
                                active_line_idx: None,
                                active_word: None,
                                active_sentence: None,
                                is_active: false,
                            },
                        );
                    } else {
                        if cache.available != Some(true) {
                            probe_catalog(&mut engine, &mut cache, false, &event_sink, &waker_slot);
                        }
                        let prepared = if cache.available == Some(false) {
                            Err(AudioError::SpeechUnavailable)
                        } else if voice.is_none()
                            && cache.preferred_english_voice_id.is_none()
                            && cache.has_any_voices
                        {
                            Err(AudioError::NoEnglishVoice)
                        } else {
                            engine.prepare_speech_options(
                                rate,
                                voice,
                                true,
                                cache.preferred_english_voice_id.as_deref(),
                            )
                        };

                        if check_superseded_before_dispatch(
                            config.probe_delay_before_dispatch,
                            last_consumed_seq,
                            &cmd_rx,
                            &shutdown,
                            &mut pending_envelopes,
                        ) {
                            continue 'worker;
                        }

                        match prepared {
                            Ok(opts) => {
                                let _ = engine.enqueue_lines_prepared(&lines, &opts);
                                active_playback_seq = seq;
                                let is_active = engine.is_active();
                                was_active = is_active;
                                let active_line = engine.active_line_idx();
                                last_emitted_state =
                                    Some((seq, active_line, None, None, is_active));
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::SpeakOutcome {
                                        seq,
                                        origin,
                                        result: Ok(()),
                                    },
                                );
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::PlaybackState {
                                        seq,
                                        active_line_idx: active_line,
                                        active_word: None,
                                        active_sentence: None,
                                        is_active,
                                    },
                                );
                            }
                            Err(err) => {
                                engine.stop();
                                if matches!(err, AudioError::SpeechUnavailable) {
                                    cache.available = Some(false);
                                    cache.unavailable_at = Some(Instant::now());
                                }
                                active_playback_seq = seq;
                                was_active = false;
                                last_emitted_state = Some((seq, None, None, None, false));
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::SpeakOutcome {
                                        seq,
                                        origin,
                                        result: Err(LocalTtsFailure::from(err)),
                                    },
                                );
                                emit_event(
                                    &event_sink,
                                    &waker_slot,
                                    TtsWorkerEvent::PlaybackState {
                                        seq,
                                        active_line_idx: None,
                                        active_word: None,
                                        active_sentence: None,
                                        is_active: false,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }

        // Poll speech events (word/sentence boundaries, async failures, VoicesChanged) when active
        // or once the backend is known available. `take_events()` is purely in-memory in rune-speech.
        if was_active || engine.is_active() || cache.available == Some(true) {
            let update = engine.poll_boundary();
            if update
                .events
                .iter()
                .any(|e| matches!(e, SpeechEvent::VoicesChanged))
            {
                let all = engine.voices();
                cache.has_any_voices = !all.is_empty();
                cache.english_voices = english_voices_from(&all);
                cache.preferred_english_voice_id =
                    preferred_english_voice_from(&cache.english_voices).map(|v| v.id);
                emit_event(
                    &event_sink,
                    &waker_slot,
                    TtsWorkerEvent::CatalogUpdated {
                        available: cache.available.unwrap_or(true),
                        english_voices: cache.english_voices.clone(),
                    },
                );
            }
            if let Some(message) = update.failed_message {
                cache.available = None;
                emit_event(
                    &event_sink,
                    &waker_slot,
                    TtsWorkerEvent::PlaybackFailed {
                        seq: active_playback_seq,
                        message,
                    },
                );
            }
            let now_active = engine.is_active();
            if active_playback_seq > 0 {
                let snap_key = (
                    active_playback_seq,
                    update.active_line_idx,
                    update.active_word.clone(),
                    update.active_sentence.clone(),
                    now_active,
                );
                if last_emitted_state.as_ref() != Some(&snap_key) {
                    last_emitted_state = Some(snap_key);
                    emit_event(
                        &event_sink,
                        &waker_slot,
                        TtsWorkerEvent::PlaybackState {
                            seq: active_playback_seq,
                            active_line_idx: update.active_line_idx,
                            active_word: update.active_word,
                            active_sentence: update.active_sentence,
                            is_active: now_active,
                        },
                    );
                }
            }
            was_active = now_active;
        }
    }

    // Unified clean teardown inside the worker thread.
    engine.stop();
    drop(engine);
    let _ = stopped_tx.send(());
}
