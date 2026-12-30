use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::str::FromStr;
use std::sync::OnceLock;

use english_core::{
    CefrLevel, CmuEntry, CurriculumUnitSeed, EXAM_WORDBOOK_CORE_CAP, ExamWordbookScope,
    LexiconEntry, MinimalPairPack, PhonemeEntry, PlacementQuestion, RoleplayScenario, WordbookSeed,
    entry_has_tag, exam_tag_for_wordbook_slug, lemmatize_candidates,
};
use flate2::read::GzDecoder;

use crate::error::{Result, StorageError};

pub const CORE_LEXICON_JSON: &str = include_str!("../../../assets/lexicon/core_lexicon.json");
pub const ECDICT_CORE_TSV_GZ: &[u8] = include_bytes!("../../../assets/lexicon/ecdict_core.tsv.gz");
pub const EXAMPLE_TRANSLATIONS_JSON: &str =
    include_str!("../../../assets/lexicon/example_translations.json");
pub const WORDBOOKS_JSON: &str = include_str!("../../../assets/curriculum/wordbooks.json");
pub const UNITS_JSON: &str = include_str!("../../../assets/curriculum/units.json");
pub const ROLEPLAY_SCENARIOS_JSON: &str =
    include_str!("../../../assets/curriculum/roleplay_scenarios.json");
pub const PLACEMENT_BANK_JSON: &str =
    include_str!("../../../assets/curriculum/placement_bank.json");
pub const PHONEMES_JSON: &str = include_str!("../../../assets/phonetics/phonemes.json");
pub const MINIMAL_PAIR_PACKS_JSON: &str =
    include_str!("../../../assets/phonetics/minimal_pair_packs.json");
pub const CMUDICT_CORE_TSV_GZ: &[u8] =
    include_bytes!("../../../assets/phonetics/cmudict_core.tsv.gz");

static CORE_LEXICON_LEMMAS: OnceLock<HashSet<String>> = OnceLock::new();
static EXTENDED_LEXICON: OnceLock<HashMap<String, LexiconEntry>> = OnceLock::new();
static CURRICULUM_EXAMPLES: OnceLock<HashMap<String, (String, Option<String>)>> = OnceLock::new();
static COURSE_EXACT_TRANSLATIONS: OnceLock<HashMap<String, String>> = OnceLock::new();
static EXAMPLE_TRANSLATIONS: OnceLock<HashMap<String, String>> = OnceLock::new();
static PHONEME_CATALOG: OnceLock<Vec<PhonemeEntry>> = OnceLock::new();
static MINIMAL_PAIR_PACKS: OnceLock<Vec<MinimalPairPack>> = OnceLock::new();
static CMUDICT_ENTRIES: OnceLock<Vec<CmuEntry>> = OnceLock::new();
static CMUDICT_MAP: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();

pub fn load_builtin_phonemes() -> Result<Vec<PhonemeEntry>> {
    Ok(serde_json::from_str(PHONEMES_JSON)?)
}

pub fn load_builtin_minimal_pair_packs() -> Result<Vec<MinimalPairPack>> {
    Ok(serde_json::from_str(MINIMAL_PAIR_PACKS_JSON)?)
}

pub fn phoneme_catalog() -> &'static [PhonemeEntry] {
    PHONEME_CATALOG.get_or_init(|| load_builtin_phonemes().unwrap_or_default())
}

pub fn minimal_pair_packs() -> &'static [MinimalPairPack] {
    MINIMAL_PAIR_PACKS.get_or_init(|| load_builtin_minimal_pair_packs().unwrap_or_default())
}

fn parse_cmudict_core() -> Vec<CmuEntry> {
    let decoder = GzDecoder::new(CMUDICT_CORE_TSV_GZ);
    let reader = BufReader::new(decoder);
    let mut entries = Vec::with_capacity(26_000);
    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        let Some((word_raw, phones_raw)) = line.split_once('\t') else {
            continue;
        };
        let word = word_raw.trim().to_ascii_lowercase();
        let phones: Vec<String> = phones_raw
            .split_whitespace()
            .map(|s| s.to_ascii_uppercase())
            .collect();
        if !word.is_empty() && !phones.is_empty() {
            entries.push(CmuEntry { word, phones });
        }
    }
    entries
}

pub fn cmudict_entries() -> &'static [CmuEntry] {
    CMUDICT_ENTRIES.get_or_init(parse_cmudict_core)
}

pub fn cmudict_map() -> &'static HashMap<String, Vec<String>> {
    CMUDICT_MAP.get_or_init(|| {
        let mut map = HashMap::with_capacity(cmudict_entries().len());
        for entry in cmudict_entries() {
            map.entry(entry.word.clone())
                .or_insert_with(|| entry.phones.clone());
        }
        map
    })
}

fn core_lexicon_lemmas() -> &'static HashSet<String> {
    CORE_LEXICON_LEMMAS.get_or_init(|| {
        load_builtin_lexicon()
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|e| e.lemma.trim().to_ascii_lowercase())
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn opt_field(s: &str) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn curriculum_examples() -> &'static HashMap<String, (String, Option<String>)> {
    CURRICULUM_EXAMPLES.get_or_init(|| {
        const STOPWORDS: &[&str] = &[
            "the", "and", "that", "this", "with", "from", "have", "has", "was", "were", "are",
            "you", "your", "they", "them", "their", "what", "when", "where", "who", "why", "how",
            "can", "could", "will", "would", "should", "for", "not", "but", "all", "our", "out",
        ];
        let mut map: HashMap<String, (String, Option<String>)> = HashMap::new();

        let mut bilingual: Vec<(String, String)> = Vec::new();
        if let Ok(units) = load_builtin_units() {
            for u in &units {
                for l in &u.payload.lines {
                    if !l.translation.trim().is_empty() {
                        bilingual.push((l.text.trim().to_owned(), l.translation.trim().to_owned()));
                    }
                }
            }
        }
        if let Ok(scenarios) = load_builtin_scenarios() {
            for sc in &scenarios {
                if !sc.starter_translation.trim().is_empty() {
                    bilingual.push((
                        sc.starter_line.trim().to_owned(),
                        sc.starter_translation.trim().to_owned(),
                    ));
                }
            }
        }
        bilingual.sort_by_key(|(en, _)| en.len());

        let mut register = |en: &str, zh: Option<String>| {
            let cleaned = en.split_whitespace().collect::<Vec<_>>().join(" ");
            if cleaned.len() < 12 || cleaned.len() > 180 || cleaned.split_whitespace().count() < 3 {
                return;
            }
            let mut toks: Vec<String> = cleaned
                .to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|t| t.len() >= 3)
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect();
            toks.sort();
            for tok in toks {
                if STOPWORDS.contains(&tok.as_str()) {
                    continue;
                }
                let cands = lemmatize_candidates(&tok);
                let mut keys: Vec<String> = Vec::with_capacity(1 + cands.len());
                keys.push(tok);
                keys.extend(cands);
                for key in keys {
                    if STOPWORDS.contains(&key.as_str()) {
                        continue;
                    }
                    map.entry(key)
                        .or_insert_with(|| (cleaned.clone(), zh.clone()));
                }
            }
        };

        for (en, zh) in &bilingual {
            register(en, Some(zh.clone()));
        }

        if let Ok(scenarios) = load_builtin_scenarios() {
            let mut extra: Vec<String> = Vec::new();
            for sc in &scenarios {
                extra.extend(sc.offline_shadow_lines.iter().cloned());
                extra.extend(sc.sample_replies.iter().cloned());
            }
            extra.sort_by_key(|s| s.len());
            for s in extra {
                register(&s, None);
            }
        }
        map
    })
}

fn normalize_example_sentence(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn course_exact_translations() -> &'static HashMap<String, String> {
    COURSE_EXACT_TRANSLATIONS.get_or_init(|| {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if let Ok(units) = load_builtin_units() {
            for u in &units {
                for l in &u.payload.lines {
                    let en = normalize_example_sentence(&l.text);
                    let zh = l.translation.trim();
                    if !en.is_empty() && !zh.is_empty() {
                        pairs.push((en, zh.to_owned()));
                    }
                }
            }
        }
        if let Ok(scenarios) = load_builtin_scenarios() {
            for sc in &scenarios {
                let en = normalize_example_sentence(&sc.starter_line);
                let zh = sc.starter_translation.trim();
                if !en.is_empty() && !zh.is_empty() {
                    pairs.push((en, zh.to_owned()));
                }
            }
        }
        pairs.sort_by_key(|(en, _)| en.len());
        let mut map = HashMap::with_capacity(pairs.len());
        for (en, zh) in pairs {
            map.entry(en).or_insert(zh);
        }
        map
    })
}

fn example_translations() -> &'static HashMap<String, String> {
    EXAMPLE_TRANSLATIONS.get_or_init(|| {
        let raw: BTreeMap<String, String> =
            serde_json::from_str(EXAMPLE_TRANSLATIONS_JSON).unwrap_or_default();
        let mut map = HashMap::with_capacity(raw.len());
        for (k, v) in raw {
            let en = normalize_example_sentence(&k);
            let zh = v.trim();
            if !en.is_empty() && !zh.is_empty() {
                map.insert(en, zh.to_owned());
            }
        }
        map
    })
}

pub(crate) fn enrich_lexicon_entry_meta(e: &mut LexiconEntry) {
    if let Some(ext) = lookup_extended_lexicon_exact(&e.lemma) {
        if e.tag.is_none() {
            e.tag = ext.tag;
        }
        if e.exchange.is_none() {
            e.exchange = ext.exchange;
        }
        let existing_en = e.example_en.as_deref().map(str::trim).unwrap_or("");
        if existing_en.is_empty() {
            e.example_en = ext.example_en;
            e.example_zh = ext.example_zh;
        } else {
            let existing_zh = e.example_zh.as_deref().map(str::trim).unwrap_or("");
            if existing_zh.is_empty()
                && let Some(ext_en) = ext.example_en.as_deref()
                && normalize_example_sentence(ext_en) == normalize_example_sentence(existing_en)
            {
                e.example_zh = ext
                    .example_zh
                    .as_deref()
                    .map(str::trim)
                    .filter(|z| !z.is_empty())
                    .map(str::to_owned);
            }
        }
    }
}

fn parse_extended_lexicon() -> HashMap<String, LexiconEntry> {
    let decoder = GzDecoder::new(ECDICT_CORE_TSV_GZ);
    let reader = BufReader::new(decoder);
    let mut map = HashMap::with_capacity(32_000);

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            continue;
        };
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(lemma_raw) = parts.next() else {
            continue;
        };
        let lemma = lemma_raw.trim().to_ascii_lowercase();
        if lemma.is_empty() {
            continue;
        }
        let phonetic = parts.next().and_then(opt_field);
        let pos = parts.next().and_then(opt_field);
        let zh_meaning = parts.next().map(str::trim).unwrap_or_default().to_owned();
        if zh_meaning.is_empty() {
            continue;
        }
        let en_brief = parts.next().and_then(opt_field);
        let cefr = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| CefrLevel::from_str(s).ok());
        let freq_rank = parts
            .next()
            .map(str::trim)
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&v| v > 0);
        let tag = parts.next().and_then(opt_field);
        let exchange = parts.next().and_then(opt_field);

        map.insert(
            lemma.clone(),
            LexiconEntry {
                lemma,
                phonetic,
                pos,
                zh_meaning,
                en_brief,
                cefr,
                freq_rank,
                example_en: None,
                example_zh: None,
                tag,
                exchange,
            },
        );
    }

    let examples = curriculum_examples();
    let course_zh = course_exact_translations();
    let static_zh = example_translations();
    for entry in map.values_mut() {
        let hit = examples.get(&entry.lemma).or_else(|| {
            lemmatize_candidates(&entry.lemma)
                .iter()
                .find_map(|c| examples.get(c))
        });
        if let Some((en, zh)) = hit {
            let resolved_zh = zh
                .as_deref()
                .map(str::trim)
                .filter(|z| !z.is_empty())
                .or_else(|| course_zh.get(en).map(String::as_str))
                .or_else(|| static_zh.get(en).map(String::as_str))
                .map(str::to_owned);
            entry.example_en = Some(en.clone());
            entry.example_zh = resolved_zh;
        }
    }

    map
}

/// Lazily decompresses and parses the bundled ECDICT high-frequency & exam lexicon once per process.
pub fn extended_lexicon() -> &'static HashMap<String, LexiconEntry> {
    EXTENDED_LEXICON.get_or_init(parse_extended_lexicon)
}

pub fn extended_lexicon_count() -> usize {
    extended_lexicon().len()
}

/// Looks up an exact lowercase match in the bundled extended ECDICT lexicon.
pub fn lookup_extended_lexicon_exact(word: &str) -> Option<LexiconEntry> {
    let cleaned = word.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    extended_lexicon().get(&cleaned).cloned()
}

/// Looks up the first matching lemmatized candidate in the bundled extended ECDICT lexicon.
pub fn lookup_extended_lexicon_lemmatized(
    word: &str,
    candidates: &[String],
) -> Option<LexiconEntry> {
    let cleaned = word.trim().to_ascii_lowercase();
    let map = extended_lexicon();
    for cand in candidates {
        if cand != &cleaned
            && let Some(entry) = map.get(cand)
        {
            return Some(entry.clone());
        }
    }
    None
}

/// Looks up a word in the bundled extended ECDICT lexicon (exact match, then lemmatized candidates).
pub fn lookup_extended_lexicon(word: &str) -> Option<LexiconEntry> {
    let cleaned = word.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    if let Some(entry) = lookup_extended_lexicon_exact(&cleaned) {
        return Some(entry);
    }
    let candidates = lemmatize_candidates(&cleaned);
    lookup_extended_lexicon_lemmatized(&cleaned, &candidates)
}

/// Resolves an English surface word to its canonical built-in lemma, checking exact matches
/// across core and extended lexicons before lemmatized candidates.
pub fn resolve_builtin_lemma(word: &str) -> Option<String> {
    let cleaned = word.trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    let core = core_lexicon_lemmas();
    let ext = extended_lexicon();
    if core.contains(&cleaned) || ext.contains_key(&cleaned) {
        return Some(cleaned);
    }
    let candidates = lemmatize_candidates(&cleaned);
    for cand in &candidates {
        if cand != &cleaned && core.contains(cand) {
            return Some(cand.clone());
        }
    }
    for cand in &candidates {
        if cand != &cleaned && ext.contains_key(cand) {
            return Some(cand.clone());
        }
    }
    None
}

pub fn load_builtin_lexicon() -> Result<Vec<LexiconEntry>> {
    serde_json::from_str(CORE_LEXICON_JSON)
        .map_err(|e| StorageError::SeedAsset(format!("core_lexicon.json: {e}")))
}

pub fn load_builtin_wordbooks() -> Result<Vec<WordbookSeed>> {
    serde_json::from_str(WORDBOOKS_JSON)
        .map_err(|e| StorageError::SeedAsset(format!("wordbooks.json: {e}")))
}

pub fn load_builtin_units() -> Result<Vec<CurriculumUnitSeed>> {
    serde_json::from_str(UNITS_JSON)
        .map_err(|e| StorageError::SeedAsset(format!("units.json: {e}")))
}

pub fn load_builtin_scenarios() -> Result<Vec<RoleplayScenario>> {
    serde_json::from_str(ROLEPLAY_SCENARIOS_JSON)
        .map_err(|e| StorageError::SeedAsset(format!("roleplay_scenarios.json: {e}")))
}

pub fn load_builtin_placement_bank() -> Result<Vec<PlacementQuestion>> {
    serde_json::from_str(PLACEMENT_BANK_JSON)
        .map_err(|e| StorageError::SeedAsset(format!("placement_bank.json: {e}")))
}

/// Expands a built-in wordbook's curated core lemmas with deterministically ranked entries
/// from the bundled 29k ECDICT lexicon while keeping the curated core lemmas first.
/// Uses the default Core (2,000) scope for exam wordbooks.
pub fn expanded_wordbook_lemmas(wb: &WordbookSeed) -> Vec<String> {
    expanded_wordbook_lemmas_for_scope(wb, ExamWordbookScope::Core)
}

/// Expands a built-in wordbook's lemmas according to `scope` for the three exam wordbooks
/// (`cet4-core`, `cet6-core`, `ky-core`). Non-exam wordbooks ignore `scope` and retain their
/// fixed selector and capacity.
pub fn expanded_wordbook_lemmas_for_scope(
    wb: &WordbookSeed,
    scope: ExamWordbookScope,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for lemma in &wb.lemmas {
        let clean = lemma.trim().to_ascii_lowercase();
        if !clean.is_empty() && seen.insert(clean.clone()) {
            out.push(clean);
        }
    }

    if let Some(exam_tag) = exam_tag_for_wordbook_slug(&wb.slug) {
        let cap = match scope {
            ExamWordbookScope::Core => EXAM_WORDBOOK_CORE_CAP,
            ExamWordbookScope::Full => usize::MAX,
        };
        if out.len() >= cap {
            return out;
        }
        let mut candidates: Vec<((u8, i32), String)> = extended_lexicon()
            .values()
            .filter(|e| !seen.contains(&e.lemma) && entry_has_tag(e, exam_tag))
            .map(|e| {
                (
                    (0u8, e.freq_rank.filter(|&r| r > 0).unwrap_or(999_999)),
                    e.lemma.clone(),
                )
            })
            .collect();
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, lemma) in candidates {
            if out.len() >= cap {
                break;
            }
            if seen.insert(lemma.clone()) {
                out.push(lemma);
            }
        }
        return out;
    }

    type WordbookSelector = fn(&str, &LexiconEntry) -> Option<(u8, i32)>;
    let (cap, selector): (usize, WordbookSelector) = match wb.slug.as_str() {
        "a1-survival" => (1_000, |_, e| {
            (e.cefr == Some(CefrLevel::A1)).then_some((0, e.freq_rank.unwrap_or(999_999)))
        }),
        "a2-daily" => (1_500, |_, e| {
            (e.cefr == Some(CefrLevel::A2)).then_some((0, e.freq_rank.unwrap_or(999_999)))
        }),
        "b1-oxford" => (2_000, |_, e| {
            (e.cefr == Some(CefrLevel::B1)).then_some((0, e.freq_rank.unwrap_or(999_999)))
        }),
        "b2-exam" => (2_500, |_, e| {
            (e.cefr == Some(CefrLevel::B2)).then_some((0, e.freq_rank.unwrap_or(999_999)))
        }),
        "b2-c1-ielts" => (2_500, |_, e| match e.cefr {
            Some(CefrLevel::C1) => Some((0, e.freq_rank.unwrap_or(999_999))),
            Some(CefrLevel::B2) => Some((1, e.freq_rank.unwrap_or(999_999))),
            _ => None,
        }),
        "b1-c1-career-tech" => (1_500, |_, e| {
            if !matches!(e.cefr, Some(CefrLevel::B1 | CefrLevel::B2 | CefrLevel::C1)) {
                return None;
            }
            const CAREER_TECH_ZH: &[&str] = &[
                "计",
                "商",
                "经",
                "法",
                "管理",
                "系统",
                "数据",
                "网络",
                "软件",
                "项目",
                "市场",
                "公司",
                "企业",
                "设计",
                "工程",
                "技术",
                "协议",
                "预算",
                "分析",
                "报告",
                "客户",
                "团队",
                "合同",
                "财务",
                "产品",
                "开发",
                "测试",
                "算法",
                "服务器",
                "接口",
                "策略",
                "会议",
                "效率",
                "部署",
                "架构",
            ];
            const CAREER_TECH_EN: &[&str] = &[
                "system", "data", "network", "software", "business", "market", "company",
                "project", "manage", "budget", "contract", "client", "design", "develop",
                "engineer", "compute", "program", "server", "product", "strategy", "finance",
                "report", "analysis", "team", "work", "office", "career",
            ];
            let zh_hit = CAREER_TECH_ZH.iter().any(|kw| e.zh_meaning.contains(kw));
            let en_hit = e.en_brief.as_deref().is_some_and(|eb| {
                let lower = eb.to_ascii_lowercase();
                CAREER_TECH_EN.iter().any(|kw| lower.contains(kw))
            });
            let bucket = if zh_hit || en_hit { 0 } else { 1 };
            Some((bucket, e.freq_rank.unwrap_or(999_999)))
        }),
        _ => return out,
    };

    if out.len() >= cap {
        return out;
    }

    let mut candidates: Vec<((u8, i32), String)> = extended_lexicon()
        .values()
        .filter(|e| !seen.contains(&e.lemma))
        .filter_map(|e| selector(&wb.slug, e).map(|rank| (rank, e.lemma.clone())))
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (_, lemma) in candidates {
        if out.len() >= cap {
            break;
        }
        if seen.insert(lemma.clone()) {
            out.push(lemma);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use english_core::{CefrLevel, LearnerGoal};

    use super::*;

    #[test]
    fn builtin_assets_parse_and_meet_v2_coverage_requirements() {
        let lexicon = load_builtin_lexicon().unwrap();
        let wordbooks = load_builtin_wordbooks().unwrap();
        let units = load_builtin_units().unwrap();
        let scenarios = load_builtin_scenarios().unwrap();
        let placement = load_builtin_placement_bank().unwrap();

        assert!(lexicon.len() >= 350, "lexicon len={}", lexicon.len());
        let lemma_set: HashSet<&str> = lexicon.iter().map(|e| e.lemma.as_str()).collect();
        assert_eq!(lemma_set.len(), lexicon.len(), "duplicate lexicon lemmas");

        assert!(wordbooks.len() >= 6, "wordbooks len={}", wordbooks.len());
        for wb in &wordbooks {
            assert!(!wb.lemmas.is_empty(), "empty wordbook {}", wb.slug);
            for lemma in &wb.lemmas {
                assert!(
                    lemma_set.contains(lemma.as_str()),
                    "wordbook {} references missing lemma {}",
                    wb.slug,
                    lemma
                );
            }
        }

        assert_eq!(units.len(), 26, "units len={}", units.len());
        for lvl in CefrLevel::ALL {
            for goal in LearnerGoal::ALL {
                assert!(
                    units
                        .iter()
                        .any(|u| u.cefr == lvl && u.goal_tag == goal.as_str()),
                    "missing unit for {lvl} x {goal:?} combination"
                );
            }
        }
        for u in &units {
            assert_eq!(u.payload.lines.len(), 7);
            assert_eq!(u.payload.key_vocab.len(), 6);
            assert_eq!(u.payload.exercises.len(), 4);
            assert_eq!(u.payload.speaking_prompts.len(), 2);
        }
        for u in &units {
            assert!(!u.payload.lines.is_empty(), "unit {} has no lines", u.slug);
            assert!(
                !u.payload.key_vocab.is_empty(),
                "unit {} has no key_vocab",
                u.slug
            );
            assert!(
                !u.payload.exercises.is_empty(),
                "unit {} has no exercises",
                u.slug
            );
            assert!(
                !u.payload.speaking_prompts.is_empty(),
                "unit {} has no speaking_prompts",
                u.slug
            );
        }

        assert!(scenarios.len() >= 30, "scenarios len={}", scenarios.len());
        for sc in &scenarios {
            assert!(
                !sc.offline_shadow_lines.is_empty(),
                "scenario {} lacks offline_shadow_lines",
                sc.id
            );
        }

        assert!(placement.len() >= 25, "placement len={}", placement.len());
        for lvl in CefrLevel::ALL {
            assert!(
                placement.iter().filter(|q| q.cefr == lvl).count() >= 5,
                "placement missing 5 questions for {lvl}"
            );
        }
        for q in &placement {
            assert!(
                q.correct_index < q.options.len(),
                "placement {} invalid correct_index",
                q.id
            );
        }
    }

    #[test]
    fn extended_ecdict_lexicon_loads_and_supports_lemmatized_lookup() {
        let count = extended_lexicon_count();
        assert!(count >= 25_000, "extended lexicon count={count}");

        for word in ["ubiquitous", "algorithm", "ephemeral"] {
            let entry = lookup_extended_lexicon(word)
                .unwrap_or_else(|| panic!("expected {word} in extended lexicon"));
            assert_eq!(entry.lemma, word);
            assert!(!entry.zh_meaning.is_empty());
            assert!(
                !entry.zh_meaning.contains("\\n"),
                "literal backslash-n leaked into {word}: {}",
                entry.zh_meaning
            );
        }

        let from_plural = lookup_extended_lexicon("algorithms")
            .expect("lemmatized lookup should resolve algorithms -> algorithm");
        assert_eq!(from_plural.lemma, "algorithm");
    }
    #[test]
    fn extended_lexicon_has_tags_exchange_examples_and_three_real_exam_wordbooks() {
        let ext = extended_lexicon();
        assert!(ext.len() >= 29_000, "extended len={}", ext.len());
        let abandon =
            lookup_extended_lexicon_exact("abandon").expect("abandon in extended lexicon");
        assert!(entry_has_tag(&abandon, "cet4"));
        assert!(
            abandon
                .exchange
                .as_deref()
                .is_some_and(|x| x.contains("p:abandoned"))
        );

        let with_examples = ext.values().filter(|e| e.example_en.is_some()).count();
        assert!(
            with_examples >= 1_000,
            "expected curriculum-derived examples on extended words, got {with_examples}"
        );

        let wordbooks = load_builtin_wordbooks().unwrap();
        assert_eq!(wordbooks.len(), 9);
        for (slug, tag) in [
            ("cet4-core", "cet4"),
            ("cet6-core", "cet6"),
            ("ky-core", "ky"),
        ] {
            let wb = wordbooks.iter().find(|w| w.slug == slug).unwrap();
            let lemmas = expanded_wordbook_lemmas(wb);
            assert!(
                lemmas.len() >= 1_500 && lemmas.len() <= 2_500,
                "{slug} expanded len={}",
                lemmas.len()
            );
            let tagged = lemmas
                .iter()
                .filter(|l| ext.get(l.as_str()).is_some_and(|e| entry_has_tag(e, tag)))
                .count();
            assert_eq!(tagged, lemmas.len(), "{slug} has words without tag {tag}");
        }
    }

    #[test]
    fn exam_wordbook_scope_expansion_counts_prefix_and_tag_purity() {
        let ext = extended_lexicon();
        let wordbooks = load_builtin_wordbooks().unwrap();
        for (slug, tag, expected_full) in [
            (
                "cet4-core",
                "cet4",
                english_core::EXAM_WORDBOOK_CET4_FULL_COUNT,
            ),
            (
                "cet6-core",
                "cet6",
                english_core::EXAM_WORDBOOK_CET6_FULL_COUNT,
            ),
            ("ky-core", "ky", english_core::EXAM_WORDBOOK_KY_FULL_COUNT),
        ] {
            let wb = wordbooks.iter().find(|w| w.slug == slug).unwrap();
            let core = expanded_wordbook_lemmas_for_scope(wb, ExamWordbookScope::Core);
            let full = expanded_wordbook_lemmas_for_scope(wb, ExamWordbookScope::Full);
            assert_eq!(
                core.len(),
                english_core::EXAM_WORDBOOK_CORE_CAP,
                "{slug} core"
            );
            assert_eq!(full.len(), expected_full, "{slug} full");
            assert!(
                full.starts_with(&core),
                "{slug} full syllabus must preserve exact core-2000 prefix"
            );
            let uniq: HashSet<&str> = full.iter().map(String::as_str).collect();
            assert_eq!(uniq.len(), full.len(), "{slug} full contains duplicates");
            for lemma in &full {
                assert!(
                    ext.get(lemma.as_str())
                        .is_some_and(|e| entry_has_tag(e, tag)),
                    "{slug} full word {lemma} lacks tag {tag}"
                );
            }
        }
    }

    #[test]
    fn example_translations_json_parses_and_values_are_chinese() {
        let raw_val: serde_json::Value = serde_json::from_str(EXAMPLE_TRANSLATIONS_JSON).unwrap();
        let obj = raw_val
            .as_object()
            .expect("example_translations.json must be a JSON object");
        let parsed: BTreeMap<String, String> =
            serde_json::from_str(EXAMPLE_TRANSLATIONS_JSON).unwrap();
        assert_eq!(obj.len(), parsed.len(), "duplicate keys detected");
        assert!(parsed.len() >= 100, "entries={}", parsed.len());
        for (k, v) in &parsed {
            let trimmed = v.trim();
            assert!(!k.trim().is_empty(), "empty key");
            assert!(!trimmed.is_empty(), "empty translation for {k}");
            assert!(
                trimmed
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "translation for {k} lacks CJK: {trimmed}"
            );
            assert!(
                trimmed.chars().count() <= 200,
                "translation too long for {k}: {trimmed}"
            );
        }
    }

    #[test]
    fn example_translations_asset_integrity_and_extended_coverage_floors() {
        let ext = extended_lexicon();
        let used_en: HashSet<String> = ext
            .values()
            .filter_map(|e| e.example_en.as_deref())
            .map(normalize_example_sentence)
            .collect();

        let raw_val: serde_json::Value = serde_json::from_str(EXAMPLE_TRANSLATIONS_JSON).unwrap();
        let obj = raw_val.as_object().unwrap();
        let parsed: BTreeMap<String, String> =
            serde_json::from_str(EXAMPLE_TRANSLATIONS_JSON).unwrap();
        assert_eq!(obj.len(), parsed.len(), "zero duplicate keys");
        assert!(
            parsed.len() >= 100,
            "expected >= 100 entries, got {}",
            parsed.len()
        );

        let orphans: Vec<&String> = parsed
            .keys()
            .filter(|k| !used_en.contains(&normalize_example_sentence(k)))
            .collect();
        assert!(
            orphans.is_empty(),
            "orphan keys not referenced by extended_lexicon ({}): {:?}",
            orphans.len(),
            orphans
        );

        let with_en = ext.values().filter(|e| e.example_en.is_some()).count();
        let with_zh = ext
            .values()
            .filter(|e| {
                e.example_en.is_some()
                    && e.example_zh
                        .as_deref()
                        .is_some_and(|z| !z.trim().is_empty())
            })
            .count();
        assert_eq!(with_en, 1_381, "English example selection must not drift");
        assert!(
            with_zh * 100 >= 95 * with_en,
            "extended translation coverage below 95%: {with_zh}/{with_en}"
        );
        assert_eq!(
            with_zh, with_en,
            "expected 100% coverage of extended examples"
        );

        let freq_with_en = ext
            .values()
            .filter(|e| e.freq_rank.is_some() && e.example_en.is_some())
            .count();
        let freq_with_zh = ext
            .values()
            .filter(|e| {
                e.freq_rank.is_some()
                    && e.example_en.is_some()
                    && e.example_zh
                        .as_deref()
                        .is_some_and(|z| !z.trim().is_empty())
            })
            .count();
        assert!(
            freq_with_zh * 100 >= 95 * freq_with_en,
            "freq subset translation coverage below 95%: {freq_with_zh}/{freq_with_en}"
        );
        assert_eq!(freq_with_zh, freq_with_en);

        let map = example_translations();
        for (word, expected_en) in [
            ("menu", "Could we see the menu for one more minute?"),
            ("cash", "Can I pay with cash?"),
            (
                "deadline",
                "Could we confirm the deadline for design review?",
            ),
            ("latte", "Can I have an iced latte?"),
            ("vegetarian", "Do you have vegetarian options?"),
            ("peanut", "I am allergic to peanuts."),
            ("receipt", "Here is my receipt."),
        ] {
            let entry = lookup_extended_lexicon_exact(word).unwrap();
            assert_eq!(
                entry.example_en.as_deref(),
                Some(expected_en),
                "word={word}"
            );
            let expected_zh = map.get(expected_en).unwrap_or_else(|| {
                panic!("missing static translation for {word} -> {expected_en}")
            });
            assert_eq!(entry.example_zh.as_deref(), Some(expected_zh.as_str()));
        }

        // Core 510 curated bilingual examples remain intact.
        let core = load_builtin_lexicon().unwrap();
        assert_eq!(core.len(), 510);
        for c in &core {
            if c.example_en
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                assert!(
                    c.example_zh
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                    "core entry {} lost bilingual translation",
                    c.lemma
                );
            }
        }
    }
}
