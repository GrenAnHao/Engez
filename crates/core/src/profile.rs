use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::scheduler::DEFAULT_DESIRED_RETENTION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CefrLevel {
    A1,
    A2,
    B1,
    B2,
    C1,
}

impl CefrLevel {
    pub const ALL: [Self; 5] = [Self::A1, Self::A2, Self::B1, Self::B2, Self::C1];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A1 => "A1",
            Self::A2 => "A2",
            Self::B1 => "B1",
            Self::B2 => "B2",
            Self::C1 => "C1",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::A1 => "A1 零基础",
            Self::A2 => "A2 基础",
            Self::B1 => "B1 进阶",
            Self::B2 => "B2 中高级",
            Self::C1 => "C1 流利",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::A1 => 0,
            Self::A2 => 1,
            Self::B1 => 2,
            Self::B2 => 3,
            Self::C1 => 4,
        }
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::A1,
            1 => Self::A2,
            2 => Self::B1,
            3 => Self::B2,
            _ => Self::C1,
        }
    }

    pub const fn next(self) -> Option<Self> {
        match self {
            Self::A1 => Some(Self::A2),
            Self::A2 => Some(Self::B1),
            Self::B1 => Some(Self::B2),
            Self::B2 => Some(Self::C1),
            Self::C1 => None,
        }
    }

    pub const fn prev(self) -> Option<Self> {
        match self {
            Self::A1 => None,
            Self::A2 => Some(Self::A1),
            Self::B1 => Some(Self::A2),
            Self::B2 => Some(Self::B1),
            Self::C1 => Some(Self::B2),
        }
    }

    pub const fn baseline_vocab_est(self) -> i32 {
        match self {
            Self::A1 => 500,
            Self::A2 => 1500,
            Self::B1 => 3000,
            Self::B2 => 5500,
            Self::C1 => 8500,
        }
    }
}

impl fmt::Display for CefrLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CefrLevel {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_uppercase().as_str() {
            "A1" => Ok(Self::A1),
            "A2" => Ok(Self::A2),
            "B1" => Ok(Self::B1),
            "B2" => Ok(Self::B2),
            "C1" => Ok(Self::C1),
            other => Err(CoreError::InvalidEnumValue {
                kind: "cefr_level",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearnerGoal {
    Daily,
    Travel,
    Career,
    Exam,
    Immersion,
}

impl LearnerGoal {
    pub const ALL: [Self; 5] = [
        Self::Daily,
        Self::Travel,
        Self::Career,
        Self::Exam,
        Self::Immersion,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Travel => "travel",
            Self::Career => "career",
            Self::Exam => "exam",
            Self::Immersion => "immersion",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Daily => "日常交流",
            Self::Travel => "旅游生存",
            Self::Career => "职场与技术",
            Self::Exam => "考试提分",
            Self::Immersion => "原版阅读听力",
        }
    }
}

/// Maps a goal tag slug (`daily`, `travel`, `career`, `exam`, `immersion`) to its Chinese label.
pub fn goal_tag_label_zh(tag: &str) -> &str {
    match LearnerGoal::from_str(tag) {
        Ok(goal) => goal.label_zh(),
        Err(_) => tag,
    }
}

impl fmt::Display for LearnerGoal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LearnerGoal {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "daily" => Ok(Self::Daily),
            "travel" => Ok(Self::Travel),
            "career" => Ok(Self::Career),
            "exam" => Ok(Self::Exam),
            "immersion" => Ok(Self::Immersion),
            other => Err(CoreError::InvalidEnumValue {
                kind: "learner_goal",
                value: other.to_owned(),
            }),
        }
    }
}

pub const DEFAULT_OPENAI_TTS_VOICE: &str = "alloy";
pub const DEFAULT_OPENAI_TTS_MODEL: &str = "tts-1";
pub const DEFAULT_DAY_ROLLOVER_HOUR: i32 = 4;

fn default_desired_retention() -> f64 {
    DEFAULT_DESIRED_RETENTION
}

fn default_day_rollover_hour() -> i32 {
    DEFAULT_DAY_ROLLOVER_HOUR
}

fn default_listening_material_rate() -> f64 {
    1.0
}

fn default_openai_tts_voice() -> String {
    DEFAULT_OPENAI_TTS_VOICE.to_owned()
}

fn default_openai_tts_model() -> String {
    DEFAULT_OPENAI_TTS_MODEL.to_owned()
}

/// Speech synthesis engine. Legacy `edge` values from older databases or backups
/// deserialize to `Local` (Edge-TTS was never implemented as a real provider).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TtsMode {
    OpenAi,
    #[default]
    #[serde(other)]
    Local,
}

impl Serialize for TtsMode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl TtsMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Local => "本地系统语音（离线）",
            Self::OpenAi => "在线神经语音（/audio/speech）",
        }
    }
}

impl fmt::Display for TtsMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TtsMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" | "edge" => Ok(Self::Local),
            "openai" => Ok(Self::OpenAi),
            other => Err(CoreError::InvalidEnumValue {
                kind: "tts_mode",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LearnerProfile {
    pub goals: Vec<LearnerGoal>,
    pub cefr_level: CefrLevel,
    pub daily_minutes: i32,
    pub active_wordbook_id: Option<String>,
    pub daily_new_words: i32,
    pub placement_vocab_est: Option<i32>,
    pub onboarding_completed: bool,
    pub tts_mode: TtsMode,
    /// Local OS system voice identifier (never sent to OpenAI `/audio/speech`).
    #[serde(default, alias = "tts_voice")]
    pub local_tts_voice: Option<String>,
    /// Online OpenAI-compatible `/audio/speech` voice name (never passed to local SAPI).
    #[serde(default = "default_openai_tts_voice")]
    pub openai_tts_voice: String,
    /// Online OpenAI-compatible `/audio/speech` model name.
    #[serde(default = "default_openai_tts_model")]
    pub openai_tts_model: String,
    pub tts_rate: f64,
    pub external_ecdict_path: Option<String>,
    #[serde(default)]
    pub phonetics_onboarding_done: bool,
    /// FSRS desired retention target (`0.90` default, applied to scheduling after validation).
    #[serde(default = "default_desired_retention")]
    pub desired_retention: f64,
    /// Local hour at which a new study day begins (`4` = 04:00 local time, range 0..=23).
    #[serde(default = "default_day_rollover_hour")]
    pub day_rollover_hour: i32,
    /// Playback rate for imported listening material audio segments (independent of TTS `tts_rate`).
    #[serde(default = "default_listening_material_rate")]
    pub listening_material_rate: f64,
    pub updated_at: i64,
}

impl LearnerProfile {
    /// Validated `desired_retention` passed to FSRS (`0.5..=0.99` clamp; non-finite falls back to 0.90).
    pub fn effective_desired_retention(&self) -> f64 {
        if self.desired_retention.is_finite() {
            self.desired_retention.clamp(0.5, 0.99)
        } else {
            DEFAULT_DESIRED_RETENTION
        }
    }

    /// Clamped local day rollover hour in `0..=23`.
    pub fn effective_day_rollover_hour(&self) -> u32 {
        self.day_rollover_hour.clamp(0, 23) as u32
    }
}

impl Default for LearnerProfile {
    fn default() -> Self {
        Self {
            goals: vec![LearnerGoal::Daily],
            cefr_level: CefrLevel::A2,
            daily_minutes: 20,
            active_wordbook_id: Some("a2-daily".to_owned()),
            daily_new_words: 15,
            placement_vocab_est: None,
            onboarding_completed: false,
            tts_mode: TtsMode::Local,
            local_tts_voice: None,
            openai_tts_voice: default_openai_tts_voice(),
            openai_tts_model: default_openai_tts_model(),
            tts_rate: 0.85,
            external_ecdict_path: None,
            phonetics_onboarding_done: false,
            desired_retention: default_desired_retention(),
            day_rollover_hour: default_day_rollover_hour(),
            listening_material_rate: default_listening_material_rate(),
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListeningDrillKind {
    Choice,
    Cloze,
    ShortDictation,
    FullDictation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakingHintLevel {
    FullTemplate,
    KeyPhrases,
    OnDemandHint,
    FreeExpression,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadingHighlightMode {
    BilingualDefault,
    ThreeStateHighlight,
    RareOnly,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageProfile {
    pub cefr: CefrLevel,
    pub default_rate: f64,
    pub listening_drill: ListeningDrillKind,
    pub reading_highlight: ReadingHighlightMode,
    pub show_translation_default: bool,
    pub speaking_hint: SpeakingHintLevel,
    pub default_wordbook_slug: &'static str,
    pub default_wordbook_title_zh: &'static str,
}

impl StageProfile {
    pub const fn for_level(cefr: CefrLevel) -> Self {
        match cefr {
            CefrLevel::A1 => Self {
                cefr,
                default_rate: 0.75,
                listening_drill: ListeningDrillKind::Choice,
                reading_highlight: ReadingHighlightMode::BilingualDefault,
                show_translation_default: true,
                speaking_hint: SpeakingHintLevel::FullTemplate,
                default_wordbook_slug: "a1-survival",
                default_wordbook_title_zh: "生存核心词书（A1）",
            },
            CefrLevel::A2 => Self {
                cefr,
                default_rate: 0.85,
                listening_drill: ListeningDrillKind::Cloze,
                reading_highlight: ReadingHighlightMode::ThreeStateHighlight,
                show_translation_default: true,
                speaking_hint: SpeakingHintLevel::KeyPhrases,
                default_wordbook_slug: "a2-daily",
                default_wordbook_title_zh: "日常基础词书（A2）",
            },
            CefrLevel::B1 => Self {
                cefr,
                default_rate: 1.00,
                listening_drill: ListeningDrillKind::ShortDictation,
                reading_highlight: ReadingHighlightMode::ThreeStateHighlight,
                show_translation_default: false,
                speaking_hint: SpeakingHintLevel::OnDemandHint,
                default_wordbook_slug: "b1-oxford",
                default_wordbook_title_zh: "牛津进阶词书（B1）",
            },
            CefrLevel::B2 => Self {
                cefr,
                default_rate: 1.05,
                listening_drill: ListeningDrillKind::FullDictation,
                reading_highlight: ReadingHighlightMode::ThreeStateHighlight,
                show_translation_default: false,
                speaking_hint: SpeakingHintLevel::FreeExpression,
                default_wordbook_slug: "b2-exam",
                default_wordbook_title_zh: "四六级与考研高频（B2）",
            },
            CefrLevel::C1 => Self {
                cefr,
                default_rate: 1.15,
                listening_drill: ListeningDrillKind::FullDictation,
                reading_highlight: ReadingHighlightMode::RareOnly,
                show_translation_default: false,
                speaking_hint: SpeakingHintLevel::FreeExpression,
                default_wordbook_slug: "b2-c1-ielts",
                default_wordbook_title_zh: "雅思核心进阶（B2–C1）",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementQuestionKind {
    Vocab,
    Listening,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementQuestion {
    pub id: String,
    pub cefr: CefrLevel,
    pub kind: PlacementQuestionKind,
    pub prompt: String,
    #[serde(default)]
    pub audio_text: Option<String>,
    pub options: Vec<String>,
    pub correct_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementResult {
    pub recommended_level: CefrLevel,
    pub estimated_vocab: i32,
    pub correct_count: usize,
    pub total_questions: usize,
}

pub const PLACEMENT_TOTAL_QUESTIONS: usize = 10;

/// Adaptive 10-question placement test engine that shifts difficulty based on learner accuracy.
#[derive(Debug, Clone)]
pub struct PlacementEngine {
    bank: Vec<PlacementQuestion>,
    asked_ids: Vec<String>,
    current_level: CefrLevel,
    correct_streak: i32,
    wrong_streak: i32,
    weighted_score: i32,
    max_possible: i32,
    correct_count: usize,
    active_question: Option<PlacementQuestion>,
    target_questions: usize,
}

impl PlacementEngine {
    pub fn new(bank: Vec<PlacementQuestion>) -> Self {
        let mut engine = Self {
            bank,
            asked_ids: Vec::new(),
            current_level: CefrLevel::A2,
            correct_streak: 0,
            wrong_streak: 0,
            weighted_score: 0,
            max_possible: 0,
            correct_count: 0,
            active_question: None,
            target_questions: PLACEMENT_TOTAL_QUESTIONS,
        };
        engine.active_question = engine.pick_next();
        engine
    }

    pub fn current_question(&self) -> Option<&PlacementQuestion> {
        self.active_question.as_ref()
    }

    pub fn answered_count(&self) -> usize {
        self.asked_ids.len()
    }

    pub fn total_questions(&self) -> usize {
        self.target_questions.min(self.bank.len())
    }

    pub fn current_level(&self) -> CefrLevel {
        self.current_level
    }

    pub fn is_finished(&self) -> bool {
        self.answered_count() >= self.total_questions() || self.active_question.is_none()
    }

    /// Records the answer index for the active question and advances difficulty and question selection.
    pub fn answer(&mut self, option_idx: usize) -> Option<bool> {
        let q = self.active_question.take()?;
        let is_correct = option_idx == q.correct_index;
        self.asked_ids.push(q.id.clone());

        let weight = (q.cefr.index() as i32) + 1;
        self.max_possible += weight;
        if is_correct {
            self.weighted_score += weight;
            self.correct_count += 1;
            self.correct_streak += 1;
            self.wrong_streak = 0;
            if (self.correct_streak >= 1 && self.answered_count() <= 3) || self.correct_streak >= 2
            {
                if let Some(next) = self.current_level.next() {
                    self.current_level = next;
                }
                self.correct_streak = 0;
            }
        } else {
            self.wrong_streak += 1;
            self.correct_streak = 0;
            if self.wrong_streak >= 1
                && let Some(prev) = self.current_level.prev()
            {
                self.current_level = prev;
            }
        }

        if self.answered_count() < self.total_questions() {
            self.active_question = self.pick_next();
        }
        Some(is_correct)
    }

    pub fn result(&self) -> PlacementResult {
        let total = self.answered_count().max(1);
        let ratio = if self.max_possible > 0 {
            self.weighted_score as f64 / self.max_possible as f64
        } else {
            0.0
        };
        let recommended_level = if self.correct_count <= 2 {
            CefrLevel::A1
        } else if self.correct_count >= 9 && self.current_level >= CefrLevel::B2 {
            CefrLevel::C1
        } else if ratio >= 0.78 && self.current_level >= CefrLevel::B2 {
            self.current_level
        } else if ratio >= 0.62 {
            CefrLevel::from_index(self.current_level.index().min(3))
        } else {
            CefrLevel::from_index(self.current_level.index().min(2))
        };
        let est = (recommended_level.baseline_vocab_est() as f64 + (ratio - 0.5) * 600.0)
            .round()
            .max(250.0) as i32;
        PlacementResult {
            recommended_level,
            estimated_vocab: est,
            correct_count: self.correct_count,
            total_questions: total,
        }
    }

    fn pick_next(&self) -> Option<PlacementQuestion> {
        let target_idx = self.current_level.index() as i32;
        self.bank
            .iter()
            .filter(|q| !self.asked_ids.iter().any(|id| id == &q.id))
            .min_by_key(|q| (q.cefr.index() as i32 - target_idx).abs())
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bank() -> Vec<PlacementQuestion> {
        let mut out = Vec::new();
        for level in CefrLevel::ALL {
            for i in 0..3 {
                out.push(PlacementQuestion {
                    id: format!("{}-{i}", level.as_str()),
                    cefr: level,
                    kind: match i {
                        0 => PlacementQuestionKind::Vocab,
                        1 => PlacementQuestionKind::Listening,
                        _ => PlacementQuestionKind::Context,
                    },
                    prompt: format!("Q {level} {i}"),
                    audio_text: (i == 1).then(|| "Sample audio".to_owned()),
                    options: vec!["a".into(), "b".into(), "c".into(), "d".into()],
                    correct_index: 1,
                });
            }
        }
        out
    }

    #[test]
    fn stage_profile_matches_cefr_adaptation_rules() {
        let a1 = StageProfile::for_level(CefrLevel::A1);
        assert_eq!(a1.default_rate, 0.75);
        assert_eq!(a1.listening_drill, ListeningDrillKind::Choice);
        assert!(a1.show_translation_default);
        assert_eq!(a1.speaking_hint, SpeakingHintLevel::FullTemplate);

        let b1 = StageProfile::for_level(CefrLevel::B1);
        assert_eq!(b1.default_rate, 1.00);
        assert_eq!(b1.listening_drill, ListeningDrillKind::ShortDictation);
        assert!(!b1.show_translation_default);

        let c1 = StageProfile::for_level(CefrLevel::C1);
        assert!(c1.default_rate >= 1.1);
        assert_eq!(c1.listening_drill, ListeningDrillKind::FullDictation);
        assert_eq!(c1.reading_highlight, ReadingHighlightMode::RareOnly);
    }

    #[test]
    fn placement_engine_steps_up_for_strong_learner() {
        let mut engine = PlacementEngine::new(sample_bank());
        while let Some(q) = engine.current_question().cloned() {
            engine.answer(q.correct_index);
        }
        assert!(engine.is_finished());
        let res = engine.result();
        assert_eq!(res.total_questions, PLACEMENT_TOTAL_QUESTIONS);
        assert_eq!(res.correct_count, PLACEMENT_TOTAL_QUESTIONS);
        assert!(res.recommended_level >= CefrLevel::B2);
        assert!(res.estimated_vocab >= 5000);
    }

    #[test]
    fn placement_engine_steps_down_for_beginner() {
        let mut engine = PlacementEngine::new(sample_bank());
        while let Some(q) = engine.current_question().cloned() {
            let wrong = (q.correct_index + 1) % q.options.len();
            engine.answer(wrong);
        }
        let res = engine.result();
        assert_eq!(res.correct_count, 0);
        assert_eq!(res.recommended_level, CefrLevel::A1);
        assert!(res.estimated_vocab < 1000);
    }

    #[test]
    fn enum_round_trips() {
        for lvl in CefrLevel::ALL {
            assert_eq!(CefrLevel::from_str(lvl.as_str()).unwrap(), lvl);
        }
        for goal in LearnerGoal::ALL {
            assert_eq!(LearnerGoal::from_str(goal.as_str()).unwrap(), goal);
        }
        for mode in [TtsMode::Local, TtsMode::OpenAi] {
            assert_eq!(TtsMode::from_str(mode.as_str()).unwrap(), mode);
        }
        assert!(CefrLevel::from_str("Z9").is_err());
    }

    #[test]
    fn learner_profile_deserializes_legacy_v2_json_without_phonetics_flag() {
        let raw = r#"{
            "goals": ["daily"],
            "cefr_level": "A2",
            "daily_minutes": 20,
            "active_wordbook_id": "a2-daily",
            "daily_new_words": 15,
            "placement_vocab_est": 1500,
            "onboarding_completed": true,
            "tts_mode": "local",
            "tts_voice": null,
            "tts_rate": 0.85,
            "external_ecdict_path": null,
            "updated_at": 100
        }"#;
        let prof: LearnerProfile = serde_json::from_str(raw).unwrap();
        assert!(!prof.phonetics_onboarding_done);
        assert_eq!(prof.cefr_level, CefrLevel::A2);
        assert_eq!(prof.local_tts_voice, None);
        assert_eq!(prof.openai_tts_voice, "alloy");
        assert_eq!(prof.openai_tts_model, "tts-1");
    }

    #[test]
    fn legacy_edge_tts_mode_normalizes_to_local_in_serde_and_from_str() {
        assert_eq!(TtsMode::from_str("edge").unwrap(), TtsMode::Local);
        assert_eq!(TtsMode::from_str("LOCAL").unwrap(), TtsMode::Local);
        assert!(TtsMode::from_str("unknown-engine").is_err());
        let decoded: TtsMode = serde_json::from_str("\"edge\"").unwrap();
        assert_eq!(decoded, TtsMode::Local);
        let unknown: TtsMode = serde_json::from_str("\"future-mode\"").unwrap();
        assert_eq!(unknown, TtsMode::Local);
        assert_eq!(
            serde_json::to_string(&TtsMode::OpenAi).unwrap(),
            "\"openai\""
        );
    }

    #[test]
    fn learner_profile_legacy_tts_voice_maps_to_local_voice_and_round_trips() {
        let raw = r#"{
            "goals": ["daily"],
            "cefr_level": "B1",
            "daily_minutes": 20,
            "active_wordbook_id": "b1-oxford",
            "daily_new_words": 15,
            "placement_vocab_est": null,
            "onboarding_completed": true,
            "tts_mode": "edge",
            "tts_voice": "Microsoft David Desktop",
            "tts_rate": 0.9,
            "external_ecdict_path": null,
            "updated_at": 123
        }"#;
        let prof: LearnerProfile = serde_json::from_str(raw).unwrap();
        assert_eq!(prof.tts_mode, TtsMode::Local);
        assert_eq!(
            prof.local_tts_voice.as_deref(),
            Some("Microsoft David Desktop")
        );
        assert_eq!(prof.openai_tts_voice, DEFAULT_OPENAI_TTS_VOICE);
        assert_eq!(prof.openai_tts_model, DEFAULT_OPENAI_TTS_MODEL);
        let serialized = serde_json::to_string(&prof).unwrap();
        assert!(!serialized.contains("\"tts_voice\""));
        let rt: LearnerProfile = serde_json::from_str(&serialized).unwrap();
        assert_eq!(rt, prof);
    }

    #[test]
    fn goal_tag_label_and_stage_wordbook_titles_are_chinese() {
        assert_eq!(goal_tag_label_zh("daily"), "日常交流");
        assert_eq!(goal_tag_label_zh("travel"), "旅游生存");
        assert_eq!(goal_tag_label_zh("career"), "职场与技术");
        assert_eq!(goal_tag_label_zh("exam"), "考试提分");
        assert_eq!(goal_tag_label_zh("immersion"), "原版阅读听力");
        assert_eq!(goal_tag_label_zh("custom_tag"), "custom_tag");

        assert_eq!(
            StageProfile::for_level(CefrLevel::A1).default_wordbook_title_zh,
            "生存核心词书（A1）"
        );
        assert_eq!(
            StageProfile::for_level(CefrLevel::A2).default_wordbook_title_zh,
            "日常基础词书（A2）"
        );
        assert_eq!(
            StageProfile::for_level(CefrLevel::B1).default_wordbook_title_zh,
            "牛津进阶词书（B1）"
        );
        assert_eq!(
            StageProfile::for_level(CefrLevel::B2).default_wordbook_title_zh,
            "四六级与考研高频（B2）"
        );
        assert_eq!(
            StageProfile::for_level(CefrLevel::C1).default_wordbook_title_zh,
            "雅思核心进阶（B2–C1）"
        );
    }
    #[test]
    fn learner_profile_v6_fields_default_from_old_json_and_validate_values() {
        let raw = r#"{
            "goals": ["daily"],
            "cefr_level": "A2",
            "daily_minutes": 20,
            "active_wordbook_id": "a2-daily",
            "daily_new_words": 15,
            "placement_vocab_est": null,
            "onboarding_completed": true,
            "tts_mode": "local",
            "tts_rate": 0.85,
            "external_ecdict_path": null,
            "phonetics_onboarding_done": true,
            "updated_at": 100
        }"#;
        let p: LearnerProfile = serde_json::from_str(raw).unwrap();
        assert_eq!(p.desired_retention, 0.90);
        assert_eq!(p.day_rollover_hour, 4);
        assert_eq!(p.listening_material_rate, 1.0);
        assert_eq!(p.effective_desired_retention(), 0.90);
        assert_eq!(p.effective_day_rollover_hour(), 4);

        let mut p2 = p.clone();
        p2.desired_retention = 1.7;
        assert_eq!(p2.effective_desired_retention(), 0.99);
        p2.desired_retention = f64::NAN;
        assert_eq!(p2.effective_desired_retention(), 0.90);
        p2.day_rollover_hour = 99;
        assert_eq!(p2.effective_day_rollover_hour(), 23);
        p2.day_rollover_hour = -3;
        assert_eq!(p2.effective_day_rollover_hour(), 0);
    }
}
