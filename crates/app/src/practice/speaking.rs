use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};

use english_ai::SpeakingFeedback;
use english_core::{Item, ItemKind, SpeakingSession};
use rune::{FakeMicrophone, TextEdit, Waker};
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::practice::PracticeEvent;
use crate::state::{AppState, NavRoute, PracticeTab, RecordingOwner, now_utc_ms};

#[derive(Debug, Clone)]
pub struct PendingSpeakingRetry {
    pub item_id: Option<Uuid>,
    pub target_text: String,
    pub audio_path: PathBuf,
    pub existing_transcript: Option<String>,
}

impl AppState {
    pub(crate) fn ensure_default_speaking_target_from_items(&mut self) {
        if self.practice.speaking_selected_item_id.is_none()
            && self.practice.speaking_target_text.is_empty()
            && let Some(first_prompt) = self
                .lexicon
                .items
                .iter()
                .find(|i| i.kind == ItemKind::SpeakingPrompt)
        {
            self.practice.speaking_selected_item_id = Some(first_prompt.id);
            self.practice.speaking_selected_segment_id = first_prompt.source_segment_id;
            self.practice.speaking_target_text = first_prompt.text.clone();
        }
    }

    pub(crate) fn apply_speaking_prompts_seeded(&mut self, count: usize) {
        if count > 0 {
            self.messages
                .success(format!("已加载 {count} 条示例口语话题"));
        } else {
            self.messages.info("示例口语话题已存在");
        }
        self.refresh_cards_and_stats();
    }

    pub(crate) fn apply_speaking_target_ready(&mut self, item: Item) {
        self.stop_speaking_practice_recording_if_active();
        self.practice.speaking_selected_item_id = Some(item.id);
        self.practice.speaking_selected_segment_id = item.source_segment_id;
        self.practice.speaking_target_text = item.text;
        self.practice.speaking_source_open = false;
        self.practice.speaking_custom_prompt_edit = TextEdit::default();
        self.practice.speaking_transcript = None;
        self.practice.speaking_status = AsyncStatus::Idle;
        let old_retry = self
            .practice
            .pending_speaking_retry
            .take()
            .map(|r| r.audio_path);
        let old_audio = self.practice.speaking_last_audio_path.take();
        self.practice.asr_speaking.cancel();
        self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
        self.messages.success("已设置口语目标句");
        self.refresh_cards_and_stats();
    }

    pub(crate) fn apply_speaking_transcribed(&mut self, transcript: String, asr_seq: u64) {
        if !self.practice.asr_speaking.is_active(asr_seq) {
            return;
        }
        self.practice.speaking_transcript = Some(transcript.clone());
        if let Some(pending) = &mut self.practice.pending_speaking_retry {
            pending.existing_transcript = Some(transcript);
        }
        self.practice.speaking_status =
            AsyncStatus::Loading("正在分析口语表达与语法...".to_owned());
    }

    pub(crate) fn apply_speaking_feedback_ready(
        &mut self,
        session: SpeakingSession,
        feedback: SpeakingFeedback,
        asr_seq: u64,
    ) {
        if self.practice.asr_speaking.is_active(asr_seq) {
            self.practice.speaking_selected_item_id = Some(session.item_id);
            self.practice.speaking_status = AsyncStatus::Ready(feedback);
            self.messages.success("口语转写与纠错分析完成");
        }
        self.refresh_cards_and_stats();
    }

    pub fn seed_speaking_prompts(&mut self) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<usize, String> {
                let raw = include_str!("../../../../assets/seed/speaking_prompts.json");
                let entries: Vec<serde_json::Value> =
                    serde_json::from_str(raw).map_err(|e| format!("解析口语种子失败: {e}"))?;
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let mut inserted = 0usize;
                for entry in entries {
                    let Some(text) = entry.get("text").and_then(|v| v.as_str()).map(str::trim)
                    else {
                        continue;
                    };
                    if text.is_empty() {
                        continue;
                    }
                    if st
                        .find_item_by_text(ItemKind::SpeakingPrompt, text)
                        .map_err(|e| e.to_string())?
                        .is_some()
                    {
                        continue;
                    }
                    let translation = entry
                        .get("translation")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let tags = entry
                        .get("tags")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let item = Item {
                        id: Uuid::new_v4(),
                        kind: ItemKind::SpeakingPrompt,
                        text: text.to_owned(),
                        translation,
                        note: None,
                        source_material_id: None,
                        source_segment_id: None,
                        tags,
                        created_at: now_ms,
                    };
                    st.insert_item(&item).map_err(|e| e.to_string())?;
                    inserted += 1;
                }
                Ok(inserted)
            })
            .await;

            match res {
                Ok(Ok(count)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::SpeakingPromptsSeeded(
                        count,
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn select_speaking_prompt_item(&mut self, item_id: Uuid) {
        // Never autoplay on selection; playback is strictly user-triggered.
        if let Some(item) = self.lexicon.items.iter().find(|i| i.id == item_id).cloned() {
            self.stop_speaking_practice_recording_if_active();
            self.practice.speaking_selected_item_id = Some(item.id);
            self.practice.speaking_selected_segment_id = item.source_segment_id;
            self.practice.speaking_target_text = item.text;
            self.practice.speaking_transcript = None;
            self.practice.speaking_status = AsyncStatus::Idle;
            let old_retry = self
                .practice
                .pending_speaking_retry
                .take()
                .map(|r| r.audio_path);
            let old_audio = self.practice.speaking_last_audio_path.take();
            self.practice.asr_speaking.cancel();
            self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
        }
    }

    pub fn select_speaking_from_segment(&mut self, material_id: Uuid, segment_id: Uuid) {
        let Some(seg) = self
            .practice
            .segments_by_material
            .get(&material_id)
            .and_then(|segs| segs.iter().find(|s| s.id == segment_id))
            .cloned()
        else {
            self.messages.warning("未找到对应片段");
            return;
        };

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                if let Some(existing) = st
                    .find_item_by_text(ItemKind::SpeakingPrompt, &seg.text)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(existing);
                }
                let item = Item {
                    id: Uuid::new_v4(),
                    kind: ItemKind::SpeakingPrompt,
                    text: seg.text,
                    translation: seg.translation,
                    note: None,
                    source_material_id: Some(material_id),
                    source_segment_id: Some(segment_id),
                    tags: Some("speaking".to_owned()),
                    created_at: now_utc_ms(),
                };
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;

            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::SpeakingTargetReady(
                        Box::new(item),
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn add_custom_speaking_prompt(&mut self, text: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            self.messages.warning("请先输入口语目标句");
            return;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                if let Some(existing) = st
                    .find_item_by_text(ItemKind::SpeakingPrompt, &trimmed)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(existing);
                }
                let item = Item {
                    id: Uuid::new_v4(),
                    kind: ItemKind::SpeakingPrompt,
                    text: trimmed,
                    translation: None,
                    note: None,
                    source_material_id: None,
                    source_segment_id: None,
                    tags: Some("speaking,custom".to_owned()),
                    created_at: now_utc_ms(),
                };
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;

            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::SpeakingTargetReady(
                        Box::new(item),
                    )));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn play_speaking_demo(&mut self) {
        let seg_audio = self
            .practice
            .speaking_selected_segment_id
            .and_then(|seg_id| {
                self.practice.materials.iter().find_map(|mat| {
                    let audio_path = mat.audio_path.as_deref()?;
                    let seg = self
                        .practice
                        .segments_by_material
                        .get(&mat.id)?
                        .iter()
                        .find(|s| s.id == seg_id)?;
                    Some((
                        PathBuf::from(audio_path),
                        seg.start_ms.max(0) as u64,
                        seg.end_ms.max(0) as u64,
                    ))
                })
            });
        if let Some((path, start_ms, end_ms)) = seg_audio {
            self.stop_local_tts();
            if let Ok(mut hybrid) = self.hybrid_audio.lock() {
                let audio = hybrid.audio_mut();
                if let Err(e) = audio.load_audio(&path) {
                    self.last_error = Some((ErrorScope::Speaking, e.to_string(), false));
                    self.messages.error(e.to_string());
                    return;
                }
                audio.set_rate(f64::from(self.practice.listening_material_rate));
                audio.play_segment(start_ms, end_ms, false);
                self.practice.listening_is_playing = true;
                return;
            }
        }
        let target = self.practice.speaking_target_text.clone();
        self.play_demo_for_text(&target);
    }

    pub fn play_demo_for_text(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.messages.warning("请先选择目标句");
            return;
        }
        self.speak_english(text);
    }

    pub fn play_last_speaking_recording(&mut self) {
        let Some(path) = self.practice.speaking_last_audio_path.clone() else {
            return;
        };
        self.stop_local_tts();
        if let Ok(mut hybrid) = self.hybrid_audio.lock() {
            let audio = hybrid.audio_mut();
            if let Err(e) = audio.load_audio(&path) {
                self.last_error = Some((ErrorScope::Speaking, e.to_string(), false));
                self.messages.error(e.to_string());
                return;
            }
            audio.set_rate(1.0);
            audio.play();
            self.practice.listening_is_playing = true;
        }
    }

    pub fn start_speaking_recording(&mut self) -> Result<PathBuf, String> {
        self.start_speaking_recording_inner(None)
    }

    pub fn start_speaking_recording_with_fake(
        &mut self,
        mic: FakeMicrophone,
    ) -> Result<PathBuf, String> {
        self.start_speaking_recording_inner(Some(mic))
    }

    fn start_speaking_recording_inner(
        &mut self,
        fake: Option<FakeMicrophone>,
    ) -> Result<PathBuf, String> {
        if self.practice.speaking_target_text.trim().is_empty() {
            return Err("请先选择或输入口语目标句".to_owned());
        }
        self.paths.ensure_dirs().map_err(|e| e.to_string())?;
        let out = self.paths.next_recording_path();
        let mut hybrid = self.hybrid_audio.lock().map_err(|e| e.to_string())?;
        let audio = hybrid.audio_mut();
        let res = match fake {
            Some(mic) => audio.start_recording_with_fake(&out, mic),
            None => audio.start_recording(&out),
        };
        res.map_err(|e| e.to_string())?;
        self.recording_owner = Some(RecordingOwner::SpeakingPractice);
        self.practice.speaking_is_recording = true;
        self.practice.speaking_recording_elapsed_ms = 0;
        let old_audio = self.practice.speaking_last_audio_path.replace(out.clone());
        let old_retry = self
            .practice
            .pending_speaking_retry
            .take()
            .map(|r| r.audio_path);
        self.practice.asr_speaking.cancel();
        self.practice.speaking_transcript = None;
        drop(hybrid);
        self.reclaim_unreferenced_owned_recordings(old_audio.into_iter().chain(old_retry));
        Ok(out)
    }

    pub(crate) fn stop_speaking_practice_recording_if_active(&mut self) {
        if self.recording_owner == Some(RecordingOwner::SpeakingPractice) {
            let stopped = self
                .hybrid_audio
                .lock()
                .ok()
                .and_then(|mut hybrid| hybrid.audio_mut().stop_recording().ok());
            self.recording_owner = None;
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.recording_level = 0.0;
            let prewritten = self.practice.speaking_last_audio_path.take();
            if let Some(path) = stopped {
                self.detach_and_reclaim_abandoned_recording(path);
            }
            if let Some(path) = prewritten {
                self.detach_and_reclaim_abandoned_recording(path);
            }
        }
    }

    pub fn stop_speaking_recording(&mut self) -> Result<PathBuf, String> {
        let stop_res = self
            .hybrid_audio
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut hybrid| {
                hybrid
                    .audio_mut()
                    .stop_recording()
                    .map_err(|e| e.to_string())
            });
        if self.recording_owner == Some(RecordingOwner::SpeakingPractice) {
            self.recording_owner = None;
        }
        self.practice.speaking_is_recording = false;
        self.practice.speaking_recording_elapsed_ms = 0;
        self.recording_level = 0.0;
        let path = match stop_res {
            Ok(path) => path,
            Err(err) => {
                if let Some(abandoned) = self.practice.speaking_last_audio_path.take() {
                    self.detach_and_reclaim_abandoned_recording(abandoned);
                }
                return Err(err);
            }
        };
        self.finish_speaking_recording(path.clone());
        Ok(path)
    }

    pub(crate) fn finish_speaking_recording(&mut self, path: PathBuf) {
        self.practice.speaking_last_audio_path = Some(path.clone());
        let item_id = self.practice.speaking_selected_item_id;
        let target = self.practice.speaking_target_text.clone();
        self.run_speaking_pipeline(item_id, target, path, None);
    }

    pub fn run_speaking_pipeline(
        &mut self,
        item_id: Option<Uuid>,
        target_text: String,
        audio_path: PathBuf,
        existing_transcript: Option<String>,
    ) {
        self.practice.pending_speaking_retry = Some(PendingSpeakingRetry {
            item_id,
            target_text: target_text.clone(),
            audio_path: audio_path.clone(),
            existing_transcript: existing_transcript.clone(),
        });
        let tip = if existing_transcript.is_some() {
            "正在分析口语表达与语法..."
        } else {
            "正在转写口语音频..."
        };
        self.practice.speaking_status = AsyncStatus::Loading(tip.to_owned());

        let (asr_seq, asr_flag) = self.practice.asr_speaking.begin();
        let ai = Arc::clone(&self.ai);
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let emit_cancelled = |tx: &mpsc::Sender<AppEvent>, waker: &Option<Waker>| {
                let _ = tx.send(AppEvent::AsrCancelled {
                    scope: ErrorScope::Speaking,
                    seq: asr_seq,
                });
                if let Some(w) = waker {
                    w();
                }
            };

            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }

            let transcript = match existing_transcript {
                Some(t) => t,
                None => match ai
                    .transcribe_with_cancel(&audio_path, Some(Arc::clone(&asr_flag)))
                    .await
                {
                    Ok(t) if !asr_flag.load(Ordering::SeqCst) => {
                        let _ = tx.send(AppEvent::Practice(PracticeEvent::SpeakingTranscribed {
                            audio_path: audio_path.clone(),
                            transcript: t.clone(),
                            asr_seq,
                        }));
                        if let Some(w) = &waker {
                            w();
                        }
                        t
                    }
                    Ok(_) | Err(english_ai::AiError::Cancelled) => {
                        emit_cancelled(&tx, &waker);
                        return;
                    }
                    Err(err) => {
                        if asr_flag.load(Ordering::SeqCst) {
                            emit_cancelled(&tx, &waker);
                            return;
                        }
                        let _ = tx.send(AppEvent::Error {
                            scope: ErrorScope::Speaking,
                            message: err.to_string(),
                            retryable: err.is_retryable(),
                        });
                        if let Some(w) = waker {
                            w();
                        }
                        return;
                    }
                },
            };

            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }

            let mut feedback = match ai.correct_speaking(&target_text, &transcript).await {
                Ok(fb) => fb,
                Err(err) => {
                    if asr_flag.load(Ordering::SeqCst) {
                        emit_cancelled(&tx, &waker);
                        return;
                    }
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                    if let Some(w) = waker {
                        w();
                    }
                    return;
                }
            };
            if asr_flag.load(Ordering::SeqCst) {
                emit_cancelled(&tx, &waker);
                return;
            }
            feedback.issues.truncate(3);

            enum PersistOutcome {
                Saved(SpeakingSession),
                Cancelled,
                Err(String),
            }

            let feedback_for_db = feedback.clone();
            let transcript_for_db = transcript.clone();
            let audio_str = audio_path.to_string_lossy().into_owned();
            let cancel_for_db = Arc::clone(&asr_flag);
            let persist = tokio::task::spawn_blocking(move || -> PersistOutcome {
                let st = match storage.lock() {
                    Ok(st) => st,
                    Err(e) => return PersistOutcome::Err(e.to_string()),
                };
                // Re-check cancellation WHILE holding `storage.lock()` so this write is strictly
                // ordered against `reclaim_unreferenced_owned_recordings`'s DB reference check:
                // either we insert before reclaim checks (WAV preserved) or we see `cancel == true`
                // and abort without inserting a dangling `SpeakingSession`.
                if cancel_for_db.load(Ordering::SeqCst) {
                    return PersistOutcome::Cancelled;
                }
                let now_ms = now_utc_ms();
                let resolved_item_id = match item_id {
                    Some(id) => id,
                    None => match st.find_item_by_text(ItemKind::SpeakingPrompt, &target_text) {
                        Ok(Some(existing)) => existing.id,
                        Ok(None) => {
                            let new_item = Item {
                                id: Uuid::new_v4(),
                                kind: ItemKind::SpeakingPrompt,
                                text: target_text,
                                translation: None,
                                note: None,
                                source_material_id: None,
                                source_segment_id: None,
                                tags: Some("speaking".to_owned()),
                                created_at: now_ms,
                            };
                            if let Err(e) = st.insert_item(&new_item) {
                                return PersistOutcome::Err(e.to_string());
                            }
                            new_item.id
                        }
                        Err(e) => return PersistOutcome::Err(e.to_string()),
                    },
                };
                let session = SpeakingSession {
                    id: Uuid::new_v4(),
                    item_id: resolved_item_id,
                    audio_path: audio_str,
                    transcript: Some(transcript_for_db),
                    feedback_json: serde_json::to_string(&feedback_for_db).ok(),
                    created_at: now_ms,
                };
                if let Err(e) = st.insert_speaking_session(&session) {
                    return PersistOutcome::Err(e.to_string());
                }
                PersistOutcome::Saved(session)
            })
            .await;

            match persist {
                Ok(PersistOutcome::Saved(session)) => {
                    let _ = tx.send(AppEvent::Practice(PracticeEvent::SpeakingFeedbackReady {
                        session: Box::new(session),
                        feedback: Box::new(feedback),
                        asr_seq,
                    }));
                }
                Ok(PersistOutcome::Cancelled) => {
                    emit_cancelled(&tx, &waker);
                    return;
                }
                Ok(PersistOutcome::Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Speaking,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn retry_last_speaking(&mut self) {
        if let Some(req) = self.practice.pending_speaking_retry.clone() {
            self.run_speaking_pipeline(
                req.item_id,
                req.target_text,
                req.audio_path,
                req.existing_transcript,
            );
        }
    }

    pub fn open_speaking_from_plan(&mut self, item_id: Uuid) {
        self.navigate(NavRoute::Practice(PracticeTab::Speaking));
        self.select_speaking_prompt_item(item_id);
    }
}
