use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use antd_rune::prelude::NoticeKind;
use english_core::{
    CurriculumUnit, ExamWordbookScopes, LexiconEntry, UserWordState, WordFamiliarity, Wordbook,
};
use english_storage::WordbookProgress;
use rune::TextEdit;

use crate::LatestRequestGuard;
use crate::events::{AppEvent, ErrorScope, ExamWordbookScopeAppliedPayload};
use crate::state::{AppState, now_utc_ms};

/// Domain-owned events for wordbooks, LingQ word familiarity states, unit vocab enrollment,
/// and exam wordbook scope switching.
#[derive(Debug, Clone)]
pub enum WordbookEvent {
    BatchLoaded {
        wordbook_id: String,
        progress: WordbookProgress,
        batch: Vec<LexiconEntry>,
        request_seq: u64,
    },
    WordStateUpdated(UserWordState),
    WordStateWriteFailed {
        lemma: String,
        write_ts: i64,
        previous: Option<UserWordState>,
        message: String,
    },
    WordAddedToReview {
        lemma: String,
        created_new: bool,
        word_state: UserWordState,
    },
    UnitKeyVocabEnrolled {
        unit_title: String,
        created_count: usize,
        existing_count: usize,
        word_states: Vec<UserWordState>,
    },
    ExamScopeApplied {
        req_seq: u64,
        slug: String,
        result: Result<ExamWordbookScopeAppliedPayload, String>,
    },
}

/// Domain-owned state for wordbooks, exam syllabus scopes, batch loading guards,
/// and LingQ user word familiarity states (`word_states` sole writer).
pub struct WordbookDomainState {
    pub wordbooks: Vec<Wordbook>,
    pub active_wordbook_progress: Option<WordbookProgress>,
    pub active_wordbook_batch: Vec<LexiconEntry>,
    pub word_states: HashMap<String, UserWordState>,
    pub word_state_filter: Option<WordFamiliarity>,
    pub word_state_search_edit: TextEdit,
    pub word_state_visible_limit: usize,
    pub exam_wordbook_scopes: ExamWordbookScopes,
    pub(crate) applied_exam_wordbook_scopes: ExamWordbookScopes,
    pub wordbook_scope_applying: bool,
    pub(crate) wordbook_scope_latest_seq: u64,
    pub(crate) wordbook_scope_applied_seq: u64,
    pub(crate) wordbook_scope_latest_seq_by_slug: Arc<Mutex<HashMap<String, u64>>>,
    pub(crate) wordbook_scope_worker_tx:
        Option<tokio::sync::mpsc::UnboundedSender<crate::state_wordbook::ExamWordbookScopeTask>>,
    pub batch_guard: LatestRequestGuard,
    pub latest_req_id: Option<String>,
    pub apply_watermark: u64,
    pub pending_known: HashSet<String>,
}

impl WordbookDomainState {
    pub fn new(initial_exam_scopes: ExamWordbookScopes) -> Self {
        Self {
            wordbooks: Vec::new(),
            active_wordbook_progress: None,
            active_wordbook_batch: Vec::new(),
            word_states: HashMap::new(),
            word_state_filter: None,
            word_state_search_edit: TextEdit::default(),
            word_state_visible_limit: 60,
            exam_wordbook_scopes: initial_exam_scopes.clone(),
            applied_exam_wordbook_scopes: initial_exam_scopes,
            wordbook_scope_applying: false,
            wordbook_scope_latest_seq: 0,
            wordbook_scope_applied_seq: 0,
            wordbook_scope_latest_seq_by_slug: Arc::new(Mutex::new(HashMap::new())),
            wordbook_scope_worker_tx: None,
            batch_guard: LatestRequestGuard::new(),
            latest_req_id: None,
            apply_watermark: 0,
            pending_known: HashSet::new(),
        }
    }

    /// Read-only view of all user word familiarity states owned by the wordbook domain.
    pub fn word_states(&self) -> &HashMap<String, UserWordState> {
        &self.word_states
    }

    /// Read-only lookup for a single normalized lemma's familiarity state.
    pub fn word_state(&self, lemma: &str) -> Option<&UserWordState> {
        self.word_states.get(lemma)
    }
}

impl AppState {
    /// Read-only accessor for user word familiarity states owned by `self.wordbook`.
    pub fn word_states(&self) -> &HashMap<String, UserWordState> {
        self.wordbook.word_states()
    }

    /// Read-only lookup for a single normalized lemma's familiarity state.
    pub fn word_state(&self, lemma: &str) -> Option<&UserWordState> {
        self.wordbook.word_state(lemma)
    }

    pub(crate) fn apply_wordbook_snapshot_slice(
        &mut self,
        wordbooks: Vec<Wordbook>,
        active_wordbook_progress: Option<WordbookProgress>,
        active_wordbook_batch: Vec<LexiconEntry>,
        word_states: HashMap<String, UserWordState>,
    ) {
        self.wordbook.wordbooks = wordbooks;
        self.wordbook.active_wordbook_progress = active_wordbook_progress;
        self.wordbook.active_wordbook_batch = active_wordbook_batch;
        self.wordbook.word_states = word_states;
    }

    pub(crate) fn handle_wordbook_event(&mut self, ev: WordbookEvent) {
        match ev {
            WordbookEvent::BatchLoaded {
                wordbook_id,
                progress,
                batch,
                request_seq,
            } => {
                if (self.wordbook.latest_req_id.is_none()
                    || self.wordbook.latest_req_id.as_deref() == Some(wordbook_id.as_str()))
                    && request_seq >= self.wordbook.apply_watermark
                {
                    self.wordbook.apply_watermark = request_seq;
                    let filtered = batch
                        .into_iter()
                        .filter(|e| !self.wordbook.pending_known.contains(&e.lemma))
                        .collect();
                    self.wordbook.active_wordbook_progress = Some(progress);
                    self.wordbook.active_wordbook_batch = filtered;
                    self.sync_wordbook_quiz_for_current();
                }
            }
            WordbookEvent::WordStateUpdated(state) => {
                let lemma_key = state.lemma.clone();
                let should_insert = self
                    .wordbook
                    .word_states
                    .get(&lemma_key)
                    .is_none_or(|cur| state.updated_at >= cur.updated_at);
                if should_insert {
                    self.wordbook.word_states.insert(lemma_key.clone(), state);
                    self.wordbook.pending_known.remove(&lemma_key);
                    if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                        let limit = self.profile.daily_new_words.max(1) as usize;
                        self.load_wordbook_batch(wb_id, limit);
                    }
                }
            }
            WordbookEvent::WordStateWriteFailed {
                lemma,
                write_ts,
                previous,
                message,
            } => {
                let superseded = self
                    .wordbook
                    .word_states
                    .get(&lemma)
                    .is_some_and(|cur| cur.updated_at > write_ts);
                if superseded {
                    self.logger.warn(&format!(
                        "忽略已过期的词态写库失败事件 (lemma={lemma}, write_ts={write_ts}): {message}"
                    ));
                    return;
                }
                match previous {
                    Some(ws) => {
                        self.wordbook.word_states.insert(lemma.clone(), ws);
                    }
                    None => {
                        self.wordbook.word_states.remove(&lemma);
                    }
                }
                self.wordbook.pending_known.remove(&lemma);
                self.logger
                    .error(&format!("词态写库失败已回滚 (lemma={lemma}): {message}"));
                self.messages.error(message);
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            WordbookEvent::WordAddedToReview {
                lemma,
                created_new,
                word_state,
            } => {
                let should_insert = self
                    .wordbook
                    .word_states
                    .get(&word_state.lemma)
                    .is_none_or(|cur| word_state.updated_at >= cur.updated_at);
                if should_insert {
                    self.wordbook
                        .word_states
                        .insert(word_state.lemma.clone(), word_state);
                }
                if created_new {
                    self.toast_keyed(
                        "word-review",
                        NoticeKind::Success,
                        format!("已将 \"{lemma}\" 加入 FSRS 复习队列"),
                    );
                } else {
                    self.toast_keyed(
                        "word-review",
                        NoticeKind::Info,
                        format!("\"{lemma}\" 已在复习队列中，未重复创建"),
                    );
                }
                self.refresh_cards_and_stats();
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            WordbookEvent::UnitKeyVocabEnrolled {
                unit_title,
                created_count,
                existing_count,
                word_states,
            } => {
                for ws in word_states {
                    let should_insert = self
                        .wordbook
                        .word_states
                        .get(&ws.lemma)
                        .is_none_or(|cur| ws.updated_at >= cur.updated_at);
                    if should_insert {
                        if let Some(ref mut gs) = self.curriculum.guided {
                            gs.vocab_marked.insert(ws.lemma.clone(), ws.state);
                        }
                        self.wordbook.word_states.insert(ws.lemma.clone(), ws);
                    }
                }
                if let Some(ref mut gs) = self.curriculum.guided {
                    gs.words_added_count += created_count;
                }
                let msg = if created_count > 0 && existing_count > 0 {
                    format!(
                        "「{unit_title}」已新增 {created_count} 张核心词组卡片（{existing_count} 张已在队列中）"
                    )
                } else if created_count > 0 {
                    format!("「{unit_title}」已将 {created_count} 个核心词组全部加入 FSRS 复习")
                } else {
                    format!("「{unit_title}」的 {existing_count} 个核心词组均已在复习队列中")
                };
                self.toast_keyed(
                    "unit-vocab-batch",
                    if created_count > 0 {
                        NoticeKind::Success
                    } else {
                        NoticeKind::Info
                    },
                    msg,
                );
                self.refresh_cards_and_stats();
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    let limit = self.profile.daily_new_words.max(1) as usize;
                    self.load_wordbook_batch(wb_id, limit);
                }
            }
            WordbookEvent::ExamScopeApplied {
                req_seq,
                slug,
                result,
            } => {
                self.apply_exam_wordbook_scope_applied(req_seq, slug, result);
            }
        }
    }

    // ─── Wordbooks & Lexicon / LingQ Word States ──────────────────────────

    pub fn select_wordbook(&mut self, wordbook_id: String) {
        self.profile.active_wordbook_id = Some(wordbook_id.clone());
        let now_ms = now_utc_ms();
        self.profile.updated_at = now_ms.max(self.profile.updated_at.saturating_add(1));
        let limit = self.profile.daily_new_words.max(1) as usize;
        let profile = self.profile.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.wordbook.batch_guard.begin();
        self.wordbook.latest_req_id = Some(wordbook_id.clone());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.upsert_learner_profile(&profile)
                    .map_err(|e| e.to_string())?;
                st.enroll_wordbook(&wordbook_id, profile.updated_at)
                    .map_err(|e| e.to_string())?;
                let progress = st
                    .wordbook_progress(&wordbook_id)
                    .map_err(|e| e.to_string())?;
                let batch = st
                    .wordbook_next_new_words(&wordbook_id, limit)
                    .map_err(|e| e.to_string())?;
                Ok((wordbook_id, progress, batch))
            })
            .await;

            match res {
                Ok(Ok((wordbook_id, progress, batch))) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::BatchLoaded {
                        wordbook_id,
                        progress,
                        batch,
                        request_seq: req_seq,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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

    pub fn load_wordbook_batch(&mut self, wordbook_id: String, limit: usize) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.wordbook.batch_guard.begin();
        self.wordbook.latest_req_id = Some(wordbook_id.clone());

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let progress = st
                    .wordbook_progress(&wordbook_id)
                    .map_err(|e| e.to_string())?;
                let batch = st
                    .wordbook_next_new_words(&wordbook_id, limit.max(1))
                    .map_err(|e| e.to_string())?;
                Ok((wordbook_id, progress, batch))
            })
            .await;
            match res {
                Ok(Ok((wordbook_id, progress, batch))) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::BatchLoaded {
                        wordbook_id,
                        progress,
                        batch,
                        request_seq: req_seq,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message: format!("词书批次加载失败：{message}"),
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message: format!("词书批次加载后台异常：{e}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    fn apply_optimistic_word_familiarity(
        &mut self,
        clean: &str,
        surface_sample: &Option<String>,
        familiarity: WordFamiliarity,
        inc_lookup: bool,
        now_ms: i64,
    ) -> i64 {
        let monotonic_ts = self
            .wordbook
            .word_states
            .get(clean)
            .map(|s| now_ms.max(s.updated_at.saturating_add(1)))
            .unwrap_or(now_ms);
        let next_optimistic = UserWordState {
            lemma: clean.to_owned(),
            surface_sample: surface_sample.clone(),
            state: familiarity,
            seen_count: self
                .wordbook
                .word_states
                .get(clean)
                .map(|s| s.seen_count + 1)
                .unwrap_or(1),
            lookup_count: self
                .wordbook
                .word_states
                .get(clean)
                .map(|s| s.lookup_count + i32::from(inc_lookup))
                .unwrap_or(i32::from(inc_lookup)),
            updated_at: monotonic_ts,
        };
        self.wordbook
            .word_states
            .insert(clean.to_owned(), next_optimistic.clone());
        if let Some(ref mut lp) = self.lexicon.reader_lookup_popover
            && lp
                .entry
                .as_ref()
                .map(|e| e.lemma == clean)
                .unwrap_or_else(|| lp.surface.eq_ignore_ascii_case(clean))
        {
            lp.state = Some(next_optimistic.clone());
        }
        if let Some(ref mut qd) = self.lexicon.quick_dict.result
            && qd
                .entry
                .as_ref()
                .map(|e| e.lemma == clean)
                .unwrap_or_else(|| qd.query.eq_ignore_ascii_case(clean))
        {
            qd.word_state = Some(next_optimistic.clone());
        }
        if let Some(ref mut gs) = self.curriculum.guided {
            gs.vocab_marked.insert(clean.to_owned(), familiarity);
            if let Some(ref mut lp) = gs.lookup_popover
                && lp
                    .entry
                    .as_ref()
                    .map(|e| e.lemma == clean)
                    .unwrap_or_else(|| lp.surface.eq_ignore_ascii_case(clean))
            {
                lp.state = Some(next_optimistic);
            }
        }
        // Remove word from active wordbook batch when handled and prevent in-flight batch reloads
        // from resurrecting a word just marked Known before the DB commit lands.
        if familiarity != WordFamiliarity::New {
            self.wordbook
                .active_wordbook_batch
                .retain(|e| e.lemma != clean);
            if familiarity == WordFamiliarity::Known {
                self.wordbook.pending_known.insert(clean.to_owned());
            } else {
                self.wordbook.pending_known.remove(clean);
            }
        } else {
            self.wordbook.pending_known.remove(clean);
        }
        monotonic_ts
    }

    pub fn mark_word_familiarity(
        &mut self,
        lemma: String,
        surface_sample: Option<String>,
        familiarity: WordFamiliarity,
        inc_lookup: bool,
    ) {
        let clean = lemma.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return;
        }
        let now_ms = now_utc_ms();
        let previous_ws: Option<UserWordState> = self.wordbook.word_states.get(&clean).cloned();
        let write_ts = self.apply_optimistic_word_familiarity(
            &clean,
            &surface_sample,
            familiarity,
            inc_lookup,
            now_ms,
        );

        let fail_lemma = clean.clone();
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<UserWordState, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                persist_word_familiarity_monotonic(
                    &st,
                    &clean,
                    surface_sample.as_deref(),
                    familiarity,
                    true,
                    inc_lookup,
                    write_ts,
                )
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(saved)) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::WordStateUpdated(saved)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::WordStateWriteFailed {
                        lemma: fail_lemma,
                        write_ts,
                        previous: previous_ws,
                        message: format!("词态保存失败：{message}"),
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::WordStateWriteFailed {
                        lemma: fail_lemma,
                        write_ts,
                        previous: previous_ws,
                        message: format!("词态保存失败（后台任务异常）：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn add_word_to_review(
        &mut self,
        lemma: String,
        meaning: String,
        example: Option<String>,
        tags: Option<String>,
    ) {
        let clean = lemma.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return;
        }
        let now_ms = now_utc_ms();
        let surface_sample = Some(clean.clone());
        let write_ts = self.apply_optimistic_word_familiarity(
            &clean,
            &surface_sample,
            WordFamiliarity::Learning,
            true,
            now_ms,
        );
        if let Some(ref mut gs) = self.curriculum.guided {
            gs.words_added_count += 1;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(String, bool, UserWordState), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        let saved_state = persist_word_familiarity_monotonic(
                            st,
                            &clean,
                            surface_sample.as_deref(),
                            WordFamiliarity::Learning,
                            true,
                            true,
                            write_ts,
                        )?;
                        let (resolved_meaning, resolved_example) =
                            if meaning.trim().is_empty() || meaning.trim() == "待补充释义" {
                                let entry = st.lookup_lexicon(&clean).ok().flatten();
                                let m = entry
                                    .as_ref()
                                    .and_then(|e| {
                                        let zh = e.zh_meaning.trim();
                                        if !zh.is_empty() {
                                            Some(zh.to_owned())
                                        } else {
                                            e.en_brief
                                                .as_deref()
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                                .map(ToOwned::to_owned)
                                        }
                                    })
                                    .unwrap_or_else(|| "待补充释义".to_owned());
                                let ex = example.or_else(|| entry.and_then(|e| e.example_en));
                                (m, ex)
                            } else {
                                (meaning.trim().to_owned(), example)
                            };
                        let (_item, _card, created) = st.ensure_word_card(
                            &clean,
                            &resolved_meaning,
                            resolved_example.as_deref(),
                            tags.as_deref(),
                            write_ts,
                        )?;
                        Ok((clean, created, saved_state))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;
            match res {
                Ok(Ok((lemma, created_new, word_state))) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::WordAddedToReview {
                        lemma,
                        created_new,
                        word_state,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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

    pub fn add_unit_key_vocab_to_review(&mut self, unit: &CurriculumUnit) {
        let key_vocab = unit.payload.key_vocab.clone();
        if key_vocab.is_empty() {
            self.messages.info("本课暂无核心表达");
            return;
        }
        let unit_title = unit.title.clone();
        let now_ms = now_utc_ms();
        let mut seen_optimistic = HashSet::new();
        let mut write_ts_by_lemma: HashMap<String, i64> = HashMap::new();
        for kv in &key_vocab {
            let clean = kv.lemma.trim().to_ascii_lowercase();
            if clean.is_empty() || !seen_optimistic.insert(clean.clone()) {
                continue;
            }
            let ts = self.apply_optimistic_word_familiarity(
                &clean,
                &Some(kv.phrase.clone()),
                WordFamiliarity::Learning,
                true,
                now_ms,
            );
            write_ts_by_lemma.insert(clean, ts);
        }

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(usize, usize, Vec<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    st.with_transaction(|st| {
                        let mut seen = HashSet::new();
                        let mut created_count = 0usize;
                        let mut existing_count = 0usize;
                        let mut word_states = Vec::new();
                        for kv in &key_vocab {
                            let clean = kv.lemma.trim().to_ascii_lowercase();
                            if clean.is_empty() || !seen.insert(clean.clone()) {
                                continue;
                            }
                            let ts = write_ts_by_lemma.get(&clean).copied().unwrap_or(now_ms);
                            let saved_state = persist_word_familiarity_monotonic(
                                st,
                                &clean,
                                Some(&kv.phrase),
                                WordFamiliarity::Learning,
                                true,
                                true,
                                ts,
                            )?;
                            let resolved_meaning = if kv.meaning.trim().is_empty() {
                                st.lookup_lexicon(&clean)
                                    .ok()
                                    .flatten()
                                    .map(|e| e.zh_meaning)
                                    .filter(|m| !m.trim().is_empty())
                                    .unwrap_or_else(|| "待补充释义".to_owned())
                            } else {
                                kv.meaning.trim().to_owned()
                            };
                            let (_item, _card, created) = st.ensure_word_card(
                                &clean,
                                &resolved_meaning,
                                kv.note.as_deref(),
                                Some("unit"),
                                ts,
                            )?;
                            if created {
                                created_count += 1;
                            } else {
                                existing_count += 1;
                            }
                            word_states.push(saved_state);
                        }
                        Ok((created_count, existing_count, word_states))
                    })
                    .map_err(|e| e.to_string())
                },
            )
            .await;

            match res {
                Ok(Ok((created_count, existing_count, word_states))) => {
                    let _ = tx.send(AppEvent::Wordbook(WordbookEvent::UnitKeyVocabEnrolled {
                        unit_title,
                        created_count,
                        existing_count,
                        word_states,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Wordbook,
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

fn persist_word_familiarity_monotonic(
    st: &english_storage::Storage,
    lemma: &str,
    surface_sample: Option<&str>,
    familiarity: WordFamiliarity,
    inc_seen: bool,
    inc_lookup: bool,
    write_ts: i64,
) -> english_storage::Result<UserWordState> {
    st.with_transaction(|st| {
        if let Some(cur) = st.get_word_state(lemma)?
            && cur.updated_at > write_ts
        {
            return Ok(cur);
        }
        st.set_word_familiarity(
            lemma,
            surface_sample,
            familiarity,
            inc_seen,
            inc_lookup,
            write_ts,
        )
    })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use antd_rune::prelude::DesktopHost;
    use english_ai::AiConfig;
    use english_core::{UserWordState, WordFamiliarity};

    use super::{WordbookEvent, persist_word_familiarity_monotonic};
    use crate::events::AppEvent;
    use crate::paths::AppPaths;
    use crate::state::AppState;

    #[test]
    fn rapid_word_familiarity_toggle_enforces_monotonic_updated_at_and_ignores_stale_ack() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let mut state = AppState::new_with_paths(paths, AiConfig::default(), host);
        state.profile.active_wordbook_id = Some("wb-cet4".to_owned());

        state.mark_word_familiarity(
            "resilient".to_owned(),
            Some("resilient".to_owned()),
            WordFamiliarity::Learning,
            true,
        );
        let ts1 = state.word_state("resilient").unwrap().updated_at;

        state.mark_word_familiarity(
            "resilient".to_owned(),
            Some("resilient".to_owned()),
            WordFamiliarity::Known,
            false,
        );
        let ts2 = state.word_state("resilient").unwrap().updated_at;
        assert!(
            ts2 > ts1,
            "rapid familiarity toggles must advance updated_at monotonically"
        );
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Known
        );
        assert!(
            state.wordbook.pending_known.contains("resilient"),
            "marking Known must place lemma in pending_known"
        );
        let batch_seq_before = state.wordbook.batch_guard.current();

        // 1. Stale WordStateUpdated from the first write must NOT overwrite Known,
        //    must NOT remove from pending_known, and must NOT trigger a premature batch reload.
        state.handle_wordbook_event(WordbookEvent::WordStateUpdated(UserWordState {
            lemma: "resilient".to_owned(),
            surface_sample: Some("resilient".to_owned()),
            state: WordFamiliarity::Learning,
            seen_count: 1,
            lookup_count: 1,
            updated_at: ts1,
        }));
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Known
        );
        assert_eq!(state.word_state("resilient").unwrap().updated_at, ts2);
        assert!(
            state.wordbook.pending_known.contains("resilient"),
            "stale WordStateUpdated must not clear pending_known"
        );
        assert_eq!(
            state.wordbook.batch_guard.current(),
            batch_seq_before,
            "stale WordStateUpdated must not trigger load_wordbook_batch"
        );

        // 2. Stale WordStateWriteFailed from the first write must NOT roll back the newer Known
        //    state or clear pending_known.
        state.handle_wordbook_event(WordbookEvent::WordStateWriteFailed {
            lemma: "resilient".to_owned(),
            write_ts: ts1,
            previous: None,
            message: "stale disk error".to_owned(),
        });
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Known
        );
        assert_eq!(state.word_state("resilient").unwrap().updated_at, ts2);
        assert!(state.wordbook.pending_known.contains("resilient"));

        // 3. Stale UnitKeyVocabEnrolled must NOT revert guided vocab_marked or word_states.
        let test_unit = english_core::CurriculumUnit {
            id: "unit-stale-vocab-guard".to_owned(),
            slug: "unit-stale-vocab-guard".to_owned(),
            title: "Stale Guard Unit".to_owned(),
            cefr: english_core::CefrLevel::B1,
            goal_tag: "general".to_owned(),
            ord: 1,
            est_minutes: 10,
            origin: english_core::UnitOrigin::Builtin,
            summary: "test".to_owned(),
            payload: english_core::UnitPayload {
                lines: Vec::new(),
                key_vocab: Vec::new(),
                exercises: Vec::new(),
                speaking_prompts: Vec::new(),
            },
            created_at: 1_000,
        };
        state.curriculum.curriculum_units.push(test_unit.clone());
        state.start_guided_session(&test_unit.id);
        state
            .curriculum
            .guided
            .as_mut()
            .unwrap()
            .vocab_marked
            .insert("resilient".to_owned(), WordFamiliarity::Known);
        state.handle_wordbook_event(WordbookEvent::UnitKeyVocabEnrolled {
            unit_title: test_unit.title,
            created_count: 1,
            existing_count: 0,
            word_states: vec![UserWordState {
                lemma: "resilient".to_owned(),
                surface_sample: Some("resilient".to_owned()),
                state: WordFamiliarity::Learning,
                seen_count: 1,
                lookup_count: 1,
                updated_at: ts1,
            }],
        });
        assert_eq!(
            state
                .curriculum
                .guided
                .as_ref()
                .unwrap()
                .vocab_marked
                .get("resilient"),
            Some(&WordFamiliarity::Known),
            "stale UnitKeyVocabEnrolled must not revert gs.vocab_marked"
        );
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Known
        );

        // 4. Current WordStateWriteFailed (matching ts2) DOES roll back and clear pending_known.
        state.handle_wordbook_event(WordbookEvent::WordStateWriteFailed {
            lemma: "resilient".to_owned(),
            write_ts: ts2,
            previous: Some(UserWordState {
                lemma: "resilient".to_owned(),
                surface_sample: Some("resilient".to_owned()),
                state: WordFamiliarity::Learning,
                seen_count: 1,
                lookup_count: 1,
                updated_at: ts1,
            }),
            message: "current write failed".to_owned(),
        });
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Learning
        );
        assert!(!state.wordbook.pending_known.contains("resilient"));

        // 5. Newer event arriving through AppEvent::Wordbook advances cleanly.
        state
            .event_tx
            .send(AppEvent::Wordbook(WordbookEvent::WordStateUpdated(
                UserWordState {
                    lemma: "resilient".to_owned(),
                    surface_sample: Some("resilient".to_owned()),
                    state: WordFamiliarity::Ignored,
                    seen_count: 3,
                    lookup_count: 1,
                    updated_at: ts2 + 10,
                },
            )))
            .unwrap();
        state.drain_events();
        assert_eq!(
            state.word_state("resilient").unwrap().state,
            WordFamiliarity::Ignored
        );
    }

    #[test]
    fn out_of_order_sqlite_word_familiarity_write_never_overwrites_newer_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::from_root(dir.path().to_path_buf());
        let host: Rc<dyn DesktopHost> = Rc::new(antd_rune::NoopHost);
        let state = AppState::new_with_paths(paths, AiConfig::default(), host);

        let ts1 = 1_700_000_000_000_i64;
        let ts2 = ts1 + 1;

        // Simulate out-of-order spawn_blocking execution: click #2 (Known @ ts2) acquires
        // storage.lock() BEFORE click #1 (Learning @ ts1).
        let storage_for_second = state.storage.clone();
        let storage_for_first = state.storage.clone();
        let (saved_second, saved_first) = state.runtime.block_on(async move {
            let second = tokio::task::spawn_blocking(move || {
                let st = storage_for_second.lock().unwrap();
                persist_word_familiarity_monotonic(
                    &st,
                    "ephemeral",
                    Some("ephemeral"),
                    WordFamiliarity::Known,
                    true,
                    false,
                    ts2,
                )
                .unwrap()
            })
            .await
            .unwrap();

            let first = tokio::task::spawn_blocking(move || {
                let st = storage_for_first.lock().unwrap();
                persist_word_familiarity_monotonic(
                    &st,
                    "ephemeral",
                    Some("ephemeral"),
                    WordFamiliarity::Learning,
                    true,
                    true,
                    ts1,
                )
                .unwrap()
            })
            .await
            .unwrap();

            (second, first)
        });

        assert_eq!(saved_second.state, WordFamiliarity::Known);
        assert_eq!(saved_second.updated_at, ts2);
        assert_eq!(
            saved_first.state,
            WordFamiliarity::Known,
            "stale out-of-order write must return existing newer state without overwriting"
        );
        assert_eq!(
            saved_first.updated_at, ts2,
            "stale out-of-order write must not bump updated_at past ts2"
        );

        let db_row = state
            .storage
            .lock()
            .unwrap()
            .get_word_state("ephemeral")
            .unwrap()
            .unwrap();
        assert_eq!(db_row.state, WordFamiliarity::Known);
        assert_eq!(db_row.updated_at, ts2);
    }
}
