use std::ops::Range;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationDiff {
    pub passed: bool,
    pub expected_tokens: Vec<String>,
    pub actual_tokens: Vec<String>,
    pub missing_words: Vec<String>,
    pub wrong_or_extra_words: Vec<String>,
    #[serde(default)]
    pub missing_expected_ranges: Vec<Range<usize>>,
    #[serde(default)]
    pub wrong_actual_ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpannedToken {
    text: String,
    start: usize,
    end: usize,
}

fn tokenize_spanned(text: &str) -> Vec<SpannedToken> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut start = 0usize;
    let mut end = 0usize;

    for (idx, ch) in text.char_indices() {
        let lower = ch.to_ascii_lowercase();
        let ch_end = idx + ch.len_utf8();
        if lower.is_alphanumeric() || (lower == '\'' && !current.is_empty()) {
            if current.is_empty() {
                start = idx;
            }
            current.push(lower);
            end = ch_end;
        } else if !current.is_empty() {
            while current.ends_with('\'') {
                current.pop();
                end = end.saturating_sub(1);
            }
            if !current.is_empty() {
                tokens.push(SpannedToken {
                    text: std::mem::take(&mut current),
                    start,
                    end,
                });
            }
        }
    }
    while current.ends_with('\'') {
        current.pop();
        end = end.saturating_sub(1);
    }
    if !current.is_empty() {
        tokens.push(SpannedToken {
            text: current,
            start,
            end,
        });
    }
    tokens
}

/// Normalizes text to lowercase alphanumeric word tokens (keeping apostrophes inside contractions),
/// ignoring leading/trailing whitespace, casing, and punctuation differences.
pub fn normalize_tokens(text: &str) -> Vec<String> {
    tokenize_spanned(text).into_iter().map(|t| t.text).collect()
}

fn expand_single_contraction<'a>(word: &str, other_words: &[&str]) -> Option<[&'a str; 2]> {
    let pair = match word {
        "i'm" => ["i", "am"],
        "you're" => ["you", "are"],
        "we're" => ["we", "are"],
        "they're" => ["they", "are"],
        "isn't" => ["is", "not"],
        "aren't" => ["are", "not"],
        "wasn't" => ["was", "not"],
        "weren't" => ["were", "not"],
        "don't" => ["do", "not"],
        "doesn't" => ["does", "not"],
        "didn't" => ["did", "not"],
        "can't" | "cannot" => ["can", "not"],
        "won't" => ["will", "not"],
        "wouldn't" => ["would", "not"],
        "couldn't" => ["could", "not"],
        "shouldn't" => ["should", "not"],
        "haven't" => ["have", "not"],
        "hasn't" => ["has", "not"],
        "hadn't" => ["had", "not"],
        "i've" => ["i", "have"],
        "you've" => ["you", "have"],
        "we've" => ["we", "have"],
        "they've" => ["they", "have"],
        "i'll" => ["i", "will"],
        "you'll" => ["you", "will"],
        "he'll" => ["he", "will"],
        "she'll" => ["she", "will"],
        "we'll" => ["we", "will"],
        "they'll" => ["they", "will"],
        "it'll" => ["it", "will"],
        "let's" => ["let", "us"],
        "i'd" => [
            "i",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "you'd" => [
            "you",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "he'd" => [
            "he",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "she'd" => [
            "she",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "we'd" => [
            "we",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "they'd" => [
            "they",
            if other_words.contains(&"had") {
                "had"
            } else {
                "would"
            },
        ],
        "it's" => [
            "it",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "that's" => [
            "that",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "there's" => [
            "there",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "what's" => [
            "what",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "where's" => [
            "where",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "who's" => [
            "who",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "he's" => [
            "he",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        "she's" => [
            "she",
            if other_words.contains(&"has") {
                "has"
            } else {
                "is"
            },
        ],
        _ => return None,
    };
    Some(pair)
}

fn expand_contractions(tokens: &[SpannedToken], other_words: &[&str]) -> Vec<SpannedToken> {
    let mut out = Vec::with_capacity(tokens.len());
    for tok in tokens {
        if let Some([first, second]) = expand_single_contraction(&tok.text, other_words) {
            out.push(SpannedToken {
                text: first.to_owned(),
                start: tok.start,
                end: tok.end,
            });
            out.push(SpannedToken {
                text: second.to_owned(),
                start: tok.start,
                end: tok.end,
            });
        } else {
            out.push(tok.clone());
        }
    }
    out
}

fn push_unique_range(ranges: &mut Vec<Range<usize>>, r: Range<usize>) {
    if r.start < r.end && ranges.last() != Some(&r) {
        ranges.push(r);
    }
}

/// Compares a learner's dictation attempt against the target segment text using LCS alignment
/// to report missing and wrong/extra tokens alongside exact UTF-8 byte ranges.
pub fn compare_dictation(expected: &str, actual: &str) -> DictationDiff {
    let expected_raw = tokenize_spanned(expected);
    let actual_raw = tokenize_spanned(actual);
    let expected_raw_words: Vec<&str> = expected_raw.iter().map(|t| t.text.as_str()).collect();
    let actual_raw_words: Vec<&str> = actual_raw.iter().map(|t| t.text.as_str()).collect();

    let expected_expanded = expand_contractions(&expected_raw, &actual_raw_words);
    let actual_expanded = expand_contractions(&actual_raw, &expected_raw_words);

    let expected_tokens: Vec<String> = expected_expanded.iter().map(|t| t.text.clone()).collect();
    let actual_tokens: Vec<String> = actual_expanded.iter().map(|t| t.text.clone()).collect();

    if expected_tokens == actual_tokens {
        return DictationDiff {
            passed: true,
            expected_tokens,
            actual_tokens,
            missing_words: Vec::new(),
            wrong_or_extra_words: Vec::new(),
            missing_expected_ranges: Vec::new(),
            wrong_actual_ranges: Vec::new(),
        };
    }

    let n = expected_expanded.len();
    let m = actual_expanded.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if expected_expanded[i].text == actual_expanded[j].text {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut missing_words = Vec::new();
    let mut wrong_or_extra_words = Vec::new();
    let mut missing_expected_ranges = Vec::new();
    let mut wrong_actual_ranges = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if expected_expanded[i].text == actual_expanded[j].text {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            missing_words.push(expected_expanded[i].text.clone());
            push_unique_range(
                &mut missing_expected_ranges,
                expected_expanded[i].start..expected_expanded[i].end,
            );
            i += 1;
        } else {
            wrong_or_extra_words.push(actual_expanded[j].text.clone());
            push_unique_range(
                &mut wrong_actual_ranges,
                actual_expanded[j].start..actual_expanded[j].end,
            );
            j += 1;
        }
    }
    while i < n {
        missing_words.push(expected_expanded[i].text.clone());
        push_unique_range(
            &mut missing_expected_ranges,
            expected_expanded[i].start..expected_expanded[i].end,
        );
        i += 1;
    }
    while j < m {
        wrong_or_extra_words.push(actual_expanded[j].text.clone());
        push_unique_range(
            &mut wrong_actual_ranges,
            actual_expanded[j].start..actual_expanded[j].end,
        );
        j += 1;
    }

    DictationDiff {
        passed: false,
        expected_tokens,
        actual_tokens,
        missing_words,
        wrong_or_extra_words,
        missing_expected_ranges,
        wrong_actual_ranges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minor_punctuation_and_casing_differences_pass() {
        let diff = compare_dictation("Hello, world!", "  hello   world ");
        assert!(diff.passed);
        assert!(diff.missing_words.is_empty());
        assert!(diff.wrong_or_extra_words.is_empty());
        assert!(diff.missing_expected_ranges.is_empty());
        assert!(diff.wrong_actual_ranges.is_empty());

        let thank_ok = compare_dictation("Thank you for your help.", "thank you, for your help");
        assert!(thank_ok.passed);
    }

    #[test]
    fn duplicate_word_typo_highlights_only_second_occurrence() {
        let expected = "Thank you for your help.";
        let actual = "thank you, for you help";
        let diff = compare_dictation(expected, actual);
        assert!(!diff.passed);
        assert_eq!(diff.missing_words, vec!["your".to_owned()]);
        assert_eq!(diff.wrong_or_extra_words, vec!["you".to_owned()]);
        assert_eq!(diff.missing_expected_ranges, vec![14..18]);
        assert_eq!(diff.wrong_actual_ranges, vec![15..18]);
        assert_eq!(&expected[14..18], "your");
        assert_eq!(&actual[15..18], "you");
    }

    #[test]
    fn contraction_equivalence_passes_and_keeps_exact_mismatch_spans() {
        assert!(compare_dictation("I'd like a latte.", "I would like a latte.").passed);
        assert!(compare_dictation("Don't worry.", "Do not worry.").passed);
        assert!(compare_dictation("She's gone.", "She is gone.").passed);
        assert!(
            compare_dictation(
                "She's has? No, she's arrived.",
                "She has has? No, she has arrived."
            )
            .passed
        );

        let actual = "I would like a cold latte.";
        let diff = compare_dictation("I'd like a hot latte.", actual);
        assert!(!diff.passed);
        assert_eq!(diff.missing_words, vec!["hot".to_owned()]);
        assert_eq!(diff.wrong_or_extra_words, vec!["cold".to_owned()]);
        assert_eq!(diff.wrong_actual_ranges.len(), 1);
        assert_eq!(&actual[diff.wrong_actual_ranges[0].clone()], "cold");
    }

    #[test]
    fn missing_word_fails_and_reports_diff() {
        let diff = compare_dictation("I took the early train", "I took the train");
        assert!(!diff.passed);
        assert_eq!(diff.missing_words, vec!["early".to_owned()]);
        assert_eq!(diff.missing_expected_ranges, vec![11..16]);
        assert!(diff.wrong_or_extra_words.is_empty());
        assert!(diff.wrong_actual_ranges.is_empty());
    }

    #[test]
    fn substituted_word_reports_both_missing_and_wrong() {
        let diff = compare_dictation("She reads books daily", "She read books daily");
        assert!(!diff.passed);
        assert_eq!(diff.missing_words, vec!["reads".to_owned()]);
        assert_eq!(diff.wrong_or_extra_words, vec!["read".to_owned()]);
        assert_eq!(diff.missing_expected_ranges, vec![4..9]);
        assert_eq!(diff.wrong_actual_ranges, vec![4..8]);
    }
}
