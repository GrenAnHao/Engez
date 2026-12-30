use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Scope selection for exam-tagged wordbooks (`cet4-core`, `cet6-core`, `ky-core`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExamWordbookScope {
    #[default]
    Core,
    Full,
}

impl ExamWordbookScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Full => "full",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Core => "核心 2,000",
            Self::Full => "完整考纲",
        }
    }

    /// Tolerant parser for config.toml values: only trimmed case-insensitive `"full"` yields
    /// `Full`; missing, empty, or unknown values safely default to `Core`.
    pub fn from_config_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("full") {
            Self::Full
        } else {
            Self::Core
        }
    }
}

pub const EXAM_WORDBOOK_SLUGS: [&str; 3] = ["cet4-core", "cet6-core", "ky-core"];
pub const EXAM_WORDBOOK_CORE_CAP: usize = 2_000;
pub const EXAM_WORDBOOK_CET4_FULL_COUNT: usize = 3_846;
pub const EXAM_WORDBOOK_CET6_FULL_COUNT: usize = 5_406;
pub const EXAM_WORDBOOK_KY_FULL_COUNT: usize = 4_801;

pub type ExamWordbookScopes = BTreeMap<String, ExamWordbookScope>;

/// Returns the ECDICT exam tag corresponding to an exam wordbook slug, or `None` for non-exam wordbooks.
pub fn exam_tag_for_wordbook_slug(slug: &str) -> Option<&'static str> {
    match slug {
        "cet4-core" => Some("cet4"),
        "cet6-core" => Some("cet6"),
        "ky-core" => Some("ky"),
        _ => None,
    }
}

pub fn is_exam_wordbook_slug(slug: &str) -> bool {
    exam_tag_for_wordbook_slug(slug).is_some()
}

/// Returns the verified full-syllabus word count for an exam wordbook slug in O(1), or `None` for non-exam slugs.
pub fn exam_full_word_count(slug: &str) -> Option<usize> {
    match slug {
        "cet4-core" => Some(EXAM_WORDBOOK_CET4_FULL_COUNT),
        "cet6-core" => Some(EXAM_WORDBOOK_CET6_FULL_COUNT),
        "ky-core" => Some(EXAM_WORDBOOK_KY_FULL_COUNT),
        _ => None,
    }
}

/// Returns the effective scope for `slug`. Missing entries or non-exam slugs always default to `Core`.
pub fn effective_exam_wordbook_scope(scopes: &ExamWordbookScopes, slug: &str) -> ExamWordbookScope {
    if !is_exam_wordbook_slug(slug) {
        return ExamWordbookScope::Core;
    }
    scopes.get(slug).copied().unwrap_or(ExamWordbookScope::Core)
}

/// Converts raw `config.toml` `[study.exam_wordbook_scope]` strings into validated `ExamWordbookScopes`,
/// keeping only the three recognized exam wordbook slugs.
pub fn exam_wordbook_scopes_from_raw_strings(raw: &BTreeMap<String, String>) -> ExamWordbookScopes {
    let mut out = ExamWordbookScopes::new();
    for &slug in &EXAM_WORDBOOK_SLUGS {
        if let Some(val) = raw.get(slug) {
            out.insert(slug.to_owned(), ExamWordbookScope::from_config_str(val));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exam_scope_defaults_and_slug_tag_mapping_are_exact() {
        assert_eq!(ExamWordbookScope::default(), ExamWordbookScope::Core);
        assert_eq!(ExamWordbookScope::Core.as_str(), "core");
        assert_eq!(ExamWordbookScope::Full.as_str(), "full");

        assert_eq!(
            ExamWordbookScope::from_config_str("FULL"),
            ExamWordbookScope::Full
        );
        assert_eq!(
            ExamWordbookScope::from_config_str("  full  "),
            ExamWordbookScope::Full
        );
        assert_eq!(
            ExamWordbookScope::from_config_str(" core "),
            ExamWordbookScope::Core
        );
        assert_eq!(
            ExamWordbookScope::from_config_str("unknown-value"),
            ExamWordbookScope::Core
        );
        assert_eq!(
            ExamWordbookScope::from_config_str(""),
            ExamWordbookScope::Core
        );

        assert_eq!(exam_tag_for_wordbook_slug("cet4-core"), Some("cet4"));
        assert_eq!(exam_tag_for_wordbook_slug("cet6-core"), Some("cet6"));
        assert_eq!(exam_tag_for_wordbook_slug("ky-core"), Some("ky"));
        assert_eq!(exam_tag_for_wordbook_slug("a1-survival"), None);

        assert!(is_exam_wordbook_slug("cet4-core"));
        assert!(is_exam_wordbook_slug("cet6-core"));
        assert!(is_exam_wordbook_slug("ky-core"));
        assert!(!is_exam_wordbook_slug("b1-workplace"));

        assert_eq!(exam_full_word_count("cet4-core"), Some(3_846));
        assert_eq!(exam_full_word_count("cet6-core"), Some(5_406));
        assert_eq!(exam_full_word_count("ky-core"), Some(4_801));
        assert_eq!(exam_full_word_count("a1-survival"), None);

        let core_json = serde_json::to_string(&ExamWordbookScope::Core).unwrap();
        let full_json = serde_json::to_string(&ExamWordbookScope::Full).unwrap();
        assert_eq!(core_json, "\"core\"");
        assert_eq!(full_json, "\"full\"");
        assert_eq!(
            serde_json::from_str::<ExamWordbookScope>(&core_json).unwrap(),
            ExamWordbookScope::Core
        );
        assert_eq!(
            serde_json::from_str::<ExamWordbookScope>(&full_json).unwrap(),
            ExamWordbookScope::Full
        );
    }

    #[test]
    fn exam_scopes_from_strings_ignores_non_exam_and_invalid_keys() {
        let mut raw = BTreeMap::new();
        raw.insert("cet4-core".to_owned(), "FULL".to_owned());
        raw.insert("cet6-core".to_owned(), "garbage".to_owned());
        raw.insert("a1-survival".to_owned(), "full".to_owned());
        raw.insert("random-key".to_owned(), "full".to_owned());

        let parsed = exam_wordbook_scopes_from_raw_strings(&raw);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            effective_exam_wordbook_scope(&parsed, "cet4-core"),
            ExamWordbookScope::Full
        );
        assert_eq!(
            effective_exam_wordbook_scope(&parsed, "cet6-core"),
            ExamWordbookScope::Core
        );
        assert_eq!(
            effective_exam_wordbook_scope(&parsed, "ky-core"),
            ExamWordbookScope::Core
        );
        assert_eq!(
            effective_exam_wordbook_scope(&parsed, "a1-survival"),
            ExamWordbookScope::Core
        );
    }
}
