use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;
use crate::profile::{CefrLevel, LearnerGoal};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wordbook {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub cefr_range: String,
    pub goal_tag: String,
    pub word_count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordbookSeed {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub cefr_range: String,
    pub goal_tag: String,
    pub lemmas: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnitOrigin {
    #[default]
    Builtin,
    AiGenerated,
}

impl UnitOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::AiGenerated => "ai_generated",
        }
    }
}

impl fmt::Display for UnitOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for UnitOrigin {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "builtin" => Ok(Self::Builtin),
            "ai_generated" => Ok(Self::AiGenerated),
            other => Err(CoreError::InvalidEnumValue {
                kind: "unit.origin",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnitStage {
    #[default]
    NotStarted,
    InProgress,
    Completed,
}

impl UnitStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::NotStarted => "未开始",
            Self::InProgress => "学习中",
            Self::Completed => "已完成",
        }
    }
}

impl fmt::Display for UnitStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for UnitStage {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "not_started" => Ok(Self::NotStarted),
            "in_progress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            other => Err(CoreError::InvalidEnumValue {
                kind: "unit_progress.stage",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitLine {
    pub speaker: Option<String>,
    pub text: String,
    pub translation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitKeyExpression {
    pub lemma: String,
    pub phrase: String,
    pub meaning: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExerciseKind {
    MultipleChoice,
    Cloze,
    WordOrder,
    Dictation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitExercise {
    pub id: String,
    pub kind: ExerciseKind,
    pub prompt: String,
    #[serde(default)]
    pub audio_text: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    pub answer: String,
    #[serde(default)]
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSpeakingPrompt {
    pub prompt_zh: String,
    pub prompt_en: String,
    pub template_a1: String,
    #[serde(default)]
    pub keywords_a2: Vec<String>,
    pub hint_b1: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitPayload {
    pub lines: Vec<UnitLine>,
    pub key_vocab: Vec<UnitKeyExpression>,
    pub exercises: Vec<UnitExercise>,
    pub speaking_prompts: Vec<UnitSpeakingPrompt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurriculumUnit {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub cefr: CefrLevel,
    pub goal_tag: String,
    pub ord: i32,
    pub est_minutes: i32,
    pub origin: UnitOrigin,
    pub summary: String,
    pub payload: UnitPayload,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurriculumUnitSeed {
    pub slug: String,
    pub title: String,
    pub cefr: CefrLevel,
    pub goal_tag: String,
    pub ord: i32,
    pub est_minutes: i32,
    pub summary: String,
    pub payload: UnitPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitProgress {
    pub unit_id: String,
    pub stage: UnitStage,
    pub best_score: Option<i32>,
    pub last_step_idx: i32,
    pub completed_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleplayScenario {
    pub id: String,
    pub title: String,
    pub cefr: CefrLevel,
    pub goal_tag: LearnerGoal,
    pub setting: String,
    pub ai_role: String,
    pub user_role: String,
    pub starter_line: String,
    pub starter_translation: String,
    #[serde(default)]
    pub sample_replies: Vec<String>,
    #[serde(default)]
    pub offline_shadow_lines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueMode {
    AiRoleplay,
    OfflineShadow,
}

impl DialogueMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AiRoleplay => "ai_roleplay",
            Self::OfflineShadow => "offline_shadow",
        }
    }
}

impl fmt::Display for DialogueMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DialogueMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ai_roleplay" => Ok(Self::AiRoleplay),
            "offline_shadow" => Ok(Self::OfflineShadow),
            other => Err(CoreError::InvalidEnumValue {
                kind: "dialogue.mode",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueRole {
    User,
    Assistant,
}

impl DialogueRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

impl fmt::Display for DialogueRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DialogueRole {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            other => Err(CoreError::InvalidEnumValue {
                kind: "dialogue.role",
                value: other.to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueSession {
    pub id: Uuid,
    pub scenario_id: String,
    pub scenario_title: String,
    pub cefr: CefrLevel,
    pub mode: DialogueMode,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueTurn {
    pub id: Uuid,
    pub session_id: Uuid,
    pub turn_idx: i32,
    pub role: DialogueRole,
    pub text: String,
    pub translation: Option<String>,
    pub natural_rewrite: Option<String>,
    pub issues_json: Option<String>,
    pub hints_json: Option<String>,
    pub audio_path: Option<String>,
    pub created_at: i64,
}
