use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialSourceType {
    Article,
    Audio,
    Video,
    Topic,
}

impl MaterialSourceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Article => "article",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Topic => "topic",
        }
    }
}

impl fmt::Display for MaterialSourceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MaterialSourceType {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "article" => Ok(Self::Article),
            "audio" => Ok(Self::Audio),
            "video" => Ok(Self::Video),
            "topic" => Ok(Self::Topic),
            other => Err(CoreError::InvalidEnumValue {
                kind: "material.source_type",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Word,
    Sentence,
    ListeningClip,
    SpeakingPrompt,
}

impl ItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Sentence => "sentence",
            Self::ListeningClip => "listening_clip",
            Self::SpeakingPrompt => "speaking_prompt",
        }
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemKind {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "word" => Ok(Self::Word),
            "sentence" => Ok(Self::Sentence),
            "listening_clip" => Ok(Self::ListeningClip),
            "speaking_prompt" => Ok(Self::SpeakingPrompt),
            other => Err(CoreError::InvalidEnumValue {
                kind: "item.kind",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardType {
    Word,
    Sentence,
    Listening,
    Speaking,
}

impl CardType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Sentence => "sentence",
            Self::Listening => "listening",
            Self::Speaking => "speaking",
        }
    }
}

impl fmt::Display for CardType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CardType {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "word" => Ok(Self::Word),
            "sentence" => Ok(Self::Sentence),
            "listening" => Ok(Self::Listening),
            "speaking" => Ok(Self::Speaking),
            other => Err(CoreError::InvalidEnumValue {
                kind: "card.card_type",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(i32)]
pub enum Rating {
    Again = 1,
    Hard = 2,
    Good = 3,
    Easy = 4,
}

impl Rating {
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

impl TryFrom<i32> for Rating {
    type Error = CoreError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Again),
            2 => Ok(Self::Hard),
            3 => Ok(Self::Good),
            4 => Ok(Self::Easy),
            other => Err(CoreError::InvalidRating(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skill {
    Listening,
    Speaking,
    Reading,
    Vocabulary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MistakeSource {
    Speaking,
    Writing,
    Listening,
    Vocab,
    Spelling,
    Pronunciation,
    Grammar,
}

impl MistakeSource {
    pub const ALL: [Self; 7] = [
        Self::Speaking,
        Self::Writing,
        Self::Listening,
        Self::Vocab,
        Self::Spelling,
        Self::Pronunciation,
        Self::Grammar,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Speaking => "speaking",
            Self::Writing => "writing",
            Self::Listening => "listening",
            Self::Vocab => "vocab",
            Self::Spelling => "spelling",
            Self::Pronunciation => "pronunciation",
            Self::Grammar => "grammar",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Speaking => "口语",
            Self::Writing => "写作",
            Self::Listening => "听力",
            Self::Vocab => "词汇",
            Self::Spelling => "拼写",
            Self::Pronunciation => "发音",
            Self::Grammar => "语法",
        }
    }
}

impl fmt::Display for MistakeSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MistakeSource {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "speaking" => Ok(Self::Speaking),
            "writing" => Ok(Self::Writing),
            "listening" => Ok(Self::Listening),
            "vocab" => Ok(Self::Vocab),
            "spelling" => Ok(Self::Spelling),
            "pronunciation" => Ok(Self::Pronunciation),
            "grammar" => Ok(Self::Grammar),
            other => Err(CoreError::InvalidEnumValue {
                kind: "mistake.source",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Material {
    pub id: Uuid,
    pub title: String,
    pub source_type: MaterialSourceType,
    pub source_uri: Option<String>,
    pub raw_text: Option<String>,
    pub audio_path: Option<String>,
    pub duration_ms: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub id: Uuid,
    pub material_id: Uuid,
    pub idx: i32,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: Uuid,
    pub kind: ItemKind,
    pub text: String,
    pub translation: Option<String>,
    pub note: Option<String>,
    pub source_material_id: Option<Uuid>,
    pub source_segment_id: Option<Uuid>,
    pub tags: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: Uuid,
    pub item_id: Uuid,
    pub card_type: CardType,
    pub front: String,
    pub back: String,
    pub due: i64,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i32,
    pub lapses: i32,
    pub last_review: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub id: Uuid,
    pub card_id: Uuid,
    pub rating: Rating,
    pub reviewed_at: i64,
    pub elapsed_ms: Option<i64>,
}

fn default_occurrence_count() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mistake {
    pub id: Uuid,
    pub original: String,
    pub corrected: String,
    pub error_type: Option<String>,
    pub source: Option<MistakeSource>,
    pub material_id: Option<Uuid>,
    pub created_at: i64,
    pub resolved: bool,
    #[serde(default)]
    pub error_tag: Option<String>,
    #[serde(default)]
    pub phoneme_pair_key: Option<String>,
    #[serde(default)]
    pub detail_json: Option<String>,
    #[serde(default = "default_occurrence_count")]
    pub occurrence_count: u32,
    #[serde(default)]
    pub correct_streak: u32,
    #[serde(default)]
    pub last_practiced_day: Option<String>,
    #[serde(default)]
    pub last_drill_kind: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowingSourceKind {
    Unit,
    Roleplay,
    Listening,
    Mistake,
    Custom,
}

impl ShadowingSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Roleplay => "roleplay",
            Self::Listening => "listening",
            Self::Mistake => "mistake",
            Self::Custom => "custom",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Unit => "分级微课",
            Self::Roleplay => "情景口语",
            Self::Listening => "听力片段",
            Self::Mistake => "错题句子",
            Self::Custom => "自定义",
        }
    }
}

impl fmt::Display for ShadowingSourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ShadowingSourceKind {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unit" => Ok(Self::Unit),
            "roleplay" => Ok(Self::Roleplay),
            "listening" => Ok(Self::Listening),
            "mistake" => Ok(Self::Mistake),
            "custom" => Ok(Self::Custom),
            other => Err(CoreError::InvalidEnumValue {
                kind: "shadowing_attempt.source_kind",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowingAttempt {
    pub id: Uuid,
    pub source_kind: ShadowingSourceKind,
    pub target_text: String,
    pub ref_audio_path: Option<String>,
    pub ref_start_ms: Option<i64>,
    pub ref_end_ms: Option<i64>,
    pub user_audio_path: String,
    pub contour_score: Option<i32>,
    pub duration_ratio: Option<f32>,
    pub voiced_ratio: Option<f32>,
    pub transcript: Option<String>,
    #[serde(default)]
    pub missed_words: Vec<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakingSession {
    pub id: Uuid,
    pub item_id: Uuid,
    pub audio_path: String,
    pub transcript: Option<String>,
    pub feedback_json: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningCardFront {
    pub material_id: Uuid,
    pub segment_id: Option<Uuid>,
    pub audio_path: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl ListeningCardFront {
    pub fn to_json(&self) -> Result<String, CoreError> {
        serde_json::to_string(self).map_err(|e| CoreError::InvalidCardFront(e.to_string()))
    }

    pub fn from_json(raw: &str) -> Result<Self, CoreError> {
        serde_json::from_str(raw).map_err(|e| CoreError::InvalidCardFront(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewOutcome {
    pub card_id: Uuid,
    pub rating: Rating,
    pub next_due_ms: i64,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i32,
    pub lapses: i32,
    pub last_review: i64,
    pub interval_days: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyPlan {
    pub due_cards: Vec<Card>,
    pub new_cards: Vec<Card>,
    pub listening_segments: Vec<Segment>,
    pub speaking_prompts: Vec<Item>,
}

/// Infers `CardType::Word` for a single word token without sentence-ending punctuation,
/// and `CardType::Sentence` for multi-word phrases or sentences.
pub fn infer_card_type(selected_text: &str) -> CardType {
    let trimmed = selected_text.trim();
    if trimmed.is_empty() {
        return CardType::Word;
    }
    let has_whitespace = trimmed.chars().any(char::is_whitespace);
    let has_sentence_punct = trimmed.chars().any(|c| {
        matches!(
            c,
            '.' | '!' | '?' | ';' | ':' | ',' | '。' | '！' | '？' | '；' | '：' | '，'
        )
    });
    if has_whitespace || has_sentence_punct {
        CardType::Sentence
    } else {
        CardType::Word
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rating_round_trips_strictly_between_1_and_4() {
        for (rating, num) in [
            (Rating::Again, 1),
            (Rating::Hard, 2),
            (Rating::Good, 3),
            (Rating::Easy, 4),
        ] {
            assert_eq!(rating.as_i32(), num);
            assert_eq!(Rating::try_from(num).unwrap(), rating);
        }
        assert_eq!(Rating::try_from(0), Err(CoreError::InvalidRating(0)));
        assert_eq!(Rating::try_from(5), Err(CoreError::InvalidRating(5)));
    }

    #[test]
    fn enum_string_mappings_round_trip() {
        for v in [
            MaterialSourceType::Article,
            MaterialSourceType::Audio,
            MaterialSourceType::Video,
            MaterialSourceType::Topic,
        ] {
            assert_eq!(MaterialSourceType::from_str(v.as_str()).unwrap(), v);
        }
        for v in [
            ItemKind::Word,
            ItemKind::Sentence,
            ItemKind::ListeningClip,
            ItemKind::SpeakingPrompt,
        ] {
            assert_eq!(ItemKind::from_str(v.as_str()).unwrap(), v);
        }
        for v in [
            CardType::Word,
            CardType::Sentence,
            CardType::Listening,
            CardType::Speaking,
        ] {
            assert_eq!(CardType::from_str(v.as_str()).unwrap(), v);
        }
        for v in MistakeSource::ALL {
            assert_eq!(MistakeSource::from_str(v.as_str()).unwrap(), v);
        }
        for v in [
            ShadowingSourceKind::Unit,
            ShadowingSourceKind::Roleplay,
            ShadowingSourceKind::Listening,
            ShadowingSourceKind::Mistake,
            ShadowingSourceKind::Custom,
        ] {
            assert_eq!(ShadowingSourceKind::from_str(v.as_str()).unwrap(), v);
        }
        assert!(CardType::from_str("unknown").is_err());
        assert!(ItemKind::from_str("phrase").is_err());
        assert!(MaterialSourceType::from_str("podcast").is_err());
        assert!(MistakeSource::from_str("reading").is_err());
        assert!(ShadowingSourceKind::from_str("podcast").is_err());
    }

    #[test]
    fn legacy_mistake_json_deserializes_with_v4_defaults() {
        let legacy = r#"{
            "id": "00000000-0000-0000-0000-000000000001",
            "original": "he go",
            "corrected": "he goes",
            "error_type": "grammar",
            "source": "speaking",
            "material_id": null,
            "created_at": 1700000000000,
            "resolved": false
        }"#;
        let m: Mistake = serde_json::from_str(legacy).unwrap();
        assert_eq!(m.occurrence_count, 1);
        assert_eq!(m.correct_streak, 0);
        assert_eq!(m.error_tag, None);
        assert_eq!(m.phoneme_pair_key, None);
        assert_eq!(m.updated_at, 0);
    }

    #[test]
    fn listening_card_front_json_round_trip() {
        let front = ListeningCardFront {
            material_id: Uuid::new_v4(),
            segment_id: Some(Uuid::new_v4()),
            audio_path: "audio/clip.wav".to_owned(),
            start_ms: 1200,
            end_ms: 4800,
        };
        let encoded = front.to_json().unwrap();
        let decoded = ListeningCardFront::from_json(&encoded).unwrap();
        assert_eq!(decoded, front);
        assert!(ListeningCardFront::from_json("not-json").is_err());
    }

    #[test]
    fn infers_word_vs_sentence_card_type() {
        assert_eq!(infer_card_type("ephemeral"), CardType::Word);
        assert_eq!(infer_card_type("  well-known  "), CardType::Word);
        assert_eq!(infer_card_type("take off"), CardType::Sentence);
        assert_eq!(infer_card_type("Hello, world!"), CardType::Sentence);
        assert_eq!(infer_card_type("Stop."), CardType::Sentence);
    }
}
