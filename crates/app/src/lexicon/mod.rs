use std::collections::HashMap;
use std::sync::Arc;

use english_ai::{SentenceAnalysis, WordExplanation};
use english_core::{
    Card, CardType, Item, ItemKind, LexiconEntry, PlacementQuestion, UserWordState,
    WordFamiliarity, infer_card_type,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AppEvent, AsyncStatus, ErrorScope};
use crate::state::{AppState, NavRoute, PracticeTab, now_utc_ms};
pub use crate::state_quick_dict::{QuickDictResult, QuickDictState};

#[derive(Debug, Clone)]
pub struct WordLookupState {
    pub surface: String,
    pub context: String,
    pub line_idx: usize,
    pub tok_idx: usize,
    pub entry: Option<LexiconEntry>,
    pub state: Option<UserWordState>,
}

#[derive(Debug, Clone)]
pub enum AiExplainResult {
    Word {
        word: String,
        context: String,
        data: WordExplanation,
    },
    Sentence {
        sentence: String,
        data: SentenceAnalysis,
    },
}

#[derive(Debug, Clone)]
pub struct PendingAiRetry {
    pub is_word: bool,
    pub text: String,
    pub context: String,
}

#[derive(Debug)]
pub struct LexiconDomainState {
    // Authoritative word/sentence & card snapshot cache (written only by lexicon / snapshot fan-out)
    pub items: Vec<Item>,
    pub cards: Vec<Card>,
    pub card_counts_by_item: HashMap<Uuid, usize>,

    // Vocabulary library filter & inline editor state
    pub vocab_kind_filter: Option<ItemKind>,
    pub vocab_tag_edit: TextEdit,
    pub selected_vocab_item_id: Option<Uuid>,
    pub vocab_translation_edit: TextEdit,
    pub vocab_note_edit: TextEdit,
    pub vocab_manual_card_type: CardType,

    // AI explanation & editable card draft (edit-before-save; never auto-writes)
    pub ai_status: AsyncStatus<AiExplainResult>,
    pub pending_ai_retry: Option<PendingAiRetry>,
    pub ai_draft_open: bool,
    pub ai_draft_guard: crate::LatestRequestGuard,
    pub draft_front_edit: TextEdit,
    pub draft_back_edit: TextEdit,
    pub draft_translation_edit: TextEdit,
    pub draft_note_edit: TextEdit,
    pub draft_card_type: CardType,
    pub draft_source_material_id: Option<Uuid>,

    // Quick dictionary & click-to-lookup state
    pub quick_dict: QuickDictState,
    pub reader_lookup_popover: Option<WordLookupState>,
    pub lookup_return_to: Option<(String, String)>,
    pub resolved_lemmas: HashMap<String, String>,
    pub lexicon_count: usize,
    pub lexicon_lookup_guard: crate::LatestRequestGuard,

    // Bundled read-only seeds
    pub builtin_lexicon: Vec<LexiconEntry>,
    pub placement_bank: Vec<PlacementQuestion>,
}

impl Default for LexiconDomainState {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl LexiconDomainState {
    pub fn new(builtin_lexicon: Vec<LexiconEntry>, placement_bank: Vec<PlacementQuestion>) -> Self {
        Self {
            items: Vec::new(),
            cards: Vec::new(),
            card_counts_by_item: HashMap::new(),
            vocab_kind_filter: None,
            vocab_tag_edit: TextEdit::default(),
            selected_vocab_item_id: None,
            vocab_translation_edit: TextEdit::default(),
            vocab_note_edit: TextEdit::default(),
            vocab_manual_card_type: CardType::Word,
            ai_status: AsyncStatus::Idle,
            pending_ai_retry: None,
            ai_draft_open: false,
            ai_draft_guard: crate::LatestRequestGuard::new(),
            draft_front_edit: TextEdit::default(),
            draft_back_edit: TextEdit::default(),
            draft_translation_edit: TextEdit::default(),
            draft_note_edit: TextEdit::default(),
            draft_card_type: CardType::Word,
            draft_source_material_id: None,
            quick_dict: QuickDictState::default(),
            reader_lookup_popover: None,
            lookup_return_to: None,
            resolved_lemmas: HashMap::new(),
            lexicon_count: 0,
            lexicon_lookup_guard: crate::LatestRequestGuard::new(),
            builtin_lexicon,
            placement_bank,
        }
    }
}

#[derive(Debug, Clone)]
pub enum LexiconEvent {
    ItemSaved {
        item: Box<Item>,
        message: String,
    },
    CardSaved {
        item: Box<Item>,
        card: Box<Card>,
    },
    VocabUpdated {
        item_id: Uuid,
        translation: Option<String>,
        note: Option<String>,
    },
    LexiconLookupReady {
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
        entry: Option<Box<LexiconEntry>>,
        state: Option<UserWordState>,
        request_seq: u64,
    },
    QuickDictReady {
        request_seq: u64,
        result: Box<QuickDictResult>,
    },
    QuickDictFailed {
        request_seq: u64,
        message: String,
    },
    AiWordExplained {
        word: String,
        context: String,
        result: Box<WordExplanation>,
        request_seq: u64,
    },
    AiSentenceSplit {
        sentence: String,
        result: Box<SentenceAnalysis>,
        request_seq: u64,
    },
    AiDraftRequestFailed {
        request_seq: u64,
        message: String,
        retryable: bool,
    },
}

impl AppState {
    pub fn items(&self) -> &[Item] {
        &self.lexicon.items
    }

    pub fn cards(&self) -> &[Card] {
        &self.lexicon.cards
    }

    pub fn card_counts_by_item(&self) -> &HashMap<Uuid, usize> {
        &self.lexicon.card_counts_by_item
    }

    pub(crate) fn apply_lexicon_snapshot_slice(
        &mut self,
        items: Vec<Item>,
        cards: Vec<Card>,
        card_counts_by_item: HashMap<Uuid, usize>,
        lexicon_count: usize,
    ) {
        self.lexicon.items = items;
        self.lexicon.cards = cards;
        self.lexicon.card_counts_by_item = card_counts_by_item;
        self.lexicon.lexicon_count = lexicon_count;
    }

    pub(crate) fn apply_lexicon_cards_snapshot_slice(
        &mut self,
        items: Vec<Item>,
        cards: Vec<Card>,
        card_counts_by_item: HashMap<Uuid, usize>,
    ) {
        self.lexicon.items = items;
        self.lexicon.cards = cards;
        self.lexicon.card_counts_by_item = card_counts_by_item;
    }

    pub(crate) fn handle_lexicon_event(&mut self, event: LexiconEvent) {
        match event {
            LexiconEvent::AiWordExplained {
                word,
                context,
                result,
                request_seq,
            } => {
                if !self.lexicon.ai_draft_guard.is_current(request_seq) {
                    return;
                }
                let result = *result;
                let meanings = result.meanings.join("；");
                let note = format!(
                    "{}{}",
                    result
                        .phonetic
                        .as_deref()
                        .map(|p| format!("{p}\n"))
                        .unwrap_or_default(),
                    if result.collocations.is_empty() {
                        String::new()
                    } else {
                        format!("搭配：{}", result.collocations.join(", "))
                    }
                );
                self.lexicon.draft_front_edit = TextEdit::new(&word);
                self.lexicon.draft_back_edit = TextEdit::new(&meanings);
                self.lexicon.draft_translation_edit = TextEdit::new(&meanings);
                self.lexicon.draft_note_edit = TextEdit::new(note.trim());
                self.lexicon.draft_card_type = CardType::Word;
                self.lexicon.ai_status = AsyncStatus::Ready(AiExplainResult::Word {
                    word,
                    context,
                    data: result,
                });
                self.lexicon.ai_draft_open = true;
            }
            LexiconEvent::AiSentenceSplit {
                sentence,
                result,
                request_seq,
            } => {
                if !self.lexicon.ai_draft_guard.is_current(request_seq) {
                    return;
                }
                let result = *result;
                let trans = result.translation.clone();
                let clause_summary = result
                    .clauses
                    .iter()
                    .map(|c| format!("[{}] {}", c.role, c.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.lexicon.draft_front_edit = TextEdit::new(&trans);
                self.lexicon.draft_back_edit = TextEdit::new(&sentence);
                self.lexicon.draft_translation_edit = TextEdit::new(&trans);
                self.lexicon.draft_note_edit = TextEdit::new(&clause_summary);
                self.lexicon.draft_card_type = CardType::Sentence;
                self.lexicon.ai_status = AsyncStatus::Ready(AiExplainResult::Sentence {
                    sentence,
                    data: result,
                });
                self.lexicon.ai_draft_open = true;
            }
            LexiconEvent::AiDraftRequestFailed {
                request_seq,
                message,
                retryable,
            } => {
                if self.lexicon.ai_draft_guard.is_current(request_seq) {
                    self.lexicon.ai_status = AsyncStatus::Error {
                        message: message.clone(),
                        retryable,
                    };
                    if self.route == NavRoute::Practice(PracticeTab::MyMaterials) {
                        self.lexicon.ai_draft_open = true;
                    }
                    self.logger.error(&format!("AI 解读/拆句失败: {message}"));
                    self.last_error = Some((ErrorScope::Ai, message.clone(), retryable));
                    self.messages.error(message);
                }
            }
            LexiconEvent::ItemSaved { item: _, message } => {
                self.messages.success(message);
                self.refresh_cards_and_stats();
            }
            LexiconEvent::CardSaved { item: _, card } => {
                self.lexicon.ai_draft_guard.invalidate();
                self.lexicon.ai_draft_open = false;
                self.messages
                    .success(format!("已保存词句并生成 {} 卡片", card.card_type));
                self.refresh_cards_and_stats();
            }
            LexiconEvent::VocabUpdated {
                item_id,
                translation,
                note,
            } => {
                if let Some(it) = self.lexicon.items.iter_mut().find(|i| i.id == item_id) {
                    it.translation = translation;
                    it.note = note;
                }
                self.messages.success("已更新词句详情");
            }
            LexiconEvent::LexiconLookupReady {
                surface,
                context,
                line_idx,
                tok_idx,
                entry,
                state,
                request_seq,
            } => {
                let entry = entry.map(|e| *e);
                let surface_key = surface.trim().to_ascii_lowercase();
                if !surface_key.is_empty() {
                    let resolved_key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| surface_key.clone());
                    self.lexicon
                        .resolved_lemmas
                        .insert(surface_key, resolved_key);
                }
                if !self.lexicon.lexicon_lookup_guard.is_current(request_seq) {
                    return;
                }
                let lookup = WordLookupState {
                    surface,
                    context,
                    line_idx,
                    tok_idx,
                    entry,
                    state,
                };
                if self.route == NavRoute::GuidedSession {
                    if let Some(gs) = self.curriculum.guided.as_mut() {
                        gs.lookup_popover = Some(lookup);
                    }
                } else {
                    self.lexicon.reader_lookup_popover = Some(lookup);
                }
            }
            LexiconEvent::QuickDictReady {
                request_seq,
                result,
            } => {
                self.apply_quick_dict_ready(request_seq, *result);
            }
            LexiconEvent::QuickDictFailed {
                request_seq,
                message,
            } => {
                self.apply_quick_dict_failed(request_seq, message);
            }
        }
    }

    /// Explicit `ErrorScope::Ai` routing for lexicon AI draft requests:
    /// never touches `curriculum.custom_unit_status` and only reopens `ai_draft_open`
    /// when a lexicon AI explain/split request is actively loading in the MyMaterials context.
    pub(crate) fn handle_lexicon_ai_error(&mut self, message: &str, retryable: bool) {
        if self.lexicon.ai_status.is_loading() {
            self.lexicon.ai_status = AsyncStatus::Error {
                message: message.to_owned(),
                retryable,
            };
            if self.route == NavRoute::Practice(PracticeTab::MyMaterials) {
                self.lexicon.ai_draft_open = true;
            }
        }
    }

    pub fn add_selected_to_vocab(&mut self) {
        let text = self.practice.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let card_type = infer_card_type(&text);
        let kind = match card_type {
            CardType::Word => ItemKind::Word,
            _ => ItemKind::Sentence,
        };
        let item = Item {
            id: Uuid::new_v4(),
            kind,
            text,
            translation: None,
            note: Some(self.practice.selected_context.clone()).filter(|s| !s.is_empty()),
            source_material_id: self.practice.active_material_id,
            source_segment_id: None,
            tags: Some("reader".to_owned()),
            created_at: now_utc_ms(),
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        self.practice.selection_popover_open = false;

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Item, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                Ok(item)
            })
            .await;
            match res {
                Ok(Ok(item)) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::ItemSaved {
                        item: Box::new(item),
                        message: "已加入词句库".to_owned(),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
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

    pub fn prepare_draft_from_selection(&mut self) {
        let text = self.practice.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let ct = infer_card_type(&text);
        self.lexicon.draft_card_type = ct;
        self.lexicon.draft_source_material_id = self.practice.active_material_id;
        match ct {
            CardType::Word => {
                self.lexicon.draft_front_edit = TextEdit::new(&text);
                self.lexicon.draft_back_edit = TextEdit::default();
            }
            _ => {
                self.lexicon.draft_front_edit = TextEdit::default();
                self.lexicon.draft_back_edit = TextEdit::new(&text);
            }
        }
        self.lexicon.draft_translation_edit = TextEdit::default();
        self.lexicon.draft_note_edit = TextEdit::new(&self.practice.selected_context);
        self.lexicon.ai_draft_open = true;
        self.practice.selection_popover_open = false;
    }

    pub fn close_ai_explain_panel(&mut self) {
        self.lexicon.ai_draft_guard.invalidate();
        self.lexicon.ai_draft_open = false;
        self.lexicon.ai_status = AsyncStatus::Idle;
        self.lexicon.pending_ai_retry = None;
    }

    pub fn request_ai_for_selection(&mut self) {
        let text = self.practice.selected_text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let ctx = if self.practice.selected_context.trim().is_empty() {
            text.clone()
        } else {
            self.practice.selected_context.trim().to_owned()
        };
        let is_word = infer_card_type(&text) == CardType::Word;
        self.practice.selection_popover_open = false;
        if is_word {
            self.request_ai_explain_word(text, ctx);
        } else {
            self.request_ai_split_sentence(text);
        }
    }

    pub fn request_ai_explain_word(&mut self, word: String, context: String) {
        self.lexicon.pending_ai_retry = Some(PendingAiRetry {
            is_word: true,
            text: word.clone(),
            context: context.clone(),
        });
        self.lexicon.ai_status = AsyncStatus::Loading(format!("正在解释单词 \"{word}\"..."));
        self.lexicon.ai_draft_open = true;
        let req_seq = self.lexicon.ai_draft_guard.begin();

        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.explain_word(&word, &context).await {
                Ok(result) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::AiWordExplained {
                        word,
                        context,
                        result: Box::new(result),
                        request_seq: req_seq,
                    }));
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::AiDraftRequestFailed {
                        request_seq: req_seq,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn request_ai_split_sentence(&mut self, sentence: String) {
        self.lexicon.pending_ai_retry = Some(PendingAiRetry {
            is_word: false,
            text: sentence.clone(),
            context: sentence.clone(),
        });
        self.lexicon.ai_status = AsyncStatus::Loading("正在拆分句子...".to_owned());
        self.lexicon.ai_draft_open = true;
        let req_seq = self.lexicon.ai_draft_guard.begin();

        let ai = Arc::clone(&self.ai);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            match ai.split_sentence(&sentence).await {
                Ok(result) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::AiSentenceSplit {
                        sentence,
                        result: Box::new(result),
                        request_seq: req_seq,
                    }));
                }
                Err(err) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::AiDraftRequestFailed {
                        request_seq: req_seq,
                        message: err.to_string(),
                        retryable: err.is_retryable(),
                    }));
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn retry_last_ai(&mut self) {
        if let Some(req) = self.lexicon.pending_ai_retry.clone() {
            if req.is_word {
                self.request_ai_explain_word(req.text, req.context);
            } else {
                self.request_ai_split_sentence(req.text);
            }
        }
    }

    /// Explicitly persists the user-edited draft as an `Item` and `Card` (edit-before-save).
    pub fn save_draft_as_item_and_card(&mut self) {
        let front = self.lexicon.draft_front_edit.text.trim().to_owned();
        let back = self.lexicon.draft_back_edit.text.trim().to_owned();
        let translation = {
            let t = self.lexicon.draft_translation_edit.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        let note = {
            let n = self.lexicon.draft_note_edit.text.trim();
            (!n.is_empty()).then(|| n.to_owned())
        };
        let item_text = if !self.practice.selected_text.trim().is_empty() {
            self.practice.selected_text.trim().to_owned()
        } else if !front.is_empty() {
            front.clone()
        } else {
            back.clone()
        };
        if item_text.is_empty() || (front.is_empty() && back.is_empty()) {
            self.messages.warning("请填写卡片正面和背面内容后再保存");
            return;
        }
        let card_type = self.lexicon.draft_card_type;
        let kind = match card_type {
            CardType::Word => ItemKind::Word,
            CardType::Sentence => ItemKind::Sentence,
            CardType::Listening => ItemKind::ListeningClip,
            CardType::Speaking => ItemKind::SpeakingPrompt,
        };
        let now_ms = now_utc_ms();
        let item = Item {
            id: Uuid::new_v4(),
            kind,
            text: item_text,
            translation,
            note,
            source_material_id: self
                .lexicon
                .draft_source_material_id
                .or(self.practice.active_material_id),
            source_segment_id: None,
            tags: Some("reader".to_owned()),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type,
            front,
            back,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(Item, Card), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_item(&item).map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok((item, card))
            })
            .await;
            match res {
                Ok(Ok((item, card))) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::CardSaved {
                        item: Box::new(item),
                        card: Box::new(card),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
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

    pub fn select_vocab_item(&mut self, item_id: Uuid) {
        self.lexicon.selected_vocab_item_id = Some(item_id);
        if let Some(item) = self.lexicon.items.iter().find(|i| i.id == item_id) {
            self.lexicon.vocab_translation_edit =
                TextEdit::new(item.translation.as_deref().unwrap_or_default());
            self.lexicon.vocab_note_edit = TextEdit::new(item.note.as_deref().unwrap_or_default());
            self.lexicon.vocab_manual_card_type = match item.kind {
                ItemKind::Word => CardType::Word,
                ItemKind::Sentence => CardType::Sentence,
                ItemKind::ListeningClip => CardType::Listening,
                ItemKind::SpeakingPrompt => CardType::Speaking,
            };
        }
    }

    pub fn save_selected_vocab_annotation(&mut self) {
        let Some(item_id) = self.lexicon.selected_vocab_item_id else {
            return;
        };
        let translation = {
            let t = self.lexicon.vocab_translation_edit.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        let note = {
            let n = self.lexicon.vocab_note_edit.text.trim();
            (!n.is_empty()).then(|| n.to_owned())
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let t_clone = translation.clone();
            let n_clone = note.clone();
            let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.update_item_annotation(item_id, t_clone.as_deref(), n_clone.as_deref())
                    .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::VocabUpdated {
                        item_id,
                        translation,
                        note,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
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

    pub fn create_card_for_selected_vocab(&mut self) {
        let Some(item) = self
            .lexicon
            .selected_vocab_item_id
            .and_then(|id| self.lexicon.items.iter().find(|i| i.id == id))
            .cloned()
        else {
            return;
        };
        let card_type = self.lexicon.vocab_manual_card_type;
        let now_ms = now_utc_ms();
        let (front, back) = match card_type {
            CardType::Sentence => (
                item.translation
                    .clone()
                    .unwrap_or_else(|| "请回忆英文表达".to_owned()),
                item.text.clone(),
            ),
            _ => (
                item.text.clone(),
                item.translation
                    .clone()
                    .or_else(|| item.note.clone())
                    .unwrap_or_else(|| item.text.clone()),
            ),
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type,
            front,
            back,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<(Item, Card), String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.insert_card(&card).map_err(|e| e.to_string())?;
                Ok((item, card))
            })
            .await;
            match res {
                Ok(Ok((item, card))) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::CardSaved {
                        item: Box::new(item),
                        card: Box::new(card),
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Vocabulary,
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

    pub fn filtered_vocab_items(&self) -> Vec<&Item> {
        let needle = self.lexicon.vocab_tag_edit.text.trim().to_ascii_lowercase();
        self.lexicon
            .items
            .iter()
            .filter(|item| {
                let kind_ok = self
                    .lexicon
                    .vocab_kind_filter
                    .is_none_or(|k| item.kind == k);
                let tag_ok = needle.is_empty()
                    || item
                        .tags
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle));
                kind_ok && tag_ok
            })
            .collect()
    }

    // ─── Offline Lexicon & Popover Lookup ─────────────────────────────────

    pub fn lookup_selected_text_offline(&mut self) {
        let selected = self.practice.selected_text.trim().to_owned();
        if selected.is_empty() {
            return;
        }
        let context = if self.practice.selected_context.trim().is_empty() {
            selected.clone()
        } else {
            self.practice.selected_context.trim().to_owned()
        };
        self.practice.selection_popover_open = false;

        let sel_tokens = english_core::tokenize_for_reading(&selected);
        let word_tokens: Vec<String> = sel_tokens
            .iter()
            .filter(|t| t.is_word)
            .map(|t| t.raw.clone())
            .collect();
        let word_count = word_tokens.len();
        let first_word = word_tokens
            .first()
            .cloned()
            .unwrap_or_else(|| selected.clone());
        let first_norm = first_word.to_ascii_lowercase();
        let ctx_tokens = english_core::tokenize_for_reading(&context);
        let tok_idx = ctx_tokens
            .iter()
            .position(|t| {
                t.is_word
                    && t.normalized
                        .as_deref()
                        .unwrap_or(t.raw.as_str())
                        .eq_ignore_ascii_case(&first_norm)
            })
            .unwrap_or(0);

        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.lexicon.lexicon_lookup_guard.begin();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(
                move || -> Result<(String, Option<LexiconEntry>, Option<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let (display_surface, entry) = if (2..=4).contains(&word_count) {
                        if let Some(phrase_entry) =
                            st.lookup_lexicon(&selected).map_err(|e| e.to_string())?
                        {
                            (selected.clone(), Some(phrase_entry))
                        } else {
                            let fallback =
                                st.lookup_lexicon(&first_word).map_err(|e| e.to_string())?;
                            (first_word.clone(), fallback)
                        }
                    } else {
                        let single = st.lookup_lexicon(&first_word).map_err(|e| e.to_string())?;
                        (first_word.clone(), single)
                    };
                    let key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| display_surface.trim().to_ascii_lowercase());
                    let state = st.get_word_state(&key).map_err(|e| e.to_string())?;
                    Ok((display_surface, entry, state))
                },
            )
            .await;

            match res {
                Ok(Ok((surface, entry, state))) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::LexiconLookupReady {
                        surface,
                        context,
                        line_idx: 0,
                        tok_idx,
                        entry: entry.map(Box::new),
                        state,
                        request_seq: req_seq,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词任务异常终止：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn lookup_word_token(
        &mut self,
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
    ) {
        self.lexicon.lookup_return_to = None;
        self.lookup_word_token_keep_return(surface, context, line_idx, tok_idx);
    }

    /// Looks up a word clicked inside the current popover's example sentence without moving the
    /// popover anchor: replaces popover content in place and remembers how to return to parent word.
    pub fn lookup_example_word_in_popover(&mut self, word: String, example_context: String) {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return;
        }
        let current = if self.route == NavRoute::GuidedSession {
            self.curriculum
                .guided
                .as_ref()
                .and_then(|g| g.lookup_popover.as_ref())
        } else {
            self.lexicon.reader_lookup_popover.as_ref()
        };
        if let Some(lp) = current {
            let (line_idx, tok_idx, cur_surface, cur_context) = (
                lp.line_idx,
                lp.tok_idx,
                lp.surface.clone(),
                lp.context.clone(),
            );
            if !trimmed.eq_ignore_ascii_case(cur_surface.trim()) {
                if self.lexicon.lookup_return_to.is_none() {
                    self.lexicon.lookup_return_to = Some((cur_surface, cur_context));
                }
                self.lookup_word_token_keep_return(word, example_context, line_idx, tok_idx);
            }
        } else {
            self.lookup_word_token(word, example_context, 0, 0);
        }
    }

    /// Returns popover back to the parent word after viewing a clicked example-sentence word.
    pub fn restore_lookup_parent(&mut self) {
        if let Some((surface, context)) = self.lexicon.lookup_return_to.take() {
            let current = if self.route == NavRoute::GuidedSession {
                self.curriculum
                    .guided
                    .as_ref()
                    .and_then(|g| g.lookup_popover.as_ref())
            } else {
                self.lexicon.reader_lookup_popover.as_ref()
            };
            let (line_idx, tok_idx) = current
                .map(|lp| (lp.line_idx, lp.tok_idx))
                .unwrap_or((0, 0));
            self.lookup_word_token_keep_return(surface, context, line_idx, tok_idx);
        }
    }

    fn lookup_word_token_keep_return(
        &mut self,
        surface: String,
        context: String,
        line_idx: usize,
        tok_idx: usize,
    ) {
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();
        let req_seq = self.lexicon.lexicon_lookup_guard.begin();

        self.runtime.spawn(async move {
            let s_lookup = surface.clone();
            let res = tokio::task::spawn_blocking(
                move || -> Result<(Option<LexiconEntry>, Option<UserWordState>), String> {
                    let st = storage.lock().map_err(|e| e.to_string())?;
                    let entry = st.lookup_lexicon(&s_lookup).map_err(|e| e.to_string())?;
                    let key = entry
                        .as_ref()
                        .map(|e| e.lemma.clone())
                        .unwrap_or_else(|| s_lookup.trim().to_ascii_lowercase());
                    let state = st.get_word_state(&key).map_err(|e| e.to_string())?;
                    Ok((entry, state))
                },
            )
            .await;
            match res {
                Ok(Ok((entry, state))) => {
                    let _ = tx.send(AppEvent::Lexicon(LexiconEvent::LexiconLookupReady {
                        surface,
                        context,
                        line_idx,
                        tok_idx,
                        entry: entry.map(Box::new),
                        state,
                        request_seq: req_seq,
                    }));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Reader,
                        message: format!("查词任务异常终止：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    pub fn resolve_word_state(&self, token: &str) -> Option<&UserWordState> {
        let norm = token.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return None;
        }
        if let Some(resolved) = self.lexicon.resolved_lemmas.get(&norm) {
            return self.word_state(resolved);
        }
        if let Some(ws) = self.word_state(&norm) {
            return Some(ws);
        }
        if let Some(lemma) = english_storage::seeds::resolve_builtin_lemma(&norm)
            && lemma != norm
        {
            return self.word_state(&lemma);
        }
        None
    }

    pub fn word_familiarity_for_token(&self, token: &str) -> WordFamiliarity {
        self.resolve_word_state(token)
            .map(|ws| ws.state)
            .unwrap_or(WordFamiliarity::New)
    }
}
