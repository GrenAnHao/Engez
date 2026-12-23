use english_core::{
    GuidedStep, ListeningDrillKind, Rating, WarmupDrillKind, WordFamiliarity,
};
use rune::{Key, KeyEvent, Tx};

use crate::state::{AppState, NavRoute, PracticeTab, SegmentPracticeStatus};
use crate::state_v2::graded_listening_choice_options;
use crate::wordbook_study::WordbookQuizMode;

impl AppState {
    /// Global keyboard shortcut handler wired to `AppSpec::on_key`.
    /// Only receives unhandled keys (never intercepts focused text inputs) and
    /// ignores chords holding modifier keys.
    pub fn handle_global_key(&mut self, ev: &KeyEvent, _tx: &mut Tx) -> bool {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
            return false;
        }

        match self.route {
            NavRoute::ReviewQueue => self.handle_review_shortcut(&ev.key),
            NavRoute::GuidedSession => {
                let on_warmup = self
                    .guided
                    .as_ref()
                    .is_some_and(|g| g.session.current_step() == Some(&GuidedStep::WarmupReview));
                if on_warmup {
                    self.handle_guided_warmup_shortcut(&ev.key)
                } else {
                    false
                }
            }
            NavRoute::Practice(PracticeTab::Wordbook) => self.handle_wordbook_shortcut(&ev.key),
            NavRoute::Practice(PracticeTab::Listening) => self.handle_listening_shortcut(&ev.key),
            _ => false,
        }
    }

    fn handle_review_shortcut(&mut self, key: &Key) -> bool {
        if self.current_review.is_none() {
            return false;
        }
        let drill_kind = self
            .review_recall
            .challenge
            .as_ref()
            .map(|c| c.drill_kind);
        let evaluated = self.review_answer_shown;

        match key {
            Key::Text(t) if t == " " => {
                self.review_play_audio();
                true
            }
            Key::Text(t) if !evaluated && drill_kind == Some(WarmupDrillKind::Choice) => {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                self.review_choose_option(idx);
                true
            }
            Key::Text(t) if !evaluated && drill_kind == Some(WarmupDrillKind::Typing) && t.eq_ignore_ascii_case("h") => {
                self.review_request_hint();
                true
            }
            Key::Enter if !evaluated => {
                self.review_reveal_answer();
                true
            }
            Key::Text(t) if evaluated => {
                if t.eq_ignore_ascii_case("r")
                    && matches!(
                        self.review_recall.attempt,
                        Some(english_core::WarmupEvalOutcome::Incorrect { .. })
                    )
                {
                    self.review_retry_current();
                    return true;
                }
                let Some(rating) = parse_rating_key(t) else {
                    return false;
                };
                self.rate_current_card(rating);
                true
            }
            Key::Enter if evaluated => {
                let suggested = self
                    .review_recall
                    .attempt
                    .as_ref()
                    .map(|a| a.suggested_rating(self.review_recall.hint_level > 0))
                    .unwrap_or(Rating::Good);
                self.rate_current_card(suggested);
                true
            }
            _ => false,
        }
    }

    fn handle_guided_warmup_shortcut(&mut self, key: &Key) -> bool {
        let Some((drill_kind, evaluated, hint_level, is_incorrect, suggested)) =
            self.guided.as_ref().and_then(|gs| {
                let ch = gs.warmup_challenge.as_ref()?;
                let suggested = gs
                    .warmup_attempt
                    .as_ref()
                    .map(|a| a.suggested_rating(gs.warmup_hint_level > 0))
                    .unwrap_or(Rating::Good);
                let is_incorrect = matches!(
                    gs.warmup_attempt,
                    Some(english_core::WarmupEvalOutcome::Incorrect { .. })
                );
                Some((
                    ch.drill_kind,
                    gs.warmup_answer_shown,
                    gs.warmup_hint_level,
                    is_incorrect,
                    suggested,
                ))
            })
        else {
            return false;
        };
        let _ = hint_level;

        match key {
            Key::Text(t) if t == " " => {
                self.guided_warmup_play_audio();
                true
            }
            Key::Text(t) if !evaluated && drill_kind == WarmupDrillKind::Choice => {
                let Some(idx) = parse_choice_key(t) else {
                    return false;
                };
                self.guided_warmup_choose_option(idx);
                true
            }
            Key::Text(t)
                if !evaluated
                    && drill_kind == WarmupDrillKind::Typing
                    && t.eq_ignore_ascii_case("h") =>
            {
                self.guided_warmup_request_hint();
                true
            }
            Key::Enter if !evaluated => {
                self.guided_warmup_reveal_answer();
                true
            }
            Key::Text(t) if evaluated => {
                if t.eq_ignore_ascii_case("r") && is_incorrect {
                    self.guided_warmup_retry_current();
                    return true;
                }
                let Some(rating) = parse_rating_key(t) else {
                    return false;
                };
                self.guided_rate_warmup_card(rating);
                true
            }
            Key::Enter if evaluated => {
                self.guided_rate_warmup_card(suggested);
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
                    self.mark_word_familiarity(
                        word.lemma,
                        None,
                        WordFamiliarity::Ignored,
                        false,
                    );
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
                let opts = graded_listening_choice_options(&unit, active_idx, &self.curriculum_units);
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
