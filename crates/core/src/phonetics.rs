use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::lexicon::LexiconEntry;
use crate::profile::CefrLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhonemeCategory {
    Monophthong,
    Diphthong,
    Consonant,
    Cluster,
}

impl PhonemeCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monophthong => "monophthong",
            Self::Diphthong => "diphthong",
            Self::Consonant => "consonant",
            Self::Cluster => "cluster",
        }
    }

    pub const fn is_vowel(self) -> bool {
        matches!(self, Self::Monophthong | Self::Diphthong)
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Monophthong => "单元音",
            Self::Diphthong => "双元音",
            Self::Consonant => "辅音",
            Self::Cluster => "常见辅音连缀",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceOfArticulation {
    Bilabial,
    Labiodental,
    Dental,
    Alveolar,
    Postalveolar,
    Palatal,
    Velar,
    Glottal,
}

impl PlaceOfArticulation {
    pub const ALL: [Self; 8] = [
        Self::Bilabial,
        Self::Labiodental,
        Self::Dental,
        Self::Alveolar,
        Self::Postalveolar,
        Self::Palatal,
        Self::Velar,
        Self::Glottal,
    ];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Bilabial => "双唇",
            Self::Labiodental => "唇齿",
            Self::Dental => "齿间",
            Self::Alveolar => "齿龈",
            Self::Postalveolar => "龈后",
            Self::Palatal => "硬腭",
            Self::Velar => "软腭",
            Self::Glottal => "声门",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MannerOfArticulation {
    Plosive,
    Fricative,
    Affricate,
    Nasal,
    Lateral,
    Approximant,
}

impl MannerOfArticulation {
    pub const ALL: [Self; 6] = [
        Self::Plosive,
        Self::Fricative,
        Self::Affricate,
        Self::Nasal,
        Self::Lateral,
        Self::Approximant,
    ];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Plosive => "爆破音",
            Self::Fricative => "摩擦音",
            Self::Affricate => "破擦音",
            Self::Nasal => "鼻音",
            Self::Lateral => "边音",
            Self::Approximant => "近音",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LipShape {
    Spread,
    Neutral,
    Rounded,
    Labiodental,
    Closed,
}

impl LipShape {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Spread => "展唇",
            Self::Neutral => "自然",
            Self::Rounded => "圆唇",
            Self::Labiodental => "上齿轻咬下唇",
            Self::Closed => "双唇闭合",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TongueTipTarget {
    Neutral,
    Interdental,
    Alveolar,
    Postalveolar,
    Retroflex,
    Palatal,
    Velar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArticulationProfile {
    #[serde(default)]
    pub vowel_frontness: Option<f32>,
    #[serde(default)]
    pub vowel_height: Option<f32>,
    #[serde(default)]
    pub glide_to: Option<[f32; 2]>,
    #[serde(default)]
    pub place: Option<PlaceOfArticulation>,
    #[serde(default)]
    pub manner: Option<MannerOfArticulation>,
    pub tongue_front: f32,
    pub tongue_height: f32,
    pub tongue_tip: TongueTipTarget,
    pub lip_shape: LipShape,
    pub nasal: bool,
    pub airflow: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhonemeExample {
    pub word: String,
    pub ipa: String,
    pub zh: String,
    pub highlight: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhonemeEntry {
    pub id: String,
    pub category: PhonemeCategory,
    pub ipa_us: String,
    #[serde(default)]
    pub ipa_uk: Option<String>,
    pub arpabet: Vec<String>,
    pub voiced: bool,
    #[serde(default)]
    pub pair_id: Option<String>,
    #[serde(default)]
    pub cn_priority: bool,
    pub articulation: ArticulationProfile,
    pub cn_near_sound: String,
    pub cn_pitfall: String,
    pub mouth_tip_zh: String,
    pub examples: Vec<PhonemeExample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhonemeMasteryStatus {
    #[default]
    Unseen,
    Learning,
    Mastered,
}

impl PhonemeMasteryStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unseen => "unseen",
            Self::Learning => "learning",
            Self::Mastered => "mastered",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Unseen => "未学",
            Self::Learning => "学习中",
            Self::Mastered => "已掌握",
        }
    }
}

impl fmt::Display for PhonemeMasteryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PhonemeMasteryStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "unseen" => Ok(Self::Unseen),
            "learning" => Ok(Self::Learning),
            "mastered" => Ok(Self::Mastered),
            other => Err(CoreError::InvalidEnumValue {
                kind: "phoneme_progress.status",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhonemeProgress {
    pub phoneme_id: String,
    pub status: PhonemeMasteryStatus,
    pub play_count: i32,
    pub correct_count: i32,
    pub wrong_count: i32,
    pub last_practiced_at: Option<i64>,
}

impl PhonemeProgress {
    pub fn new(phoneme_id: impl Into<String>) -> Self {
        Self {
            phoneme_id: phoneme_id.into(),
            status: PhonemeMasteryStatus::Unseen,
            play_count: 0,
            correct_count: 0,
            wrong_count: 0,
            last_practiced_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhonemeConfusionStat {
    pub pair_key: String,
    pub phoneme_a: String,
    pub phoneme_b: String,
    pub attempts: i32,
    pub correct: i32,
    pub wrong: i32,
    pub streak: i32,
    pub last_practiced_at: Option<i64>,
}

impl PhonemeConfusionStat {
    pub fn accuracy_pct(&self) -> u32 {
        if self.attempts <= 0 {
            return 0;
        }
        ((self.correct.max(0) as u64 * 100) / self.attempts as u64) as u32
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneticsDiagnosticAnswer {
    pub pack_id: String,
    pub word_a: String,
    pub word_b: String,
    pub phoneme_a: String,
    pub phoneme_b: String,
    pub target_index: usize,
    pub chosen_index: usize,
    pub correct: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneticsDiagnosticRecord {
    pub id: Uuid,
    pub total_questions: i32,
    pub correct_count: i32,
    pub weak_packs: Vec<String>,
    pub answers: Vec<PhoneticsDiagnosticAnswer>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedMinimalPair {
    pub word_a: String,
    pub ipa_a: String,
    pub zh_a: String,
    pub phoneme_a: String,
    pub word_b: String,
    pub ipa_b: String,
    pub zh_b: String,
    pub phoneme_b: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimalPairPack {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub phoneme_pairs: Vec<[String; 2]>,
    #[serde(default)]
    pub quick_diagnostic: bool,
    pub why_confused_zh: String,
    pub articulation_tip_zh: String,
    pub pairs: Vec<CuratedMinimalPair>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimalPairItem {
    pub word_a: String,
    pub ipa_a: Option<String>,
    pub zh_a: String,
    pub word_b: String,
    pub ipa_b: Option<String>,
    pub zh_b: String,
    pub diff_pos: usize,
    pub phoneme_a: String,
    pub phoneme_b: String,
    #[serde(default)]
    pub pack_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinimalPairDrillKind {
    #[default]
    AbChoice,
    SameDifferent,
}

impl MinimalPairDrillKind {
    pub const fn key(self) -> &'static str {
        match self {
            Self::AbChoice => "ab",
            Self::SameDifferent => "same_diff",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmuEntry {
    pub word: String,
    /// Raw ARPABET tokens with lexical stress markers (`0`, `1`, `2`) preserved for P2 reuse.
    pub phones: Vec<String>,
}

impl CmuEntry {
    pub fn stripped_phones(&self) -> Vec<&str> {
        self.phones.iter().map(|p| strip_stress(p)).collect()
    }
}

/// Returns the canonical sorted pair key `"a|b"` (e.g. `"ih|iy"`, `"s|th"`).
pub fn canonical_pair_key(a: &str, b: &str) -> String {
    let a_norm = a.trim().to_ascii_lowercase();
    let b_norm = b.trim().to_ascii_lowercase();
    if a_norm <= b_norm {
        format!("{a_norm}|{b_norm}")
    } else {
        format!("{b_norm}|{a_norm}")
    }
}

/// Splits a canonical pair key `"a|b"` back into `(a, b)`.
pub fn parse_canonical_pair_key(key: &str) -> Option<(&str, &str)> {
    let (a, b) = key.split_once('|')?;
    if a.is_empty() || b.is_empty() {
        return None;
    }
    Some((a, b))
}

/// Strips trailing CMUdict lexical stress digits (`0`, `1`, `2`).
pub fn strip_stress(arpabet: &str) -> &str {
    arpabet.trim_end_matches(|c| matches!(c, '0'..='2'))
}

/// Maps any of the 48 internal phoneme IDs to its canonical ARPABET sequence (stress-free).
pub fn phoneme_id_to_arpabet(id: &str) -> Option<&'static [&'static str]> {
    match id.trim().to_ascii_lowercase().as_str() {
        // Monophthongs
        "iy" => Some(&["IY"]),
        "ih" => Some(&["IH"]),
        "eh" => Some(&["EH"]),
        "ae" => Some(&["AE"]),
        "aa" | "ao_short" => Some(&["AA"]),
        "ao" => Some(&["AO"]),
        "uh" => Some(&["UH"]),
        "uw" => Some(&["UW"]),
        "ah" | "ax" => Some(&["AH"]),
        "er" => Some(&["ER"]),
        // Diphthongs
        "ey" => Some(&["EY"]),
        "ay" => Some(&["AY"]),
        "oy" => Some(&["OY"]),
        "ow" => Some(&["OW"]),
        "aw" => Some(&["AW"]),
        "ir" => Some(&["IH", "R"]),
        "er_diph" => Some(&["EH", "R"]),
        "ur" => Some(&["UH", "R"]),
        // Consonants
        "p" => Some(&["P"]),
        "b" => Some(&["B"]),
        "t" => Some(&["T"]),
        "d" => Some(&["D"]),
        "k" => Some(&["K"]),
        "g" => Some(&["G"]),
        "f" => Some(&["F"]),
        "v" => Some(&["V"]),
        "th" => Some(&["TH"]),
        "dh" => Some(&["DH"]),
        "s" => Some(&["S"]),
        "z" => Some(&["Z"]),
        "sh" => Some(&["SH"]),
        "zh" => Some(&["ZH"]),
        "hh" => Some(&["HH"]),
        "ch" => Some(&["CH"]),
        "jh" => Some(&["JH"]),
        "m" => Some(&["M"]),
        "n" => Some(&["N"]),
        "ng" => Some(&["NG"]),
        "l" => Some(&["L"]),
        "r" => Some(&["R"]),
        "w" => Some(&["W"]),
        "y" => Some(&["Y"]),
        // Pedagogical clusters
        "tr" => Some(&["T", "R"]),
        "dr" => Some(&["D", "R"]),
        "ts" => Some(&["T", "S"]),
        "dz" => Some(&["D", "Z"]),
        _ => None,
    }
}

fn cefr_rank(cefr: Option<CefrLevel>) -> i32 {
    match cefr {
        Some(CefrLevel::A1) => 0,
        Some(CefrLevel::A2) => 1,
        Some(CefrLevel::B1) => 2,
        Some(CefrLevel::B2) => 3,
        Some(CefrLevel::C1) => 4,
        None => 5,
    }
}

fn is_valid_candidate_word(word: &str, entry: &LexiconEntry) -> bool {
    let len = word.len();
    if !(2..=12).contains(&len) || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let zh = entry.zh_meaning.trim();
    if zh.is_empty() {
        return false;
    }
    // Exclude entries whose gloss looks strictly like a person's name.
    if zh.contains("人名")
        && !zh.contains("vt.")
        && !zh.contains("vi.")
        && !zh.contains("adj.")
        && !zh.contains("adv.")
        && zh.split('；').count() <= 2
    {
        return false;
    }
    true
}

/// Deterministically generates minimal pairs for `(phoneme_a, phoneme_b)` using length-bucketed
/// ARPABET indexing over `cmu`, filtered to valid words present in `lexicon`.
pub fn generate_minimal_pairs(
    phoneme_a: &str,
    phoneme_b: &str,
    cmu: &[CmuEntry],
    lexicon: &HashMap<String, LexiconEntry>,
    limit: usize,
) -> Vec<MinimalPairItem> {
    if limit == 0 || phoneme_a.eq_ignore_ascii_case(phoneme_b) {
        return Vec::new();
    }
    let Some(seq_a) = phoneme_id_to_arpabet(phoneme_a) else {
        return Vec::new();
    };
    let Some(seq_b) = phoneme_id_to_arpabet(phoneme_b) else {
        return Vec::new();
    };
    if seq_a == seq_b {
        return Vec::new();
    }

    fn score_word<'a>(w: &'a str, lex: &LexiconEntry) -> (i32, i32, usize, &'a str) {
        (
            cefr_rank(lex.cefr),
            lex.freq_rank.unwrap_or(50_000),
            w.len(),
            w,
        )
    }

    // Bucket stripped phoneme sequences by sequence length -> best (most familiar) word.
    let mut by_len: HashMap<usize, HashMap<Vec<&str>, (&str, &LexiconEntry)>> = HashMap::new();
    let mut candidates: Vec<(&str, Vec<&str>, &LexiconEntry)> = Vec::new();

    for entry in cmu {
        let word = entry.word.as_str();
        let Some(lex) = lexicon.get(word) else {
            continue;
        };
        if !is_valid_candidate_word(word, lex) {
            continue;
        }
        let stripped = entry.stripped_phones();
        if stripped.is_empty() {
            continue;
        }
        let bucket = by_len.entry(stripped.len()).or_default();
        match bucket.get(&stripped) {
            Some((prev_w, prev_lex)) if score_word(prev_w, prev_lex) <= score_word(word, lex) => {}
            _ => {
                bucket.insert(stripped.clone(), (word, lex));
            }
        }
        candidates.push((word, stripped, lex));
    }

    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    type PairRankKey = (i32, i32, i32, usize, String, String);
    let mut ranked: Vec<(PairRankKey, MinimalPairItem)> = Vec::new();
    let mut probe: Vec<&str> = Vec::with_capacity(16);

    for (word_a, phones_a, lex_a) in &candidates {
        if phones_a.len() < seq_a.len() {
            continue;
        }
        let target_len = phones_a.len() - seq_a.len() + seq_b.len();
        let Some(target_bucket) = by_len.get(&target_len) else {
            continue;
        };
        for i in 0..=(phones_a.len() - seq_a.len()) {
            if &phones_a[i..i + seq_a.len()] != seq_a {
                continue;
            }
            probe.clear();
            probe.extend_from_slice(&phones_a[..i]);
            probe.extend_from_slice(seq_b);
            probe.extend_from_slice(&phones_a[i + seq_a.len()..]);

            let Some(&(word_b, lex_b)) = target_bucket.get(&probe) else {
                continue;
            };
            if word_a == &word_b || phones_a == &probe {
                continue;
            }

            let pair_key = if *word_a <= word_b {
                ((*word_a).to_owned(), word_b.to_owned())
            } else {
                (word_b.to_owned(), (*word_a).to_owned())
            };
            if !seen_pairs.insert(pair_key.clone()) {
                continue;
            }

            let rank_a = score_word(word_a, lex_a);
            let rank_b = score_word(word_b, lex_b);
            let sort_key = (
                rank_a.0.max(rank_b.0),
                rank_a.0 + rank_b.0,
                rank_a.1.saturating_add(rank_b.1),
                word_a.len() + word_b.len(),
                (*word_a).to_owned(),
                word_b.to_owned(),
            );
            ranked.push((
                sort_key,
                MinimalPairItem {
                    word_a: (*word_a).to_owned(),
                    ipa_a: lex_a.phonetic.clone(),
                    zh_a: lex_a.zh_meaning.clone(),
                    word_b: word_b.to_owned(),
                    ipa_b: lex_b.phonetic.clone(),
                    zh_b: lex_b.zh_meaning.clone(),
                    diff_pos: i,
                    phoneme_a: phoneme_a.to_ascii_lowercase(),
                    phoneme_b: phoneme_b.to_ascii_lowercase(),
                    pack_id: None,
                },
            ));
        }
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

/// Applies mastery promotion rules:
/// - `>= 3` correct attempts and `>= 80%` accuracy promotes `Unseen`/`Learning` -> `Mastered`.
/// - Otherwise any practice (`play_count > 0 || correct_count + wrong_count > 0`) promotes `Unseen` -> `Learning`.
pub fn promote_phoneme_mastery(progress: &mut PhonemeProgress) {
    let total = progress.correct_count.max(0) + progress.wrong_count.max(0);
    if progress.correct_count >= 3 && total > 0 && progress.correct_count * 5 >= total * 4 {
        progress.status = PhonemeMasteryStatus::Mastered;
    } else if progress.status == PhonemeMasteryStatus::Unseen
        && (progress.play_count > 0 || total > 0)
    {
        progress.status = PhonemeMasteryStatus::Learning;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticQuestion {
    pub pack_id: String,
    pub pack_title: String,
    pub pair: MinimalPairItem,
    /// `0` means `pair.word_a` is spoken; `1` means `pair.word_b` is spoken.
    pub target_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSummary {
    pub total_questions: usize,
    pub correct_count: usize,
    pub weak_pack_ids: Vec<String>,
    pub answers: Vec<PhoneticsDiagnosticAnswer>,
}

/// Deterministic offline 5-question quick (or 8-question full) pronunciation confusion diagnostic.
#[derive(Debug, Clone)]
pub struct PhoneticsDiagnosticEngine {
    questions: Vec<DiagnosticQuestion>,
    answers: Vec<PhoneticsDiagnosticAnswer>,
    index: usize,
}

impl PhoneticsDiagnosticEngine {
    pub fn new(packs: &[MinimalPairPack], full_mode: bool, seed: u64) -> Self {
        let mut rng = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        };
        let next_u64 = |state: &mut u64| -> u64 {
            let mut x = *state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *state = x;
            x
        };

        let selected: Vec<&MinimalPairPack> = if full_mode {
            packs.iter().collect()
        } else {
            let quick: Vec<&MinimalPairPack> =
                packs.iter().filter(|p| p.quick_diagnostic).collect();
            if quick.is_empty() {
                packs.iter().take(5).collect()
            } else {
                quick
            }
        };

        let mut questions = Vec::with_capacity(selected.len());
        for pack in selected {
            if pack.pairs.is_empty() {
                continue;
            }
            let pick_idx = (next_u64(&mut rng) as usize) % pack.pairs.len();
            let raw = &pack.pairs[pick_idx];
            let target_index = (next_u64(&mut rng) as usize) % 2;
            questions.push(DiagnosticQuestion {
                pack_id: pack.id.clone(),
                pack_title: pack.title.clone(),
                pair: MinimalPairItem {
                    word_a: raw.word_a.clone(),
                    ipa_a: Some(raw.ipa_a.clone()),
                    zh_a: raw.zh_a.clone(),
                    word_b: raw.word_b.clone(),
                    ipa_b: Some(raw.ipa_b.clone()),
                    zh_b: raw.zh_b.clone(),
                    diff_pos: 0,
                    phoneme_a: raw.phoneme_a.clone(),
                    phoneme_b: raw.phoneme_b.clone(),
                    pack_id: Some(pack.id.clone()),
                },
                target_index,
            });
        }

        Self {
            questions,
            answers: Vec::new(),
            index: 0,
        }
    }

    pub fn total_questions(&self) -> usize {
        self.questions.len()
    }

    pub fn current_index(&self) -> usize {
        self.index
    }

    pub fn current_question(&self) -> Option<&DiagnosticQuestion> {
        self.questions.get(self.index)
    }

    pub fn is_finished(&self) -> bool {
        self.index >= self.questions.len()
    }

    pub fn answer(&mut self, chosen_index: usize) -> Option<PhoneticsDiagnosticAnswer> {
        let q = self.questions.get(self.index)?;
        let correct = chosen_index == q.target_index;
        let rec = PhoneticsDiagnosticAnswer {
            pack_id: q.pack_id.clone(),
            word_a: q.pair.word_a.clone(),
            word_b: q.pair.word_b.clone(),
            phoneme_a: q.pair.phoneme_a.clone(),
            phoneme_b: q.pair.phoneme_b.clone(),
            target_index: q.target_index,
            chosen_index,
            correct,
        };
        self.answers.push(rec.clone());
        self.index += 1;
        Some(rec)
    }

    pub fn summary(&self) -> DiagnosticSummary {
        let total_questions = self.answers.len();
        let correct_count = self.answers.iter().filter(|a| a.correct).count();
        let mut weak_pack_ids = Vec::new();
        for a in &self.answers {
            if !a.correct && !weak_pack_ids.contains(&a.pack_id) {
                weak_pack_ids.push(a.pack_id.clone());
            }
        }
        DiagnosticSummary {
            total_questions,
            correct_count,
            weak_pack_ids,
            answers: self.answers.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MinimalPairQueueMode {
    CuratedPack(String),
    CustomPair {
        phoneme_a: String,
        phoneme_b: String,
    },
    WeakConfusionReview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimalPairQuestion {
    pub pair: MinimalPairItem,
    pub drill_kind: MinimalPairDrillKind,
    /// For `AbChoice`: `0` = `word_a`, `1` = `word_b`.
    /// For `SameDifferent`: `0` = Same, `1` = Different.
    pub correct_choice: usize,
    /// For `SameDifferent`: `(first_word, second_word)`.
    pub spoken_pair: (String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimalPairFeedback {
    pub chosen_choice: usize,
    pub correct: bool,
}

/// Interactive minimal-pair training session supporting A/B and Same/Different modes.
#[derive(Debug, Clone)]
pub struct MinimalPairSession {
    pub mode: MinimalPairQueueMode,
    pub drill_kind: MinimalPairDrillKind,
    questions: Vec<MinimalPairQuestion>,
    index: usize,
    pub correct_total: usize,
    pub answered_total: usize,
    pub last_feedback: Option<MinimalPairFeedback>,
}

impl MinimalPairSession {
    pub fn from_items(
        mode: MinimalPairQueueMode,
        drill_kind: MinimalPairDrillKind,
        items: Vec<MinimalPairItem>,
        seed: u64,
    ) -> Self {
        let mut rng = if seed == 0 {
            0xd1b5_4a32_d192_ed03
        } else {
            seed
        };
        let next_u64 = |state: &mut u64| -> u64 {
            let mut x = *state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *state = x;
            x
        };

        let mut questions = Vec::with_capacity(items.len());
        for pair in items {
            let pick_a = (next_u64(&mut rng) % 2) == 0;
            let flip_order = (next_u64(&mut rng) % 2) == 0;
            let (correct_choice, spoken_pair) = match drill_kind {
                MinimalPairDrillKind::AbChoice => {
                    let target = if pick_a {
                        pair.word_a.clone()
                    } else {
                        pair.word_b.clone()
                    };
                    (usize::from(!pick_a), (target.clone(), target))
                }
                MinimalPairDrillKind::SameDifferent => {
                    let is_same = (next_u64(&mut rng) % 2) == 0;
                    if is_same {
                        let w = if pick_a {
                            pair.word_a.clone()
                        } else {
                            pair.word_b.clone()
                        };
                        (0, (w.clone(), w))
                    } else if flip_order {
                        (1, (pair.word_a.clone(), pair.word_b.clone()))
                    } else {
                        (1, (pair.word_b.clone(), pair.word_a.clone()))
                    }
                }
            };
            questions.push(MinimalPairQuestion {
                pair,
                drill_kind,
                correct_choice,
                spoken_pair,
            });
        }

        Self {
            mode,
            drill_kind,
            questions,
            index: 0,
            correct_total: 0,
            answered_total: 0,
            last_feedback: None,
        }
    }

    pub fn total_questions(&self) -> usize {
        self.questions.len()
    }

    pub fn current_index(&self) -> usize {
        self.index
    }

    pub fn is_finished(&self) -> bool {
        self.questions.is_empty() || self.index >= self.questions.len()
    }

    pub fn current_question(&self) -> Option<&MinimalPairQuestion> {
        self.questions.get(self.index)
    }

    pub fn submit(&mut self, chosen_choice: usize) -> Option<(&MinimalPairItem, bool)> {
        if self.last_feedback.is_some() {
            return None;
        }
        let q = self.questions.get(self.index)?;
        let correct = chosen_choice == q.correct_choice;
        self.answered_total += 1;
        if correct {
            self.correct_total += 1;
        }
        self.last_feedback = Some(MinimalPairFeedback {
            chosen_choice,
            correct,
        });
        Some((&q.pair, correct))
    }

    #[allow(clippy::should_implement_trait)] // Session cursor advance returning whether a question exists (not Iterator::next).
    pub fn next(&mut self) -> bool {
        if self.index < self.questions.len() {
            self.index += 1;
            self.last_feedback = None;
            true
        } else {
            false
        }
    }

    pub fn items(&self) -> Vec<MinimalPairItem> {
        self.questions.iter().map(|q| q.pair.clone()).collect()
    }
}

/// Converts a `CuratedMinimalPair` into a `MinimalPairItem`.
pub fn curated_to_item(pair: &CuratedMinimalPair, pack_id: &str) -> MinimalPairItem {
    MinimalPairItem {
        word_a: pair.word_a.clone(),
        ipa_a: Some(pair.ipa_a.clone()),
        zh_a: pair.zh_a.clone(),
        word_b: pair.word_b.clone(),
        ipa_b: Some(pair.ipa_b.clone()),
        zh_b: pair.zh_b.clone(),
        diff_pos: 0,
        phoneme_a: pair.phoneme_a.clone(),
        phoneme_b: pair.phoneme_b.clone(),
        pack_id: Some(pack_id.to_owned()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntonationDirection {
    Rising,
    Falling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordStressGuide {
    pub word: String,
    /// `1` = primary stress, `2` = secondary stress, `0` = unstressed / unknown.
    pub max_stress: u8,
    pub is_content_word: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntonationGuide {
    pub words: Vec<WordStressGuide>,
    pub trailing_direction: IntonationDirection,
    pub tip_zh: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeakPhonemeHint {
    pub phoneme_id: String,
    pub ipa: String,
    pub pack_id: Option<String>,
    pub example_words: Vec<String>,
}

fn is_function_word(lower: &str) -> bool {
    matches!(
        lower,
        "the"
            | "a"
            | "an"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "for"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "am"
            | "and"
            | "or"
            | "but"
            | "with"
            | "from"
            | "by"
            | "as"
            | "it"
            | "that"
            | "this"
            | "do"
            | "does"
            | "did"
            | "can"
            | "will"
            | "would"
            | "could"
            | "should"
            | "have"
            | "has"
            | "had"
            | "my"
            | "your"
            | "his"
            | "her"
            | "our"
            | "their"
    )
}

fn is_wh_word(lower: &str) -> bool {
    matches!(
        lower,
        "what" | "where" | "when" | "why" | "who" | "whom" | "whose" | "which" | "how"
    )
}

/// Builds a deterministic offline word-stress and trailing intonation guide from CMUdict
/// stress markers (`0`/`1`/`2`) and sentence punctuation.
pub fn build_intonation_guide(
    sentence: &str,
    cmudict: &HashMap<String, Vec<String>>,
) -> IntonationGuide {
    let trimmed = sentence.trim();
    let mut words = Vec::new();
    let mut first_clean: Option<String> = None;

    for raw in trimmed.split_whitespace() {
        let clean = raw
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
            .to_ascii_lowercase();
        if clean.is_empty() {
            continue;
        }
        if first_clean.is_none() {
            first_clean = Some(clean.clone());
        }
        let function_word = is_function_word(&clean);
        let mut max_stress = 0u8;
        if let Some(phones) = cmudict.get(&clean) {
            for p in phones {
                if p.ends_with('1') {
                    max_stress = 1;
                    break;
                } else if p.ends_with('2') && max_stress == 0 {
                    max_stress = 2;
                }
            }
        } else if !function_word {
            // Content words missing from CMUdict still get secondary emphasis visually.
            max_stress = 2;
        }
        if function_word && max_stress == 1 {
            max_stress = 0;
        }
        words.push(WordStressGuide {
            word: raw.to_owned(),
            max_stress,
            is_content_word: !function_word,
        });
    }

    let is_question = trimmed.ends_with('?') || trimmed.ends_with('？');
    let starts_with_wh = first_clean.as_deref().is_some_and(is_wh_word);
    let trailing_direction = if is_question && !starts_with_wh {
        IntonationDirection::Rising
    } else {
        IntonationDirection::Falling
    };
    let tip_zh = match trailing_direction {
        IntonationDirection::Rising => "一般疑问句：高亮实词重读，句尾自然上扬 ↗",
        IntonationDirection::Falling if is_question => "特殊疑问句：疑问词与实词重读，句尾微降 ↘",
        IntonationDirection::Falling => "陈述/感叹句：高亮实词重读，句尾平稳下降 ↘",
    }
    .to_owned();

    IntonationGuide {
        words,
        trailing_direction,
        tip_zh,
    }
}

/// Maps missed/misread words from ASR feedback back to Chinese-learner priority phonemes
/// using the offline CMUdict index and links each phoneme to a matching minimal-pair pack.
pub fn extract_weak_phonemes_for_words(
    missed_words: &[String],
    cmudict: &HashMap<String, Vec<String>>,
    catalog: &[PhonemeEntry],
    packs: &[MinimalPairPack],
) -> Vec<WeakPhonemeHint> {
    if missed_words.is_empty() || catalog.is_empty() {
        return Vec::new();
    }
    let mut arpabet_to_entries: HashMap<&str, Vec<&PhonemeEntry>> = HashMap::new();
    for entry in catalog {
        if entry.arpabet.len() == 1 {
            arpabet_to_entries
                .entry(entry.arpabet[0].as_str())
                .or_default()
                .push(entry);
        }
    }

    let mut phoneme_to_pack: HashMap<&str, String> = HashMap::new();
    for pack in packs {
        for pair in &pack.phoneme_pairs {
            phoneme_to_pack
                .entry(pair[0].as_str())
                .or_insert_with(|| pack.id.clone());
            phoneme_to_pack
                .entry(pair[1].as_str())
                .or_insert_with(|| pack.id.clone());
        }
    }

    type MissedAgg = (bool, usize, String, Option<String>, Vec<String>);
    let mut agg: HashMap<String, MissedAgg> = HashMap::new();

    for raw_word in missed_words {
        let word = raw_word
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if word.is_empty() {
            continue;
        }
        let Some(phones) = cmudict.get(&word) else {
            continue;
        };
        let mut seen_in_word: HashSet<String> = HashSet::new();
        for (idx, p) in phones.iter().enumerate() {
            let base = strip_stress(p);
            let is_final_voiced_stop = idx + 1 == phones.len() && matches!(base, "B" | "D" | "G");
            let Some(entries) = arpabet_to_entries.get(base) else {
                continue;
            };
            // Prefer cn_priority entries when multiple IPA variants share an ARPABET symbol.
            let mut chosen = entries[0];
            for cand in entries {
                if cand.cn_priority && !chosen.cn_priority {
                    chosen = cand;
                }
            }
            if !chosen.cn_priority && !is_final_voiced_stop {
                continue;
            }
            if !seen_in_word.insert(chosen.id.clone()) {
                continue;
            }
            let pack_id = if is_final_voiced_stop {
                packs
                    .iter()
                    .find(|pk| pk.id == "cn-final-stops")
                    .map(|pk| pk.id.clone())
                    .or_else(|| phoneme_to_pack.get(chosen.id.as_str()).cloned())
            } else {
                phoneme_to_pack.get(chosen.id.as_str()).cloned()
            };
            let entry = agg.entry(chosen.id.clone()).or_insert_with(|| {
                (
                    chosen.cn_priority,
                    0,
                    chosen.ipa_us.clone(),
                    pack_id,
                    Vec::new(),
                )
            });
            entry.1 += 1;
            if entry.4.len() < 3 && !entry.4.contains(&word) {
                entry.4.push(word.clone());
            }
        }
    }

    let mut ranked: Vec<((bool, usize), WeakPhonemeHint)> = agg
        .into_iter()
        .map(
            |(phoneme_id, (priority, freq, ipa, pack_id, example_words))| {
                (
                    (priority, freq),
                    WeakPhonemeHint {
                        phoneme_id,
                        ipa,
                        pack_id,
                        example_words,
                    },
                )
            },
        )
        .collect();
    ranked.sort_by(|a, b| {
        b.0.0
            .cmp(&a.0.0)
            .then_with(|| b.0.1.cmp(&a.0.1))
            .then_with(|| a.1.phoneme_id.cmp(&b.1.phoneme_id))
    });
    ranked.into_iter().take(5).map(|(_, h)| h).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmuPronunciationInfo {
    pub matched_word: String,
    pub phones: Vec<String>,
    pub arpabet_display: String,
    pub ipa_approx: String,
    pub stress_pattern: String,
    pub syllable_count: usize,
}

fn arpabet_base_to_ipa(base: &str, stress: Option<char>) -> &'static str {
    match base {
        "AA" => "ɑː",
        "AE" => "æ",
        "AH" => {
            if stress == Some('0') {
                "ə"
            } else {
                "ʌ"
            }
        }
        "AO" => "ɔː",
        "AW" => "aʊ",
        "AY" => "aɪ",
        "B" => "b",
        "CH" => "tʃ",
        "D" => "d",
        "DH" => "ð",
        "EH" => "e",
        "ER" => {
            if stress == Some('0') {
                "ər"
            } else {
                "ɜːr"
            }
        }
        "EY" => "eɪ",
        "F" => "f",
        "G" => "ɡ",
        "HH" => "h",
        "IH" => "ɪ",
        "IY" => "iː",
        "JH" => "dʒ",
        "K" => "k",
        "L" => "l",
        "M" => "m",
        "N" => "n",
        "NG" => "ŋ",
        "OW" => "oʊ",
        "OY" => "ɔɪ",
        "P" => "p",
        "R" => "r",
        "S" => "s",
        "SH" => "ʃ",
        "T" => "t",
        "TH" => "θ",
        "UH" => "ʊ",
        "UW" => "uː",
        "V" => "v",
        "W" => "w",
        "Y" => "j",
        "Z" => "z",
        "ZH" => "ʒ",
        _ => "",
    }
}

fn phone_stress(phone: &str) -> Option<char> {
    phone
        .bytes()
        .last()
        .filter(|b| matches!(b, b'0'..=b'2'))
        .map(char::from)
}

fn format_cmu_pronunciation(matched_word: String, phones: Vec<String>) -> CmuPronunciationInfo {
    let arpabet_display = phones.join(" ");
    let mut stresses = Vec::new();
    let mut ipa_parts: Vec<(&'static str, Option<char>)> = Vec::with_capacity(phones.len());
    for p in &phones {
        let st = phone_stress(p);
        let base = strip_stress(p);
        if let Some(s) = st {
            stresses.push(s);
        }
        ipa_parts.push((arpabet_base_to_ipa(base, st), st));
    }

    // Group phones into vowel-centered syllables so primary/secondary stress marks appear
    // before the syllable onset (standard IPA style, e.g. /ˈhæbət/, /ˈskedʒuːl/).
    let vowel_indices: Vec<usize> = ipa_parts
        .iter()
        .enumerate()
        .filter_map(|(i, (_, st))| st.map(|_| i))
        .collect();
    let mut stress_marks: HashMap<usize, char> = HashMap::new();
    if vowel_indices.len() > 1 {
        for (syll_idx, &vi) in vowel_indices.iter().enumerate() {
            let st = ipa_parts[vi].1;
            let mark = match st {
                Some('1') => Some('ˈ'),
                Some('2') => Some('ˌ'),
                _ => None,
            };
            if let Some(m) = mark {
                let onset_pos = if syll_idx == 0 {
                    0
                } else {
                    let prev_v = vowel_indices[syll_idx - 1];
                    let cons_between = vi - prev_v - 1;
                    match cons_between {
                        0 => vi,
                        1 => vi - 1,
                        _ => prev_v + 1 + (cons_between / 2),
                    }
                };
                stress_marks.insert(onset_pos, m);
            }
        }
    }

    let mut ipa = String::from("/");
    for (idx, (sym, _)) in ipa_parts.iter().enumerate() {
        if let Some(&m) = stress_marks.get(&idx) {
            ipa.push(m);
        }
        ipa.push_str(sym);
    }
    ipa.push('/');

    let syllable_count = stresses.len();
    let stress_pattern = match syllable_count {
        0 => "无音节标记".to_owned(),
        1 => "单音节".to_owned(),
        _ => {
            let labels: Vec<&str> = stresses
                .iter()
                .map(|c| match c {
                    '1' => "重",
                    '2' => "次重",
                    _ => "轻",
                })
                .collect();
            let pattern = labels.join("-");
            if let Some(pos) = stresses.iter().position(|c| *c == '1') {
                format!("{pattern}（第 {} 音节重读）", pos + 1)
            } else {
                pattern
            }
        }
    };

    CmuPronunciationInfo {
        matched_word,
        phones,
        arpabet_display,
        ipa_approx: ipa,
        stress_pattern,
        syllable_count,
    }
}

/// Looks up CMUdict pronunciation, GA IPA approximation, and syllable stress pattern.
/// Checks `query`, then `lemma`, then lemmatized candidates of `query`.
pub fn lookup_cmu_pronunciation(
    query: &str,
    lemma: Option<&str>,
    cmudict: &HashMap<String, Vec<String>>,
) -> Option<CmuPronunciationInfo> {
    let clean = query
        .trim()
        .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'' && c != '-')
        .to_ascii_lowercase();
    if !clean.is_empty()
        && let Some(phones) = cmudict.get(&clean)
    {
        return Some(format_cmu_pronunciation(clean, phones.clone()));
    }
    if let Some(l) = lemma.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = l.to_ascii_lowercase();
        if let Some(phones) = cmudict.get(&lower) {
            return Some(format_cmu_pronunciation(lower, phones.clone()));
        }
    }
    if !clean.is_empty() {
        for cand in crate::lexicon::lemmatize_candidates(&clean) {
            if cand != clean
                && let Some(phones) = cmudict.get(&cand)
            {
                return Some(format_cmu_pronunciation(cand, phones.clone()));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_lex(word: &str, zh: &str, cefr: CefrLevel, freq: i32) -> LexiconEntry {
        LexiconEntry {
            lemma: word.to_owned(),
            phonetic: None,
            pos: Some("n.".to_owned()),
            zh_meaning: zh.to_owned(),
            en_brief: None,
            cefr: Some(cefr),
            freq_rank: Some(freq),
            example_en: None,
            example_zh: None,
            tag: None,
            exchange: None,
        }
    }

    fn mk_cmu(word: &str, phones: &[&str]) -> CmuEntry {
        CmuEntry {
            word: word.to_owned(),
            phones: phones.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn canonical_pair_key_is_order_independent() {
        assert_eq!(canonical_pair_key("th", "s"), "s|th");
        assert_eq!(canonical_pair_key("s", "th"), "s|th");
        assert_eq!(canonical_pair_key("IY", "ih"), "ih|iy");
        assert_eq!(parse_canonical_pair_key("s|th"), Some(("s", "th")));
        assert_eq!(parse_canonical_pair_key("invalid"), None);
    }

    #[test]
    fn minimal_pair_generator_finds_ship_sheep_and_think_sink() {
        let mut lex = HashMap::new();
        lex.insert("ship".to_owned(), mk_lex("ship", "船", CefrLevel::A1, 400));
        lex.insert(
            "sheep".to_owned(),
            mk_lex("sheep", "绵羊", CefrLevel::A1, 900),
        );
        lex.insert(
            "think".to_owned(),
            mk_lex("think", "思考", CefrLevel::A1, 100),
        );
        lex.insert(
            "sink".to_owned(),
            mk_lex("sink", "下沉", CefrLevel::A2, 1800),
        );
        lex.insert(
            "aaron".to_owned(),
            mk_lex("aaron", "n. (Aaron)人名", CefrLevel::C1, 20000),
        );

        let cmu = vec![
            mk_cmu("ship", &["SH", "IH1", "P"]),
            mk_cmu("sheep", &["SH", "IY1", "P"]),
            mk_cmu("think", &["TH", "IH1", "NG", "K"]),
            mk_cmu("sink", &["S", "IH1", "NG", "K"]),
            mk_cmu("sit", &["S", "IH1", "T"]),
        ];

        let vowel_pairs = generate_minimal_pairs("ih", "iy", &cmu, &lex, 10);
        assert_eq!(vowel_pairs.len(), 1);
        assert_eq!(vowel_pairs[0].word_a, "ship");
        assert_eq!(vowel_pairs[0].word_b, "sheep");
        assert_eq!(vowel_pairs[0].diff_pos, 1);

        let cons_pairs = generate_minimal_pairs("th", "s", &cmu, &lex, 10);
        assert_eq!(cons_pairs.len(), 1);
        assert_eq!(cons_pairs[0].word_a, "think");
        assert_eq!(cons_pairs[0].word_b, "sink");

        // Same phoneme or invalid phoneme returns empty safely.
        assert!(generate_minimal_pairs("ih", "ih", &cmu, &lex, 10).is_empty());
        assert!(generate_minimal_pairs("unknown", "s", &cmu, &lex, 10).is_empty());
    }

    #[test]
    fn mastery_promotion_follows_threshold() {
        let mut p = PhonemeProgress::new("th");
        p.play_count = 1;
        promote_phoneme_mastery(&mut p);
        assert_eq!(p.status, PhonemeMasteryStatus::Learning);

        p.correct_count = 2;
        p.wrong_count = 0;
        promote_phoneme_mastery(&mut p);
        assert_eq!(p.status, PhonemeMasteryStatus::Learning);

        // 3/4 = 75% < 80%
        p.correct_count = 3;
        p.wrong_count = 1;
        promote_phoneme_mastery(&mut p);
        assert_eq!(p.status, PhonemeMasteryStatus::Learning);

        // 4/5 = 80% >= 80%
        p.correct_count = 4;
        p.wrong_count = 1;
        promote_phoneme_mastery(&mut p);
        assert_eq!(p.status, PhonemeMasteryStatus::Mastered);
    }

    #[test]
    fn diagnostic_and_drill_sessions_score_deterministically() {
        let packs: Vec<MinimalPairPack> = (0..8)
            .map(|i| MinimalPairPack {
                id: format!("pack-{i}"),
                title: format!("Pack {i}"),
                subtitle: "sub".to_owned(),
                phoneme_pairs: vec![["ih".to_owned(), "iy".to_owned()]],
                quick_diagnostic: i < 5,
                why_confused_zh: "why".to_owned(),
                articulation_tip_zh: "tip".to_owned(),
                pairs: vec![CuratedMinimalPair {
                    word_a: "ship".to_owned(),
                    ipa_a: "/ʃɪp/".to_owned(),
                    zh_a: "船".to_owned(),
                    phoneme_a: "ih".to_owned(),
                    word_b: "sheep".to_owned(),
                    ipa_b: "/ʃiːp/".to_owned(),
                    zh_b: "绵羊".to_owned(),
                    phoneme_b: "iy".to_owned(),
                }],
            })
            .collect();

        let mut quick = PhoneticsDiagnosticEngine::new(&packs, false, 42);
        assert_eq!(quick.total_questions(), 5);
        let first_target = quick.current_question().unwrap().target_index;
        // Intentionally answer first question wrong, rest right.
        let r0 = quick.answer(1 - first_target).unwrap();
        assert!(!r0.correct);
        while let Some(q) = quick.current_question() {
            let t = q.target_index;
            assert!(quick.answer(t).unwrap().correct);
        }
        assert!(quick.is_finished());
        let summary = quick.summary();
        assert_eq!(summary.total_questions, 5);
        assert_eq!(summary.correct_count, 4);
        assert_eq!(summary.weak_pack_ids, vec!["pack-0".to_owned()]);

        let full = PhoneticsDiagnosticEngine::new(&packs, true, 42);
        assert_eq!(full.total_questions(), 8);

        let mut drill = MinimalPairSession::from_items(
            MinimalPairQueueMode::CuratedPack("pack-0".to_owned()),
            MinimalPairDrillKind::SameDifferent,
            vec![curated_to_item(&packs[0].pairs[0], "pack-0")],
            99,
        );
        let expected = drill.current_question().unwrap().correct_choice;
        let (_, ok) = drill.submit(expected).unwrap();
        assert!(ok);
        assert!(drill.submit(expected).is_none()); // Cannot double-submit.
        assert!(drill.next());
        assert!(drill.is_finished());
    }

    #[test]
    fn strip_stress_handles_all_digits() {
        assert_eq!(strip_stress("IY1"), "IY");
        assert_eq!(strip_stress("AH0"), "AH");
        assert_eq!(strip_stress("AE2"), "AE");
        assert_eq!(strip_stress("TH"), "TH");
    }

    #[test]
    fn intonation_guide_distinguishes_yes_no_wh_and_statement() {
        let mut cmu = HashMap::new();
        cmu.insert("do".to_owned(), vec!["D".into(), "UW1".into()]);
        cmu.insert("you".to_owned(), vec!["Y".into(), "UW1".into()]);
        cmu.insert(
            "like".to_owned(),
            vec!["L".into(), "AY1".into(), "K".into()],
        );
        cmu.insert(
            "coffee".to_owned(),
            vec!["K".into(), "AO1".into(), "F".into(), "IY0".into()],
        );
        cmu.insert(
            "where".to_owned(),
            vec!["W".into(), "EH1".into(), "R".into()],
        );
        cmu.insert("is".to_owned(), vec!["IH1".into(), "Z".into()]);
        cmu.insert("the".to_owned(), vec!["DH".into(), "AH0".into()]);
        cmu.insert(
            "station".to_owned(),
            vec![
                "S".into(),
                "T".into(),
                "EY1".into(),
                "SH".into(),
                "AH0".into(),
                "N".into(),
            ],
        );

        let yes_no = build_intonation_guide("Do you like coffee?", &cmu);
        assert_eq!(yes_no.trailing_direction, IntonationDirection::Rising);
        assert!(!yes_no.words[0].is_content_word);
        assert_eq!(yes_no.words[0].max_stress, 0);
        assert_eq!(yes_no.words[3].max_stress, 1);

        let wh = build_intonation_guide("Where is the station?", &cmu);
        assert_eq!(wh.trailing_direction, IntonationDirection::Falling);

        let stmt = build_intonation_guide("I like coffee.", &cmu);
        assert_eq!(stmt.trailing_direction, IntonationDirection::Falling);
    }

    #[test]
    fn extracts_weak_phonemes_for_missed_words() {
        let mut cmu = HashMap::new();
        cmu.insert(
            "think".to_owned(),
            vec!["TH".into(), "IH1".into(), "NG".into(), "K".into()],
        );
        cmu.insert(
            "sheep".to_owned(),
            vec!["SH".into(), "IY1".into(), "P".into()],
        );
        let mk_entry = |id: &str, ipa: &str, arpa: &str, priority: bool| PhonemeEntry {
            id: id.to_owned(),
            ipa_us: ipa.to_owned(),
            ipa_uk: None,
            category: PhonemeCategory::Consonant,
            arpabet: vec![arpa.to_owned()],
            voiced: false,
            pair_id: None,
            cn_priority: priority,
            articulation: ArticulationProfile {
                vowel_frontness: None,
                vowel_height: None,
                glide_to: None,
                tongue_front: 0.5,
                tongue_height: 0.5,
                place: None,
                manner: None,
                lip_shape: LipShape::Neutral,
                tongue_tip: TongueTipTarget::Neutral,
                nasal: false,
                airflow: "oral".to_owned(),
            },
            cn_near_sound: String::new(),
            cn_pitfall: String::new(),
            mouth_tip_zh: String::new(),
            examples: Vec::new(),
        };
        let catalog = vec![
            mk_entry("th", "/θ/", "TH", true),
            mk_entry("iy", "/iː/", "IY", true),
            mk_entry("k", "/k/", "K", false),
        ];
        let packs = vec![
            MinimalPairPack {
                id: "cn-dental-fricative".to_owned(),
                title: "咬舌音".to_owned(),
                subtitle: "think vs sink".to_owned(),
                phoneme_pairs: vec![["th".to_owned(), "s".to_owned()]],
                quick_diagnostic: true,
                why_confused_zh: String::new(),
                articulation_tip_zh: String::new(),
                pairs: Vec::new(),
            },
            MinimalPairPack {
                id: "cn-vowel-ih-iy".to_owned(),
                title: "长短 i".to_owned(),
                subtitle: "ship vs sheep".to_owned(),
                phoneme_pairs: vec![["ih".to_owned(), "iy".to_owned()]],
                quick_diagnostic: true,
                why_confused_zh: String::new(),
                articulation_tip_zh: String::new(),
                pairs: Vec::new(),
            },
        ];
        let hints = extract_weak_phonemes_for_words(
            &["think".to_owned(), "sheep".to_owned()],
            &cmu,
            &catalog,
            &packs,
        );
        assert!(
            hints.iter().any(
                |h| h.phoneme_id == "th" && h.pack_id.as_deref() == Some("cn-dental-fricative")
            )
        );
        assert!(
            hints
                .iter()
                .any(|h| h.phoneme_id == "iy" && h.pack_id.as_deref() == Some("cn-vowel-ih-iy"))
        );
        assert!(!hints.iter().any(|h| h.phoneme_id == "k"));
    }

    #[test]
    fn lookup_cmu_pronunciation_formats_ipa_stress_and_lemmatizes() {
        let mut cmu = HashMap::new();
        cmu.insert(
            "schedule".to_owned(),
            vec!["S", "K", "EH1", "JH", "UW0", "L"]
                .into_iter()
                .map(String::from)
                .collect(),
        );
        cmu.insert(
            "algorithm".to_owned(),
            vec!["AE1", "L", "G", "ER0", "IH2", "DH", "AH0", "M"]
                .into_iter()
                .map(String::from)
                .collect(),
        );
        cmu.insert(
            "ship".to_owned(),
            vec!["SH", "IH1", "P"]
                .into_iter()
                .map(String::from)
                .collect(),
        );

        let sched = lookup_cmu_pronunciation("schedule", None, &cmu).unwrap();
        assert_eq!(sched.syllable_count, 2);
        assert_eq!(sched.arpabet_display, "S K EH1 JH UW0 L");
        assert!(sched.ipa_approx.starts_with('/'));
        assert!(sched.ipa_approx.contains('ˈ'));
        assert!(sched.stress_pattern.contains("重-轻"));

        let algo = lookup_cmu_pronunciation("algorithms", Some("algorithm"), &cmu).unwrap();
        assert_eq!(algo.matched_word, "algorithm");
        assert_eq!(algo.syllable_count, 4);
        assert!(algo.ipa_approx.contains('ˈ'));
        assert!(algo.ipa_approx.contains('ˌ'));
        assert!(algo.stress_pattern.contains("次重"));

        let ship = lookup_cmu_pronunciation("ship", None, &cmu).unwrap();
        assert_eq!(ship.syllable_count, 1);
        assert_eq!(ship.stress_pattern, "单音节");
        assert!(!ship.ipa_approx.contains('ˈ'));

        assert!(lookup_cmu_pronunciation("nonexistentword", None, &cmu).is_none());
    }
}
