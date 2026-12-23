use english_core::{
    CurriculumUnitSeed, LexiconEntry, PlacementQuestion, RoleplayScenario, WordbookSeed,
};

use crate::error::{Result, StorageError};

pub const CORE_LEXICON_JSON: &str = include_str!("../../../assets/lexicon/core_lexicon.json");
pub const WORDBOOKS_JSON: &str = include_str!("../../../assets/curriculum/wordbooks.json");
pub const UNITS_JSON: &str = include_str!("../../../assets/curriculum/units.json");
pub const ROLEPLAY_SCENARIOS_JSON: &str =
    include_str!("../../../assets/curriculum/roleplay_scenarios.json");
pub const PLACEMENT_BANK_JSON: &str =
    include_str!("../../../assets/curriculum/placement_bank.json");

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

        assert!(units.len() >= 15, "units len={}", units.len());
        for lvl in CefrLevel::ALL {
            assert!(
                units.iter().any(|u| u.cefr == lvl),
                "missing unit for {lvl}"
            );
        }
        for goal in LearnerGoal::ALL {
            assert!(
                units.iter().any(|u| u.goal_tag == goal.as_str()),
                "missing unit for goal {goal}"
            );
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
}
