use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::profile::CefrLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WordFamiliarity {
    #[default]
    New,
    Learning,
    Known,
    Ignored,
}

impl WordFamiliarity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Learning => "learning",
            Self::Known => "known",
            Self::Ignored => "ignored",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::New => "陌生",
            Self::Learning => "学习中",
            Self::Known => "已掌握",
            Self::Ignored => "已忽略",
        }
    }
}

impl fmt::Display for WordFamiliarity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WordFamiliarity {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "new" => Ok(Self::New),
            "learning" => Ok(Self::Learning),
            "known" => Ok(Self::Known),
            "ignored" => Ok(Self::Ignored),
            other => Err(CoreError::InvalidEnumValue {
                kind: "word_state",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexiconEntry {
    pub lemma: String,
    #[serde(default)]
    pub phonetic: Option<String>,
    #[serde(default)]
    pub pos: Option<String>,
    pub zh_meaning: String,
    #[serde(default)]
    pub en_brief: Option<String>,
    #[serde(default)]
    pub cefr: Option<CefrLevel>,
    #[serde(default)]
    pub freq_rank: Option<i32>,
    #[serde(default)]
    pub example_en: Option<String>,
    #[serde(default)]
    pub example_zh: Option<String>,
    /// ECDICT space-separated tags (`cet4 cet6 ky ...`), present on extended offline entries.
    #[serde(default)]
    pub tag: Option<String>,
    /// ECDICT `/`-separated `k:v` exchange string (`p:.../d:.../i:.../s:...`), optional.
    #[serde(default)]
    pub exchange: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWordState {
    pub lemma: String,
    pub surface_sample: Option<String>,
    pub state: WordFamiliarity,
    pub seen_count: i32,
    pub lookup_count: i32,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextToken {
    pub raw: String,
    pub normalized: Option<String>,
    pub is_word: bool,
}

/// Splits English prose into alternating word and non-word tokens while preserving exact text.
pub fn tokenize_for_reading(input: &str) -> Vec<TextToken> {
    let mut tokens = Vec::new();
    let mut buf = String::new();
    let mut in_word = false;

    for ch in input.chars() {
        let is_word_char = ch.is_ascii_alphabetic() || (in_word && (ch == '\'' || ch == '-'));
        if ch.is_ascii_alphabetic() {
            if !in_word && !buf.is_empty() {
                tokens.push(TextToken {
                    raw: std::mem::take(&mut buf),
                    normalized: None,
                    is_word: false,
                });
            }
            in_word = true;
            buf.push(ch);
        } else if is_word_char {
            buf.push(ch);
        } else {
            if in_word && !buf.is_empty() {
                let raw = std::mem::take(&mut buf);
                let trimmed = raw.trim_end_matches(['\'', '-']);
                let trailing = &raw[trimmed.len()..];
                let norm = trimmed.to_ascii_lowercase();
                if !trimmed.is_empty() {
                    tokens.push(TextToken {
                        raw: trimmed.to_owned(),
                        normalized: Some(norm),
                        is_word: true,
                    });
                }
                if !trailing.is_empty() {
                    buf.push_str(trailing);
                }
                in_word = false;
            }
            buf.push(ch);
        }
    }

    if !buf.is_empty() {
        if in_word {
            let trimmed = buf.trim_end_matches(['\'', '-']).to_owned();
            let trailing = buf[trimmed.len()..].to_owned();
            if !trimmed.is_empty() {
                tokens.push(TextToken {
                    normalized: Some(trimmed.to_ascii_lowercase()),
                    raw: trimmed,
                    is_word: true,
                });
            }
            if !trailing.is_empty() {
                tokens.push(TextToken {
                    raw: trailing,
                    normalized: None,
                    is_word: false,
                });
            }
        } else {
            tokens.push(TextToken {
                raw: buf,
                normalized: None,
                is_word: false,
            });
        }
    }

    tokens
}

fn push_unique(out: &mut Vec<String>, s: impl Into<String>) {
    let val = s.into();
    if !val.is_empty() && !out.iter().any(|existing| existing == &val) {
        out.push(val);
    }
}

fn irregular_lemma(word: &str) -> Option<&'static str> {
    Some(match word {
        "am" | "is" | "are" | "was" | "were" | "been" | "being" => "be",
        "went" | "gone" | "goes" => "go",
        "did" | "done" | "does" => "do",
        "had" | "has" | "having" => "have",
        "made" => "make",
        "said" => "say",
        "saw" | "seen" => "see",
        "came" => "come",
        "took" | "taken" => "take",
        "got" | "gotten" => "get",
        "gave" | "given" => "give",
        "knew" | "known" => "know",
        "thought" => "think",
        "found" => "find",
        "told" => "tell",
        "became" => "become",
        "left" => "leave",
        "felt" => "feel",
        "brought" => "bring",
        "began" | "begun" => "begin",
        "kept" => "keep",
        "held" => "hold",
        "wrote" | "written" => "write",
        "stood" => "stand",
        "heard" => "hear",
        "meant" => "mean",
        "met" => "meet",
        "ran" => "run",
        "paid" => "pay",
        "sat" => "sit",
        "spoke" | "spoken" => "speak",
        "led" => "lead",
        "grew" | "grown" => "grow",
        "lost" => "lose",
        "fell" | "fallen" => "fall",
        "sent" => "send",
        "built" => "build",
        "understood" => "understand",
        "drew" | "drawn" => "draw",
        "broke" | "broken" => "break",
        "spent" => "spend",
        "rose" | "risen" => "rise",
        "drove" | "driven" => "drive",
        "bought" => "buy",
        "wore" | "worn" => "wear",
        "chose" | "chosen" => "choose",
        "caught" => "catch",
        "taught" => "teach",
        "ate" | "eaten" => "eat",
        "drank" | "drunk" => "drink",
        "sang" | "sung" => "sing",
        "flew" | "flown" => "fly",
        "forgot" | "forgotten" => "forget",
        "won" => "win",
        "sold" => "sell",
        "fought" => "fight",
        "threw" | "thrown" => "throw",
        "children" => "child",
        "men" => "man",
        "women" => "woman",
        "people" => "person",
        "feet" => "foot",
        "teeth" => "tooth",
        "mice" => "mouse",
        "better" | "best" => "good",
        "worse" | "worst" => "bad",
        "further" | "farther" => "far",
        _ => return None,
    })
}

fn ends_with_single_cvc(stem: &str) -> bool {
    let bytes = stem.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let is_vowel = |b: u8| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u');
    let last = bytes[bytes.len() - 1];
    let prev = bytes[bytes.len() - 2];
    last.is_ascii_lowercase()
        && !is_vowel(last)
        && !matches!(last, b'w'..=b'y')
        && is_vowel(prev)
        && (bytes.len() == 2 || !is_vowel(bytes[bytes.len() - 3]))
}

/// Produces ordered, deduplicated lowercase lemma candidates for an English surface word.
pub fn lemmatize_candidates(surface: &str) -> Vec<String> {
    let clean = surface
        .trim()
        .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '-' && c != '\'')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    push_unique(&mut out, clean.clone());

    if let Some(base) = clean.strip_suffix("'s") {
        push_unique(&mut out, base.to_owned());
    }
    if let Some(irr) = irregular_lemma(&clean) {
        push_unique(&mut out, irr);
    }

    // Plural / 3rd-person singular rules
    if let Some(stem) = clean.strip_suffix("ies")
        && stem.len() >= 2
    {
        push_unique(&mut out, format!("{stem}y"));
    }
    if let Some(stem) = clean.strip_suffix("es")
        && stem.len() >= 2
    {
        let takes_es = stem.ends_with("ss")
            || stem.ends_with("sh")
            || stem.ends_with("ch")
            || stem.ends_with('x')
            || stem.ends_with('z')
            || stem.ends_with('o');
        if takes_es {
            push_unique(&mut out, stem.to_owned());
            push_unique(&mut out, format!("{stem}e"));
        } else {
            push_unique(&mut out, format!("{stem}e"));
            push_unique(&mut out, stem.to_owned());
        }
    }
    if let Some(stem) = clean.strip_suffix('s')
        && !clean.ends_with("ss")
        && stem.len() >= 2
    {
        push_unique(&mut out, stem.to_owned());
    }

    // Past / participle rules
    if let Some(stem) = clean.strip_suffix("ied")
        && stem.len() >= 2
    {
        push_unique(&mut out, format!("{stem}y"));
    }
    if let Some(stem) = clean.strip_suffix("ed")
        && stem.len() >= 2
    {
        if ends_with_single_cvc(stem) {
            push_unique(&mut out, format!("{stem}e"));
            push_unique(&mut out, stem.to_owned());
        } else {
            push_unique(&mut out, stem.to_owned());
            push_unique(&mut out, format!("{stem}e"));
        }
        let bytes = stem.as_bytes();
        if bytes.len() >= 2
            && bytes[bytes.len() - 1].is_ascii_lowercase()
            && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
        {
            push_unique(&mut out, stem[..stem.len() - 1].to_owned());
        }
    }

    // Progressive rules
    if let Some(stem) = clean.strip_suffix("ing")
        && stem.len() >= 2
    {
        if ends_with_single_cvc(stem) {
            push_unique(&mut out, format!("{stem}e"));
            push_unique(&mut out, stem.to_owned());
        } else {
            push_unique(&mut out, stem.to_owned());
            push_unique(&mut out, format!("{stem}e"));
        }
        let bytes = stem.as_bytes();
        if bytes.len() >= 2
            && bytes[bytes.len() - 1].is_ascii_lowercase()
            && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
        {
            push_unique(&mut out, stem[..stem.len() - 1].to_owned());
        }
    }

    // Comparative / superlative rules
    if let Some(stem) = clean.strip_suffix("ier")
        && stem.len() >= 2
    {
        push_unique(&mut out, format!("{stem}y"));
    }
    if let Some(stem) = clean.strip_suffix("iest")
        && stem.len() >= 2
    {
        push_unique(&mut out, format!("{stem}y"));
    }
    if let Some(stem) = clean.strip_suffix("er")
        && stem.len() >= 3
    {
        push_unique(&mut out, stem.to_owned());
        push_unique(&mut out, format!("{stem}e"));
    }
    if let Some(stem) = clean.strip_suffix("est")
        && stem.len() >= 3
    {
        push_unique(&mut out, stem.to_owned());
        push_unique(&mut out, format!("{stem}e"));
    }

    out
}

/// Estimates active vocabulary size from pre-aggregated word-state counts.
pub fn estimate_vocab_from_counts(known: i32, learning: i32, placement_est: Option<i32>) -> i32 {
    let tracked_gain = known + (learning / 2);
    match placement_est {
        Some(base) => base.max(0) + tracked_gain,
        None => tracked_gain,
    }
}

/// Estimates active vocabulary size combining placement baseline and tracked word states.
pub fn estimate_vocab_size(states: &[UserWordState], placement_est: Option<i32>) -> i32 {
    let known = states
        .iter()
        .filter(|s| s.state == WordFamiliarity::Known)
        .count() as i32;
    let learning = states
        .iter()
        .filter(|s| s.state == WordFamiliarity::Learning)
        .count() as i32;
    estimate_vocab_from_counts(known, learning, placement_est)
}

fn strip_bracketed_notes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '（' | '(' | '[' | '【' => depth += 1,
            '）' | ')' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn strip_leading_pos_prefix(s: &str) -> &str {
    let mut cur = s.trim();
    loop {
        let lower = cur.to_ascii_lowercase();
        let mut matched_len = None;
        for prefix in [
            "n./v.",
            "v./n.",
            "adj./adv.",
            "adv./adj.",
            "n.",
            "v.",
            "vt.",
            "vi.",
            "adj.",
            "adv.",
            "prep.",
            "conj.",
            "pron.",
            "num.",
            "int.",
            "art.",
            "aux.",
            "phr.",
            "pl.",
        ] {
            if lower.starts_with(prefix) {
                matched_len = Some(prefix.len());
                break;
            }
        }
        if let Some(len) = matched_len {
            let next = cur[len..].trim_start_matches(['/', '&', ' ', '\t']);
            if next.len() < cur.len() {
                cur = next;
                continue;
            }
        }
        break;
    }
    cur.trim()
}

fn normalize_zh_gloss(raw: &str) -> (String, Vec<String>, Vec<(char, char)>) {
    let first = raw.lines().next().unwrap_or(raw).trim();
    let no_notes = strip_bracketed_notes(first);
    let stripped = strip_leading_pos_prefix(&no_notes);
    let trim_punct = |t: &str| -> String {
        t.trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '…' | '.' | '。' | '~' | '～' | ':' | '：' | '!' | '！')
        })
        .to_ascii_lowercase()
    };
    let full = trim_punct(stripped);
    let senses: Vec<String> = stripped
        .split(['；', ';', '，', ',', '、', '/', '｜', '|', ' '])
        .map(|part| trim_punct(strip_leading_pos_prefix(part)))
        .filter(|s| !s.is_empty())
        .collect();

    let is_cjk = |c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c);
    let is_func = |c: char| {
        matches!(
            c,
            '的' | '地'
                | '得'
                | '了'
                | '着'
                | '过'
                | '和'
                | '与'
                | '或'
                | '及'
                | '在'
                | '于'
                | '把'
                | '被'
                | '使'
                | '让'
                | '之'
                | '所'
                | '某'
                | '一'
                | '不'
        )
    };
    let mut bigrams = Vec::new();
    for sense in &senses {
        let chars: Vec<char> = sense.chars().collect();
        for win in chars.windows(2) {
            let (c1, c2) = (win[0], win[1]);
            if is_cjk(c1) && is_cjk(c2) && !is_func(c1) && !is_func(c2) {
                bigrams.push((c1, c2));
            }
        }
    }
    (full, senses, bigrams)
}

/// Checks whether two Chinese dictionary glosses overlap closely enough to cause confusing
/// multiple-choice distractors (e.g. `"日常安排"` vs `"日程；安排"`).
const POS_PREFIXES: &[(&str, &str)] = &[
    ("interj.", "int."),
    ("prep.", "prep."),
    ("conj.", "conj."),
    ("pron.", "pron."),
    ("adj.", "adj."),
    ("adv.", "adv."),
    ("num.", "num."),
    ("art.", "art."),
    ("aux.", "aux."),
    ("abbr.", "abbr."),
    ("int.", "int."),
    ("det.", "det."),
    ("vt.", "v."),
    ("vi.", "v."),
    ("n.", "n."),
    ("v.", "v."),
    ("a.", "adj."),
    ("ad.", "adv."),
];

/// Strips leading ECDICT-style POS markers (`n.`, `a.`, `vt.`, optional `&` chains) and returns the
/// canonical POS label plus remaining gloss text.
fn strip_leading_pos(mut s: &str) -> (Option<&'static str>, &str) {
    let mut found: Option<&'static str> = None;
    for _ in 0..2 {
        let t = s.trim_start();
        let mut matched = None;
        for (prefix, canonical) in POS_PREFIXES {
            if t.len() >= prefix.len()
                && t.as_bytes()
                    .get(..prefix.len())
                    .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
            {
                matched = Some((*prefix, *canonical));
                break;
            }
        }
        let Some((prefix, canonical)) = matched else {
            break;
        };
        if found.is_none() {
            found = Some(canonical);
        }
        let rest = t[prefix.len()..].trim_start();
        s = if let Some(after_amp) = rest.strip_prefix('&') {
            after_amp
        } else {
            rest
        };
    }
    (found, s.trim_start())
}

pub fn pos_family(label: &str) -> &'static str {
    let t = label.trim().trim_end_matches('.').to_ascii_lowercase();
    match t.as_str() {
        "n" | "noun" => "n",
        "v" | "vt" | "vi" | "verb" => "v",
        "adj" | "a" => "adj",
        "adv" | "ad" => "adv",
        "prep" => "prep",
        "conj" => "conj",
        "pron" => "pron",
        _ => "other",
    }
}

/// Returns an accurate display POS label: prefers the POS prefix actually present on `raw_zh`
/// (ECDICT's `pos` column is often incomplete or secondary, e.g. `way` has `pos = adv.` but its
/// primary gloss is `n.`), falling back to `pos_field`.
pub fn primary_pos_label(raw_zh: &str, pos_field: Option<&str>) -> Option<String> {
    let (from_gloss, _) = strip_leading_pos(raw_zh);
    if let Some(p) = from_gloss {
        return Some(p.to_owned());
    }
    let raw = pos_field.map(str::trim).filter(|s| !s.is_empty())?;
    match pos_family(raw) {
        "n" => Some("n.".to_owned()),
        "v" => Some("v.".to_owned()),
        "adj" => Some("adj.".to_owned()),
        "adv" => Some("adv.".to_owned()),
        "prep" => Some("prep.".to_owned()),
        "conj" => Some("conj.".to_owned()),
        "pron" => Some("pron.".to_owned()),
        _ => Some(raw.to_owned()),
    }
}

/// Converts a raw dictionary `zh_meaning` string into a clean, concise quiz gloss:
/// - keeps only the first POS group (so noun and adverb senses don't get dumped together);
/// - strips POS prefixes (`n.`, `a.`, etc.) and `[...]` subject tags;
/// - splits senses on `,` / `，` / `、` and picks up to 2 non-redundant senses joined by `、`
///   (total length <= 10 chars), never appending `...` or `…` truncation markers.
pub fn quiz_gloss_zh(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    let first_group = first_line
        .split(['；', ';'])
        .next()
        .unwrap_or(first_line)
        .trim();
    let (_, no_pos) = strip_leading_pos(first_group);

    // Strip [...] bracketed domain tags (e.g. [计], [医]).
    let mut no_brackets = String::with_capacity(no_pos.len());
    let mut in_bracket = false;
    for ch in no_pos.chars() {
        match ch {
            '[' => in_bracket = true,
            ']' => in_bracket = false,
            _ if !in_bracket => no_brackets.push(ch),
            _ => {}
        }
    }

    let mut senses: Vec<String> = Vec::new();
    for piece in no_brackets.split([',', '，', '、', '/', '／']) {
        let (_, piece_no_pos) = strip_leading_pos(piece);
        let cleaned = piece_no_pos.trim();
        if !cleaned.is_empty() {
            senses.push(cleaned.to_owned());
        }
    }

    let mut chosen: Vec<String> = Vec::new();
    let has_short = senses.iter().any(|s| s.chars().count() <= 10);
    for cand in &senses {
        let clen = cand.chars().count();
        if has_short && clen > 10 {
            continue;
        }
        let redundant = chosen.iter().any(|ex| {
            let ex_trim = ex.as_str();
            (ex_trim.contains(cand.as_str()) || cand.contains(ex_trim))
                || zh_meanings_overlap(ex_trim, cand.as_str())
        });
        if redundant {
            continue;
        }
        let projected: usize =
            chosen.iter().map(|s| s.chars().count()).sum::<usize>() + chosen.len() + clen;
        if !chosen.is_empty() && (chosen.len() >= 2 || projected > 10) {
            break;
        }
        if clen <= 12 {
            chosen.push(cand.clone());
        }
        if chosen.len() >= 2 {
            break;
        }
    }

    if !chosen.is_empty() {
        return chosen.join("、");
    }

    // Fallback: stripped single-line text trimmed cleanly to <= 10 chars with no ellipsis.
    let trimmed: String = no_brackets.trim().chars().take(10).collect();
    let cleaned_tail = trimmed
        .trim_end_matches([',', '，', '、', '；', ';', '.', ' '])
        .to_owned();
    if !cleaned_tail.is_empty() {
        cleaned_tail
    } else {
        first_group.trim().chars().take(10).collect()
    }
}

pub fn zh_meanings_overlap(a: &str, b: &str) -> bool {
    let (full_a, senses_a, bigrams_a) = normalize_zh_gloss(a);
    let (full_b, senses_b, bigrams_b) = normalize_zh_gloss(b);
    if full_a.is_empty() || full_b.is_empty() {
        return false;
    }
    if full_a == full_b {
        return true;
    }
    for sa in &senses_a {
        for sb in &senses_b {
            if sa == sb {
                return true;
            }
            let len_a = sa.chars().count();
            let len_b = sb.chars().count();
            if len_a >= 2 && len_b >= 2 && (sa.contains(sb.as_str()) || sb.contains(sa.as_str())) {
                return true;
            }
        }
    }
    bigrams_a.iter().any(|bg| bigrams_b.contains(bg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_preserves_exact_text() {
        let src = "Clara's train—fast, deliberate, and reliable! Wait... really?";
        let toks = tokenize_for_reading(src);
        let rebuilt: String = toks.iter().map(|t| t.raw.as_str()).collect();
        assert_eq!(rebuilt, src);
        let words: Vec<_> = toks
            .iter()
            .filter_map(|t| t.normalized.as_deref())
            .collect();
        assert!(words.contains(&"deliberate"));
        assert!(words.contains(&"reliable"));
    }

    #[test]
    fn lemmatize_handles_inflections_and_irregulars() {
        assert!(lemmatize_candidates("studies").contains(&"study".to_owned()));
        assert!(lemmatize_candidates("running").contains(&"run".to_owned()));
        assert!(lemmatize_candidates("stopped").contains(&"stop".to_owned()));
        assert!(lemmatize_candidates("went").contains(&"go".to_owned()));
        assert!(lemmatize_candidates("children").contains(&"child".to_owned()));
        assert!(lemmatize_candidates("making").contains(&"make".to_owned()));
        assert!(lemmatize_candidates("nearest").contains(&"near".to_owned()));
    }

    #[test]
    fn lemmatize_orders_silent_e_before_colliding_short_stem() {
        let assert_before = |surface: &str, first: &str, second: &str| {
            let cands = lemmatize_candidates(surface);
            let i1 = cands
                .iter()
                .position(|c| c == first)
                .unwrap_or_else(|| panic!("expected {first} in {cands:?} for {surface}"));
            let i2 = cands
                .iter()
                .position(|c| c == second)
                .unwrap_or_else(|| panic!("expected {second} in {cands:?} for {surface}"));
            assert!(
                i1 < i2,
                "expected {first} (idx {i1}) before {second} (idx {i2}) in {cands:?} for {surface}"
            );
        };

        assert_before("uses", "use", "us");
        assert_before("used", "use", "us");
        assert_before("using", "use", "us");
        assert_before("notes", "note", "not");
        assert_before("hated", "hate", "hat");
        assert_before("cared", "care", "car");
        assert_before("boxes", "box", "boxe");
        assert_before("classes", "class", "classe");
    }

    #[test]
    fn lemmatize_non_ascii_double_byte_suffixes_do_not_panic_or_slice_mid_char() {
        let cases: &[(&str, &[&str])] = &[
            ("a人ed", &["a人ed", "a人", "a人e"]),
            ("a人ing", &["a人ing", "a人", "a人e"]),
            ("work任ing", &["work任ing", "work任", "work任e"]),
            ("a任ed", &["a任ed", "a任", "a任e"]),
            // Leading trim removes every leading non-ASCII letter, so both CJK chars go here.
            ("人任ing", &["ing"]),
            ("人ed", &["ed"]),
            ("人ing", &["ing"]),
        ];
        for (surface, expected) in cases {
            let candidates = lemmatize_candidates(surface);
            let expected: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(
                candidates, expected,
                "unexpected candidates for non-ASCII surface {surface}"
            );
            assert!(
                candidates
                    .iter()
                    .all(|c| !c.is_empty() && !c.contains('\u{FFFD}'))
            );
        }

        assert!(lemmatize_candidates("running").contains(&"run".to_owned()));
        assert!(lemmatize_candidates("stopped").contains(&"stop".to_owned()));
        assert!(lemmatize_candidates("swimming").contains(&"swim".to_owned()));
        assert!(lemmatize_candidates("happiest").contains(&"happy".to_owned()));
    }

    #[test]
    fn estimate_vocab_from_counts_matches_state_based_formula() {
        assert_eq!(estimate_vocab_from_counts(10, 7, Some(1500)), 1513);
        assert_eq!(estimate_vocab_from_counts(10, 7, None), 13);
        assert_eq!(estimate_vocab_from_counts(2, 1, Some(-50)), 2);

        let states = vec![
            UserWordState {
                lemma: "a".into(),
                surface_sample: None,
                state: WordFamiliarity::Known,
                seen_count: 0,
                lookup_count: 0,
                updated_at: 0,
            },
            UserWordState {
                lemma: "b".into(),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 0,
                lookup_count: 0,
                updated_at: 0,
            },
            UserWordState {
                lemma: "c".into(),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 0,
                lookup_count: 0,
                updated_at: 0,
            },
        ];
        for base in [None, Some(-1), Some(0), Some(2000)] {
            assert_eq!(
                estimate_vocab_size(&states, base),
                estimate_vocab_from_counts(1, 2, base)
            );
        }
    }

    #[test]
    fn estimate_vocab_combines_baseline_and_states() {
        let states = vec![
            UserWordState {
                lemma: "habit".into(),
                surface_sample: None,
                state: WordFamiliarity::Known,
                seen_count: 3,
                lookup_count: 1,
                updated_at: 0,
            },
            UserWordState {
                lemma: "anchor".into(),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 2,
                lookup_count: 1,
                updated_at: 0,
            },
            UserWordState {
                lemma: "subtle".into(),
                surface_sample: None,
                state: WordFamiliarity::Learning,
                seen_count: 1,
                lookup_count: 1,
                updated_at: 0,
            },
            UserWordState {
                lemma: "hmm".into(),
                surface_sample: None,
                state: WordFamiliarity::Ignored,
                seen_count: 1,
                lookup_count: 0,
                updated_at: 0,
            },
        ];
        assert_eq!(estimate_vocab_size(&states, Some(1500)), 1502);
        assert_eq!(estimate_vocab_size(&states, None), 2);
    }

    #[test]
    fn zh_meanings_overlap_catches_synonyms_and_preserves_distinct_words() {
        assert!(zh_meanings_overlap("日常安排", "日程；安排"));
        assert!(zh_meanings_overlap("计划", "计划；打算"));
        assert!(zh_meanings_overlap("日程表", "日程安排"));
        assert!(zh_meanings_overlap("n. 日常安排", "v. 日程；安排（临时）"));

        assert!(!zh_meanings_overlap("习惯", "日常安排"));
        assert!(!zh_meanings_overlap("习惯", "预约"));
        assert!(!zh_meanings_overlap("日常安排", "预约"));
        assert!(!zh_meanings_overlap("咖啡", "习惯"));
        assert!(!zh_meanings_overlap("预约", "咖啡"));
    }
}

const TAG_LABEL_MAP: &[(&str, &str)] = &[
    ("zk", "中考"),
    ("gk", "高考"),
    ("cet4", "CET-4"),
    ("cet6", "CET-6"),
    ("ky", "考研"),
    ("ielts", "雅思"),
    ("toefl", "托福"),
    ("gre", "GRE"),
];

/// Checks exact whitespace-token membership of a tag inside `entry.tag`.
pub fn entry_has_tag(entry: &LexiconEntry, tag: &str) -> bool {
    entry.tag.as_deref().is_some_and(|raw| {
        raw.split_whitespace()
            .any(|tok| tok.eq_ignore_ascii_case(tag))
    })
}

/// Returns short user-facing labels for known exam/learner tags in canonical study order.
pub fn entry_tag_labels(entry: &LexiconEntry) -> Vec<String> {
    TAG_LABEL_MAP
        .iter()
        .filter(|(code, _)| entry_has_tag(entry, code))
        .map(|(_, label)| (*label).to_owned())
        .collect()
}

/// Parses ECDICT `exchange` (`p/d/i/3/s/r/t` keys) into up to 4 labeled common inflection forms.
pub fn common_exchange_items(exchange: &str) -> Vec<(&'static str, String)> {
    const KEY_ORDER: &[(&str, &str)] = &[
        ("p", "过去式"),
        ("d", "过去分词"),
        ("i", "现在分词"),
        ("3", "三单"),
        ("s", "复数"),
        ("r", "比较级"),
        ("t", "最高级"),
    ];
    let mut by_key: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    for part in exchange.split('/') {
        if let Some((k, v)) = part.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if !v.is_empty() {
                let canon = match k {
                    "p" => "p",
                    "d" => "d",
                    "i" => "i",
                    "3" => "3",
                    "s" => "s",
                    "r" => "r",
                    "t" => "t",
                    _ => continue,
                };
                by_key.entry(canon).or_insert_with(|| v.to_owned());
            }
        }
    }
    let mut out = Vec::new();
    for (code, label) in KEY_ORDER {
        if let Some(v) = by_key.get(code) {
            out.push((*label, v.clone()));
            if out.len() >= 4 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tag_exchange_tests {
    use super::*;

    fn sample_entry(tag: Option<&str>) -> LexiconEntry {
        LexiconEntry {
            lemma: "abandon".to_owned(),
            phonetic: None,
            pos: None,
            zh_meaning: "放弃".to_owned(),
            en_brief: None,
            cefr: None,
            freq_rank: None,
            example_en: None,
            example_zh: None,
            tag: tag.map(str::to_owned),
            exchange: None,
        }
    }

    #[test]
    fn exam_tag_labels_and_token_matching_are_exact() {
        let e = sample_entry(Some("gk cet4 cet6 ky toefl"));
        assert!(entry_has_tag(&e, "cet4"));
        assert!(entry_has_tag(&e, "CET6"));
        assert!(!entry_has_tag(&e, "cet"));
        assert_eq!(
            entry_tag_labels(&e),
            vec!["高考", "CET-4", "CET-6", "考研", "托福"]
        );
        assert!(entry_tag_labels(&sample_entry(None)).is_empty());
    }

    #[test]
    fn exchange_parser_orders_common_keys_and_caps_four() {
        let items = common_exchange_items(
            "d:abandoned/p:abandoned/i:abandoning/3:abandons/s:abandons/0:abandon",
        );
        assert_eq!(
            items,
            vec![
                ("过去式", "abandoned".to_string()),
                ("过去分词", "abandoned".to_string()),
                ("现在分词", "abandoning".to_string()),
                ("三单", "abandons".to_string()),
            ]
        );
        assert!(common_exchange_items("").is_empty());
        assert!(common_exchange_items("garbage").is_empty());
    }
}
