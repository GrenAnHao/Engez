use crate::day_boundary::DayBoundary;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

use chrono::Duration;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::lexicon::LexiconEntry;
use crate::model::{Mistake, MistakeSource};
use crate::stats::utc_date_from_ms;

/// Canonical error-tag constants shared across capture hooks, storage, and UI.
pub struct MistakeErrorTag;

impl MistakeErrorTag {
    pub const SPELLING_TRANSPOSITION: &'static str = "spelling_transposition";
    pub const SPELLING_OMISSION: &'static str = "spelling_omission";
    pub const SPELLING_EXTRA_LETTER: &'static str = "spelling_extra_letter";
    pub const SPELLING_SUBSTITUTION: &'static str = "spelling_substitution";

    pub const LISTENING_LINKING: &'static str = "listening_linking";
    pub const LISTENING_WEAK_FORM: &'static str = "listening_weak_form";
    pub const LISTENING_UNKNOWN_WORD: &'static str = "listening_unknown_word";
    pub const LISTENING_TOO_FAST: &'static str = "listening_too_fast";

    pub const VOCAB_MEANING: &'static str = "vocab_meaning";
    pub const PRONUNCIATION_MINIMAL_PAIR: &'static str = "pronunciation_minimal_pair";
    pub const SPEAKING_MISSED_WORD: &'static str = "speaking_missed_word";
    pub const SPEAKING_EXPRESSION: &'static str = "speaking_expression";
    pub const GRAMMAR_USAGE: &'static str = "grammar_usage";
}

pub const LISTENING_CAUSE_TAGS: [(&str, &str); 4] = [
    (MistakeErrorTag::LISTENING_LINKING, "没听出连读"),
    (MistakeErrorTag::LISTENING_WEAK_FORM, "弱读漏了"),
    (MistakeErrorTag::LISTENING_UNKNOWN_WORD, "词不认识"),
    (MistakeErrorTag::LISTENING_TOO_FAST, "语速太快"),
];

pub const ALL_ERROR_TAGS: [(&str, &str); 13] = [
    (MistakeErrorTag::SPELLING_TRANSPOSITION, "字母换位"),
    (MistakeErrorTag::SPELLING_OMISSION, "漏字母"),
    (MistakeErrorTag::SPELLING_EXTRA_LETTER, "多字母"),
    (MistakeErrorTag::SPELLING_SUBSTITUTION, "字母替换"),
    (MistakeErrorTag::LISTENING_LINKING, "没听出连读"),
    (MistakeErrorTag::LISTENING_WEAK_FORM, "弱读漏了"),
    (MistakeErrorTag::LISTENING_UNKNOWN_WORD, "词不认识"),
    (MistakeErrorTag::LISTENING_TOO_FAST, "语速太快"),
    (MistakeErrorTag::VOCAB_MEANING, "词义混淆"),
    (MistakeErrorTag::PRONUNCIATION_MINIMAL_PAIR, "音标混淆"),
    (MistakeErrorTag::SPEAKING_MISSED_WORD, "跟读漏读/误读"),
    (MistakeErrorTag::SPEAKING_EXPRESSION, "表达不自然"),
    (MistakeErrorTag::GRAMMAR_USAGE, "语法错误"),
];

pub fn error_tag_label_zh(tag: &str) -> &'static str {
    match tag {
        MistakeErrorTag::SPELLING_TRANSPOSITION => "字母换位",
        MistakeErrorTag::SPELLING_OMISSION => "漏字母",
        MistakeErrorTag::SPELLING_EXTRA_LETTER => "多字母",
        MistakeErrorTag::SPELLING_SUBSTITUTION => "字母替换",
        MistakeErrorTag::LISTENING_LINKING => "没听出连读",
        MistakeErrorTag::LISTENING_WEAK_FORM => "弱读漏了",
        MistakeErrorTag::LISTENING_UNKNOWN_WORD => "词不认识",
        MistakeErrorTag::LISTENING_TOO_FAST => "语速太快",
        MistakeErrorTag::VOCAB_MEANING => "词义混淆",
        MistakeErrorTag::PRONUNCIATION_MINIMAL_PAIR => "音标混淆",
        MistakeErrorTag::SPEAKING_MISSED_WORD => "跟读漏读/误读",
        MistakeErrorTag::SPEAKING_EXPRESSION => "表达不自然",
        MistakeErrorTag::GRAMMAR_USAGE => "语法错误",
        "speaking" => "口语",
        "writing" => "写作",
        "listening" => "听力",
        "vocab" => "词汇",
        "spelling" => "拼写",
        "pronunciation" => "发音",
        "grammar" => "语法",
        _ => "其他",
    }
}

/// Result of deterministic spelling error pattern analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellingErrorPattern {
    pub tag: &'static str,
    pub detail_json: String,
}

/// Classifies a learner's misspelled word against the expected spelling into
/// transposition (`receive` vs `recieve`), omission, extra letter, or substitution.
pub fn classify_spelling_error(expected: &str, actual: &str) -> SpellingErrorPattern {
    let exp = expected.trim().to_ascii_lowercase();
    let act = actual.trim().to_ascii_lowercase();
    let exp_chars: Vec<char> = exp.chars().collect();
    let act_chars: Vec<char> = act.chars().collect();

    let tag = if exp_chars.len() == act_chars.len() && exp_chars.len() >= 2 {
        let diffs: Vec<usize> = exp_chars
            .iter()
            .zip(act_chars.iter())
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        if diffs.len() == 2
            && diffs[1] == diffs[0] + 1
            && exp_chars[diffs[0]] == act_chars[diffs[1]]
            && exp_chars[diffs[1]] == act_chars[diffs[0]]
        {
            MistakeErrorTag::SPELLING_TRANSPOSITION
        } else {
            MistakeErrorTag::SPELLING_SUBSTITUTION
        }
    } else if act_chars.len() + 1 == exp_chars.len() && is_one_deletion(&exp_chars, &act_chars) {
        MistakeErrorTag::SPELLING_OMISSION
    } else if exp_chars.len() + 1 == act_chars.len() && is_one_deletion(&act_chars, &exp_chars) {
        MistakeErrorTag::SPELLING_EXTRA_LETTER
    } else if act_chars.len() < exp_chars.len() {
        MistakeErrorTag::SPELLING_OMISSION
    } else if act_chars.len() > exp_chars.len() {
        MistakeErrorTag::SPELLING_EXTRA_LETTER
    } else {
        MistakeErrorTag::SPELLING_SUBSTITUTION
    };

    let detail_json = serde_json::json!({
        "expected": exp,
        "attempt": act,
        "pattern": tag,
    })
    .to_string();

    SpellingErrorPattern { tag, detail_json }
}

fn is_one_deletion(longer: &[char], shorter: &[char]) -> bool {
    if longer.len() != shorter.len() + 1 {
        return false;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut skipped = false;
    while i < longer.len() && j < shorter.len() {
        if longer[i] == shorter[j] {
            i += 1;
            j += 1;
        } else if !skipped {
            skipped = true;
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Normalizes a mistake's corrected text for deduplication.
pub fn normalize_mistake_key(corrected: &str) -> String {
    let collapsed = corrected
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    collapsed
        .trim_end_matches(['.', ',', '!', '?', ';', ':', '\'', '"', '。', '！', '？'])
        .to_owned()
}

/// Canonical deduplication tuple `(source, normalized_corrected, phoneme_pair_key)`.
pub fn mistake_dedup_key(
    source: Option<MistakeSource>,
    corrected: &str,
    phoneme_pair_key: Option<&str>,
) -> (String, String, String) {
    (
        source.map(|s| s.as_str().to_owned()).unwrap_or_default(),
        normalize_mistake_key(corrected),
        phoneme_pair_key
            .map(|k| k.trim().to_ascii_lowercase())
            .unwrap_or_default(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MistakeTagInsight {
    pub tag: String,
    pub label_zh: String,
    pub weighted_count: u32,
    pub item_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MistakeInsights {
    pub top_weekly_tags: Vec<MistakeTagInsight>,
    pub unresolved_count: usize,
    pub resolved_count: usize,
    pub by_source: BTreeMap<MistakeSource, usize>,
}

/// Aggregates rolling 7-UTC-day mistake insights weighted by `occurrence_count`.
pub fn compute_mistake_insights(mistakes: &[Mistake], now_ms: i64) -> MistakeInsights {
    compute_mistake_insights_with_boundary(mistakes, now_ms, DayBoundary::UTC)
}

pub fn compute_mistake_insights_with_boundary(
    mistakes: &[Mistake],
    now_ms: i64,
    boundary: DayBoundary,
) -> MistakeInsights {
    let today = boundary.date_from_ms(now_ms);
    let week_start = today.map(|d| d - Duration::days(6));
    let mut agg: BTreeMap<String, (u32, usize)> = BTreeMap::new();
    let mut unresolved_count = 0usize;
    let mut resolved_count = 0usize;
    let mut by_source: BTreeMap<MistakeSource, usize> = BTreeMap::new();

    for m in mistakes {
        if m.resolved {
            resolved_count += 1;
        } else {
            unresolved_count += 1;
            if let Some(src) = m.source {
                *by_source.entry(src).or_insert(0) += 1;
            }
        }

        let ts = m.updated_at.max(m.created_at);
        let in_window = match (boundary.date_from_ms(ts), week_start, today) {
            (Some(day), Some(start), Some(end)) => day >= start && day <= end,
            _ => false,
        };
        if !in_window {
            continue;
        }
        let key = m
            .error_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                m.error_type
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| m.source.map(MistakeSource::as_str))
            .unwrap_or("other")
            .to_owned();
        let entry = agg.entry(key).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(m.occurrence_count.max(1));
        entry.1 += 1;
    }

    let mut top: Vec<MistakeTagInsight> = agg
        .into_iter()
        .map(|(tag, (weighted_count, item_count))| MistakeTagInsight {
            label_zh: error_tag_label_zh(&tag).to_owned(),
            tag,
            weighted_count,
            item_count,
        })
        .collect();
    top.sort_by(|a, b| {
        b.weighted_count
            .cmp(&a.weighted_count)
            .then_with(|| b.item_count.cmp(&a.item_count))
            .then_with(|| a.tag.cmp(&b.tag))
    });
    top.truncate(5);

    MistakeInsights {
        top_weekly_tags: top,
        unresolved_count,
        resolved_count,
        by_source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemediationDrillKind {
    Choice,
    Spelling,
    Dictation,
    MinimalPairLink,
}

impl RemediationDrillKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Spelling => "spelling",
            Self::Dictation => "dictation",
            Self::MinimalPairLink => "minimal_pair_link",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Choice => "选择题",
            Self::Spelling => "拼写题",
            Self::Dictation => "听写题",
            Self::MinimalPairLink => "辨音跳转",
        }
    }
}

impl fmt::Display for RemediationDrillKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RemediationDrillKind {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "choice" => Ok(Self::Choice),
            "spelling" => Ok(Self::Spelling),
            "dictation" => Ok(Self::Dictation),
            "minimal_pair_link" => Ok(Self::MinimalPairLink),
            other => Err(CoreError::InvalidEnumValue {
                kind: "mistake.last_drill_kind",
                value: other.to_owned(),
            }),
        }
    }
}

/// Selects the next remediation drill format, rotating away from `last_drill_kind`.
pub fn next_remediation_drill_kind(
    source: Option<MistakeSource>,
    last_drill_kind: Option<&str>,
    has_pair_key: bool,
) -> RemediationDrillKind {
    if source == Some(MistakeSource::Pronunciation) && has_pair_key {
        return RemediationDrillKind::MinimalPairLink;
    }
    let last = last_drill_kind.and_then(|s| RemediationDrillKind::from_str(s).ok());
    let cycle: &[RemediationDrillKind] = match source {
        Some(MistakeSource::Vocab) | Some(MistakeSource::Spelling) => &[
            RemediationDrillKind::Spelling,
            RemediationDrillKind::Choice,
            RemediationDrillKind::Dictation,
        ],
        Some(MistakeSource::Listening)
        | Some(MistakeSource::Speaking)
        | Some(MistakeSource::Writing)
        | Some(MistakeSource::Grammar)
        | Some(MistakeSource::Pronunciation)
        | None => &[
            RemediationDrillKind::Dictation,
            RemediationDrillKind::Choice,
        ],
    };

    if let Some(prev) = last {
        for candidate in cycle {
            if *candidate != prev {
                return *candidate;
            }
        }
    }
    cycle[0]
}

/// Applies the cross-day 3-streak mastery rule to a mistake record.
/// Returns `(updated_mistake, incremented_streak)`.
pub fn apply_remediation_transition(
    mistake: &Mistake,
    passed: bool,
    drill_kind: RemediationDrillKind,
    now_ms: i64,
) -> (Mistake, bool) {
    apply_remediation_transition_impl(
        mistake,
        passed,
        drill_kind,
        now_ms,
        utc_date_from_ms(now_ms),
    )
}

pub fn apply_remediation_transition_with_date(
    mistake: &Mistake,
    passed: bool,
    drill_kind: RemediationDrillKind,
    now_ms: i64,
    today_date: chrono::NaiveDate,
) -> (Mistake, bool) {
    apply_remediation_transition_impl(mistake, passed, drill_kind, now_ms, Some(today_date))
}

fn apply_remediation_transition_impl(
    mistake: &Mistake,
    passed: bool,
    drill_kind: RemediationDrillKind,
    now_ms: i64,
    today_date: Option<chrono::NaiveDate>,
) -> (Mistake, bool) {
    let mut updated = mistake.clone();
    let today = today_date.map(|d| d.format("%Y-%m-%d").to_string());
    let mut incremented_streak = false;

    if passed {
        if today.is_some() && updated.last_practiced_day != today {
            updated.correct_streak = updated.correct_streak.saturating_add(1);
            updated.last_practiced_day = today;
            incremented_streak = true;
        }
        if updated.correct_streak >= 3 {
            updated.resolved = true;
        }
    } else {
        updated.correct_streak = 0;
        updated.resolved = false;
        updated.occurrence_count = updated.occurrence_count.max(1).saturating_add(1);
        updated.last_practiced_day = today;
    }

    updated.last_drill_kind = Some(drill_kind.as_str().to_owned());
    updated.updated_at = now_ms;
    (updated, incremented_streak)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemediationItem {
    pub mistake_id: Uuid,
    pub source: Option<MistakeSource>,
    pub error_tag: Option<String>,
    pub phoneme_pair_key: Option<String>,
    pub drill_kind: RemediationDrillKind,
    pub prompt_zh: String,
    pub target_text: String,
    pub original_text: String,
    pub options: Vec<String>,
    pub correct_idx: usize,
    pub correct_streak: u32,
}

#[derive(Debug, Clone)]
pub struct MistakeRemediationSession {
    pub items: Vec<RemediationItem>,
    pub index: usize,
    pub passed_count: usize,
    pub answered_count: usize,
}

impl MistakeRemediationSession {
    /// Builds a fully offline format-rotating remediation queue from unresolved mistakes.
    pub fn build(mistakes: &[Mistake], lexicon: &[LexiconEntry]) -> Self {
        let unresolved: Vec<&Mistake> = mistakes
            .iter()
            .filter(|m| !m.resolved && !m.corrected.trim().is_empty())
            .collect();

        let mut items = Vec::with_capacity(unresolved.len());
        for (idx, m) in unresolved.iter().enumerate() {
            let has_pair = m
                .phoneme_pair_key
                .as_deref()
                .is_some_and(|k| !k.trim().is_empty());
            let drill_kind =
                next_remediation_drill_kind(m.source, m.last_drill_kind.as_deref(), has_pair);
            let target = m.corrected.trim().to_owned();
            let prompt_zh = if let Some(tag) = m.error_tag.as_deref() {
                format!(
                    "[{} · {}] {}",
                    m.source.map(MistakeSource::label_zh).unwrap_or("综合"),
                    error_tag_label_zh(tag),
                    if m.original.trim().is_empty() || m.original.trim() == target {
                        "请根据提示作答"
                    } else {
                        m.original.trim()
                    }
                )
            } else {
                format!(
                    "[{}] {}",
                    m.source.map(MistakeSource::label_zh).unwrap_or("综合"),
                    if m.original.trim().is_empty() {
                        "请根据音频或提示作答"
                    } else {
                        m.original.trim()
                    }
                )
            };

            let (options, correct_idx) = if drill_kind == RemediationDrillKind::Choice {
                build_remediation_choices(m, &unresolved, lexicon, idx)
            } else {
                (Vec::new(), 0)
            };

            items.push(RemediationItem {
                mistake_id: m.id,
                source: m.source,
                error_tag: m.error_tag.clone(),
                phoneme_pair_key: m.phoneme_pair_key.clone(),
                drill_kind,
                prompt_zh,
                target_text: target,
                original_text: m.original.clone(),
                options,
                correct_idx,
                correct_streak: m.correct_streak,
            });
        }

        Self {
            items,
            index: 0,
            passed_count: 0,
            answered_count: 0,
        }
    }

    pub fn current(&self) -> Option<&RemediationItem> {
        self.items.get(self.index)
    }

    pub fn is_finished(&self) -> bool {
        self.index >= self.items.len()
    }

    pub fn record_result(&mut self, passed: bool) {
        self.answered_count += 1;
        if passed {
            self.passed_count += 1;
        }
    }

    pub fn advance(&mut self) {
        if self.index < self.items.len() {
            self.index += 1;
        }
    }
}

fn build_remediation_choices(
    target: &Mistake,
    pool: &[&Mistake],
    lexicon: &[LexiconEntry],
    seed_idx: usize,
) -> (Vec<String>, usize) {
    let correct = target.corrected.trim().to_owned();
    let mut opts = vec![correct.clone()];
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(correct.to_ascii_lowercase());

    // Prefer the learner's own wrong attempt as a strong distractor.
    let orig = target.original.trim();
    if !orig.is_empty()
        && orig.len() <= 80
        && !orig.eq_ignore_ascii_case(&correct)
        && seen.insert(orig.to_ascii_lowercase())
    {
        opts.push(orig.to_owned());
    }

    for cand in pool {
        if opts.len() >= 4 {
            break;
        }
        let text = cand.corrected.trim();
        if !text.is_empty() && seen.insert(text.to_ascii_lowercase()) {
            opts.push(text.to_owned());
        }
    }

    for entry in lexicon.iter().skip((seed_idx * 7) % lexicon.len().max(1)) {
        if opts.len() >= 4 {
            break;
        }
        let text = entry.lemma.trim();
        if !text.is_empty() && seen.insert(text.to_ascii_lowercase()) {
            opts.push(text.to_owned());
        }
    }

    // Deterministic Fisher-Yates shuffle keyed by mistake id and index.
    let mut rng =
        target.id.as_u128() as u64 ^ ((seed_idx as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    if rng == 0 {
        rng = 0x5555_aaaa_1234_5678;
    }
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for i in (1..opts.len()).rev() {
        let j = (next() as usize) % (i + 1);
        opts.swap(i, j);
    }

    let correct_idx = opts.iter().position(|o| o == &correct).unwrap_or(0);
    (opts, correct_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone, Utc};

    fn ts(y: i32, m: u32, d: u32, h: u32) -> i64 {
        let dt = NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, 0, 0)
            .unwrap();
        Utc.from_utc_datetime(&dt).timestamp_millis()
    }

    fn sample_mistake(source: MistakeSource, corrected: &str, created_at: i64) -> Mistake {
        Mistake {
            id: Uuid::new_v4(),
            original: "wrong".to_owned(),
            corrected: corrected.to_owned(),
            error_type: None,
            source: Some(source),
            material_id: None,
            created_at,
            resolved: false,
            error_tag: None,
            phoneme_pair_key: None,
            detail_json: None,
            occurrence_count: 1,
            correct_streak: 0,
            last_practiced_day: None,
            last_drill_kind: None,
            updated_at: created_at,
        }
    }

    #[test]
    fn classifies_spelling_patterns_deterministically() {
        assert_eq!(
            classify_spelling_error("receive", "recieve").tag,
            MistakeErrorTag::SPELLING_TRANSPOSITION
        );
        assert_eq!(
            classify_spelling_error("tomorrow", "tomorow").tag,
            MistakeErrorTag::SPELLING_OMISSION
        );
        assert_eq!(
            classify_spelling_error("until", "untill").tag,
            MistakeErrorTag::SPELLING_EXTRA_LETTER
        );
        assert_eq!(
            classify_spelling_error("their", "thair").tag,
            MistakeErrorTag::SPELLING_SUBSTITUTION
        );
        let p = classify_spelling_error("Receive", "recieve ");
        assert!(p.detail_json.contains("spelling_transposition"));
    }

    #[test]
    fn weekly_insights_weight_by_occurrence_and_exclude_old_rows() {
        let now = ts(2026, 12, 26, 12);
        let mut m1 = sample_mistake(MistakeSource::Spelling, "receive", ts(2026, 12, 25, 9));
        m1.error_tag = Some(MistakeErrorTag::SPELLING_TRANSPOSITION.to_owned());
        m1.occurrence_count = 4;

        let mut m2 = sample_mistake(
            MistakeSource::Listening,
            "good morning",
            ts(2026, 12, 24, 9),
        );
        m2.error_tag = Some(MistakeErrorTag::LISTENING_LINKING.to_owned());
        m2.occurrence_count = 2;

        let mut old = sample_mistake(MistakeSource::Vocab, "apple", ts(2026, 12, 10, 9));
        old.error_tag = Some(MistakeErrorTag::VOCAB_MEANING.to_owned());
        old.occurrence_count = 99;

        let insights = compute_mistake_insights(&[m1, m2, old], now);
        assert_eq!(insights.unresolved_count, 3);
        assert_eq!(insights.top_weekly_tags.len(), 2);
        assert_eq!(
            insights.top_weekly_tags[0].tag,
            MistakeErrorTag::SPELLING_TRANSPOSITION
        );
        assert_eq!(insights.top_weekly_tags[0].weighted_count, 4);
        assert_eq!(
            insights.top_weekly_tags[1].tag,
            MistakeErrorTag::LISTENING_LINKING
        );
        assert_eq!(insights.top_weekly_tags[1].weighted_count, 2);
    }

    #[test]
    fn remediation_rotates_formats_and_requires_three_distinct_utc_days() {
        assert_eq!(
            next_remediation_drill_kind(Some(MistakeSource::Vocab), Some("choice"), false),
            RemediationDrillKind::Spelling
        );
        assert_eq!(
            next_remediation_drill_kind(Some(MistakeSource::Spelling), Some("spelling"), false),
            RemediationDrillKind::Choice
        );
        assert_eq!(
            next_remediation_drill_kind(Some(MistakeSource::Listening), Some("dictation"), false),
            RemediationDrillKind::Choice
        );
        assert_eq!(
            next_remediation_drill_kind(Some(MistakeSource::Pronunciation), None, true),
            RemediationDrillKind::MinimalPairLink
        );

        let m0 = sample_mistake(MistakeSource::Spelling, "receive", ts(2026, 12, 20, 8));
        // Day 1 pass
        let (m1, inc1) = apply_remediation_transition(
            &m0,
            true,
            RemediationDrillKind::Spelling,
            ts(2026, 12, 21, 9),
        );
        assert!(inc1);
        assert_eq!(m1.correct_streak, 1);
        assert!(!m1.resolved);

        // Day 1 second pass must not double-count
        let (m1b, inc1b) = apply_remediation_transition(
            &m1,
            true,
            RemediationDrillKind::Choice,
            ts(2026, 12, 21, 20),
        );
        assert!(!inc1b);
        assert_eq!(m1b.correct_streak, 1);
        assert_eq!(m1b.last_drill_kind.as_deref(), Some("choice"));

        // Day 2 pass
        let (m2, inc2) = apply_remediation_transition(
            &m1b,
            true,
            RemediationDrillKind::Spelling,
            ts(2026, 12, 22, 9),
        );
        assert!(inc2);
        assert_eq!(m2.correct_streak, 2);
        assert!(!m2.resolved);

        // Day 3 fail resets streak
        let (m_fail, inc_fail) = apply_remediation_transition(
            &m2,
            false,
            RemediationDrillKind::Choice,
            ts(2026, 12, 23, 9),
        );
        assert!(!inc_fail);
        assert_eq!(m_fail.correct_streak, 0);
        assert!(!m_fail.resolved);
        assert_eq!(m_fail.occurrence_count, 2);

        // Three fresh distinct days resolve automatically
        let (d1, _) = apply_remediation_transition(
            &m_fail,
            true,
            RemediationDrillKind::Spelling,
            ts(2026, 12, 24, 9),
        );
        let (d2, _) = apply_remediation_transition(
            &d1,
            true,
            RemediationDrillKind::Choice,
            ts(2026, 12, 25, 9),
        );
        let (d3, _) = apply_remediation_transition(
            &d2,
            true,
            RemediationDrillKind::Dictation,
            ts(2026, 12, 26, 9),
        );
        assert_eq!(d3.correct_streak, 3);
        assert!(d3.resolved);
    }

    #[test]
    fn dedup_key_normalizes_case_spaces_and_punctuation() {
        let a = mistake_dedup_key(Some(MistakeSource::Listening), "  Hello,   World! ", None);
        let b = mistake_dedup_key(Some(MistakeSource::Listening), "hello, world", None);
        assert_eq!(a, b);
        assert_eq!(a.0, "listening");
        assert_eq!(a.1, "hello, world");
    }
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

/// Human-readable Chinese tag label for a mistake: prefers structured `error_tag` Chinese names,
/// otherwise maps legacy/free-form `error_type` strings (never exposing raw English slugs on UI).
pub fn mistake_display_tag_label(m: &Mistake) -> String {
    if let Some(et) = m
        .error_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lbl = error_tag_label_zh(et);
        if lbl != "其他" {
            return lbl.to_owned();
        }
    }
    if let Some(raw) = m
        .error_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lower = raw.to_ascii_lowercase();
        let mapped = match lower.as_str() {
            "spelling" => Some("拼写"),
            "grammar" => Some("语法"),
            "grammar_usage" => Some("语法错误"),
            "tense" => Some("时态"),
            "article" | "articles" => Some("冠词"),
            "preposition" => Some("介词"),
            "capitalization/punctuation" => Some("大小写/标点"),
            "capitalization" => Some("大小写"),
            "punctuation" => Some("标点"),
            "vocabulary" | "word_choice" | "word_meaning" => Some("词义辨析"),
            "collocation" => Some("搭配"),
            "expression" | "wording" => Some("表达"),
            "pronunciation" => Some("发音"),
            "fluency" => Some("流利度"),
            "listening" => Some("听力"),
            "speaking" => Some("口语"),
            "writing" => Some("写作"),
            "vocab" => Some("词汇"),
            _ => None,
        };
        if let Some(lbl) = mapped {
            return lbl.to_owned();
        }
        if contains_cjk(raw) {
            return raw.to_owned();
        }
    }
    m.source
        .map(|s| s.label_zh().to_owned())
        .unwrap_or_else(|| "其他".to_owned())
}

/// Compact `(primary_text, optional_secondary_text)` content lines for dense mistake list rows.
/// Uses one line for short word/phrase fixes and clear target-vs-misselected labels for vocab items.
pub fn mistake_summary_text(m: &Mistake) -> (String, Option<String>) {
    let orig = m.original.trim();
    let corr = m.corrected.trim();
    let is_vocab_choice = m.source == Some(MistakeSource::Vocab)
        || m.error_tag.as_deref() == Some(MistakeErrorTag::VOCAB_MEANING)
        || m.error_type.as_deref() == Some("词义混淆");

    if is_vocab_choice && contains_cjk(orig) && !contains_cjk(corr) {
        if orig.chars().count() <= 36 {
            return (format!("目标词：{corr}  ·  误选释义：{orig}"), None);
        }
        return (format!("目标词：{corr}"), Some(format!("误选释义：{orig}")));
    }

    if orig.chars().count() <= 44 && corr.chars().count() <= 44 {
        return (format!("{orig}  →  {corr}"), None);
    }

    (format!("原句：{orig}"), Some(format!("建议：{corr}")))
}

#[cfg(test)]
mod display_label_tests {
    use super::*;
    use uuid::Uuid;

    fn base_mistake() -> Mistake {
        Mistake {
            id: Uuid::new_v4(),
            original: String::new(),
            corrected: String::new(),
            error_type: None,
            source: Some(MistakeSource::Vocab),
            material_id: None,
            created_at: 1,
            resolved: false,
            error_tag: None,
            phoneme_pair_key: None,
            detail_json: None,
            occurrence_count: 1,
            correct_streak: 0,
            last_practiced_day: None,
            last_drill_kind: None,
            updated_at: 1,
        }
    }

    #[test]
    fn tag_labels_map_raw_english_and_chinese_error_types_cleanly() {
        let mut m = base_mistake();
        m.error_type = Some("spelling".to_owned());
        assert_eq!(mistake_display_tag_label(&m), "拼写");
        m.error_type = Some("grammar".to_owned());
        assert_eq!(mistake_display_tag_label(&m), "语法");
        m.error_type = Some("capitalization/punctuation".to_owned());
        assert_eq!(mistake_display_tag_label(&m), "大小写/标点");

        // Structured error_tag takes precedence and gives precise Chinese label.
        m.error_type = Some("spelling".to_owned());
        m.error_tag = Some(MistakeErrorTag::SPELLING_SUBSTITUTION.to_owned());
        assert_eq!(mistake_display_tag_label(&m), "字母替换");

        // Chinese free-form error_type preserved cleanly.
        m.error_tag = None;
        m.error_type = Some("词义混淆".to_owned());
        assert_eq!(mistake_display_tag_label(&m), "词义混淆");

        // Unknown English error_type falls back to source label, never raw English.
        m.error_type = Some("some_unknown_slug".to_owned());
        assert_eq!(mistake_display_tag_label(&m), "词汇");
    }

    #[test]
    fn summary_text_keeps_short_mistakes_on_one_line_and_labels_vocab_semantics() {
        let mut m = base_mistake();
        m.original = "conj. 和, 与; [计] 与".to_owned();
        m.corrected = "be".to_owned();
        m.error_type = Some("词义混淆".to_owned());
        let (p, s) = mistake_summary_text(&m);
        assert_eq!(p, "目标词：be  ·  误选释义：conj. 和, 与; [计] 与");
        assert!(s.is_none(), "short vocab gloss fits on one line");

        m.source = Some(MistakeSource::Spelling);
        m.original = "beybey".to_owned();
        m.corrected = "bye-bye".to_owned();
        let (p2, s2) = mistake_summary_text(&m);
        assert!(p2.contains("beybey") && p2.contains("bye-bye") && p2.contains('→'));
        assert!(s2.is_none());

        let long_sentence = "This is a fairly long English sentence that definitely exceeds forty-four characters easily.";
        m.original = long_sentence.to_owned();
        m.corrected =
            "Corrected version of this longer sentence also exceeds forty-four characters easily."
                .to_owned();
        let (p3, s3) = mistake_summary_text(&m);
        assert!(p3.starts_with("原句："));
        assert!(s3.unwrap().starts_with("建议："));
    }
}
