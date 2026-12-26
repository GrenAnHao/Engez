use std::collections::HashSet;

use english_core::{
    DictationDiff, LexiconEntry, MistakeErrorTag, MistakeSource, classify_spelling_error,
    compare_dictation, zh_meanings_overlap,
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

fn deterministic_shuffle<T>(items: &mut [T], seed: &mut u64) {
    if items.len() < 2 {
        return;
    }
    let mut next = || {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    };
    for i in (1..items.len()).rev() {
        let j = (next() as usize) % (i + 1);
        items.swap(i, j);
    }
}

fn seed_for_lemma(lemma: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in lemma.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    if hash == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        hash
    }
}

fn has_semantic_overlap(opts: &[String], candidate: &str) -> bool {
    opts.iter()
        .any(|existing| zh_meanings_overlap(existing, candidate))
}

pub fn build_wordbook_choices(
    target: &LexiconEntry,
    batch: &[LexiconEntry],
    builtin_lexicon: &[LexiconEntry],
) -> (Vec<String>, usize) {
    let correct = short_meaning(&target.zh_meaning);
    let mut opts = vec![correct.clone()];
    let mut exact_seen: HashSet<String> = HashSet::new();
    exact_seen.insert(correct.clone());

    let mut seed = seed_for_lemma(&target.lemma);
    // Warm up xorshift state.
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;

    let mut matched_lex: Vec<&LexiconEntry> = builtin_lexicon
        .iter()
        .filter(|cand| {
            !cand.lemma.eq_ignore_ascii_case(&target.lemma)
                && ((target.cefr.is_some() && cand.cefr == target.cefr)
                    || (target.pos.is_some() && cand.pos == target.pos))
        })
        .collect();
    deterministic_shuffle(&mut matched_lex, &mut seed);

    let mut batch_pool: Vec<&LexiconEntry> = batch
        .iter()
        .filter(|cand| !cand.lemma.eq_ignore_ascii_case(&target.lemma))
        .collect();
    deterministic_shuffle(&mut batch_pool, &mut seed);

    let mut rest_lex: Vec<&LexiconEntry> = builtin_lexicon
        .iter()
        .filter(|cand| !cand.lemma.eq_ignore_ascii_case(&target.lemma))
        .collect();
    deterministic_shuffle(&mut rest_lex, &mut seed);

    // Deterministic slice from the bundled extended ECDICT lexicon (same CEFR first).
    let mut ext_same_cefr: Vec<&LexiconEntry> = english_storage::seeds::extended_lexicon()
        .values()
        .filter(|cand| {
            !cand.lemma.eq_ignore_ascii_case(&target.lemma)
                && (target.cefr.is_none() || cand.cefr == target.cefr)
        })
        .collect();
    ext_same_cefr.sort_by(|a, b| a.lemma.cmp(&b.lemma));
    ext_same_cefr.truncate(160);
    deterministic_shuffle(&mut ext_same_cefr, &mut seed);

    // Pass 1: strict semantic overlap deduplication across shuffled pools.
    for cand in matched_lex
        .iter()
        .chain(batch_pool.iter())
        .chain(rest_lex.iter())
        .chain(ext_same_cefr.iter())
    {
        if opts.len() >= 4 {
            break;
        }
        let m = short_meaning(&cand.zh_meaning);
        if !m.is_empty() && !exact_seen.contains(&m) && !has_semantic_overlap(&opts, &m) {
            exact_seen.insert(m.clone());
            opts.push(m);
        }
    }

    // Pass 2: exact-string fallback only when fewer than 4 distinct options were found.
    if opts.len() < 4 {
        for cand in matched_lex
            .iter()
            .chain(batch_pool.iter())
            .chain(rest_lex.iter())
            .chain(ext_same_cefr.iter())
        {
            if opts.len() >= 4 {
                break;
            }
            let m = short_meaning(&cand.zh_meaning);
            if !m.is_empty() && exact_seen.insert(m.clone()) {
                opts.push(m);
            }
        }
    }

    deterministic_shuffle(&mut opts, &mut seed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn habit_choices_never_pair_overlapping_routine_and_schedule_glosses() {
        let builtin = english_storage::seeds::load_builtin_lexicon().unwrap();
        let find = |lemma: &str| {
            builtin
                .iter()
                .find(|e| e.lemma == lemma)
                .cloned()
                .unwrap_or_else(|| panic!("missing lemma {lemma}"))
        };
        let batch = vec![
            find("habit"),
            find("routine"),
            find("schedule"),
            find("plan"),
            find("appointment"),
        ];
        let (opts, correct_idx) = build_wordbook_choices(&batch[0], &batch, &builtin);
        assert_eq!(opts.len(), 4);
        assert_eq!(opts[correct_idx], "习惯");
        for i in 0..opts.len() {
            for j in (i + 1)..opts.len() {
                assert!(
                    !zh_meanings_overlap(&opts[i], &opts[j]),
                    "overlapping distractors found in {opts:?}: '{}' vs '{}'",
                    opts[i],
                    opts[j]
                );
            }
        }
        assert!(
            !(opts.iter().any(|o| o.contains("日常安排"))
                && opts.iter().any(|o| o.contains("日程；安排"))),
            "options must not simultaneously contain 日常安排 and 日程；安排: {opts:?}"
        );

        // Deterministic across repeated calls.
        let (opts2, idx2) = build_wordbook_choices(&batch[0], &batch, &builtin);
        assert_eq!(opts, opts2);
        assert_eq!(correct_idx, idx2);
    }
}
