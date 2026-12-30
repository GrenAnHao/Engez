use english_core::{
    CefrLevel, LearnerGoal, LearnerProfile, PlacementEngine, PlacementResult, StageProfile,
};

use crate::state::{AppState, NavRoute, now_utc_ms};

#[derive(Debug, Clone)]
pub struct OnboardingState {
    pub step: usize,
    pub selected_goals: Vec<LearnerGoal>,
    pub mode_test: bool,
    pub selected_cefr: CefrLevel,
    pub daily_minutes: i32,
    pub daily_new_words: i32,
    pub placement_engine: Option<PlacementEngine>,
    pub placement_result: Option<PlacementResult>,
    pub retest_only: bool,
    pub start_with_phonetics: bool,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            step: 0,
            selected_goals: vec![LearnerGoal::Daily],
            mode_test: false,
            selected_cefr: CefrLevel::A2,
            daily_minutes: 20,
            daily_new_words: 15,
            placement_engine: None,
            placement_result: None,
            retest_only: false,
            start_with_phonetics: false,
        }
    }
}

impl AppState {
    // ─── Onboarding & Adaptive Placement Test ─────────────────────────────

    pub fn toggle_onboarding_goal(&mut self, goal: LearnerGoal) {
        if let Some(pos) = self
            .onboarding
            .selected_goals
            .iter()
            .position(|g| *g == goal)
        {
            if self.onboarding.selected_goals.len() > 1 {
                self.onboarding.selected_goals.remove(pos);
            }
        } else {
            self.onboarding.selected_goals.push(goal);
        }
    }

    pub fn start_placement_test(&mut self, retest_only: bool) {
        let engine = PlacementEngine::new(self.lexicon.placement_bank.clone());
        self.onboarding.mode_test = true;
        self.onboarding.retest_only = retest_only;
        self.onboarding.placement_engine = Some(engine);
        self.onboarding.placement_result = None;
        self.onboarding.step = 1;
        if retest_only {
            self.onboarding.selected_goals = self.profile.goals.clone();
            self.onboarding.selected_cefr = self.profile.cefr_level;
            self.onboarding.daily_minutes = self.profile.daily_minutes;
            self.onboarding.daily_new_words = self.profile.daily_new_words;
            self.navigate(NavRoute::Onboarding);
        }
    }

    pub fn answer_placement_question(&mut self, option_idx: usize) {
        let Some(engine) = self.onboarding.placement_engine.as_mut() else {
            return;
        };
        engine.answer(option_idx);
        if engine.is_finished() {
            let result = engine.result();
            self.onboarding.selected_cefr = result.recommended_level;
            self.onboarding.placement_result = Some(result);
        }
    }

    pub fn complete_onboarding(&mut self) {
        let cefr = self.onboarding.selected_cefr;
        let stage = StageProfile::for_level(cefr);
        let vocab_est = self
            .onboarding
            .placement_result
            .as_ref()
            .map(|r| r.estimated_vocab)
            .or(Some(cefr.baseline_vocab_est()));
        let goals = if self.onboarding.selected_goals.is_empty() {
            vec![LearnerGoal::Daily]
        } else {
            self.onboarding.selected_goals.clone()
        };
        let now_ms = now_utc_ms();
        let profile = LearnerProfile {
            goals,
            cefr_level: cefr,
            daily_minutes: self.onboarding.daily_minutes,
            active_wordbook_id: Some(stage.default_wordbook_slug.to_owned()),
            daily_new_words: self.onboarding.daily_new_words,
            placement_vocab_est: vocab_est,
            onboarding_completed: true,
            tts_mode: self.profile.tts_mode,
            local_tts_voice: self.profile.local_tts_voice.clone(),
            openai_tts_voice: self.profile.openai_tts_voice.clone(),
            openai_tts_model: self.profile.openai_tts_model.clone(),
            tts_rate: stage.default_rate,
            external_ecdict_path: self.profile.external_ecdict_path.clone(),
            phonetics_onboarding_done: !self.onboarding.start_with_phonetics
                && cefr != CefrLevel::A1,
            desired_retention: 0.9,
            day_rollover_hour: 4,
            listening_material_rate: stage.default_rate,
            updated_at: now_ms,
        };
        if self.onboarding.start_with_phonetics {
            self.practice.phonetics.kickstart_opted_in = true;
        }
        self.onboarding.retest_only = false;
        self.curriculum.roadmap_cefr_filter = Some(cefr);
        self.practice.graded_reader_show_translation = stage.show_translation_default;
        self.practice.graded_listening.drill_mode = stage.listening_drill;
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.save_learner_profile(profile, true);
    }

    pub fn switch_cefr_level(&mut self, cefr: CefrLevel) {
        let stage = StageProfile::for_level(cefr);
        let mut updated = self.profile.clone();
        updated.cefr_level = cefr;
        updated.tts_rate = stage.default_rate;
        updated.listening_material_rate = stage.default_rate;
        self.profile.listening_material_rate = stage.default_rate;
        updated.updated_at = now_utc_ms();
        self.curriculum.roadmap_cefr_filter = Some(cefr);
        self.practice.graded_reader_show_translation = stage.show_translation_default;
        self.practice.graded_listening.drill_mode = stage.listening_drill;
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.save_learner_profile(updated, false);
    }
}
