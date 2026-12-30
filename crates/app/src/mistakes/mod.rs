use std::collections::HashMap;
use std::sync::Arc;

use english_core::{
    Card, CardType, DictationDiff, Item, ItemKind, Mistake, MistakeErrorTag,
    MistakeRemediationSession, MistakeSource, RemediationDrillKind, compare_dictation,
    parse_canonical_pair_key,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope, MistakeFailureKind, MistakesSnapshot};
use crate::state::{AppState, NavRoute, PracticeTab, now_utc_ms};

#[derive(Debug, Clone, Default)]
pub struct MistakesDomainState {
    pub items: Vec<Mistake>,
    pub ui: MistakesUiState,
    pub show_resolved: bool,
}

#[derive(Debug, Clone)]
pub enum MistakeEvent {
    Refreshed(Box<MistakesSnapshot>),
    Saved {
        mistake_count: usize,
        card_created: bool,
    },
    Resolved(Uuid),
    Captured {
        mistake: Box<Mistake>,
        listening_line_idx: Option<usize>,
        listening_segment_id: Option<Uuid>,
    },
    Updated {
        mistake: Box<Mistake>,
        toast: Option<String>,
    },
    PersistenceFailed {
        kind: Box<MistakeFailureKind>,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct RemediationFeedback {
    pub passed: bool,
    pub expected: String,
    pub user_answer: String,
    pub diff: Option<DictationDiff>,
    pub streak_after: Option<u32>,
    pub auto_resolved: bool,
    pub same_day_repeat: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MistakesUiState {
    pub source_filter: Option<MistakeSource>,
    pub error_tag_filter: Option<String>,
    pub search_edit: TextEdit,
    pub last_graded_listening_mistake_id: HashMap<usize, Uuid>,
    pub last_imported_listening_mistake_id: HashMap<Uuid, Uuid>,
    pub tagged_listening_causes: HashMap<Uuid, String>,
    pub remediation: Option<MistakeRemediationSession>,
    pub remediation_input_edit: TextEdit,
    pub remediation_selected_choice: Option<usize>,
    pub remediation_last_feedback: Option<RemediationFeedback>,
}

/// Builds a fresh unresolved `Mistake` initialized with v4 defaults.
#[allow(clippy::too_many_arguments)]
pub fn new_mistake(
    original: String,
    corrected: String,
    error_type: Option<String>,
    source: MistakeSource,
    material_id: Option<Uuid>,
    error_tag: Option<String>,
    phoneme_pair_key: Option<String>,
    detail_json: Option<String>,
    now_ms: i64,
) -> Mistake {
    Mistake {
        id: Uuid::new_v4(),
        original,
        corrected,
        error_type,
        source: Some(source),
        material_id,
        created_at: now_ms,
        resolved: false,
        error_tag,
        phoneme_pair_key,
        detail_json,
        occurrence_count: 1,
        correct_streak: 0,
        last_practiced_day: None,
        last_drill_kind: None,
        updated_at: now_ms,
    }
}

/// Maps free-form AI speaking issue `error_type` to `Grammar` vs `Speaking`.
pub fn classify_speaking_issue_source(error_type: &str) -> (MistakeSource, &'static str) {
    let lower = error_type.to_ascii_lowercase();
    if lower.contains("grammar")
        || lower.contains("tense")
        || lower.contains("article")
        || lower.contains("syntax")
        || error_type.contains("语法")
        || error_type.contains("时态")
    {
        (MistakeSource::Grammar, MistakeErrorTag::GRAMMAR_USAGE)
    } else {
        (
            MistakeSource::Speaking,
            MistakeErrorTag::SPEAKING_EXPRESSION,
        )
    }
}

impl AppState {
    pub fn capture_mistake_async(
        &self,
        mistake: Mistake,
        listening_line_idx: Option<usize>,
        listening_segment_id: Option<Uuid>,
    ) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.record_or_bump_mistake(&mistake)
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(saved)) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::Captured {
                        mistake: Box::new(saved),
                        listening_line_idx,
                        listening_segment_id,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(MistakeFailureKind::Capture),
                        message: format!("写入错题本失败：{message}"),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(MistakeFailureKind::Capture),
                        message: format!("错题本后台写入异常：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn tag_listening_mistake(&mut self, mistake_id: Uuid, error_tag: &'static str) {
        let previous_error_tag = self
            .mistakes
            .items
            .iter()
            .find(|m| m.id == mistake_id)
            .and_then(|m| m.error_tag.clone());
        let previous_ui_tag = self
            .mistakes
            .ui
            .tagged_listening_causes
            .get(&mistake_id)
            .cloned();
        self.mistakes
            .ui
            .tagged_listening_causes
            .insert(mistake_id, error_tag.to_owned());
        if let Some(m) = self.mistakes.items.iter_mut().find(|m| m.id == mistake_id) {
            m.error_tag = Some(error_tag.to_owned());
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let attempted_tag = error_tag.to_owned();
        let tag_owned = attempted_tag.clone();
        let now_ms = now_utc_ms();

        self.runtime.spawn(async move {
            let fail_kind = || MistakeFailureKind::TagListening {
                mistake_id,
                attempted_tag: attempted_tag.clone(),
                previous_error_tag: previous_error_tag.clone(),
                previous_ui_tag: previous_ui_tag.clone(),
            };
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.update_mistake_error_tag(mistake_id, &tag_owned, None, now_ms)
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(updated)) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::Updated {
                        mistake: Box::new(updated),
                        toast: Some("已标记听力错因并同步到错题本".to_owned()),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(fail_kind()),
                        message: format!("标记听力错因保存失败：{message}"),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(fail_kind()),
                        message: format!("标记听力错因后台任务异常：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn start_offline_mistake_remediation(
        &mut self,
        filter_source: Option<MistakeSource>,
        filter_tag: Option<String>,
    ) {
        let filtered: Vec<Mistake> = self
            .mistakes
            .items
            .iter()
            .filter(|m| !m.resolved)
            .filter(|m| filter_source.is_none_or(|s| m.source == Some(s)))
            .filter(|m| {
                filter_tag.as_deref().is_none_or(|t| {
                    m.error_tag.as_deref() == Some(t) || m.error_type.as_deref() == Some(t)
                })
            })
            .cloned()
            .collect();
        if filtered.is_empty() {
            self.messages.info("当前筛选下没有待回炉的未解决错题");
            return;
        }
        let session = MistakeRemediationSession::build(&filtered, &self.lexicon.builtin_lexicon);
        if session.items.is_empty() {
            self.messages.info("暂无可生成的离线回炉题");
            return;
        }
        self.mistakes.ui.remediation = Some(session);
        self.mistakes.ui.remediation_input_edit = TextEdit::default();
        self.mistakes.ui.remediation_selected_choice = None;
        self.mistakes.ui.remediation_last_feedback = None;
    }

    pub fn open_mistake_remediation(&mut self) {
        self.library_tab = crate::state::LibraryTab::Mistakes;
        self.navigate(NavRoute::Library);
        self.start_offline_mistake_remediation(None, None);
    }

    pub fn close_mistake_remediation(&mut self) {
        self.mistakes.ui.remediation = None;
        self.mistakes.ui.remediation_input_edit = TextEdit::default();
        self.mistakes.ui.remediation_selected_choice = None;
        self.mistakes.ui.remediation_last_feedback = None;
    }

    pub fn submit_remediation_choice(&mut self, option_idx: usize) {
        if self.mistakes.ui.remediation_last_feedback.is_some() {
            return;
        }
        let Some((mistake_id, drill_kind, target, correct_idx, user_answer)) = self
            .mistakes
            .ui
            .remediation
            .as_ref()
            .and_then(|s| s.current())
            .and_then(|item| {
                let ans = item.options.get(option_idx)?.clone();
                Some((
                    item.mistake_id,
                    item.drill_kind,
                    item.target_text.clone(),
                    item.correct_idx,
                    ans,
                ))
            })
        else {
            return;
        };
        let passed = option_idx == correct_idx;
        self.mistakes.ui.remediation_selected_choice = Some(option_idx);
        self.finish_remediation_attempt(mistake_id, drill_kind, passed, target, user_answer, None);
    }

    pub fn submit_remediation_typing(&mut self) {
        if self.mistakes.ui.remediation_last_feedback.is_some() {
            return;
        }
        let attempt = self.mistakes.ui.remediation_input_edit.text.clone();
        if attempt.trim().is_empty() {
            self.messages.warning("请先输入答案后再提交");
            return;
        }
        let Some((mistake_id, drill_kind, target)) = self
            .mistakes
            .ui
            .remediation
            .as_ref()
            .and_then(|s| s.current())
            .map(|item| (item.mistake_id, item.drill_kind, item.target_text.clone()))
        else {
            return;
        };
        let diff = compare_dictation(&target, &attempt);
        let passed = diff.passed;
        self.finish_remediation_attempt(
            mistake_id,
            drill_kind,
            passed,
            target,
            attempt,
            Some(diff),
        );
    }

    fn finish_remediation_attempt(
        &mut self,
        mistake_id: Uuid,
        drill_kind: RemediationDrillKind,
        passed: bool,
        expected: String,
        user_answer: String,
        diff: Option<DictationDiff>,
    ) {
        let previous_session: Option<MistakeRemediationSession> =
            self.mistakes.ui.remediation.clone();
        let previous_feedback: Option<RemediationFeedback> =
            self.mistakes.ui.remediation_last_feedback.clone();

        if let Some(sess) = self.mistakes.ui.remediation.as_mut() {
            sess.record_result(passed);
        }
        let now_ms = now_utc_ms();
        let boundary = self.current_day_boundary();
        let today_date = boundary.date_or_epoch_from_ms(now_ms);
        let (preview_streak, preview_auto_resolved, preview_same_day) =
            if let Some(m) = self.mistakes.items.iter().find(|x| x.id == mistake_id) {
                let (updated, inc) = english_core::apply_remediation_transition_with_date(
                    m, passed, drill_kind, now_ms, today_date,
                );
                (
                    Some(updated.correct_streak),
                    updated.resolved,
                    passed && !inc,
                )
            } else {
                (None, false, false)
            };

        self.mistakes.ui.remediation_last_feedback = Some(RemediationFeedback {
            passed,
            expected,
            user_answer,
            diff,
            streak_after: preview_streak,
            auto_resolved: preview_auto_resolved,
            same_day_repeat: preview_same_day,
        });

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let fail_kind = || MistakeFailureKind::Remediation {
                previous_feedback: previous_feedback.clone(),
                previous_session: previous_session.clone(),
            };
            let res = tokio::task::spawn_blocking(move || {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.record_mistake_remediation_with_boundary(
                    mistake_id, passed, drill_kind, now_ms, boundary,
                )
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok((updated, incremented))) => {
                    let toast = if passed && updated.resolved {
                        Some("已跨天连续答对 3 次，自动标为已解决！".to_owned())
                    } else if passed && incremented {
                        Some(format!("巩固 +1（{}/3 天）", updated.correct_streak))
                    } else if passed {
                        Some("今日已巩固过，明天再答对即可继续推进".to_owned())
                    } else {
                        Some("本题未通过，连对天数已归零，稍后再巩固一次".to_owned())
                    };
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::Updated {
                        mistake: Box::new(updated),
                        toast,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(fail_kind()),
                        message: format!("错题回炉结果保存失败：{message}"),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::PersistenceFailed {
                        kind: Box::new(fail_kind()),
                        message: format!("错题回炉后台任务异常：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn advance_mistake_remediation(&mut self) {
        if let Some(sess) = self.mistakes.ui.remediation.as_mut() {
            sess.advance();
        }
        self.mistakes.ui.remediation_input_edit = TextEdit::default();
        self.mistakes.ui.remediation_selected_choice = None;
        self.mistakes.ui.remediation_last_feedback = None;
    }

    pub fn open_phonetics_from_mistake(&mut self, pair_key: &str) {
        let Some((pa, pb)) = parse_canonical_pair_key(pair_key) else {
            self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
            return;
        };
        if let Some(pack) = self.minimal_pair_packs().iter().find(|pk| {
            pk.phoneme_pairs
                .iter()
                .any(|pair| (pair[0] == pa && pair[1] == pb) || (pair[0] == pb && pair[1] == pa))
        }) {
            let pid = pack.id.clone();
            self.start_minimal_pair_pack(&pid);
        } else {
            self.start_custom_minimal_pairs(pa, pb);
            self.navigate(NavRoute::Practice(PracticeTab::Phonetics));
        }
    }

    pub fn apply_mistake_captured(
        &mut self,
        mistake: Mistake,
        listening_line_idx: Option<usize>,
        listening_segment_id: Option<Uuid>,
    ) {
        if let Some(idx) = listening_line_idx {
            self.mistakes
                .ui
                .last_graded_listening_mistake_id
                .insert(idx, mistake.id);
        }
        if let Some(seg_id) = listening_segment_id {
            self.mistakes
                .ui
                .last_imported_listening_mistake_id
                .insert(seg_id, mistake.id);
        }
        self.upsert_cached_mistake(mistake);
        self.refresh_mistakes();
    }

    pub fn apply_mistake_updated(&mut self, mistake: Mistake, toast: Option<String>) {
        self.upsert_cached_mistake(mistake);
        if let Some(msg) = toast {
            self.toast_keyed(
                "mistake-updated",
                antd_rune::prelude::NoticeKind::Success,
                msg,
            );
        }
        self.refresh_mistakes();
    }

    pub fn apply_mistake_write_failed(&mut self, kind: MistakeFailureKind, message: String) {
        match kind {
            MistakeFailureKind::Capture => {}
            MistakeFailureKind::TagListening {
                mistake_id,
                attempted_tag,
                previous_error_tag,
                previous_ui_tag,
            } => {
                // Only roll back when the current value is still the optimistic value from
                // this failed write; a newer user click must never be overwritten.
                if let Some(m) = self.mistakes.items.iter_mut().find(|m| m.id == mistake_id)
                    && m.error_tag.as_deref() == Some(attempted_tag.as_str())
                {
                    m.error_tag = previous_error_tag;
                }
                let still_attempted = self
                    .mistakes
                    .ui
                    .tagged_listening_causes
                    .get(&mistake_id)
                    .map(String::as_str)
                    == Some(attempted_tag.as_str());
                if still_attempted {
                    match previous_ui_tag {
                        Some(prev) => {
                            self.mistakes
                                .ui
                                .tagged_listening_causes
                                .insert(mistake_id, prev);
                        }
                        None => {
                            self.mistakes.ui.tagged_listening_causes.remove(&mistake_id);
                        }
                    }
                }
            }
            MistakeFailureKind::Remediation {
                previous_feedback,
                previous_session,
            } => {
                self.mistakes.ui.remediation_last_feedback = previous_feedback;
                self.mistakes.ui.remediation = previous_session;
            }
        }
        self.logger.error(&format!("错题异步写库失败：{message}"));
        self.messages.error(message);
    }

    pub(crate) fn upsert_cached_mistake(&mut self, mistake: Mistake) {
        if let Some(existing) = self.mistakes.items.iter_mut().find(|m| m.id == mistake.id) {
            *existing = mistake;
        } else {
            self.mistakes.items.insert(0, mistake);
        }
        self.mistakes.items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
    }
}

impl AppState {
    pub(crate) fn apply_mistakes_snapshot_slice(&mut self, mistakes: Vec<Mistake>) {
        self.mistakes.items = mistakes;
    }

    pub(crate) fn handle_mistake_event(&mut self, event: MistakeEvent) {
        match event {
            MistakeEvent::Refreshed(snap) => {
                if snap.refresh_id < self.last_applied_mistakes_refresh_id {
                    return;
                }
                self.last_applied_mistakes_refresh_id = snap.refresh_id;
                self.mistakes.items = snap.mistakes;
                self.stats.unresolved_mistakes_by_error_type =
                    snap.unresolved_mistakes_by_error_type;
            }
            MistakeEvent::Saved {
                mistake_count,
                card_created,
            } => {
                let msg = if card_created {
                    format!("已保存 {mistake_count} 条错误记录并生成 speaking 卡片")
                } else {
                    format!("已保存 {mistake_count} 条错误记录到错误本")
                };
                self.messages.success(msg);
                if card_created {
                    self.refresh_cards_and_stats_with_mistakes();
                } else {
                    self.refresh_mistakes();
                }
            }
            MistakeEvent::Resolved(_) => {
                self.messages.success("已标记错误为已解决");
                self.refresh_mistakes();
            }
            MistakeEvent::Captured {
                mistake,
                listening_line_idx,
                listening_segment_id,
            } => {
                self.apply_mistake_captured(*mistake, listening_line_idx, listening_segment_id);
            }
            MistakeEvent::Updated { mistake, toast } => {
                self.apply_mistake_updated(*mistake, toast);
            }
            MistakeEvent::PersistenceFailed { kind, message } => {
                self.apply_mistake_write_failed(*kind, message);
            }
        }
    }
    pub fn save_speaking_issues_to_mistakes(&mut self) {
        let AsyncStatus::Ready(fb) = &self.practice.speaking_status else {
            self.messages.warning("暂无可保存的口语纠错结果");
            return;
        };
        let issues: Vec<_> = fb.issues.iter().take(3).cloned().collect();
        if issues.is_empty() {
            self.messages.info("本次表达没有需要保存的错误项");
            return;
        }
        let create_card = self.practice.speaking_create_card_with_mistakes;
        let selected_item_id = self.practice.speaking_selected_item_id;
        let target_text = self.practice.speaking_target_text.clone();
        let material_id = selected_item_id.and_then(|id| {
            self.lexicon
                .items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| i.source_material_id)
        });
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(usize, bool), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                for issue in &issues {
                    let (source, error_tag) =
                        crate::state_mistakes::classify_speaking_issue_source(&issue.error_type);
                    let mistake = crate::state_mistakes::new_mistake(
                        issue.original.clone(),
                        issue.corrected.clone(),
                        Some(issue.error_type.clone()),
                        source,
                        material_id,
                        Some(error_tag.to_owned()),
                        None,
                        None,
                        now_ms,
                    );
                    st.record_or_bump_mistake(&mistake)
                        .map_err(|e| e.to_string())?;
                }
                let mut card_created = false;
                if create_card {
                    let item_id = match selected_item_id {
                        Some(id) => id,
                        None => {
                            let text = if target_text.trim().is_empty() {
                                issues[0].corrected.clone()
                            } else {
                                target_text.clone()
                            };
                            if let Some(existing) = st
                                .find_item_by_text(ItemKind::SpeakingPrompt, &text)
                                .map_err(|e| e.to_string())?
                            {
                                existing.id
                            } else {
                                let item = Item {
                                    id: Uuid::new_v4(),
                                    kind: ItemKind::SpeakingPrompt,
                                    text,
                                    translation: None,
                                    note: None,
                                    source_material_id: material_id,
                                    source_segment_id: None,
                                    tags: Some("speaking".to_owned()),
                                    created_at: now_ms,
                                };
                                st.insert_item(&item).map_err(|e| e.to_string())?;
                                item.id
                            }
                        }
                    };
                    let summary = issues
                        .iter()
                        .map(|i| format!("{} → {}", i.original, i.corrected))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let card = Card {
                        id: Uuid::new_v4(),
                        item_id,
                        card_type: CardType::Speaking,
                        front: if target_text.trim().is_empty() {
                            issues[0].original.clone()
                        } else {
                            target_text
                        },
                        back: summary,
                        due: now_ms,
                        stability: 0.0,
                        difficulty: 0.0,
                        reps: 0,
                        lapses: 0,
                        last_review: None,
                        created_at: now_ms,
                    };
                    st.insert_card(&card).map_err(|e| e.to_string())?;
                    card_created = true;
                }
                Ok((issues.len(), card_created))
            })
            .await;

            match res {
                Ok(Ok((mistake_count, card_created))) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::Saved {
                        mistake_count,
                        card_created,
                    }));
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

    pub fn resolve_mistake(&mut self, mistake_id: Uuid) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.resolve_mistake(mistake_id).map_err(|e| e.to_string())
            })
            .await;

            match res {
                Ok(Ok(())) => {
                    let _ = tx.send(AppEvent::Mistakes(MistakeEvent::Resolved(mistake_id)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Global,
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
}
