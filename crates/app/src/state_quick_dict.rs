use std::sync::Arc;
use std::time::Duration;

use english_core::{
    CmuPronunciationInfo, DetectedPhrase, IntonationGuide, LexiconEntry, ShadowingSourceKind,
    UnitKeyExpression, UserWordState, build_intonation_guide, lookup_cmu_pronunciation,
    search_phrases,
};
use english_storage::seeds;
use rune::{TextEdit, Tx};

use crate::events::AppEvent;
use crate::lexicon::LexiconEvent;
use crate::state::{AppState, now_utc_ms};

pub const QUICK_DICT_DEBOUNCE_MS: i64 = 220;
const MAX_RECENT_QUERIES: usize = 8;

#[derive(Debug, Clone)]
pub struct QuickDictResult {
    pub query: String,
    pub entry: Option<LexiconEntry>,
    pub matched_via_lemma: Option<String>,
    pub word_state: Option<UserWordState>,
    pub cmu: Option<CmuPronunciationInfo>,
    pub intonation_guide: Option<IntonationGuide>,
    pub phrases: Vec<DetectedPhrase>,
}

#[derive(Debug, Clone, Default)]
pub struct QuickDictState {
    pub open: bool,
    pub query_edit: TextEdit,
    pub pending_query: Option<String>,
    pub debounce_due_ms: Option<i64>,
    pub request_seq: u64,
    pub loading: bool,
    pub result: Option<QuickDictResult>,
    pub recent_queries: Vec<String>,
}

impl AppState {
    pub fn open_quick_dict(&mut self, tx: Option<&mut Tx>) {
        self.lexicon.quick_dict.open = true;
        if let Some(t) = tx {
            t.focus_when_shown("quick-dict-input", false);
        }
    }

    pub fn close_quick_dict(&mut self, tx: Option<&mut Tx>) {
        self.lexicon.quick_dict.open = false;
        self.lexicon.quick_dict.pending_query = None;
        self.lexicon.quick_dict.debounce_due_ms = None;
        self.lexicon.quick_dict.loading = false;
        self.lexicon.quick_dict.request_seq = self.lexicon.quick_dict.request_seq.wrapping_add(1);
        if let Some(t) = tx {
            t.blur();
        }
    }

    pub fn toggle_quick_dict(&mut self, tx: &mut Tx) {
        if self.lexicon.quick_dict.open {
            self.close_quick_dict(Some(tx));
        } else {
            self.open_quick_dict(Some(tx));
        }
    }

    pub fn clear_quick_dict(&mut self) {
        self.lexicon.quick_dict.query_edit = TextEdit::default();
        self.lexicon.quick_dict.pending_query = None;
        self.lexicon.quick_dict.debounce_due_ms = None;
        self.lexicon.quick_dict.loading = false;
        self.lexicon.quick_dict.result = None;
        self.lexicon.quick_dict.request_seq = self.lexicon.quick_dict.request_seq.wrapping_add(1);
    }

    pub fn on_quick_dict_query_changed(&mut self, tx: &mut Tx) {
        let trimmed = self.lexicon.quick_dict.query_edit.text.trim().to_owned();
        if trimmed.is_empty() {
            self.lexicon.quick_dict.pending_query = None;
            self.lexicon.quick_dict.debounce_due_ms = None;
            self.lexicon.quick_dict.loading = false;
            self.lexicon.quick_dict.result = None;
            self.lexicon.quick_dict.request_seq =
                self.lexicon.quick_dict.request_seq.wrapping_add(1);
            return;
        }
        self.lexicon.quick_dict.pending_query = Some(trimmed);
        self.lexicon.quick_dict.debounce_due_ms = Some(now_utc_ms() + QUICK_DICT_DEBOUNCE_MS);
        tx.wake_after(Duration::from_millis((QUICK_DICT_DEBOUNCE_MS as u64) + 20));
    }

    /// Fires a debounced quick-dictionary lookup when `now_ms` passes the deadline.
    pub fn tick_quick_dict_debounce(&mut self, now_ms: i64, tx: &mut Tx) -> bool {
        if !self.lexicon.quick_dict.open {
            return false;
        }
        let Some(due_ms) = self.lexicon.quick_dict.debounce_due_ms else {
            return false;
        };
        if now_ms >= due_ms {
            self.lexicon.quick_dict.debounce_due_ms = None;
            if let Some(query) = self.lexicon.quick_dict.pending_query.take() {
                self.run_quick_dict_lookup(query);
                return true;
            }
            return false;
        }
        let remain = (due_ms - now_ms).max(15) as u64;
        tx.wake_after(Duration::from_millis(remain));
        false
    }

    pub fn submit_quick_dict_lookup(&mut self) {
        self.lexicon.quick_dict.pending_query = None;
        self.lexicon.quick_dict.debounce_due_ms = None;
        let query = self.lexicon.quick_dict.query_edit.text.clone();
        self.run_quick_dict_lookup(query);
    }

    pub fn quick_dict_search_term(&mut self, term: &str) {
        self.lexicon.quick_dict.query_edit = TextEdit::new(term);
        self.lexicon.quick_dict.pending_query = None;
        self.lexicon.quick_dict.debounce_due_ms = None;
        self.run_quick_dict_lookup(term.to_owned());
    }

    pub fn run_quick_dict_lookup(&mut self, raw_query: String) {
        let cleaned = raw_query.trim().to_owned();
        if cleaned.is_empty() {
            self.lexicon.quick_dict.loading = false;
            self.lexicon.quick_dict.result = None;
            self.lexicon.quick_dict.request_seq =
                self.lexicon.quick_dict.request_seq.wrapping_add(1);
            return;
        }

        self.lexicon.quick_dict.request_seq = self.lexicon.quick_dict.request_seq.wrapping_add(1);
        let request_seq = self.lexicon.quick_dict.request_seq;
        self.lexicon.quick_dict.loading = true;

        // Prioritize active/recommended unit expressions first when collecting collocations.
        let mut unit_exprs: Vec<UnitKeyExpression> = Vec::new();
        let active_unit_id = self
            .curriculum
            .guided
            .as_ref()
            .map(|g| g.unit.id.as_str())
            .or(self.practice.graded_reader_unit_id.as_deref())
            .or_else(|| self.recommended_unit().map(|u| u.id.as_str()));
        if let Some(aid) = active_unit_id
            && let Some(u) = self
                .curriculum
                .curriculum_units
                .iter()
                .find(|u| u.id == aid)
        {
            unit_exprs.extend(u.payload.key_vocab.iter().cloned());
        }
        for u in &self.curriculum.curriculum_units {
            if Some(u.id.as_str()) == active_unit_id {
                continue;
            }
            unit_exprs.extend(u.payload.key_vocab.iter().cloned());
        }

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<QuickDictResult, String> {
                let (entry, word_state) = {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let entry = st.lookup_lexicon(&cleaned).map_err(|e| e.to_string())?;
                    let state_key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| cleaned.to_ascii_lowercase());
                    let state = st.get_word_state(&state_key).map_err(|e| e.to_string())?;
                    (entry, state)
                };

                let matched_via_lemma = entry.as_ref().and_then(|e| {
                    (!e.lemma.eq_ignore_ascii_case(&cleaned)).then(|| e.lemma.clone())
                });
                let phrases = search_phrases(&cleaned, &unit_exprs, 5);
                let cmu_map = seeds::cmudict_map();
                let cmu = lookup_cmu_pronunciation(
                    &cleaned,
                    entry.as_ref().map(|e| e.lemma.as_str()),
                    cmu_map,
                );
                let intonation_guide = cleaned
                    .contains(' ')
                    .then(|| build_intonation_guide(&cleaned, cmu_map));

                Ok(QuickDictResult {
                    query: cleaned,
                    entry,
                    matched_via_lemma,
                    word_state,
                    cmu,
                    intonation_guide,
                    phrases,
                })
            })
            .await;

            match res {
                Ok(Ok(result)) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::QuickDictReady {
                        request_seq,
                        result: Box::new(result),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::QuickDictFailed {
                        request_seq,
                        message,
                    }));
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::QuickDictFailed {
                        request_seq,
                        message: format!("查词后台任务异常终止：{join_err}"),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn apply_quick_dict_failed(&mut self, request_seq: u64, message: String) {
        if request_seq != self.lexicon.quick_dict.request_seq {
            return;
        }
        self.lexicon.quick_dict.loading = false;
        self.logger
            .error(&format!("Quick dictionary lookup failed: {message}"));
        self.messages.error(format!("快速查词失败：{message}"));
    }

    pub fn apply_quick_dict_ready(&mut self, request_seq: u64, result: QuickDictResult) {
        if request_seq != self.lexicon.quick_dict.request_seq {
            return;
        }
        self.lexicon.quick_dict.loading = false;
        let query_lower = result.query.trim().to_ascii_lowercase();
        if !query_lower.is_empty() {
            let resolved_key = result
                .entry
                .as_ref()
                .map(|e| e.lemma.clone())
                .unwrap_or_else(|| query_lower.clone());
            self.lexicon
                .resolved_lemmas
                .insert(query_lower.clone(), resolved_key);
            self.lexicon
                .quick_dict
                .recent_queries
                .retain(|q| !q.eq_ignore_ascii_case(&result.query));
            self.lexicon
                .quick_dict
                .recent_queries
                .insert(0, result.query.clone());
            self.lexicon
                .quick_dict
                .recent_queries
                .truncate(MAX_RECENT_QUERIES);
        }
        self.lexicon.quick_dict.result = Some(result);
    }

    pub fn quick_dict_send_to_shadowing(&mut self, text: String, translation: Option<String>) {
        self.close_quick_dict(None);
        self.open_shadowing_with_target(ShadowingSourceKind::Custom, text, translation, None, None);
    }
}
