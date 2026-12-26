use std::collections::HashSet;

use english_core::{
    DictationDiff, LexiconEntry, MistakeErrorTag, MistakeSource, classify_spelling_error,
    compare_dictation,
};
use rune::TextEdit;

use crate::state::{AppState, now_utc_ms};
use crate::state_mistakes::new_mistake;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WordbookQuizMode {
    #[default]
    Choice,
    Spelling,
    Browse,
}

impl WordbookQuizMode {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Spelling => "spelling",
            Self::Browse => "browse",
        }
    }
}

#[derive(Debug, Clone)]
pub struct WordbookStudyState {
    pub active_lemma: Option<String>,
    pub mode: WordbookQuizMode,
    pub revealed: bool,
    pub options: Vec<String>,
    pub correct_idx: usize,
    pub selected_idx: Option<usize>,
    pub spelling_edit: TextEdit,
    pub spelling_diff: Option<DictationDiff>,
    pub passed: Option<bool>,
}

impl Default for WordbookStudyState {
    fn default() -> Self {
        Self {
            active_lemma: None,
            mode: WordbookQuizMode::Choice,
            revealed: false,
            options: Vec::new(),
            correct_idx: 0,
            selected_idx: None,
            spelling_edit: TextEdit::default(),
            spelling_diff: None,
            passed: None,
        }
    }
}

fn short_meaning(raw: &str) -> String {
    let first = raw.lines().next().unwrap_or(raw).trim();
    let mut chars = first.chars();
    let head: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_wordbook_choices(
    target: &LexiconEntry,
    batch: &[LexiconEntry],
    builtin_lexicon: &[LexiconEntry],
) -> (Vec<String>, usize) {
    let correct = short_meaning(&target.zh_meaning);
    let mut opts = vec![correct.clone()];
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(correct.clone());

    for cand in batch.iter().chain(builtin_lexicon.iter()) {
        if opts.len() >= 4 {
            break;
        }
        if cand.lemma.eq_ignore_ascii_case(&target.lemma) {
            continue;
        }
        let m = short_meaning(&cand.zh_meaning);
        if !m.is_empty() && seen.insert(m.clone()) {
            opts.push(m);
        }
    }
    if opts.len() < 4 {
        for cand in english_storage::seeds::extended_lexicon()
            .values()
            .take(80)
        {
            if opts.len() >= 4 {
                break;
            }
            if cand.lemma.eq_ignore_ascii_case(&target.lemma) {
                continue;
            }
            let m = short_meaning(&cand.zh_meaning);
            if !m.is_empty() && seen.insert(m.clone()) {
                opts.push(m);
            }
        }
    }

    if opts.len() >= 2 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in target.lemma.as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        let mut rng = if hash == 0 { 0x9e37_79b9_7f4a_7c15 } else { hash };
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let _ = next();
        let _ = next();
        for i in (1..opts.len()).rev() {
            let j = (next() as usize) % (i + 1);
            opts.swap(i, j);
        }
    }

    let correct_idx = opts.iter().position(|o| o == &correct).unwrap_or(0);
    (opts, correct_idx)
}

impl AppState {
    pub fn sync_wordbook_quiz_for_current(&mut self) {
        let Some(first) = self.active_wordbook_batch.first() else {
            self.wordbook_study.active_lemma = None;
            self.wordbook_study.options.clear();
            self.wordbook_study.selected_idx = None;
            self.wordbook_study.spelling_edit = TextEdit::default();
            self.wordbook_study.spelling_diff = None;
            self.wordbook_study.passed = None;
            self.wordbook_study.revealed = false;
            return;
        };
        if self.wordbook_study.active_lemma.as_deref() == Some(first.lemma.as_str())
            && !self.wordbook_study.options.is_empty()
        {
            return;
        }
        let (options, correct_idx) =
            build_wordbook_choices(first, &self.active_wordbook_batch, &self.builtin_lexicon);
        self.wordbook_study.active_lemma = Some(first.lemma.clone());
        self.wordbook_study.options = options;
        self.wordbook_study.correct_idx = correct_idx;
        self.wordbook_study.selected_idx = None;
        self.wordbook_study.spelling_edit = TextEdit::default();
        self.wordbook_study.spelling_diff = None;
        self.wordbook_study.passed = None;
        self.wordbook_study.revealed = self.wordbook_study.mode == WordbookQuizMode::Browse;
    }

    pub fn wordbook_set_mode(&mut self, mode: WordbookQuizMode) {
        if self.wordbook_study.mode == mode {
            return;
        }
        self.wordbook_study.mode = mode;
        self.wordbook_study.selected_idx = None;
        self.wordbook_study.spelling_edit = TextEdit::default();
        self.wordbook_study.spelling_diff = None;
        self.wordbook_study.passed = None;
        self.wordbook_study.revealed = mode == WordbookQuizMode::Browse;
        self.wordbook_study.active_lemma = None;
        self.sync_wordbook_quiz_for_current();
    }

    pub fn wordbook_choose_option(&mut self, idx: usize) {
        if self.wordbook_study.revealed || idx >= self.wordbook_study.options.len() {
            return;
        }
        let ok = idx == self.wordbook_study.correct_idx;
        let chosen = self.wordbook_study.options[idx].clone();
        self.wordbook_study.selected_idx = Some(idx);
        self.wordbook_study.passed = Some(ok);
        self.wordbook_study.revealed = true;
        if !ok && let Some(lemma) = self.active_wordbook_batch.first().map(|w| w.lemma.clone()) {
            let m = new_mistake(
                chosen,
                lemma,
                Some("词义混淆".to_owned()),
                MistakeSource::Vocab,
                None,
                Some(MistakeErrorTag::VOCAB_MEANING.to_owned()),
                None,
                None,
                now_utc_ms(),
            );
            self.capture_mistake_async(m, None, None);
        }
    }

    pub fn wordbook_submit_spelling(&mut self) {
        let Some(target) = self.active_wordbook_batch.first().map(|w| w.lemma.clone()) else {
            return;
        };
        let attempt = self.wordbook_study.spelling_edit.text.clone();
        if attempt.trim().is_empty() {
            self.messages.warning("请先输入英文拼写后再核对");
            return;
        }
        let diff = compare_dictation(&target, &attempt);
        self.wordbook_study.passed = Some(diff.passed);
        if !diff.passed {
            let pat = classify_spelling_error(&target, &attempt);
            let m = new_mistake(
                attempt,
                target,
                Some("拼写错误".to_owned()),
                MistakeSource::Spelling,
                None,
                Some(pat.tag.to_owned()),
                None,
                Some(pat.detail_json),
                now_utc_ms(),
            );
            self.capture_mistake_async(m, None, None);
        }
        self.wordbook_study.spelling_diff = Some(diff);
        self.wordbook_study.revealed = true;
    }

    pub fn wordbook_reveal_current(&mut self) {
        self.wordbook_study.passed = Some(false);
        self.wordbook_study.revealed = true;
    }
}
