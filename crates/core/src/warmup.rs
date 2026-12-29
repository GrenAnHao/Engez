use std::collections::HashSet;

use rand::SeedableRng;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::dictation::{DictationDiff, compare_dictation};
use crate::lexicon::{LexiconEntry, lemmatize_candidates};
use crate::model::{Card, CardType, Item, ListeningCardFront, Rating};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarmupModePreference {
    #[default]
    Auto,
    Choice,
    Typing,
    Voice,
}

impl WarmupModePreference {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Choice => "choice",
            Self::Typing => "typing",
            Self::Voice => "voice",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "choice" => Self::Choice,
            "typing" => Self::Typing,
            "voice" => Self::Voice,
            _ => Self::Auto,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Auto => "智能混合",
            Self::Choice => "选义/选词",
            Self::Typing => "拼写输入",
            Self::Voice => "语音朗读",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarmupDrillKind {
    Choice,
    Typing,
    Voice,
}

impl WarmupDrillKind {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Choice => "选义/选词",
            Self::Typing => "拼写输入",
            Self::Voice => "语音朗读",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmupCardMeta {
    pub card_type: CardType,
    pub english_target: String,
    pub meaning_zh: String,
    pub phonetic: Option<String>,
    pub pos: Option<String>,
    pub example_en: Option<String>,
    pub example_zh: Option<String>,
    pub listening_front: Option<ListeningCardFront>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmupChoiceData {
    pub instruction: String,
    pub prompt_text: String,
    pub show_audio_button: bool,
    pub options: Vec<String>,
    pub correct_index: usize,
    pub correct_value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmupChallenge {
    pub card_id: Uuid,
    pub drill_kind: WarmupDrillKind,
    pub meta: WarmupCardMeta,
    pub choice: Option<WarmupChoiceData>,
    pub cloze_example: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WarmupEvalOutcome {
    Correct {
        detail: String,
    },
    Incorrect {
        detail: String,
        diff: Option<DictationDiff>,
    },
    GaveUp,
    VoiceSelfCheck,
}

impl WarmupEvalOutcome {
    pub fn is_correct(&self) -> bool {
        matches!(self, Self::Correct { .. })
    }

    pub fn suggested_rating(&self, hint_used: bool) -> Rating {
        match self {
            Self::Correct { .. } => {
                if hint_used {
                    Rating::Hard
                } else {
                    Rating::Good
                }
            }
            Self::Incorrect { .. } | Self::GaveUp => Rating::Again,
            Self::VoiceSelfCheck => Rating::Good,
        }
    }
}

fn non_empty_trimmed(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn is_phonetic_like(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with('/') && (t.ends_with('/') || (t.len() <= 16 && !t.contains(' '))))
        || (t.starts_with('[') && t.ends_with(']'))
}

fn is_metadata_note(note: &str) -> bool {
    let t = note.trim();
    t.starts_with("听写缺失:")
        || t.starts_with("单元 ")
        || t.starts_with("原句：")
        || t.starts_with("搭配：")
}

fn is_listening_json(text: &str) -> bool {
    let t = text.trim();
    t.starts_with('{') && t.ends_with('}') && ListeningCardFront::from_json(t).is_ok()
}

fn seed_from_uuid(id: Uuid) -> u64 {
    let raw = id.as_u128();
    (raw as u64) ^ ((raw >> 64) as u64)
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
        .filter(|&pos| haystack.is_char_boundary(pos) && haystack.is_char_boundary(pos + n.len()))
}

fn make_cloze(sentence: &str, target: &str) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let pos = find_ascii_case_insensitive(sentence, trimmed)?;
    let mut out = String::with_capacity(sentence.len() + 4);
    out.push_str(&sentence[..pos]);
    out.push_str("____");
    out.push_str(&sentence[pos + trimmed.len()..]);
    Some(out)
}

fn find_lexicon_entry<'a>(
    lexicon: &'a [LexiconEntry],
    english_target: &str,
) -> Option<&'a LexiconEntry> {
    let cleaned = english_target.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    if let Some(entry) = lexicon
        .iter()
        .find(|e| e.lemma.eq_ignore_ascii_case(&cleaned))
    {
        return Some(entry);
    }
    let candidates = lemmatize_candidates(&cleaned);
    for cand in candidates {
        if cand != cleaned
            && let Some(entry) = lexicon.iter().find(|e| e.lemma.eq_ignore_ascii_case(&cand))
        {
            return Some(entry);
        }
    }
    None
}

pub fn extract_warmup_card_meta(
    card: &Card,
    item: Option<&Item>,
    lexicon_entry: Option<&LexiconEntry>,
) -> WarmupCardMeta {
    let phonetic = lexicon_entry.and_then(|e| non_empty_trimmed(e.phonetic.as_deref()));
    let pos = lexicon_entry.and_then(|e| non_empty_trimmed(e.pos.as_deref()));

    match card.card_type {
        CardType::Word => {
            let english_target = [
                non_empty_trimmed(Some(&card.front)),
                item.and_then(|i| non_empty_trimmed(Some(&i.text))),
            ]
            .into_iter()
            .flatten()
            .find(|t| {
                t.chars().any(|c| c.is_ascii_alphabetic()) && !has_cjk(t) && !is_phonetic_like(t)
            })
            .or_else(|| lexicon_entry.map(|e| e.lemma.trim().to_owned()))
            .unwrap_or_default();
            // Prefer an actual Chinese gloss across back / item translation / lexicon so legacy cards
            // whose `back` accidentally holds an English definition never turn `meaning_zh` English.
            let meaning_candidates = [
                non_empty_trimmed(Some(&card.back)),
                item.and_then(|i| non_empty_trimmed(i.translation.as_deref())),
                lexicon_entry.and_then(|e| non_empty_trimmed(Some(&e.zh_meaning))),
            ];
            let meaning_zh = meaning_candidates
                .iter()
                .flatten()
                .find(|s| has_cjk(s))
                .cloned()
                .or_else(|| meaning_candidates.into_iter().flatten().next())
                .unwrap_or_default();
            // Only treat `item.note` as an English example sentence when it is neither a phonetic
            // transcription ("/els/") nor a Chinese teaching note ("部门前用介词 in").
            let note_example = item
                .and_then(|i| i.note.as_deref())
                .map(str::trim)
                .filter(|n| {
                    !n.is_empty()
                        && !is_metadata_note(n)
                        && !is_phonetic_like(n)
                        && !has_cjk(n)
                        && n.split_whitespace().count() >= 2
                })
                .map(ToOwned::to_owned);
            let (example_en, example_zh) = if let Some(note_ex) = note_example {
                let zh = lexicon_entry
                    .filter(|e| e.example_en.as_deref().map(str::trim) == Some(note_ex.as_str()))
                    .and_then(|e| non_empty_trimmed(e.example_zh.as_deref()));
                (Some(note_ex), zh)
            } else {
                (
                    lexicon_entry.and_then(|e| non_empty_trimmed(e.example_en.as_deref())),
                    lexicon_entry.and_then(|e| non_empty_trimmed(e.example_zh.as_deref())),
                )
            };
            let clean_pos = crate::lexicon::primary_pos_label(
                lexicon_entry
                    .map(|e| e.zh_meaning.as_str())
                    .unwrap_or(meaning_zh.as_str()),
                lexicon_entry.and_then(|e| e.pos.as_deref()),
            );
            WarmupCardMeta {
                card_type: card.card_type,
                english_target,
                meaning_zh,
                phonetic,
                pos: clean_pos,
                example_en,
                example_zh,
                listening_front: None,
            }
        }
        CardType::Sentence => {
            let english_target = non_empty_trimmed(Some(&card.back))
                .or_else(|| item.and_then(|i| non_empty_trimmed(Some(&i.text))))
                .unwrap_or_default();
            let meaning_zh = non_empty_trimmed(Some(&card.front))
                .or_else(|| item.and_then(|i| non_empty_trimmed(i.translation.as_deref())))
                .unwrap_or_default();
            WarmupCardMeta {
                card_type: card.card_type,
                english_target,
                meaning_zh,
                phonetic,
                pos,
                example_en: None,
                example_zh: None,
                listening_front: None,
            }
        }
        CardType::Listening => {
            let listening_front = ListeningCardFront::from_json(&card.front).ok();
            let english_target = non_empty_trimmed(Some(&card.back))
                .or_else(|| item.and_then(|i| non_empty_trimmed(Some(&i.text))))
                .unwrap_or_default();
            let meaning_zh = item
                .and_then(|i| non_empty_trimmed(i.translation.as_deref()))
                .unwrap_or_else(|| "听音频补全或复述英文内容".to_owned());
            WarmupCardMeta {
                card_type: card.card_type,
                english_target,
                meaning_zh,
                phonetic,
                pos,
                example_en: None,
                example_zh: None,
                listening_front,
            }
        }
        CardType::Speaking => {
            let english_target = item
                .and_then(|i| non_empty_trimmed(Some(&i.text)))
                .or_else(|| non_empty_trimmed(Some(&card.back)))
                .or_else(|| non_empty_trimmed(Some(&card.front)))
                .unwrap_or_default();
            let raw_front = non_empty_trimmed(Some(&card.front));
            let meaning_zh = match raw_front {
                Some(front) if !front.eq_ignore_ascii_case(&english_target) => front,
                _ => item
                    .and_then(|i| non_empty_trimmed(i.translation.as_deref()))
                    .unwrap_or_else(|| "请大声朗读并自然表达这句英文".to_owned()),
            };
            WarmupCardMeta {
                card_type: card.card_type,
                english_target,
                meaning_zh,
                phonetic,
                pos,
                example_en: None,
                example_zh: None,
                listening_front: None,
            }
        }
    }
}

pub fn resolve_warmup_drill_kind(
    pref: WarmupModePreference,
    card: &Card,
    card_index: usize,
) -> WarmupDrillKind {
    match pref {
        WarmupModePreference::Choice => WarmupDrillKind::Choice,
        WarmupModePreference::Typing => WarmupDrillKind::Typing,
        WarmupModePreference::Voice => WarmupDrillKind::Voice,
        WarmupModePreference::Auto => match card.card_type {
            CardType::Listening => WarmupDrillKind::Typing,
            CardType::Speaking => WarmupDrillKind::Voice,
            CardType::Word | CardType::Sentence => match card_index % 3 {
                0 => WarmupDrillKind::Choice,
                1 => WarmupDrillKind::Typing,
                _ => WarmupDrillKind::Voice,
            },
        },
    }
}

fn push_distractors(
    picked: &mut Vec<String>,
    seen: &mut HashSet<String>,
    pool: &mut [String],
    rng: &mut StdRng,
    target_count: usize,
) {
    if picked.len() >= target_count || pool.is_empty() {
        return;
    }
    pool.shuffle(rng);
    for cand in pool.iter() {
        if picked.len() >= target_count {
            break;
        }
        let trimmed = cand.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            picked.push(trimmed.to_owned());
        }
    }
}

fn push_distractors_semantic(
    correct_value: &str,
    picked: &mut Vec<String>,
    seen: &mut HashSet<String>,
    pool: &mut [String],
    rng: &mut StdRng,
    target_count: usize,
) {
    if picked.len() >= target_count || pool.is_empty() {
        return;
    }
    pool.shuffle(rng);
    for cand in pool.iter() {
        if picked.len() >= target_count {
            break;
        }
        let trimmed = cand.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        if crate::lexicon::zh_meanings_overlap(correct_value, trimmed)
            || picked
                .iter()
                .any(|existing| crate::lexicon::zh_meanings_overlap(existing, trimmed))
        {
            continue;
        }
        seen.insert(key);
        picked.push(trimmed.to_owned());
    }
}

fn build_choice_data(
    card: &Card,
    meta: &WarmupCardMeta,
    lexicon_entry: Option<&LexiconEntry>,
    all_cards: &[Card],
    lexicon: &[LexiconEntry],
    unit_lines: &[String],
) -> WarmupChoiceData {
    let mut rng = StdRng::seed_from_u64(seed_from_uuid(card.id));

    let word_answer_is_zh = has_cjk(&meta.meaning_zh);
    let (instruction, prompt_text, show_audio_button, correct_value) = match card.card_type {
        CardType::Word => (
            if word_answer_is_zh {
                "请选择该英文对应的正确中文释义".to_owned()
            } else {
                "请选择该英文对应的正确英文释义".to_owned()
            },
            meta.english_target.clone(),
            true,
            if word_answer_is_zh {
                crate::lexicon::quiz_gloss_zh(&meta.meaning_zh)
            } else {
                meta.meaning_zh.clone()
            },
        ),
        CardType::Listening => (
            "点击播放音频，选出对应的英文内容".to_owned(),
            "点击下方按钮收听音频后作答".to_owned(),
            true,
            meta.english_target.clone(),
        ),
        CardType::Sentence => (
            "请根据中文提示，选出对应的英文表达".to_owned(),
            meta.meaning_zh.clone(),
            false,
            meta.english_target.clone(),
        ),
        CardType::Speaking => (
            "请选择最符合该口语情境的英文表达".to_owned(),
            meta.meaning_zh.clone(),
            false,
            meta.english_target.clone(),
        ),
    };

    let mut seen = HashSet::new();
    seen.insert(correct_value.trim().to_ascii_lowercase());
    let mut distractors: Vec<String> = Vec::with_capacity(3);

    match card.card_type {
        CardType::Word => {
            // Language consistency invariant: all options (correct answer + every distractor pool)
            // must be in the same language class so CJK gloss choices never mix with English defs.
            let lang_ok = |t: &str| -> bool {
                let t = t.trim();
                !t.is_empty() && !is_phonetic_like(t) && (has_cjk(t) == word_answer_is_zh)
            };
            let pick_answer = |e: &LexiconEntry| -> String {
                if word_answer_is_zh {
                    crate::lexicon::quiz_gloss_zh(&e.zh_meaning)
                } else {
                    e.en_brief.clone().unwrap_or_default()
                }
            };
            let mut matched_pool: Vec<String> = lexicon
                .iter()
                .filter(|e| {
                    let same_cefr = lexicon_entry
                        .and_then(|le| le.cefr)
                        .is_some_and(|c| e.cefr == Some(c));
                    let same_pos = lexicon_entry
                        .and_then(|le| le.pos.as_deref())
                        .is_some_and(|p| e.pos.as_deref() == Some(p));
                    same_cefr || same_pos
                })
                .map(pick_answer)
                .filter(|s| lang_ok(s))
                .collect();
            let mut card_pool: Vec<String> = all_cards
                .iter()
                .filter(|c| c.id != card.id && c.card_type == CardType::Word)
                .map(|c| {
                    if word_answer_is_zh {
                        crate::lexicon::quiz_gloss_zh(&c.back)
                    } else {
                        c.back.clone()
                    }
                })
                .filter(|s| lang_ok(s))
                .collect();
            let mut remaining_lex: Vec<String> = lexicon
                .iter()
                .map(pick_answer)
                .filter(|s| lang_ok(s))
                .collect();

            // Pass 0 (length-anti-gaming): prefer distractors whose cleaned gloss length is close
            // to the correct gloss length (within 2 chars, 1..=12 chars) so the correct option is
            // never the obvious "longest most detailed" answer.
            if word_answer_is_zh {
                let clen = correct_value.chars().count() as i32;
                let mut near_len_pool: Vec<String> = matched_pool
                    .iter()
                    .chain(card_pool.iter())
                    .chain(remaining_lex.iter())
                    .filter(|s| {
                        let len = s.chars().count() as i32;
                        (1..=12).contains(&len) && (len - clen).abs() <= 2
                    })
                    .cloned()
                    .collect();
                let mut tight_pool: Vec<String> = near_len_pool
                    .iter()
                    .filter(|s| {
                        let len = s.chars().count() as i32;
                        (len - clen).abs() <= 1
                    })
                    .cloned()
                    .collect();
                push_distractors_semantic(
                    &correct_value,
                    &mut distractors,
                    &mut seen,
                    &mut tight_pool,
                    &mut rng,
                    3,
                );
                push_distractors_semantic(
                    &correct_value,
                    &mut distractors,
                    &mut seen,
                    &mut near_len_pool,
                    &mut rng,
                    3,
                );
            }

            // Pass 1: semantic deduplication across all pools.
            push_distractors_semantic(
                &correct_value,
                &mut distractors,
                &mut seen,
                &mut matched_pool,
                &mut rng,
                3,
            );
            push_distractors_semantic(
                &correct_value,
                &mut distractors,
                &mut seen,
                &mut card_pool,
                &mut rng,
                3,
            );
            push_distractors_semantic(
                &correct_value,
                &mut distractors,
                &mut seen,
                &mut remaining_lex,
                &mut rng,
                3,
            );

            // Pass 2: exact-string fallback only when fewer than 3 distractors exist.
            push_distractors(&mut distractors, &mut seen, &mut matched_pool, &mut rng, 3);
            push_distractors(&mut distractors, &mut seen, &mut card_pool, &mut rng, 3);
            push_distractors(&mut distractors, &mut seen, &mut remaining_lex, &mut rng, 3);
        }
        CardType::Sentence | CardType::Listening | CardType::Speaking => {
            let mut card_pool: Vec<String> = all_cards
                .iter()
                .filter(|c| {
                    c.id != card.id
                        && matches!(
                            c.card_type,
                            CardType::Sentence | CardType::Listening | CardType::Speaking
                        )
                        && !is_listening_json(&c.back)
                })
                .map(|c| c.back.clone())
                .collect();
            push_distractors(&mut distractors, &mut seen, &mut card_pool, &mut rng, 3);

            let mut line_pool: Vec<String> = unit_lines.to_vec();
            push_distractors(&mut distractors, &mut seen, &mut line_pool, &mut rng, 3);

            let mut example_pool: Vec<String> = lexicon
                .iter()
                .filter_map(|e| e.example_en.clone())
                .collect();
            push_distractors(&mut distractors, &mut seen, &mut example_pool, &mut rng, 3);
        }
    }

    let mut options = Vec::with_capacity(1 + distractors.len());
    options.push(correct_value.clone());
    options.extend(distractors);
    options.shuffle(&mut rng);

    let correct_key = correct_value.trim().to_ascii_lowercase();
    let correct_index = options
        .iter()
        .position(|opt| opt.trim().to_ascii_lowercase() == correct_key)
        .unwrap_or(0);

    WarmupChoiceData {
        instruction,
        prompt_text,
        show_audio_button,
        options,
        correct_index,
        correct_value,
    }
}

pub fn build_warmup_challenge(
    card: &Card,
    item: Option<&Item>,
    all_cards: &[Card],
    lexicon: &[LexiconEntry],
    unit_lines: &[String],
    pref: WarmupModePreference,
    card_index: usize,
) -> WarmupChallenge {
    let raw_meta = extract_warmup_card_meta(card, item, None);
    let lexicon_entry = if card.card_type == CardType::Word {
        find_lexicon_entry(lexicon, &raw_meta.english_target)
    } else {
        None
    };
    let meta = extract_warmup_card_meta(card, item, lexicon_entry);
    let cloze_example = if card.card_type == CardType::Word {
        meta.example_en
            .as_deref()
            .and_then(|ex| make_cloze(ex, &meta.english_target))
    } else {
        None
    };
    let drill_kind = resolve_warmup_drill_kind(pref, card, card_index);
    let choice = (drill_kind == WarmupDrillKind::Choice)
        .then(|| build_choice_data(card, &meta, lexicon_entry, all_cards, lexicon, unit_lines));

    WarmupChallenge {
        card_id: card.id,
        drill_kind,
        meta,
        choice,
        cloze_example,
    }
}

pub fn build_typing_hint(target: &str, level: u8) -> String {
    if level == 0 {
        return String::new();
    }
    let words: Vec<&str> = target.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }

    let mut total_alpha_single = 0usize;
    let masked_words: Vec<String> = words
        .iter()
        .map(|w| {
            let alpha_count = w.chars().filter(|c| c.is_alphabetic()).count();
            if words.len() == 1 {
                total_alpha_single = alpha_count;
            }
            if alpha_count == 0 {
                return (*w).to_owned();
            }
            let reveal_prefix = if level == 1 {
                1
            } else {
                (alpha_count / 2).max(1)
            };
            let reveal_last = level >= 2 && alpha_count >= 6;
            let mut seen_alpha = 0usize;
            let mut out = String::with_capacity(w.len());
            for ch in w.chars() {
                if ch.is_alphabetic() {
                    let is_last = reveal_last && seen_alpha + 1 == alpha_count;
                    if seen_alpha < reveal_prefix || is_last {
                        out.push(ch);
                    } else {
                        out.push('_');
                    }
                    seen_alpha += 1;
                } else {
                    out.push(ch);
                }
            }
            out
        })
        .collect();

    let mut result = masked_words.join(" ");
    if level == 1 && words.len() == 1 && total_alpha_single > 0 {
        result.push_str(&format!("（共 {total_alpha_single} 个字母）"));
    }
    result
}

pub fn check_warmup_choice(choice: &WarmupChoiceData, picked_idx: usize) -> WarmupEvalOutcome {
    if picked_idx == choice.correct_index {
        WarmupEvalOutcome::Correct {
            detail: format!("回答正确：{}", choice.correct_value),
        }
    } else {
        WarmupEvalOutcome::Incorrect {
            detail: format!("再巩固一下，正确答案是：{}", choice.correct_value),
            diff: None,
        }
    }
}

pub fn check_warmup_typing(expected: &str, attempt: &str) -> WarmupEvalOutcome {
    if attempt.trim().is_empty() {
        return WarmupEvalOutcome::Incorrect {
            detail: "请输入你的答案后再核对".to_owned(),
            diff: None,
        };
    }
    let diff = compare_dictation(expected, attempt);
    if diff.passed {
        WarmupEvalOutcome::Correct {
            detail: format!("拼写正确：{expected}"),
        }
    } else {
        let mut parts = Vec::new();
        if !diff.missing_words.is_empty() {
            parts.push(format!("缺失：{}", diff.missing_words.join(", ")));
        }
        if !diff.wrong_or_extra_words.is_empty() {
            parts.push(format!(
                "误写/多余：{}",
                diff.wrong_or_extra_words.join(", ")
            ));
        }
        WarmupEvalOutcome::Incorrect {
            detail: if parts.is_empty() {
                "拼写与标准答案不一致，请核对".to_owned()
            } else {
                format!("还差一点 — {}", parts.join(" · "))
            },
            diff: Some(diff),
        }
    }
}

pub fn check_warmup_voice(expected: &str, transcript: &str) -> WarmupEvalOutcome {
    let trimmed = transcript.trim();
    if trimmed.is_empty() {
        return WarmupEvalOutcome::Incorrect {
            detail: "未识别到有效英文语音，请靠近麦克风重试".to_owned(),
            diff: None,
        };
    }
    let diff = compare_dictation(expected, trimmed);
    let single_word_match = !diff.expected_tokens.is_empty()
        && diff.expected_tokens.len() == 1
        && diff.missing_words.is_empty()
        && diff.actual_tokens.len() <= 2;
    if diff.passed || single_word_match {
        WarmupEvalOutcome::Correct {
            detail: format!("识别为：\"{trimmed}\"，发音表达匹配！"),
        }
    } else {
        WarmupEvalOutcome::Incorrect {
            detail: format!("识别为：\"{trimmed}\"，与目标还有差异"),
            diff: Some(diff),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::model::ItemKind;
    use crate::profile::CefrLevel;

    fn make_card(card_type: CardType, front: &str, back: &str) -> Card {
        Card {
            id: Uuid::new_v4(),
            item_id: Uuid::new_v4(),
            card_type,
            front: front.to_owned(),
            back: back.to_owned(),
            due: 0,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: 0,
        }
    }

    fn make_lexicon() -> Vec<LexiconEntry> {
        vec![
            LexiconEntry {
                lemma: "yesterday".into(),
                phonetic: Some("/ˈjestərdeɪ/".into()),
                pos: Some("adv.".into()),
                zh_meaning: "昨天".into(),
                en_brief: Some("the day before today".into()),
                cefr: Some(CefrLevel::A1),
                freq_rank: Some(10),
                example_en: Some("I saw him yesterday morning.".into()),
                example_zh: Some("我昨天早上见过他。".into()),
                tag: None,
                exchange: None,
            },
            LexiconEntry {
                lemma: "tomorrow".into(),
                phonetic: Some("/təˈmɒroʊ/".into()),
                pos: Some("adv.".into()),
                zh_meaning: "明天".into(),
                en_brief: None,
                cefr: Some(CefrLevel::A1),
                freq_rank: Some(11),
                example_en: Some("We will leave tomorrow.".into()),
                example_zh: Some("我们明天出发。".into()),
                tag: None,
                exchange: None,
            },
            LexiconEntry {
                lemma: "today".into(),
                phonetic: Some("/təˈdeɪ/".into()),
                pos: Some("adv.".into()),
                zh_meaning: "今天".into(),
                en_brief: None,
                cefr: Some(CefrLevel::A1),
                freq_rank: Some(12),
                example_en: Some("Today is sunny.".into()),
                example_zh: Some("今天晴天。".into()),
                tag: None,
                exchange: None,
            },
            LexiconEntry {
                lemma: "coffee".into(),
                phonetic: Some("/ˈkɒfi/".into()),
                pos: Some("n.".into()),
                zh_meaning: "咖啡".into(),
                en_brief: None,
                cefr: Some(CefrLevel::A1),
                freq_rank: Some(13),
                example_en: Some("I would like a hot coffee.".into()),
                example_zh: Some("我想要一杯热咖啡。".into()),
                tag: None,
                exchange: None,
            },
            LexiconEntry {
                lemma: "station".into(),
                phonetic: Some("/ˈsteɪʃən/".into()),
                pos: Some("n.".into()),
                zh_meaning: "车站".into(),
                en_brief: None,
                cefr: Some(CefrLevel::A2),
                freq_rank: Some(40),
                example_en: Some("Meet me at the train station.".into()),
                example_zh: Some("在火车站见我。".into()),
                tag: None,
                exchange: None,
            },
        ]
    }

    #[test]
    fn extract_meta_handles_all_card_types_and_never_exposes_listening_json() {
        let lex = make_lexicon();

        let word_card = make_card(CardType::Word, "yesterday", "昨天");
        let word_item = Item {
            id: word_card.item_id,
            kind: ItemKind::Word,
            text: "yesterday".into(),
            translation: Some("昨天".into()),
            note: Some("搭配：yesterday morning".into()),
            source_material_id: None,
            source_segment_id: None,
            tags: None,
            created_at: 0,
        };
        let meta = extract_warmup_card_meta(&word_card, Some(&word_item), Some(&lex[0]));
        assert_eq!(meta.english_target, "yesterday");
        assert_eq!(meta.meaning_zh, "昨天");
        assert_eq!(meta.phonetic.as_deref(), Some("/ˈjestərdeɪ/"));
        assert_eq!(
            meta.example_en.as_deref(),
            Some("I saw him yesterday morning.")
        );

        let sent_card = make_card(CardType::Sentence, "我要一杯拿铁。", "I'd like a latte.");
        let s_meta = extract_warmup_card_meta(&sent_card, None, None);
        assert_eq!(s_meta.english_target, "I'd like a latte.");
        assert_eq!(s_meta.meaning_zh, "我要一杯拿铁。");

        let json_front = ListeningCardFront {
            material_id: Uuid::new_v4(),
            segment_id: None,
            audio_path: "sample.wav".into(),
            start_ms: 100,
            end_ms: 2500,
        }
        .to_json()
        .unwrap();
        let listen_card = make_card(CardType::Listening, &json_front, "Can I have the menu?");
        let l_meta = extract_warmup_card_meta(&listen_card, None, None);
        assert!(l_meta.listening_front.is_some());
        assert_eq!(l_meta.english_target, "Can I have the menu?");
        assert!(!l_meta.meaning_zh.contains('{'));
        assert!(!l_meta.english_target.contains('{'));

        let speak_card = make_card(
            CardType::Speaking,
            "Could I get an iced tea?",
            "Could I get an iced tea?",
        );
        let sp_meta = extract_warmup_card_meta(&speak_card, None, None);
        assert_eq!(sp_meta.english_target, "Could I get an iced tea?");
        assert_ne!(sp_meta.meaning_zh, sp_meta.english_target);
    }

    #[test]
    fn auto_mode_rotates_and_specializes_by_card_type() {
        let w = make_card(CardType::Word, "hello", "你好");
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Auto, &w, 0),
            WarmupDrillKind::Choice
        );
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Auto, &w, 1),
            WarmupDrillKind::Typing
        );
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Auto, &w, 2),
            WarmupDrillKind::Voice
        );

        let l = make_card(CardType::Listening, "{}", "Hello");
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Auto, &l, 0),
            WarmupDrillKind::Typing
        );

        let sp = make_card(CardType::Speaking, "Greet someone", "Hello there");
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Auto, &sp, 0),
            WarmupDrillKind::Voice
        );
        assert_eq!(
            resolve_warmup_drill_kind(WarmupModePreference::Typing, &sp, 0),
            WarmupDrillKind::Typing
        );
    }

    #[test]
    fn choice_challenge_is_deterministic_and_unique() {
        let lex = make_lexicon();
        let word_card = make_card(CardType::Word, "yesterday", "昨天");
        let ch1 = build_warmup_challenge(
            &word_card,
            None,
            std::slice::from_ref(&word_card),
            &lex,
            &[],
            WarmupModePreference::Choice,
            0,
        );
        let ch2 = build_warmup_challenge(
            &word_card,
            None,
            std::slice::from_ref(&word_card),
            &lex,
            &[],
            WarmupModePreference::Choice,
            0,
        );
        assert_eq!(ch1, ch2);
        let choice = ch1.choice.as_ref().unwrap();
        assert_eq!(choice.options.len(), 4);
        let unique: HashSet<_> = choice.options.iter().collect();
        assert_eq!(unique.len(), 4);
        assert_eq!(choice.options[choice.correct_index], "昨天");
        assert_eq!(
            ch1.cloze_example.as_deref(),
            Some("I saw him ____ morning.")
        );

        let ok = check_warmup_choice(choice, choice.correct_index);
        assert!(ok.is_correct());
        assert_eq!(ok.suggested_rating(false), Rating::Good);
        assert_eq!(ok.suggested_rating(true), Rating::Hard);

        let wrong_idx = (choice.correct_index + 1) % choice.options.len();
        let bad = check_warmup_choice(choice, wrong_idx);
        assert!(!bad.is_correct());
        assert_eq!(bad.suggested_rating(false), Rating::Again);
    }

    #[test]
    fn typing_hints_and_evaluators_work() {
        assert_eq!(build_typing_hint("yesterday", 0), "");
        assert_eq!(
            build_typing_hint("yesterday", 1),
            "y________（共 9 个字母）"
        );
        assert_eq!(build_typing_hint("yesterday", 2), "yest____y");
        assert_eq!(build_typing_hint("I'd like!", 1), "I'_ l___!");

        let t_ok = check_warmup_typing("yesterday", "  Yesterday ");
        assert!(t_ok.is_correct());
        let t_bad = check_warmup_typing("yesterday", "yesteray");
        assert!(!t_bad.is_correct());
        assert_eq!(t_bad.suggested_rating(false), Rating::Again);

        let v_ok = check_warmup_voice("yesterday", "Uh, yesterday.");
        assert!(v_ok.is_correct());
        let v_empty = check_warmup_voice("yesterday", "   ");
        assert!(!v_empty.is_correct());
        let v_bad = check_warmup_voice("I want a hot coffee", "I want tea");
        assert!(!v_bad.is_correct());

        assert_eq!(
            WarmupEvalOutcome::GaveUp.suggested_rating(false),
            Rating::Again
        );
        assert_eq!(
            WarmupEvalOutcome::VoiceSelfCheck.suggested_rating(true),
            Rating::Good
        );
    }
}
