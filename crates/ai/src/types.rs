use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordExplanation {
    pub word: String,
    pub phonetic: Option<String>,
    pub meanings: Vec<String>,
    pub examples: Vec<String>,
    pub collocations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clause {
    pub text: String,
    pub role: String,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentenceAnalysis {
    pub original: String,
    pub clauses: Vec<Clause>,
    pub key_vocab: Vec<String>,
    pub translation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakingIssue {
    pub original: String,
    pub corrected: String,
    pub error_type: String,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakingFeedback {
    pub transcript: String,
    pub issues: Vec<SpeakingIssue>,
    pub overall_comment: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedUnitLine {
    #[serde(default)]
    pub speaker: Option<String>,
    pub text: String,
    pub translation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedKeyExpression {
    pub lemma: String,
    pub phrase: String,
    pub meaning: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedExercise {
    pub id: String,
    pub kind: String,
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
pub struct GeneratedSpeakingPrompt {
    pub prompt_zh: String,
    pub prompt_en: String,
    pub template_a1: String,
    #[serde(default)]
    pub keywords_a2: Vec<String>,
    pub hint_b1: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedUnit {
    pub title: String,
    pub summary: String,
    #[serde(default = "default_est_minutes")]
    pub est_minutes: i32,
    pub lines: Vec<GeneratedUnitLine>,
    #[serde(default)]
    pub key_vocab: Vec<GeneratedKeyExpression>,
    #[serde(default)]
    pub exercises: Vec<GeneratedExercise>,
    #[serde(default)]
    pub speaking_prompts: Vec<GeneratedSpeakingPrompt>,
}

fn default_est_minutes() -> i32 {
    12
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleplayContext {
    pub scenario_title: String,
    pub setting: String,
    pub ai_role: String,
    pub user_role: String,
    pub cefr: String,
    #[serde(default)]
    pub target_words: Vec<String>,
    #[serde(default)]
    pub recent_mistakes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleplayTurnInput {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleplayReply {
    pub reply: String,
    pub translation: String,
    #[serde(default)]
    pub natural_rewrite: Option<String>,
    #[serde(default)]
    pub issues: Vec<SpeakingIssue>,
    #[serde(default)]
    pub next_turn_hints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub model: String,
    pub latency_ms: u64,
}
