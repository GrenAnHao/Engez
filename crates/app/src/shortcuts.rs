use english_core::{
    GuidedStep, ListeningDrillKind, Rating, RemediationDrillKind, WarmupDrillKind, WordFamiliarity,
};
use rune::{Key, KeyEvent, Tx};

use crate::review::RecallHost;
use crate::state::{AppState, LibraryTab, NavRoute, PracticeTab, SegmentPracticeStatus};
use crate::state_v2::graded_listening_choice_options;
use crate::wordbook_study::WordbookQuizMode;

impl AppState {
    /// Global keyboard shortcut handler wired to `AppSpec::on_key`.
    /// Handles `Ctrl+K` / `Cmd+K` to toggle the quick dictionary drawer, `Esc` to close it,
    /// and otherwise ignores chords holding modifier keys or focused text inputs.
    pub fn handle_global_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.fatal_startup_error.is_some() {
            return false;
        }
        if is_quick_dict_shortcut(ev) {
            self.toggle_quick_dict(tx);
            return true;
        }
        if self.quick_dict.open {
            if ev.key == Key::Escape
                && !ev.mods.ctrl
                && !ev.mods.cmd
                && !ev.mods.alt
                && !ev.mods.logo
            {
                self.close_quick_dict(Some(tx));
                return true;
            }
            return false;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }

        match self.route {
            NavRoute::ReviewQueue => {
                self.handle_recall_shortcut(RecallHost::StandaloneReview, &ev.key)
            }
            NavRoute::GuidedSession => {
                let on_warmup = self
                    .guided
                    .as_ref()
                    .is_some_and(|g| g.session.current_step() == Some(&GuidedStep::WarmupReview));
                if on_warmup {
                    self.handle_recall_shortcut(RecallHost::GuidedWarmup, &ev.key)
                } else {
                    false
                }
            }
            NavRoute::Practice(PracticeTab::Wordbook) => self.handle_wordbook_shortcut(&ev.key),
            NavRoute::Practice(PracticeTab::Listening) => self.handle_listening_shortcut(&ev.key),
            NavRoute::Practice(PracticeTab::Phonetics) => self.handle_phonetics_shortcut(&ev.key),
            NavRoute::Library
                if self.library_tab == LibraryTab::Mistakes
                    && self.mistakes_ui.remediation.is_some() =>
            {
                self.handle_mistake_remediation_shortcut(&ev.key)
            }
            _ => false,
        }
    }

    fn handle_recall_shortcut(&mut self, host: RecallHost, key: &Key) -> bool {
        let Some((drill_kind, evaluated, is_incorrect, suggested, can_rate)) = (match host {
            RecallHost::GuidedWarmup => self.guided.as_ref().and_then(|gs| {
                let ch = gs.recall.challenge.as_ref()?;
                let suggested = gs
                    .recall
                    .attempt
                    .as_ref()
                    .map(|a| a.suggested_rating(gs.recall.hint_level > 0))
                    .unwrap_or(Rating::Good);
                let is_incorrect = matches!(
                    gs.recall.attempt,
                    Some(english_core::WarmupEvalOutcome::Incorrect { .. })
                );
                Some((
                    Some(ch.drill_kind),
                    gs.recall.answer_shown,
                    is_incorrect,
                    suggested,
                    gs.recall.can_rate_current(),
                ))
            }),
            RecallHost::StandaloneReview => self.current_review.as_ref().map(|card| {
                let drill_kind = self.review_recall.challenge.as_ref().map(|c| c.drill_kind);
                let suggested = self
                    .review_recall
                    .attempt
                    .as_ref()
                    .map(|a| a.suggested_rating(self.review_recall.hint_level > 0))
                    .unwrap_or(Rating::Good);
                let is_incorrect = matches!(
                    self.review_recall.attempt,
                    Some(english_core::WarmupEvalOutcome::Incorrect { .. })
                );
                let can_rate = !(self.standalone_last_rated_card == Some(card.id)
                    && self.review_rating_pending.contains(&card.id));
                (
                    drill_kind,
                    self.review_answer_shown,
                    is_incorrect,
                    suggested,
                    can_rate,
                )
            }),
        }) else {
            return false;
        };

        match key {
            Key::Text(t) if t == " " => {
                match host {
                    RecallHost::GuidedWarmup => self.guided_warmup_play_audio(),
                    RecallHost::StandaloneReview => self.review_play_audio(),
                }
                true
            }
            Key::Text(t) if !evaluated && drill_kind == Some(WarmupDrillKind::Choice) => {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                match host {
                    RecallHost::GuidedWarmup => self.guided_warmup_choose_option(idx),
                    RecallHost::StandaloneReview => self.review_choose_option(idx),
                }
                true
            }
            Key::Text(t)
                if !evaluated
                    && drill_kind == Some(WarmupDrillKind::Typing)
                    && t.eq_ignore_ascii_case("h") =>
            {
                match host {
                    RecallHost::GuidedWarmup => self.guided_warmup_request_hint(),
                    RecallHost::StandaloneReview => self.review_request_hint(),
                }
                true
            }
            Key::Enter if !evaluated => {
                match host {
                    RecallHost::GuidedWarmup => self.guided_warmup_reveal_answer(),
                    RecallHost::StandaloneReview => self.review_reveal_answer(),
                }
                true
            }
            Key::Text(t) if evaluated => {
                if t.eq_ignore_ascii_case("r") && is_incorrect {
                    match host {
                        RecallHost::GuidedWarmup => self.guided_warmup_retry_current(),
                        RecallHost::StandaloneReview => self.review_retry_current(),
                    }
                    return true;
                }
                let Some(rating) = parse_rating_key(t) else {
                    return false;
                };
                if can_rate {
                    match host {
                        RecallHost::GuidedWarmup => self.guided_rate_warmup_card(rating),
                        RecallHost::StandaloneReview => self.rate_current_card(rating),
                    }
                }
                true
            }
            Key::Enter if evaluated => {
                if can_rate {
                    match host {
                        RecallHost::GuidedWarmup => self.guided_rate_warmup_card(suggested),
                        RecallHost::StandaloneReview => self.rate_current_card(suggested),
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn handle_wordbook_shortcut(&mut self, key: &Key) -> bool {
        let Some(word) = self.active_wordbook_batch.first().cloned() else {
            return false;
        };
        match key {
            Key::Text(t) if t == " " => {
                self.speak_english(&word.lemma);
                true
            }
            Key::Text(t)
                if !self.wordbook_study.revealed
                    && self.wordbook_study.mode == WordbookQuizMode::Choice =>
            {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                self.wordbook_choose_option(idx);
                true
            }
            Key::Enter if !self.wordbook_study.revealed => {
                self.wordbook_reveal_current();
                true
            }
            Key::Text(t) if self.wordbook_study.revealed => match t.as_str() {
                "1" => {
                    self.mark_word_familiarity(
                        word.lemma.clone(),
                        Some(word.lemma),
                        WordFamiliarity::Known,
                        false,
                    );
                    true
                }
                "2" => {
                    self.add_word_to_review(
                        word.lemma,
                        word.zh_meaning,
                        word.example_en,
                        Some("wordbook".to_owned()),
                    );
                    true
                }
                "3" => {
                    self.mark_word_familiarity(word.lemma, None, WordFamiliarity::Ignored, false);
                    true
                }
                _ => false,
            },
            Key::Enter if self.wordbook_study.revealed => {
                if self.wordbook_study.passed == Some(true) {
                    self.mark_word_familiarity(
                        word.lemma.clone(),
                        Some(word.lemma),
                        WordFamiliarity::Known,
                        false,
                    );
                } else {
                    self.add_word_to_review(
                        word.lemma,
                        word.zh_meaning,
                        word.example_en,
                        Some("wordbook".to_owned()),
                    );
                }
                true
            }
            _ => false,
        }
    }

    fn handle_listening_shortcut(&mut self, key: &Key) -> bool {
        let Some(unit) = self
            .graded_listening
            .unit_id
            .as_deref()
            .and_then(|id| self.curriculum_units.iter().find(|u| u.id == id))
            .or_else(|| self.recommended_unit())
            .or_else(|| self.curriculum_units.first())
            .cloned()
        else {
            return false;
        };
        let active_idx = self.graded_listening.active_line_idx.unwrap_or(0);
        let Some(line) = unit.payload.lines.get(active_idx) else {
            return false;
        };

        match key {
            Key::Text(t) if t == " " => {
                let txt = line.text.clone();
                self.speak_english_line(&txt, active_idx);
                true
            }
            Key::Text(t) if self.graded_listening.drill_mode == ListeningDrillKind::Choice => {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                let opts =
                    graded_listening_choice_options(&unit, active_idx, &self.curriculum_units);
                let Some(picked) = opts.get(idx).cloned() else {
                    return false;
                };
                let is_right = picked == line.translation;
                self.graded_listening.choice_selected = Some(picked);
                if is_right {
                    self.graded_listening
                        .line_status
                        .insert(active_idx, SegmentPracticeStatus::Passed);
                    self.messages.success("选对了！");
                } else {
                    self.messages.warning("再听一遍试试");
                }
                true
            }
            _ => false,
        }
    }

    fn handle_phonetics_shortcut(&mut self, key: &Key) -> bool {
        use crate::state_phonetics::PhoneticsSubTab;
        match self.phonetics.sub_tab {
            PhoneticsSubTab::MinimalPairs => {
                let Some(sess) = self.phonetics.session.as_ref() else {
                    return false;
                };
                if sess.is_finished() {
                    return false;
                }
                let answered = sess.last_feedback.is_some();
                match key {
                    Key::Text(t) if t == " " => {
                        self.play_current_minimal_pair_prompt();
                        true
                    }
                    Key::Text(t) if !answered && t == "1" => {
                        self.submit_minimal_pair_choice(0);
                        true
                    }
                    Key::Text(t) if !answered && t == "2" => {
                        self.submit_minimal_pair_choice(1);
                        true
                    }
                    Key::Text(t) if answered && t.eq_ignore_ascii_case("r") => {
                        self.replay_minimal_pair_both();
                        true
                    }
                    Key::Enter if answered => {
                        self.next_minimal_pair_question();
                        true
                    }
                    _ => false,
                }
            }
            PhoneticsSubTab::Diagnostic => {
                let Some(engine) = self.phonetics.diagnostic_engine.as_ref() else {
                    return false;
                };
                if engine.is_finished() {
                    return false;
                }
                match key {
                    Key::Text(t) if t == " " => {
                        self.play_current_diagnostic_prompt();
                        true
                    }
                    Key::Text(t) if t == "1" => {
                        self.submit_diagnostic_choice(0);
                        true
                    }
                    Key::Text(t) if t == "2" => {
                        self.submit_diagnostic_choice(1);
                        true
                    }
                    _ => false,
                }
            }
            PhoneticsSubTab::Shadowing => match key {
                Key::Text(t) if t == " " => {
                    self.shadowing_play_reference();
                    true
                }
                Key::Text(t) if t.eq_ignore_ascii_case("r") => {
                    if self.shadowing.phase == crate::state_shadowing::ShadowingPhase::Recording {
                        if let Err(e) = self.shadowing_stop_recording() {
                            self.messages.warning(e);
                        }
                    } else if let Err(e) = self.shadowing_start_recording() {
                        self.messages.warning(e);
                    }
                    true
                }
                Key::Text(t) if t.eq_ignore_ascii_case("b") => {
                    self.shadowing_start_ab_compare();
                    true
                }
                _ => false,
            },
            PhoneticsSubTab::Chart => false,
        }
    }

    fn handle_mistake_remediation_shortcut(&mut self, key: &Key) -> bool {
        let Some(current) = self
            .mistakes_ui
            .remediation
            .as_ref()
            .and_then(|s| s.current())
            .cloned()
        else {
            return false;
        };
        let has_feedback = self.mistakes_ui.remediation_last_feedback.is_some();
        match key {
            Key::Text(t) if !has_feedback && current.drill_kind == RemediationDrillKind::Choice => {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                self.submit_remediation_choice(idx);
                true
            }
            Key::Enter if has_feedback => {
                self.advance_mistake_remediation();
                true
            }
            Key::Enter
                if !has_feedback
                    && matches!(
                        current.drill_kind,
                        RemediationDrillKind::Spelling | RemediationDrillKind::Dictation
                    ) =>
            {
                self.submit_remediation_typing();
                true
            }
            _ => false,
        }
    }
}

fn is_quick_dict_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || ev.mods.shift {
        return false;
    }
    ev.is_command('k')
        || ((ev.mods.ctrl || ev.mods.cmd)
            && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("k")))
}

fn parse_choice_key(t: &str) -> Option<usize> {
    match t {
        "1" | "a" | "A" => Some(0),
        "2" | "b" | "B" => Some(1),
        "3" | "c" | "C" => Some(2),
        "4" | "d" | "D" => Some(3),
        _ => None,
    }
}

fn parse_rating_key(t: &str) -> Option<Rating> {
    match t {
        "1" => Some(Rating::Again),
        "2" => Some(Rating::Hard),
        "3" => Some(Rating::Good),
        "4" => Some(Rating::Easy),
        _ => None,
    }
}
