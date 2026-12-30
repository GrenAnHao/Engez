use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use english_ai::{RoleplayContext, RoleplayReply, RoleplayTurnInput, SpeakingIssue};
use english_core::{
    Card, CardType, CefrLevel, DialogueMode, DialogueRole, DialogueSession, DialogueTurn, Item,
    ItemKind, LearnerGoal, RoleplayScenario, WordFamiliarity,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::LatestRequestGuard;
use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::state::{AppState, RecordingOwner, TranscribeSlot, now_utc_ms};

/// Domain-owned events for multi-turn roleplay sessions, AI replies, ASR turns, and issue saving.
#[derive(Debug, Clone)]
pub enum RoleplayEvent {
    SessionStarted {
        session: DialogueSession,
        turns: Vec<DialogueTurn>,
        request_seq: u64,
    },
    ReplyReady {
        session_id: Uuid,
        user_turn: Box<DialogueTurn>,
        assistant_turn: Box<DialogueTurn>,
        reply: Box<RoleplayReply>,
        request_seq: u64,
    },
    Transcribed {
        transcript: String,
        seq: u64,
    },
    IssueSaveFailed {
        key: String,
        message: String,
    },
}

/// Domain-owned state for multi-turn roleplay coach & offline shadowing scenarios.
#[derive(Debug)]
pub struct RoleplayState {
    pub cefr_filter: Option<CefrLevel>,
    pub goal_filter: Option<LearnerGoal>,
    pub active_scenario_id: Option<String>,
    pub session: Option<DialogueSession>,
    pub turns: Vec<DialogueTurn>,
    pub input_edit: TextEdit,
    pub reply_status: AsyncStatus<RoleplayReply>,
    pub create_card_with_issue: bool,
    pub show_translation: bool,
    pub last_audio_path: Option<PathBuf>,
    pub saved_issue_keys: HashSet<String>,
    pub scenarios: Vec<RoleplayScenario>,
    pub dialogue_sessions: Vec<DialogueSession>,
    pub asr_slot: TranscribeSlot,
    pub session_guard: LatestRequestGuard,
    pub turn_guard: LatestRequestGuard,
}

impl Clone for RoleplayState {
    fn clone(&self) -> Self {
        Self {
            cefr_filter: self.cefr_filter,
            goal_filter: self.goal_filter,
            active_scenario_id: self.active_scenario_id.clone(),
            session: self.session.clone(),
            turns: self.turns.clone(),
            input_edit: self.input_edit.clone(),
            reply_status: self.reply_status.clone(),
            create_card_with_issue: self.create_card_with_issue,
            show_translation: self.show_translation,
            last_audio_path: self.last_audio_path.clone(),
            saved_issue_keys: self.saved_issue_keys.clone(),
            scenarios: self.scenarios.clone(),
            dialogue_sessions: self.dialogue_sessions.clone(),
            asr_slot: TranscribeSlot {
                seq: self.asr_slot.seq,
                cancel: Arc::new(AtomicBool::new(self.asr_slot.cancel.load(Ordering::SeqCst))),
            },
            session_guard: self.session_guard,
            turn_guard: self.turn_guard,
        }
    }
}

impl Default for RoleplayState {
    fn default() -> Self {
        Self {
            cefr_filter: None,
            goal_filter: None,
            active_scenario_id: None,
            session: None,
            turns: Vec::new(),
            input_edit: TextEdit::default(),
            reply_status: AsyncStatus::Idle,
            create_card_with_issue: true,
            show_translation: true,
            last_audio_path: None,
            saved_issue_keys: HashSet::new(),
            scenarios: Vec::new(),
            dialogue_sessions: Vec::new(),
            asr_slot: TranscribeSlot::default(),
            session_guard: LatestRequestGuard::new(),
            turn_guard: LatestRequestGuard::new(),
        }
    }
}

impl RoleplayState {
    pub fn with_scenarios(scenarios: Vec<RoleplayScenario>) -> Self {
        Self {
            scenarios,
            ..Self::default()
        }
    }

    pub fn ensure_default_scenario(&mut self, cefr: CefrLevel) {
        if self.active_scenario_id.is_none()
            && let Some(sc) = self
                .scenarios
                .iter()
                .find(|sc| sc.cefr == cefr)
                .or_else(|| self.scenarios.first())
        {
            self.active_scenario_id = Some(sc.id.clone());
        }
    }
}

impl AppState {
    pub(crate) fn apply_roleplay_snapshot_slice(
        &mut self,
        dialogue_sessions: Vec<DialogueSession>,
    ) {
        self.roleplay.dialogue_sessions = dialogue_sessions;
    }

    pub(crate) fn handle_roleplay_error(&mut self, message: &str, retryable: bool) {
        self.roleplay.reply_status = AsyncStatus::Error {
            message: message.to_owned(),
            retryable,
        };
    }

    pub(crate) fn handle_roleplay_event(&mut self, ev: RoleplayEvent) {
        match ev {
            RoleplayEvent::SessionStarted {
                session,
                turns,
                request_seq,
            } => {
                if !self.roleplay.session_guard.is_current(request_seq) {
                    return;
                }
                self.roleplay.session = Some(session.clone());
                self.roleplay.turns = turns;
                self.roleplay.dialogue_sessions.insert(0, session);
            }
            RoleplayEvent::ReplyReady {
                session_id,
                user_turn,
                assistant_turn,
                reply,
                request_seq,
            } => {
                if self.roleplay.session.as_ref().map(|s| s.id) == Some(session_id)
                    && self.roleplay.turn_guard.is_current(request_seq)
                    && !self.roleplay.turns.iter().any(|t| t.id == user_turn.id)
                {
                    self.roleplay.turns.push(*user_turn);
                    self.roleplay.turns.push(*assistant_turn);
                    self.roleplay.reply_status = AsyncStatus::Ready(*reply);
                }
            }
            RoleplayEvent::Transcribed { transcript, seq } => {
                if !self.roleplay.asr_slot.is_current(seq) {
                    return;
                }
                self.roleplay.reply_status = AsyncStatus::Idle;
                self.roleplay.input_edit = TextEdit::new(&transcript);
                self.send_roleplay_turn(transcript);
            }
            RoleplayEvent::IssueSaveFailed { key, message } => {
                self.roleplay.saved_issue_keys.remove(&key);
                self.logger
                    .error(&format!("口语问题保存失败已释放重试占位: {message}"));
                self.messages.error(message);
            }
        }
    }

    // ─── Multi-Turn Roleplay Coach & Offline Shadowing ────────────────────

    pub fn active_roleplay_scenario(&self) -> Option<&RoleplayScenario> {
        let id = self.roleplay.active_scenario_id.as_deref()?;
        self.roleplay.scenarios.iter().find(|s| s.id == id)
    }

    pub fn start_roleplay_scenario(&mut self, scenario_id: String) {
        let Some(sc) = self
            .roleplay
            .scenarios
            .iter()
            .find(|s| s.id == scenario_id)
            .cloned()
        else {
            return;
        };
        self.stop_all_audio();
        let req_seq = self.roleplay.session_guard.begin();
        self.roleplay.turn_guard.invalidate();
        let _ = self.roleplay.asr_slot.begin();
        let mode = if self.ai.has_api_key() {
            DialogueMode::AiRoleplay
        } else {
            DialogueMode::OfflineShadow
        };
        let now_ms = now_utc_ms();
        let session = DialogueSession {
            id: Uuid::new_v4(),
            scenario_id: sc.id.clone(),
            scenario_title: sc.title.clone(),
            cefr: sc.cefr,
            mode,
            created_at: now_ms,
            updated_at: now_ms,
        };
        let starter = DialogueTurn {
            id: Uuid::new_v4(),
            session_id: session.id,
            turn_idx: 0,
            role: DialogueRole::Assistant,
            text: sc.starter_line,
            translation: Some(sc.starter_translation),
            natural_rewrite: None,
            issues_json: None,
            hints_json: serde_json::to_string(&sc.sample_replies).ok(),
            audio_path: None,
            created_at: now_ms,
        };

        self.roleplay.active_scenario_id = Some(sc.id);
        self.roleplay.session = Some(session.clone());
        self.roleplay.turns = vec![starter.clone()];
        self.roleplay.reply_status = AsyncStatus::Idle;
        self.roleplay.saved_issue_keys.clear();
        let old_rp_audio = self.roleplay.last_audio_path.take();
        self.reclaim_unreferenced_owned_recordings(old_rp_audio);

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(DialogueSession, Vec<DialogueTurn>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        st.insert_dialogue_session(&session)?;
                        st.insert_dialogue_turns_tx(std::slice::from_ref(&starter))?;
                        Ok((session, vec![starter]))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;
            match res {
                Ok(Ok((session, turns))) => {
                    let _ = tx.send(AppEvent::Roleplay(RoleplayEvent::SessionStarted {
                        session,
                        turns,
                        request_seq: req_seq,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: format!("创建角色扮演会话失败：{message}"),
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: format!("创建角色扮演会话后台任务异常：{e}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn send_roleplay_turn(&mut self, text: String) {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let Some(sc) = self.active_roleplay_scenario().cloned() else {
            self.messages.warning("请先选择一个口语场景");
            return;
        };
        let Some(session) = self.roleplay.session.clone() else {
            self.start_roleplay_scenario(sc.id);
            return;
        };
        if self.roleplay.reply_status.is_loading() {
            return;
        }
        if !self.ai.has_api_key() {
            self.roleplay.reply_status = AsyncStatus::Error {
                message: "尚未配置 AI API Key，当前可使用下方离线跟读模式。".to_owned(),
                retryable: false,
            };
            return;
        }
        let req_seq = self.roleplay.turn_guard.begin();

        let next_idx = self
            .roleplay
            .turns
            .iter()
            .map(|t| t.turn_idx)
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let history: Vec<RoleplayTurnInput> = self
            .roleplay
            .turns
            .iter()
            .map(|t| RoleplayTurnInput {
                role: t.role.as_str().to_owned(),
                text: t.text.clone(),
            })
            .collect();
        let target_words: Vec<String> = self
            .word_states()
            .values()
            .filter(|s| s.state == WordFamiliarity::Learning)
            .take(5)
            .map(|s| s.lemma.clone())
            .collect();
        let recent_mistakes: Vec<String> = self
            .mistakes
            .items
            .iter()
            .filter(|m| !m.resolved)
            .take(5)
            .map(|m| format!("{} -> {}", m.original, m.corrected))
            .collect();

        let ctx = RoleplayContext {
            scenario_title: sc.title,
            setting: sc.setting,
            ai_role: sc.ai_role,
            user_role: sc.user_role,
            cefr: sc.cefr.as_str().to_owned(),
            target_words,
            recent_mistakes,
        };

        self.roleplay.input_edit = TextEdit::default();
        self.roleplay.reply_status = AsyncStatus::Loading("AI 对练教练思考中...".to_owned());

        let ai = Arc::clone(&self.ai);
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.reply_roleplay(&ctx, &history, &trimmed).await {
                Ok(mut reply) => {
                    reply.issues.truncate(3);
                    let now_ms = now_utc_ms();
                    let user_turn = DialogueTurn {
                        id: Uuid::new_v4(),
                        session_id: session.id,
                        turn_idx: next_idx,
                        role: DialogueRole::User,
                        text: trimmed,
                        translation: None,
                        natural_rewrite: reply.natural_rewrite.clone(),
                        issues_json: serde_json::to_string(&reply.issues).ok(),
                        hints_json: None,
                        audio_path: None,
                        created_at: now_ms,
                    };
                    let assistant_turn = DialogueTurn {
                        id: Uuid::new_v4(),
                        session_id: session.id,
                        turn_idx: next_idx + 1,
                        role: DialogueRole::Assistant,
                        text: reply.reply.clone(),
                        translation: Some(reply.translation.clone()),
                        natural_rewrite: None,
                        issues_json: None,
                        hints_json: serde_json::to_string(&reply.next_turn_hints).ok(),
                        audio_path: None,
                        created_at: now_ms + 1,
                    };
                    let ut_db = user_turn.clone();
                    let at_db = assistant_turn.clone();
                    let saved = tokio::task::spawn_blocking(move || -> Result<(), String> {
                        let st = storage.lock().map_err(|e| e.to_string())?;
                        st.insert_dialogue_turns_tx(&[ut_db, at_db])
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    })
                    .await;
                    match saved {
                        Ok(Ok(())) => {
                            let _ = tx.send(AppEvent::Roleplay(RoleplayEvent::ReplyReady {
                                session_id: session.id,
                                user_turn: Box::new(user_turn),
                                assistant_turn: Box::new(assistant_turn),
                                reply: Box::new(reply),
                                request_seq: req_seq,
                            }));
                        }
                        Ok(Err(message)) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Roleplay,
                                message,
                                retryable: true,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::Error {
                                scope: ErrorScope::Roleplay,
                                message: e.to_string(),
                                retryable: true,
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn save_roleplay_issue_to_mistake(
        &mut self,
        issue: SpeakingIssue,
        create_speaking_card: bool,
    ) {
        let key = format!("{}|{}", issue.original, issue.corrected);
        if self.roleplay.saved_issue_keys.contains(&key) {
            return;
        }
        self.roleplay.saved_issue_keys.insert(key.clone());
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(usize, bool), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let (source, error_tag) =
                    crate::state_mistakes::classify_speaking_issue_source(&issue.error_type);
                let mistake = crate::state_mistakes::new_mistake(
                    issue.original.clone(),
                    issue.corrected.clone(),
                    Some(issue.error_type.clone()),
                    source,
                    None,
                    Some(error_tag.to_owned()),
                    None,
                    None,
                    now_ms,
                );
                st.with_transaction(|st| {
                    st.record_or_bump_mistake(&mistake)?;
                    let mut card_created = false;
                    if create_speaking_card {
                        let item = Item {
                            id: Uuid::new_v4(),
                            kind: ItemKind::SpeakingPrompt,
                            text: issue.corrected.clone(),
                            translation: Some(issue.explanation.clone()),
                            note: Some(format!("原句：{}", issue.original)),
                            source_material_id: None,
                            source_segment_id: None,
                            tags: Some("roleplay,mistake".to_owned()),
                            created_at: now_ms,
                        };
                        let card = Card {
                            id: Uuid::new_v4(),
                            item_id: item.id,
                            card_type: CardType::Speaking,
                            front: format!("如何更自然地表达：{}", issue.original),
                            back: issue.corrected.clone(),
                            due: now_ms,
                            stability: 0.0,
                            difficulty: 0.0,
                            reps: 0,
                            lapses: 0,
                            last_review: None,
                            created_at: now_ms,
                        };
                        st.insert_item(&item)?;
                        st.insert_card(&card)?;
                        card_created = true;
                    }
                    Ok(card_created)
                })
                .map(|card_created| (1usize, card_created))
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok((mistake_count, card_created))) => {
                    let _ = tx.send(AppEvent::Mistakes(crate::mistakes::MistakeEvent::Saved {
                        mistake_count,
                        card_created,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Roleplay(RoleplayEvent::IssueSaveFailed {
                        key,
                        message: format!("口语问题加入错题本失败：{message}"),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Roleplay(RoleplayEvent::IssueSaveFailed {
                        key,
                        message: format!("口语问题加入错题本后台任务异常：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn transcribe_and_send_roleplay_audio(&mut self, audio_path: PathBuf) {
        self.roleplay.reply_status = AsyncStatus::Loading("正在转写口语录音...".to_owned());
        let (asr_seq, asr_flag) = self.roleplay.asr_slot.begin();
        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.runtime.spawn(async move {
            match ai
                .transcribe_with_cancel(&audio_path, Some(Arc::clone(&asr_flag)))
                .await
            {
                Ok(transcript) if !asr_flag.load(Ordering::SeqCst) => {
                    let _ = tx.send(AppEvent::Roleplay(RoleplayEvent::Transcribed {
                        transcript,
                        seq: asr_seq,
                    }));
                }
                Ok(_) | Err(english_ai::AiError::Cancelled) => {
                    let _ = tx.send(AppEvent::AsrCancelled {
                        scope: ErrorScope::Roleplay,
                        seq: asr_seq,
                    });
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Roleplay,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn roleplay_toggle_recording(&mut self) {
        if self.practice.speaking_is_recording {
            let stop_res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| h.audio_mut().stop_recording().map_err(|e| e.to_string()));
            self.recording_owner = None;
            self.practice.speaking_is_recording = false;
            self.practice.speaking_recording_elapsed_ms = 0;
            self.recorder_starting = false;
            self.recording_level = 0.0;
            match stop_res {
                Ok(path) => self.finish_roleplay_recording(path, false),
                Err(e) => {
                    self.messages.warning(e);
                }
            }
        } else if let Err(e) = self.paths.ensure_dirs() {
            self.messages.warning(e.to_string());
        } else {
            let out = self.paths.next_recording_path();
            let start_res = self
                .hybrid_audio
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut h| {
                    h.audio_mut()
                        .start_recording(&out)
                        .map_err(|e| e.to_string())
                });
            match start_res {
                Ok(()) => {
                    self.recording_owner = Some(RecordingOwner::Roleplay);
                    self.practice.speaking_is_recording = true;
                    self.practice.speaking_recording_elapsed_ms = 0;
                    self.recording_level = 0.0;
                }
                Err(e) => {
                    self.messages.warning(e);
                }
            }
        }
    }

    pub(crate) fn finish_roleplay_recording(&mut self, path: PathBuf, auto_stopped: bool) {
        let old_audio = self.roleplay.last_audio_path.replace(path.clone());
        self.reclaim_unreferenced_owned_recordings(old_audio);
        if self.ai.has_asr_backend() {
            self.transcribe_and_send_roleplay_audio(path);
        } else if !auto_stopped {
            if self.ai.has_api_key() {
                self.messages.info(
                    "录音完成，可回放自查或文字发送（当前接口不支持远端 Whisper，配置本地 whisper.cpp 后可自动转写）",
                );
            } else {
                self.messages.success("离线录音完成，可点击回放自查");
            }
        }
    }
}
