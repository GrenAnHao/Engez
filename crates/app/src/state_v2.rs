use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use english_core::{
    Card, CardType, CefrLevel, CurriculumUnit, Item, ItemKind, LearnerGoal, LearnerProfile,
    ListeningCardFront, ListeningDrillKind, Mistake, MistakeSource, PlacementEngine,
    PlacementResult, StageProfile, WordFamiliarity, compare_dictation, estimate_vocab_from_counts,
    normalize_tokens,
};
use rune::TextEdit;
use uuid::Uuid;

use crate::events::{AppEvent, ErrorScope};
use crate::state::{
    AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab, SegmentPracticeStatus, now_utc_ms,
};

pub use crate::curriculum::{
    GuidedExerciseOutcome, GuidedSessionState, generated_unit_to_curriculum_unit,
    resolve_exercise_compare_target, shuffled_exercise_options,
};
pub use crate::lexicon::WordLookupState;
pub use crate::settings::friendly_tts_fallback_reason;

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

/// Builds up to 4 distinct Chinese translation choices for a listening line and
/// deterministically shuffles them so the correct option is not fixed at index 0.
pub fn graded_listening_choice_options(
    unit: &CurriculumUnit,
    target_idx: usize,
    all_units: &[CurriculumUnit],
) -> Vec<String> {
    let Some(target_line) = unit.payload.lines.get(target_idx) else {
        return Vec::new();
    };
    let mut opts = vec![target_line.translation.clone()];
    for other in &unit.payload.lines {
        if opts.len() >= 4 {
            break;
        }
        if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
            opts.push(other.translation.clone());
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr == unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 4 {
        for other_unit in all_units
            .iter()
            .filter(|u| u.id != unit.id && u.cefr != unit.cefr)
        {
            for other in &other_unit.payload.lines {
                if opts.len() >= 4 {
                    break;
                }
                if !other.translation.trim().is_empty() && !opts.contains(&other.translation) {
                    opts.push(other.translation.clone());
                }
            }
            if opts.len() >= 4 {
                break;
            }
        }
    }
    if opts.len() < 2 {
        return opts;
    }

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in unit.id.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= u64::from(b':');
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for b in target_idx.to_le_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let mut rng = if hash == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        hash
    };
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    // Warm up xorshift state for better distribution across sequential line indices.
    let _ = next_u64();
    let _ = next_u64();
    for i in (1..opts.len()).rev() {
        let j = (next_u64() as usize) % (i + 1);
        opts.swap(i, j);
    }
    opts
}

/// Masks the middle word of a sentence while preserving outer punctuation.
/// Returns `(masked_sentence, missing_core_word)`.
pub fn graded_listening_cloze_mask(sentence: &str) -> (String, String) {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if words.len() < 3 {
        return (sentence.to_owned(), String::new());
    }
    let mask_idx = words.len() / 2;
    let mut missing = String::new();
    let masked = words
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            if i != mask_idx {
                return w.to_owned();
            }
            let start = w.find(|c: char| c.is_ascii_alphanumeric()).unwrap_or(0);
            let end = w
                .rfind(|c: char| c.is_ascii_alphanumeric())
                .map(|idx| idx + w[idx..].chars().next().map(char::len_utf8).unwrap_or(1))
                .unwrap_or(w.len());
            if start < end {
                let prefix = &w[..start];
                let core = &w[start..end];
                let suffix = &w[end..];
                missing = core.to_owned();
                format!("{prefix}_____{suffix}")
            } else {
                missing = w.to_owned();
                "_____".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (masked, missing)
}

pub fn resolve_graded_listening_target(
    drill_mode: ListeningDrillKind,
    line_text: &str,
    attempt: &str,
) -> String {
    if drill_mode != ListeningDrillKind::Cloze {
        return line_text.to_owned();
    }
    let (_, missing) = graded_listening_cloze_mask(line_text);
    if !missing.is_empty() && compare_dictation(&missing, attempt).passed {
        return missing;
    }
    if compare_dictation(line_text, attempt).passed {
        return line_text.to_owned();
    }
    if !missing.is_empty()
        && normalize_tokens(attempt).len() <= normalize_tokens(&missing).len().max(1)
    {
        return missing;
    }
    line_text.to_owned()
}

#[derive(Debug, Clone)]
pub struct GradedListeningState {
    pub unit_id: Option<String>,
    pub drill_mode: ListeningDrillKind,
    pub blind_mode: bool,
    pub active_line_idx: Option<usize>,
    pub dictation_edit: TextEdit,
    pub choice_selected: Option<String>,
    pub line_status: HashMap<usize, SegmentPracticeStatus>,
    pub last_attempt_by_line: HashMap<usize, (String, String)>,
    pub last_recording_path: Option<PathBuf>,
}

impl Default for GradedListeningState {
    fn default() -> Self {
        Self {
            unit_id: None,
            drill_mode: ListeningDrillKind::Cloze,
            blind_mode: false,
            active_line_idx: Some(0),
            dictation_edit: TextEdit::default(),
            choice_selected: None,
            line_status: HashMap::new(),
            last_attempt_by_line: HashMap::new(),
            last_recording_path: None,
        }
    }
}

pub use crate::roleplay::RoleplayState;

pub use crate::ecdict_manager::{DEFAULT_ECDICT_DOWNLOAD_URL, MIRROR_ECDICT_DOWNLOAD_URL};
pub use crate::settings::{SettingsDraft, TtsRuntimeState};

impl AppState {
    pub fn stage_profile(&self) -> StageProfile {
        StageProfile::for_level(self.profile.cefr_level)
    }

    pub fn estimated_vocab(&self) -> i32 {
        let mut known = 0i32;
        let mut learning = 0i32;
        for s in self.word_states().values() {
            match s.state {
                WordFamiliarity::Known => known += 1,
                WordFamiliarity::Learning => learning += 1,
                _ => {}
            }
        }
        let baseline = self
            .profile
            .placement_vocab_est
            .or(Some(self.profile.cefr_level.baseline_vocab_est()));
        estimate_vocab_from_counts(known, learning, baseline)
    }

    pub fn open_practice(&mut self, tab: PracticeTab) {
        self.navigate(NavRoute::Practice(tab));
        match tab {
            PracticeTab::Phonetics => {
                self.ensure_phonetics_audio_extracted();
            }
            PracticeTab::GradedReader => {
                if self.graded_reader_unit_id.is_none() {
                    self.graded_reader_unit_id = self.recommended_unit().map(|u| u.id.clone());
                    self.graded_reader_show_translation =
                        self.stage_profile().show_translation_default;
                }
            }
            PracticeTab::Listening => {
                if self.graded_listening.unit_id.is_none() {
                    let stage = self.stage_profile();
                    self.graded_listening.unit_id = self.recommended_unit().map(|u| u.id.clone());
                    self.graded_listening.drill_mode = stage.listening_drill;
                    self.set_listening_material_rate(stage.default_rate as f32);
                }
            }
            PracticeTab::Wordbook => {
                if let Some(wb_id) = self.profile.active_wordbook_id.clone() {
                    self.load_wordbook_batch(wb_id, self.profile.daily_new_words as usize);
                }
            }
            PracticeTab::Speaking => {
                self.roleplay
                    .ensure_default_scenario(self.profile.cefr_level);
            }
            PracticeTab::MyMaterials => {
                self.lexicon.reader_lookup_popover = None;
            }
        }
    }

    pub fn open_library(&mut self, tab: LibraryTab) {
        self.library_tab = tab;
        self.navigate(NavRoute::Library);
    }

    pub fn open_growth(&mut self, tab: GrowthTab) {
        self.growth_tab = tab;
        self.navigate(NavRoute::GrowthSettings);
    }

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
            self.phonetics.kickstart_opted_in = true;
        }
        self.onboarding.retest_only = false;
        self.curriculum.roadmap_cefr_filter = Some(cefr);
        self.graded_reader_show_translation = stage.show_translation_default;
        self.graded_listening.drill_mode = stage.listening_drill;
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
        self.graded_reader_show_translation = stage.show_translation_default;
        self.graded_listening.drill_mode = stage.listening_drill;
        self.set_listening_material_rate(stage.default_rate as f32);
        self.set_tts_rate(stage.default_rate as f32);
        self.save_learner_profile(updated, false);
    }

    // ─── Graded Listening (Built-in Units) ────────────────────────────────

    pub fn accept_graded_listening_override(&mut self, line_idx: usize) {
        self.graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Passed);
        self.messages.success("已忽略小错并标为通过");
    }

    pub fn submit_graded_listening_attempt(
        &mut self,
        unit: &CurriculumUnit,
        line_idx: usize,
        attempt: String,
    ) {
        let Some(line) = unit.payload.lines.get(line_idx).cloned() else {
            return;
        };
        let target =
            resolve_graded_listening_target(self.graded_listening.drill_mode, &line.text, &attempt);
        self.graded_listening
            .last_attempt_by_line
            .insert(line_idx, (attempt.clone(), target.clone()));
        let diff = compare_dictation(&target, &attempt);
        if diff.passed {
            self.graded_listening
                .line_status
                .insert(line_idx, SegmentPracticeStatus::Passed);
            self.messages.success("听写准确！");
            return;
        }
        self.graded_listening
            .line_status
            .insert(line_idx, SegmentPracticeStatus::Failed(diff.clone()));

        let now_ms = now_utc_ms();
        let listening_mistake = crate::state_mistakes::new_mistake(
            attempt,
            target,
            Some("听写错误".to_owned()),
            MistakeSource::Listening,
            None,
            None,
            None,
            None,
            now_ms,
        );
        self.capture_mistake_async(listening_mistake, Some(line_idx), None);

        let front = ListeningCardFront {
            material_id: Uuid::nil(),
            segment_id: None,
            audio_path: String::new(),
            start_ms: 0,
            end_ms: 0,
        };
        let front_json = front.to_json().unwrap_or_else(|_| "{}".to_owned());
        let item = Item {
            id: Uuid::new_v4(),
            kind: ItemKind::ListeningClip,
            text: line.text.clone(),
            translation: Some(line.translation.clone()),
            note: Some(format!(
                "单元 {} 听写缺失: {}",
                unit.title,
                diff.missing_words.join(", ")
            )),
            source_material_id: None,
            source_segment_id: None,
            tags: Some(format!("listening,{}", unit.cefr)),
            created_at: now_ms,
        };
        let card = Card {
            id: Uuid::new_v4(),
            item_id: item.id,
            card_type: CardType::Listening,
            front: front_json,
            back: line.text,
            due: now_ms,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            created_at: now_ms,
        };
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Card, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                st.with_transaction(|st| {
                    st.insert_item(&item)?;
                    st.insert_card(&card)?;
                    Ok(card)
                })
                .map_err(|e| e.to_string())
            })
            .await;
            match res {
                Ok(Ok(card)) => {
                    let _ = tx.send(AppEvent::DictationCardCreated {
                        segment_id: Uuid::nil(),
                        card,
                        diff,
                    });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡保存失败：{message}"),
                        retryable: true,
                    });
                }
                Err(join_err) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Guided,
                        message: format!("生成听力错题卡后台任务异常：{join_err}"),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }

    // ─── Unified Library: Mistake-Targeted Review Queue ───────────────────

    pub fn launch_mistake_review_queue(&mut self) {
        let unresolved: Vec<Mistake> = self
            .mistakes
            .iter()
            .filter(|m| !m.resolved)
            .cloned()
            .collect();
        if unresolved.is_empty() {
            self.messages.info("当前没有未解决错题");
            return;
        }
        let storage = Arc::clone(&self.storage);
        let tx = self.event_tx.clone();
        let waker = self.waker.clone();

        self.runtime.spawn(async move {
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<Card>, String> {
                let st = storage.lock().map_err(|e| e.to_string())?;
                let now_ms = now_utc_ms();
                let mut cards = Vec::new();
                for m in unresolved {
                    let text = m.corrected.trim();
                    if text.is_empty() {
                        continue;
                    }
                    let existing = st
                        .find_item_by_text(ItemKind::Sentence, text)
                        .map_err(|e| e.to_string())?;
                    if let Some(item) = existing {
                        let existing_cards =
                            st.list_cards_by_item(item.id).map_err(|e| e.to_string())?;
                        if let Some(c) = existing_cards.into_iter().next() {
                            cards.push(c);
                            continue;
                        }
                    }
                    let item = Item {
                        id: Uuid::new_v4(),
                        kind: ItemKind::Sentence,
                        text: text.to_owned(),
                        translation: Some(format!("原错表达：{}", m.original)),
                        note: m.error_type.clone(),
                        source_material_id: m.material_id,
                        source_segment_id: None,
                        tags: Some("mistake-drill".to_owned()),
                        created_at: now_ms,
                    };
                    let card = Card {
                        id: Uuid::new_v4(),
                        item_id: item.id,
                        card_type: CardType::Sentence,
                        front: format!("纠正并回忆更自然表达：{}", m.original),
                        back: text.to_owned(),
                        due: now_ms,
                        stability: 0.0,
                        difficulty: 0.0,
                        reps: 0,
                        lapses: 0,
                        last_review: None,
                        created_at: now_ms,
                    };
                    st.insert_item(&item).map_err(|e| e.to_string())?;
                    st.insert_card(&card).map_err(|e| e.to_string())?;
                    cards.push(card);
                }
                Ok(cards)
            })
            .await;

            match res {
                Ok(Ok(cards)) => {
                    let _ = tx.send(AppEvent::MistakeQueueReady { cards });
                }
                Ok(Err(message)) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Review,
                        message,
                        retryable: true,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Error {
                        scope: ErrorScope::Review,
                        message: e.to_string(),
                        retryable: true,
                    });
                }
            }
            if let Some(w) = waker {
                w();
            }
        });
    }
}
