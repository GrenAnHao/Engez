//! Compatibility re-exports only — all domain implementations have been migrated out of the
//! legacy version-bucketed `state_v2.rs` into dedicated domain modules:
//! - `crate::curriculum` (`GuidedSessionState`, `GuidedExerciseOutcome`, `OnboardingState`,
//!   unit helpers)
//! - `crate::lexicon` (`WordLookupState`)
//! - `crate::practice::listening` (`GradedListeningState`, graded listening helpers)
//! - `crate::roleplay` (`RoleplayState`)
//! - `crate::settings` (`SettingsDraft`, `TtsRuntimeState`, `friendly_tts_fallback_reason`)
//! - `crate::ecdict_manager` (`DEFAULT_ECDICT_DOWNLOAD_URL`, `MIRROR_ECDICT_DOWNLOAD_URL`)

pub use crate::curriculum::{
    GuidedExerciseOutcome, GuidedSessionState, OnboardingState, generated_unit_to_curriculum_unit,
    resolve_exercise_compare_target, shuffled_exercise_options,
};
pub use crate::ecdict_manager::{DEFAULT_ECDICT_DOWNLOAD_URL, MIRROR_ECDICT_DOWNLOAD_URL};
pub use crate::lexicon::WordLookupState;
pub use crate::practice::listening::{
    GradedListeningState, graded_listening_choice_options, graded_listening_cloze_mask,
    resolve_graded_listening_target,
};
pub use crate::roleplay::RoleplayState;
pub use crate::settings::{SettingsDraft, TtsRuntimeState, friendly_tts_fallback_reason};
