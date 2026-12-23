use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    CardType, ExerciseKind, GuidedStep, Rating, SpeakingHintLevel, WarmupDrillKind,
    WarmupEvalOutcome, WarmupModePreference, WordFamiliarity, build_typing_hint, compare_dictation,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::events::AsyncStatus;
use crate::state::{AppState, format_mm_ss};
use crate::state_v2::{
    GuidedSessionState, resolve_exercise_compare_target, shuffled_exercise_options,
};
use crate::views::common::{
    card_type_label, elevated_card_pad, render_wavy_diff_panel, soft_shadow, wavy_error_input,
};
use crate::views::right_panel;
use crate::views::word_lookup::{cefr_tag_color, render_clickable_line};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let Some(gs) = s.guided.as_ref() else {
        return ResultView::new(ResultStatus::Info, "当前没有进行中的引导课")
            .extra(
                Button::new("返回学习路线")
                    .key("guided-back-empty")
                    .primary()
                    .on_press(|st: &mut AppState| st.exit_guided_session())
                    .build(ui),
            )
            .build(ui);
    };

    let step_items: Vec<StepItem> = gs
        .session
        .steps
        .iter()
        .map(|st| StepItem::new(st.label_zh()))
        .collect();
    let current_step = gs
        .session
        .current_step()
        .cloned()
        .unwrap_or(GuidedStep::Summary);

    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .gap(16.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    Tag::new(gs.unit.cefr.as_str())
                        .color(cefr_tag_color(gs.unit.cefr))
                        .build(ui),
                )
                .child(
                    text(&gs.unit.title)
                        .font(TextStyle::new(20.0, 600.0).lh(28.0))
                        .color(theme.color_text),
                ),
        )
        .child(
            Button::new("退出回到学习")
                .key("guided-exit-btn")
                .icon(&icons::CLOSE)
                .on_press(|st: &mut AppState| st.exit_guided_session())
                .build(ui),
        );

    let body = match current_step {
        GuidedStep::WarmupReview => render_warmup(s, gs, ui),
        GuidedStep::UnitListenRead => render_listen_read(s, gs, ui),
        GuidedStep::UnitVocab => render_vocab(gs, ui),
        GuidedStep::UnitDrill => render_drill(gs, ui),
        GuidedStep::UnitSpeaking => render_speaking(s, gs, ui),
        GuidedStep::Summary => render_summary(s, gs, ui),
    };

    let nav_footer = (current_step != GuidedStep::Summary).then(|| {
        row()
            .w_full()
            .justify_between()
            .center_y()
            .child(
                Button::new("上一步")
                    .key("guided-prev-btn")
                    .disabled(gs.session.current_step_idx == 0)
                    .on_press(|st: &mut AppState| st.guided_prev_step())
                    .build(ui),
            )
            .child(
                Button::new(if gs.session.current_step_idx + 2 == gs.session.steps.len() {
                    "完成并查看总结"
                } else {
                    "下一步"
                })
                .key("guided-next-btn")
                .primary()
                .size(ComponentSize::Large)
                .on_press(|st: &mut AppState| st.guided_next_step())
                .build(ui),
            )
    });

    col()
        .w_full()
        .gap(20.0)
        .child(header)
        .child(
            Steps::new("guided-steps", gs.session.current_step_idx, step_items)
                .small(true)
                .build(ui),
        )
        .children(s.tts_state.notice.as_deref().map(|note| {
            Alert::new(note)
                .key("guided-tts-notice")
                .alert_type(AlertType::Warning)
                .show_icon(true)
                .build(ui)
        }))
        .child(elevated_card_pad(
            Card::new().key("guided-body-card").child(body),
            24.0,
            ui,
        ))
        .children(nav_footer)
}

fn render_warmup(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let Some(card) = gs.warmup_queue.first() else {
        return col()
            .w_full()
            .gap(12.0)
            .child(Text::new("热身复习已完成，继续进入本节内容。").build(ui));
    };
    let Some(challenge) = gs.warmup_challenge.as_ref() else {
        return col()
            .w_full()
            .gap(12.0)
            .child(Text::new("正在准备热身复习题...").secondary().build(ui));
    };

    let meta = &challenge.meta;
    let total = gs.warmup_done + gs.warmup_queue.len();
    let current_num = (gs.warmup_done + 1).min(total.max(1));
    let pct = if total == 0 {
        100.0
    } else {
        (gs.warmup_done as f32 / total as f32) * 100.0
    };
    let evaluated = gs.warmup_attempt.is_some() || gs.warmup_answer_shown;

    let mode_segmented = Segmented::new(
        "guided-warmup-mode",
        vec![
            SegmentedOption::new(WarmupModePreference::Auto.as_str(), "智能混合"),
            SegmentedOption::new(WarmupModePreference::Choice.as_str(), "选义/选词"),
            SegmentedOption::new(WarmupModePreference::Typing.as_str(), "拼写输入"),
            SegmentedOption::new(WarmupModePreference::Voice.as_str(), "语音朗读"),
        ],
        gs.warmup_mode_pref.as_str(),
    )
    .on_change::<AppState>(|st, val, _| {
        st.guided_set_warmup_mode(WarmupModePreference::from_str_lossy(val));
    })
    .build(ui);

    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .gap(12.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text("热身复习")
                        .font(theme.font_lg_strong())
                        .color(theme.color_text),
                )
                .child(
                    Tag::new(format!("第 {current_num} / {total} 张"))
                        .color(TagColor::Default)
                        .build(ui),
                )
                .child(
                    Tag::new(card_type_label(card.card_type))
                        .color(TagColor::Processing)
                        .build(ui),
                )
                .child(
                    Tag::new(challenge.drill_kind.label_zh())
                        .color(match challenge.drill_kind {
                            WarmupDrillKind::Choice => TagColor::Success,
                            WarmupDrillKind::Typing => TagColor::Warning,
                            WarmupDrillKind::Voice => TagColor::Error,
                        })
                        .build(ui),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(mode_segmented)
                .child(
                    Button::new("跳过热身")
                        .key("guided-skip-warmup")
                        .text_btn()
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.guided_next_step())
                        .build(ui),
                ),
        );

    let (instruction, prompt_main, show_prompt_audio, audio_label) = match challenge.drill_kind {
        WarmupDrillKind::Choice => {
            if let Some(choice) = challenge.choice.as_ref() {
                let lbl = if card.card_type == CardType::Listening {
                    "播放音频"
                } else {
                    "朗读发音"
                };
                (
                    choice.instruction.as_str(),
                    choice.prompt_text.as_str(),
                    choice.show_audio_button,
                    lbl,
                )
            } else {
                ("请选择正确答案", meta.english_target.as_str(), true, "朗读发音")
            }
        }
        WarmupDrillKind::Typing => {
            if card.card_type == CardType::Listening {
                (
                    "点击播放音频，听写对应的英文内容",
                    "请点击右侧「播放音频」仔细聆听后作答",
                    true,
                    "播放音频",
                )
            } else if card.card_type == CardType::Word {
                (
                    "根据中文释义拼写出对应英文单词",
                    if meta.meaning_zh.is_empty() {
                        "请拼写出对应的英文"
                    } else {
                        meta.meaning_zh.as_str()
                    },
                    false,
                    "听发音提示",
                )
            } else {
                (
                    "根据中文提示输入对应的英文表达",
                    meta.meaning_zh.as_str(),
                    false,
                    "听发音提示",
                )
            }
        }
        WarmupDrillKind::Voice => (
            "请大声朗读下面的英文表达",
            meta.english_target.as_str(),
            true,
            "听示范发音",
        ),
    };

    let show_phonetic_on_prompt = matches!(
        challenge.drill_kind,
        WarmupDrillKind::Choice | WarmupDrillKind::Voice
    ) && card.card_type == CardType::Word;

    let prompt_meta_row = (meta.pos.is_some()
        || (show_phonetic_on_prompt && meta.phonetic.is_some()))
    .then(|| {
        row()
            .gap(8.0)
            .center_y()
            .children(meta.pos.as_deref().map(|p| {
                Tag::new(p).color(TagColor::Default).build(ui)
            }))
            .children(
                show_phonetic_on_prompt
                    .then(|| meta.phonetic.as_deref())
                    .flatten()
                    .map(|ph| {
                        text(ph)
                            .font(theme.font_base())
                            .color(theme.color_text_secondary)
                    }),
            )
    });

    let show_cloze = matches!(
        challenge.drill_kind,
        WarmupDrillKind::Choice | WarmupDrillKind::Typing
    ) && challenge.cloze_example.is_some();

    let prompt_box = el()
        .w_full()
        .radius(12.0)
        .fill(theme.color_fill_quaternary)
        .padding(20.0)
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(12.0)
                        .child(
                            text(instruction)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .wrap(),
                        )
                        .children(show_prompt_audio.then(|| {
                            Button::new(audio_label)
                                .key("guided-warmup-play-audio")
                                .size(ComponentSize::Small)
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(|st: &mut AppState| st.guided_warmup_play_audio())
                                .build(ui)
                        })),
                )
                .child(
                    text(prompt_main)
                        .font(TextStyle::new(26.0, 600.0).lh(34.0))
                        .color(theme.color_text)
                        .wrap(),
                )
                .children(prompt_meta_row)
                .children(
                    (challenge.drill_kind == WarmupDrillKind::Voice
                        && !meta.meaning_zh.is_empty()
                        && !meta.meaning_zh.eq_ignore_ascii_case(&meta.english_target))
                    .then(|| {
                        text(&meta.meaning_zh)
                            .font(theme.font_base())
                            .color(theme.color_text_secondary)
                            .wrap()
                    }),
                )
                .children(show_cloze.then(|| {
                    text(format!(
                        "例句填空：{}",
                        challenge.cloze_example.as_deref().unwrap_or_default()
                    ))
                    .font(theme.font_sm())
                    .color(theme.color_text_secondary)
                    .wrap()
                })),
        );

    let interaction_body = match challenge.drill_kind {
        WarmupDrillKind::Choice => {
            let Some(choice) = challenge.choice.as_ref() else {
                return col().child(Text::new("选项生成失败").secondary().build(ui));
            };
            let option_cols = choice.options.iter().enumerate().map(|(oi, opt)| {
                let letter = match oi {
                    0 => "A",
                    1 => "B",
                    2 => "C",
                    _ => "D",
                };
                let is_picked = gs.warmup_selected_choice == Some(oi);
                let is_correct = oi == choice.correct_index;

                let (bg, border, badge_bg, badge_fg, text_color) = if evaluated {
                    if is_correct {
                        (
                            theme.success.bg,
                            theme.success.border,
                            theme.success.base,
                            rune::Color::WHITE,
                            theme.success.text,
                        )
                    } else if is_picked {
                        (
                            theme.error.bg,
                            theme.error.border,
                            theme.error.base,
                            rune::Color::WHITE,
                            theme.error.text,
                        )
                    } else {
                        (
                            theme.color_bg_container,
                            theme.color_border_secondary,
                            theme.color_fill_secondary,
                            theme.color_text_secondary,
                            theme.color_text_secondary,
                        )
                    }
                } else {
                    (
                        theme.color_bg_container,
                        theme.color_border_secondary,
                        theme.primary.bg,
                        theme.primary.base,
                        theme.color_text,
                    )
                };

                let mut opt_card = el()
                    .key(format!("guided-warmup-choice-{oi}"))
                    .w_full()
                    .radius(10.0)
                    .fill(bg)
                    .border(1.0, border)
                    .px(16.0)
                    .py(14.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(12.0)
                            .child(
                                el().w(26.0)
                                    .h(26.0)
                                    .radius(6.0)
                                    .fill(badge_bg)
                                    .center()
                                    .child(
                                        text(letter)
                                            .font(theme.font_strong())
                                            .color(badge_fg),
                                    ),
                            )
                            .child(
                                el().grow(1.0).min_w(0.0).child(
                                    text(opt)
                                        .font(theme.font_base())
                                        .color(text_color)
                                        .wrap(),
                                ),
                            ),
                    );
                if !evaluated {
                    opt_card = opt_card
                        .cursor(Cursor::Pointer)
                        .on_press(move |st: &mut AppState| st.guided_warmup_choose_option(oi));
                }
                Col::new(12, soft_shadow(opt_card, theme))
            });

            col()
                .w_full()
                .gap(12.0)
                .child(Row::new().gutter(12.0, 12.0).cols(option_cols).build(ui))
                .children((!evaluated).then(|| {
                    row().justify_end().child(
                        Button::new("不会，直接看答案")
                            .key("guided-warmup-giveup")
                            .text_btn()
                            .size(ComponentSize::Small)
                            .on_press(|st: &mut AppState| st.guided_warmup_reveal_answer())
                            .build(ui),
                    )
                }))
        }
        WarmupDrillKind::Typing => {
            let hint_text = build_typing_hint(&meta.english_target, gs.warmup_hint_level);
            let live_error_ranges = if matches!(
                gs.warmup_attempt,
                Some(WarmupEvalOutcome::Incorrect { .. })
            ) && !gs.warmup_input_edit.text.trim().is_empty()
            {
                compare_dictation(&meta.english_target, &gs.warmup_input_edit.text)
                    .wrong_actual_ranges
            } else {
                Vec::new()
            };
            let is_typing_ok =
                matches!(gs.warmup_attempt, Some(WarmupEvalOutcome::Correct { .. }));
            col()
                .w_full()
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().grow(1.0).min_w(0.0).child(wavy_error_input(
                                ui,
                                format!("guided-warmup-input-{}", card.id),
                                &gs.warmup_input_edit,
                                if card.card_type == CardType::Word {
                                    "输入对应的英文单词，回车提交核对..."
                                } else {
                                    "输入对应的英文句子，回车提交核对..."
                                },
                                &live_error_ranges,
                                is_typing_ok,
                                |st: &mut AppState| {
                                    &mut st
                                        .guided
                                        .as_mut()
                                        .expect("guided active")
                                        .warmup_input_edit
                                },
                                |st: &mut AppState, _| {
                                    st.guided_warmup_submit_typing();
                                },
                            )),
                        )
                        .child(
                            Button::new("提交核对")
                                .key("guided-warmup-submit")
                                .primary()
                                .on_press(|st: &mut AppState| st.guided_warmup_submit_typing())
                                .build(ui),
                        ),
                )
                .children((gs.warmup_hint_level > 0 && !hint_text.is_empty()).then(|| {
                    Alert::new(format!("提示：{hint_text}"))
                        .key("guided-warmup-hint-box")
                        .alert_type(AlertType::Info)
                        .show_icon(true)
                        .build(ui)
                }))
                .children((!evaluated).then(|| {
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    Button::new("听发音提示")
                                        .key("guided-warmup-typing-audio")
                                        .size(ComponentSize::Small)
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(|st: &mut AppState| st.guided_warmup_play_audio())
                                        .build(ui),
                                )
                                .child(
                                    Button::new(if gs.warmup_hint_level == 0 {
                                        "字母提示"
                                    } else {
                                        "更多提示"
                                    })
                                    .key("guided-warmup-hint-btn")
                                    .size(ComponentSize::Small)
                                    .icon(&icons::BULB)
                                    .disabled(gs.warmup_hint_level >= 2)
                                    .on_press(|st: &mut AppState| st.guided_warmup_request_hint())
                                    .build(ui),
                                ),
                        )
                        .child(
                            Button::new("不会，直接看答案")
                                .key("guided-warmup-giveup")
                                .text_btn()
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.guided_warmup_reveal_answer())
                                .build(ui),
                        )
                }))
        }
        WarmupDrillKind::Voice => {
            let rec_label = if s.speaking_is_recording {
                format!("停止录音 ({})", format_mm_ss(s.speaking_recording_elapsed_ms))
            } else {
                "开始录音朗读".to_owned()
            };
            let voice_status_view = match &gs.warmup_voice_status {
                AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
                AsyncStatus::Error { message, .. } => Some(
                    Alert::new(format!("语音识别失败：{message}"))
                        .key("guided-warmup-asr-err")
                        .alert_type(AlertType::Warning)
                        .show_icon(true)
                        .action(
                            Button::new("改用离线自评")
                                .key("guided-warmup-voice-self-check")
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.guided_warmup_use_voice_self_check())
                                .build(ui),
                        )
                        .build(ui),
                ),
                AsyncStatus::Idle | AsyncStatus::Ready(_) => None,
            };
            let offline_note = (!s.warmup_asr_available() && !evaluated).then(|| {
                Text::new("当前未配置 AI API Key 或本地 Whisper：录音后可回放自查对比示范发音；在「成长与设置」配置后可自动识别校验。")
                    .secondary()
                    .build(ui)
            });

            col()
                .w_full()
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(10.0)
                        .child(
                            row()
                                .gap(10.0)
                                .center_y()
                                .child(
                                    Button::new("先听示范发音")
                                        .key("guided-warmup-voice-demo")
                                        .icon(&icons::PLAY_CIRCLE)
                                        .size(ComponentSize::Large)
                                        .on_press(|st: &mut AppState| st.guided_warmup_play_audio())
                                        .build(ui),
                                )
                                .child(
                                    Button::new(rec_label)
                                        .key("guided-warmup-voice-rec")
                                        .primary()
                                        .danger(s.speaking_is_recording)
                                        .icon(&icons::AUDIO)
                                        .size(ComponentSize::Large)
                                        .on_press(|st: &mut AppState| {
                                            st.guided_warmup_toggle_recording();
                                        })
                                        .build(ui),
                                )
                                .children(
                                    (gs.warmup_voice_audio_path.is_some()
                                        && !s.speaking_is_recording)
                                        .then(|| {
                                            Button::new("回放我的录音")
                                                .key("guided-warmup-voice-replay")
                                                .size(ComponentSize::Large)
                                                .on_press(|st: &mut AppState| {
                                                    st.guided_warmup_replay_recording();
                                                })
                                                .build(ui)
                                        }),
                                ),
                        )
                        .children((!evaluated && !s.speaking_is_recording).then(|| {
                            Button::new("不会，直接看答案")
                                .key("guided-warmup-giveup")
                                .text_btn()
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.guided_warmup_reveal_answer())
                                .build(ui)
                        })),
                )
                .children(voice_status_view)
                .children(offline_note)
        }
    };

    let post_eval_block = evaluated.then(|| {
        let feedback_alert = gs.warmup_attempt.as_ref().map(|attempt| {
            let (msg, alert_type) = match attempt {
                WarmupEvalOutcome::Correct { detail } => (detail.clone(), AlertType::Success),
                WarmupEvalOutcome::Incorrect { detail, .. } => (detail.clone(), AlertType::Warning),
                WarmupEvalOutcome::GaveUp => (
                    "已揭晓答案，建议标记「重来」稍后再巩固。".to_owned(),
                    AlertType::Warning,
                ),
                WarmupEvalOutcome::VoiceSelfCheck => (
                    "录音已保存：可点击上方「回放我的录音」与示范对比，再选择下方自评等级。"
                        .to_owned(),
                    AlertType::Info,
                ),
            };
            Alert::new(msg)
                .key("guided-warmup-feedback")
                .alert_type(alert_type)
                .show_icon(true)
                .build(ui)
        });

        let typing_diff_panel = (challenge.drill_kind == WarmupDrillKind::Typing
            && matches!(
                gs.warmup_attempt,
                Some(WarmupEvalOutcome::Incorrect { diff: Some(_), .. })
            )
            && !gs.warmup_input_edit.text.trim().is_empty())
        .then(|| {
            let live_diff = compare_dictation(&meta.english_target, &gs.warmup_input_edit.text);
            (!live_diff.passed).then(|| {
                render_wavy_diff_panel(
                    ui,
                    &gs.warmup_input_edit.text,
                    &meta.english_target,
                    &live_diff,
                    None,
                    None,
                )
            })
        })
        .flatten();

        let ref_box = el()
            .w_full()
            .radius(10.0)
            .fill(theme.color_fill_quaternary)
            .padding(16.0)
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .gap(10.0)
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(
                                        text(&meta.english_target)
                                            .font(theme.font_lg_strong())
                                            .color(theme.color_text)
                                            .wrap(),
                                    )
                                    .children(meta.phonetic.as_deref().map(|ph| {
                                        text(ph)
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary)
                                    })),
                            )
                            .child(
                                Button::new("朗读")
                                    .key("guided-warmup-ref-tts")
                                    .text_btn()
                                    .size(ComponentSize::Small)
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(|st: &mut AppState| st.guided_warmup_play_audio())
                                    .build(ui),
                            ),
                    )
                    .children((!meta.meaning_zh.is_empty()).then(|| {
                        text(&meta.meaning_zh)
                            .font(theme.font_base())
                            .color(theme.color_text)
                            .wrap()
                    }))
                    .children(meta.example_en.as_deref().map(|ex| {
                        col()
                            .gap(2.0)
                            .child(
                                text(ex)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .wrap(),
                            )
                            .children(meta.example_zh.as_deref().map(|ez| {
                                text(ez)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_tertiary)
                                    .wrap()
                            }))
                    })),
            );

        let suggested = gs
            .warmup_attempt
            .as_ref()
            .map(|a| a.suggested_rating(gs.warmup_hint_level > 0))
            .unwrap_or(Rating::Good);

        let can_retry = matches!(
            gs.warmup_attempt,
            Some(WarmupEvalOutcome::Incorrect { .. })
        ) && matches!(
            challenge.drill_kind,
            WarmupDrillKind::Typing | WarmupDrillKind::Voice
        );

        let make_rate_btn = |rating: Rating, base_label: &str, key: &str, is_danger: bool| {
            let label = if rating == suggested {
                format!("{base_label}（推荐）")
            } else {
                base_label.to_owned()
            };
            let mut btn = Button::new(label)
                .key(key)
                .on_press(move |st: &mut AppState| st.guided_rate_warmup_card(rating));
            if is_danger {
                btn = btn.danger(true);
            }
            if rating == suggested {
                btn = btn.primary();
            }
            btn.build(ui)
        };

        let rating_row = row()
            .w_full()
            .justify_between()
            .center_y()
            .gap(10.0)
            .child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(make_rate_btn(
                        Rating::Again,
                        "重来 Again",
                        "guided-rate-again",
                        true,
                    ))
                    .child(make_rate_btn(
                        Rating::Hard,
                        "困难 Hard",
                        "guided-rate-hard",
                        false,
                    ))
                    .child(make_rate_btn(
                        Rating::Good,
                        "良好 Good",
                        "guided-rate-good",
                        false,
                    ))
                    .child(make_rate_btn(
                        Rating::Easy,
                        "简单 Easy",
                        "guided-rate-easy",
                        false,
                    )),
            )
            .children(can_retry.then(|| {
                Button::new("再试一次")
                    .key("guided-warmup-retry")
                    .icon(&icons::RELOAD)
                    .on_press(|st: &mut AppState| st.guided_warmup_retry_current())
                    .build(ui)
            }));

        col()
            .w_full()
            .gap(12.0)
            .child(Divider::new().build(ui))
            .children(feedback_alert)
            .children(typing_diff_panel)
            .child(ref_box)
            .child(rating_row)
    });

    col()
        .w_full()
        .gap(16.0)
        .child(header)
        .child(Progress::new(pct).show_info(false).build(ui))
        .child(prompt_box)
        .child(interaction_body)
        .children(post_eval_block)
}

fn render_listen_read(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let all_lines: Vec<String> = gs.unit.payload.lines.iter().map(|l| l.text.clone()).collect();
    let lines_view = gs.unit.payload.lines.iter().enumerate().map(|(idx, line)| {
        render_clickable_line(
            s,
            ui,
            idx,
            line,
            gs.lookup_popover.as_ref(),
            "guided-reader",
            gs.show_translation,
            s.tts_state.active_line_idx == Some(idx),
        )
    });

    col()
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(12.0)
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(
                            Button::new("整段朗读")
                                .key("guided-read-all")
                                .primary()
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(move |st: &mut AppState| st.speak_lines_queue(&all_lines))
                                .build(ui),
                        )
                        .child(
                            Button::new("停止")
                                .key("guided-read-stop")
                                .on_press(|st: &mut AppState| st.stop_all_audio())
                                .build(ui),
                        )
                        .child(
                            text(format!("语速 {:.2}×", s.listening_rate))
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            Slider::new("guided-rate-slider", s.listening_rate)
                                .range(0.5, 1.5)
                                .step(0.05)
                                .width(120.0)
                                .on_change::<AppState>(|st, v, _| st.set_listening_rate(v))
                                .build(ui),
                        ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(Text::new("显示中文").secondary().build(ui))
                        .child(
                            Switch::new("guided-trans-toggle", gs.show_translation)
                                .on_change(|st: &mut AppState| {
                                    if let Some(g) = st.guided.as_mut() {
                                        g.show_translation = !g.show_translation;
                                    }
                                })
                                .build(ui),
                        ),
                ),
        )
        .child(
            Text::new("提示：点击任意英文单词可离线查词并加入复习（蓝色=陌生 · 琥珀色=学习中）。")
                .secondary()
                .build(ui),
        )
        .children(right_panel::render_ai_explain_card(s, ui))
        .children(lines_view)
}

fn render_vocab(gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let cards = gs.unit.payload.key_vocab.iter().map(|kv| {
        let state = gs
            .vocab_marked
            .get(&kv.lemma)
            .copied()
            .unwrap_or(WordFamiliarity::New);
        let phrase_tts = kv.phrase.clone();
        let known_lemma = kv.lemma.clone();
        let rev_lemma = kv.lemma.clone();
        let rev_meaning = kv.meaning.clone();
        let rev_ex = kv.note.clone();
        let card = soft_shadow(
            el().key(format!("guided-vocab-{}", kv.lemma))
                .w_full()
                .radius(10.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .padding(16.0)
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .gap(10.0)
                                .child(
                                    el().grow(1.0).min_w(0.0).child(
                                        Text::new(&kv.phrase)
                                            .key(format!("guided-kv-phrase-{}", kv.lemma))
                                            .strong(true)
                                            .copyable_default()
                                            .map_part(TypographyPart::Text, |node, t| {
                                                node.font(t.font_lg_strong())
                                            })
                                            .build(ui),
                                    ),
                                )
                                .child(
                                    row()
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            Tag::new(state.label_zh())
                                                .color(match state {
                                                    WordFamiliarity::Known => TagColor::Success,
                                                    WordFamiliarity::Learning => TagColor::Warning,
                                                    _ => TagColor::Processing,
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("发音")
                                                .key(format!("guided-kv-tts-{}", kv.lemma))
                                                .text_btn()
                                                .size(ComponentSize::Small)
                                                .icon(&icons::PLAY_CIRCLE)
                                                .on_press(move |st: &mut AppState| {
                                                    st.speak_english(&phrase_tts);
                                                })
                                                .build(ui),
                                        ),
                                ),
                        )
                        .child(Paragraph::new(&kv.meaning).secondary().build(ui))
                        .children(kv.note.as_deref().map(|n| {
                            Paragraph::new(n).secondary().build(ui)
                        }))
                        .child(
                            row()
                                .gap(8.0)
                                .child(
                                    Button::new("认识")
                                        .key(format!("guided-kv-known-{}", kv.lemma))
                                        .size(ComponentSize::Small)
                                        .on_press(move |st: &mut AppState| {
                                            st.mark_word_familiarity(
                                                known_lemma.clone(),
                                                None,
                                                WordFamiliarity::Known,
                                                false,
                                            );
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("加入复习")
                                        .key(format!("guided-kv-rev-{}", kv.lemma))
                                        .primary()
                                        .size(ComponentSize::Small)
                                        .on_press(move |st: &mut AppState| {
                                            st.add_word_to_review(
                                                rev_lemma.clone(),
                                                rev_meaning.clone(),
                                                rev_ex.clone(),
                                                Some("unit".to_owned()),
                                            );
                                        })
                                        .build(ui),
                                ),
                        ),
                ),
            theme,
        );
        Col::new(12, card)
    });

    col()
        .w_full()
        .gap(16.0)
        .child(
            text("本课核心表达")
                .font(theme.font_lg_strong())
                .color(theme.color_text),
        )
        .child(Row::new().gutter(14.0, 14.0).cols(cards).build(ui))
}

fn render_drill(gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let total = gs.unit.payload.exercises.len();
    if total == 0 {
        return Empty::new().simple(true).description("本单元暂无练习题").build(ui);
    }
    let idx = gs.exercise_idx.min(total - 1);
    let ex = &gs.unit.payload.exercises[idx];
    let result = gs.exercise_results.get(&ex.id);
    let ex_id = ex.id.clone();

    let answer_ui = match ex.kind {
        ExerciseKind::MultipleChoice => col()
            .w_full()
            .gap(10.0)
            .children(ex.options.iter().enumerate().map(|(oi, opt)| {
                let id_c = ex_id.clone();
                let ans_c = opt.clone();
                let is_picked = result.is_some_and(|r| r.user_answer == *opt);
                let mut btn = Button::new(opt)
                    .key(format!("guided-ex-{ex_id}-opt-{oi}"))
                    .size(ComponentSize::Large)
                    .block(true)
                    .on_press(move |st: &mut AppState| st.guided_check_exercise(&id_c, ans_c.clone()));
                if is_picked {
                    btn = btn.primary();
                }
                btn.build(ui)
            })),
        ExerciseKind::Cloze | ExerciseKind::WordOrder | ExerciseKind::Dictation => {
            let tiles_bank = (ex.kind == ExerciseKind::WordOrder && !ex.options.is_empty()).then(
                || {
                    let tiles = shuffled_exercise_options(ex);
                    let picked_empty = gs.exercise_word_order_picked.is_empty();
                    let tile_buttons = tiles.into_iter().enumerate().map(|(ti, word)| {
                        let is_used = gs.exercise_word_order_picked.contains(&ti);
                        let word_clone = word.clone();
                        Button::new(word)
                            .key(format!("guided-ex-{ex_id}-tile-{ti}"))
                            .disabled(is_used)
                            .on_press(move |st: &mut AppState| {
                                st.guided_drill_pick_word_tile(ti, word_clone.clone());
                            })
                            .build(ui)
                    });
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .child(
                                    Text::new("点击词块按顺序组句，也可直接在下方输入框编辑")
                                        .secondary()
                                        .build(ui),
                                )
                                .child(
                                    row()
                                        .gap(6.0)
                                        .child(
                                            Button::new("撤销")
                                                .key(format!("guided-ex-{ex_id}-tile-undo"))
                                                .size(ComponentSize::Small)
                                                .disabled(picked_empty)
                                                .on_press(|st: &mut AppState| {
                                                    st.guided_drill_pop_word_tile();
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("清空")
                                                .key(format!("guided-ex-{ex_id}-tile-clear"))
                                                .size(ComponentSize::Small)
                                                .disabled(picked_empty)
                                                .on_press(|st: &mut AppState| {
                                                    st.guided_drill_clear_word_tiles();
                                                })
                                                .build(ui),
                                        ),
                                ),
                        )
                        .child(
                            Flex::new()
                                .wrap(true)
                                .gap(FlexGap::Px(8.0))
                                .children(tile_buttons)
                                .build(ui),
                        )
                },
            );

            let cloze_chips = (ex.kind == ExerciseKind::Cloze && !ex.options.is_empty()).then(|| {
                let chips = shuffled_exercise_options(ex);
                let chip_buttons = chips.into_iter().enumerate().map(|(ci, opt)| {
                    let id_c = ex_id.clone();
                    let opt_c = opt.clone();
                    let is_picked = result.is_some_and(|r| r.user_answer == opt);
                    let mut btn = Button::new(opt)
                        .key(format!("guided-ex-{ex_id}-cloze-{ci}"))
                        .on_press(move |st: &mut AppState| {
                            st.guided_drill_select_cloze_option(&id_c, opt_c.clone());
                        });
                    if is_picked {
                        btn = btn.primary();
                    }
                    btn.build(ui)
                });
                col()
                    .w_full()
                    .gap(8.0)
                    .child(Text::new("点击词卡快速填入，或直接输入").secondary().build(ui))
                    .child(
                        Flex::new()
                            .wrap(true)
                            .gap(FlexGap::Px(8.0))
                            .children(chip_buttons)
                            .build(ui),
                    )
            });

            let live_error_ranges = if result.is_some_and(|r| !r.passed)
                && !gs.exercise_input_edit.text.trim().is_empty()
            {
                let target = resolve_exercise_compare_target(ex, &gs.exercise_input_edit.text);
                compare_dictation(&target, &gs.exercise_input_edit.text).wrong_actual_ranges
            } else {
                Vec::new()
            };
            let is_input_ok = result.is_some_and(|r| r.passed);
            let placeholder = match ex.kind {
                ExerciseKind::Cloze => "输入空白单词或完整句子，回车提交核对...",
                ExerciseKind::WordOrder => "点击上方词块组句，或直接输入完整句子...",
                _ => "输入你的答案，回车提交核对...",
            };
            let submit_id = ex_id.clone();

            col()
                .w_full()
                .gap(12.0)
                .children(tiles_bank)
                .children(cloze_chips)
                .child(wavy_error_input(
                    ui,
                    format!("guided-ex-input-{ex_id}"),
                    &gs.exercise_input_edit,
                    placeholder,
                    &live_error_ranges,
                    is_input_ok,
                    |st: &mut AppState| {
                        &mut st
                            .guided
                            .as_mut()
                            .expect("guided active")
                            .exercise_input_edit
                    },
                    move |st: &mut AppState, _| {
                        let ans = st
                            .guided
                            .as_ref()
                            .map(|g| g.exercise_input_edit.text.clone())
                            .unwrap_or_default();
                        st.guided_check_exercise(&submit_id, ans);
                    },
                ))
                .child(
                    Button::new("提交核对")
                        .key(format!("guided-ex-submit-{}", ex.id))
                        .primary()
                        .on_press({
                            let id_c = ex.id.clone();
                            move |st: &mut AppState| {
                                let ans = st
                                    .guided
                                    .as_ref()
                                    .map(|g| g.exercise_input_edit.text.clone())
                                    .unwrap_or_default();
                                st.guided_check_exercise(&id_c, ans);
                            }
                        })
                        .build(ui),
                )
        }
    };

    col()
        .w_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    Tag::new(format!("第 {} / {total} 题", idx + 1))
                        .color(TagColor::Processing)
                        .build(ui),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("上一题")
                                .key("guided-ex-prev")
                                .size(ComponentSize::Small)
                                .disabled(idx == 0)
                                .on_press(move |st: &mut AppState| {
                                    if idx > 0 {
                                        st.guided_drill_switch_index(idx - 1);
                                    }
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new("下一题")
                                .key("guided-ex-next")
                                .size(ComponentSize::Small)
                                .disabled(idx + 1 >= total)
                                .on_press(move |st: &mut AppState| {
                                    if idx + 1 < total {
                                        st.guided_drill_switch_index(idx + 1);
                                    }
                                })
                                .build(ui),
                        ),
                ),
        )
        .child(
            text(&ex.prompt)
                .font(TextStyle::new(18.0, 600.0).lh(26.0))
                .color(theme.color_text)
                .wrap(),
        )
        .children(ex.audio_text.as_deref().map(|txt| {
            let txt_owned = txt.to_owned();
            row().child(
                Button::new("播放题目音频")
                    .key(format!("guided-ex-audio-{}", ex.id))
                    .icon(&icons::PLAY_CIRCLE)
                    .on_press(move |st: &mut AppState| st.speak_english(&txt_owned))
                    .build(ui),
            )
        }))
        .child(answer_ui)
        .children(result.map(|r| {
            let exp_suffix = ex
                .explanation
                .as_deref()
                .map(|e| format!(" · {e}"))
                .unwrap_or_default();
            if r.passed {
                let prefix = if r.accepted_override {
                    "已标为通过！参考答案："
                } else {
                    "回答正确！标准答案："
                };
                Alert::new(format!("{prefix}{}{exp_suffix}", r.target_used))
                    .alert_type(AlertType::Success)
                    .show_icon(true)
                    .build(ui)
            } else if let Some(diff) = r.diff.as_ref() {
                let override_id = ex.id.clone();
                let override_btn = Button::new("忽略小错，标为通过")
                    .key(format!("guided-ex-override-{}", ex.id))
                    .size(ComponentSize::Small)
                    .on_press(move |st: &mut AppState| {
                        st.guided_accept_exercise_override(&override_id);
                    })
                    .build(ui);
                render_wavy_diff_panel(
                    ui,
                    &r.user_answer,
                    &r.target_used,
                    diff,
                    ex.explanation.as_deref(),
                    Some(override_btn),
                )
            } else {
                Alert::new(format!("再检查一下。参考答案：{}{exp_suffix}", ex.answer))
                    .alert_type(AlertType::Warning)
                    .show_icon(true)
                    .build(ui)
            }
        }))
}

fn render_speaking(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let Some(sp) = gs
        .unit
        .payload
        .speaking_prompts
        .get(gs.speaking_idx)
        .or_else(|| gs.unit.payload.speaking_prompts.first())
    else {
        return Empty::new().simple(true).description("本单元暂无口语提示").build(ui);
    };

    let hint_kind = english_core::StageProfile::for_level(gs.unit.cefr).speaking_hint;
    let hint_box = match hint_kind {
        SpeakingHintLevel::FullTemplate => Alert::new(format!("参考句型模板：{}", sp.template_a1))
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui),
        SpeakingHintLevel::KeyPhrases => Alert::new(format!("关键词提示：{}", sp.keywords_a2.join(" · ")))
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui),
        SpeakingHintLevel::OnDemandHint => Alert::new(format!("表达思路：{}", sp.hint_b1))
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui),
        SpeakingHintLevel::FreeExpression => {
            Alert::new("自由表达：试着用完整理由与例子表达你的观点（无限制）。")
                .alert_type(AlertType::Info)
                .show_icon(true)
                .build(ui)
        }
    };

    let demo_text = sp.template_a1.clone();
    let prompt_en = sp.prompt_en.clone();
    col()
        .w_full()
        .gap(16.0)
        .child(
            text(&sp.prompt_zh)
                .font(TextStyle::new(18.0, 600.0).lh(26.0))
                .color(theme.color_text)
                .wrap(),
        )
        .child(Text::new(&sp.prompt_en).secondary().build(ui))
        .child(hint_box)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    Button::new("听示范表达")
                        .key("guided-speak-demo")
                        .icon(&icons::PLAY_CIRCLE)
                        .on_press(move |st: &mut AppState| st.speak_english(&demo_text))
                        .build(ui),
                )
                .child(
                    Button::new("朗读题目")
                        .key("guided-speak-prompt-tts")
                        .on_press(move |st: &mut AppState| st.speak_english(&prompt_en))
                        .build(ui),
                )
                .child(
                    Button::new(if s.speaking_is_recording {
                        "停止录音"
                    } else {
                        "本地录音自测"
                    })
                    .key("guided-speak-rec")
                    .danger(true)
                    .icon(&icons::AUDIO)
                    .on_press(|st: &mut AppState| {
                        if st.speaking_is_recording {
                            if let Ok(mut hybrid) = st.hybrid_audio.lock()
                                && let Ok(path) = hybrid.audio_mut().stop_recording()
                            {
                                st.speaking_is_recording = false;
                                if let Some(g) = st.guided.as_mut() {
                                    g.speaking_last_audio_path = Some(path);
                                }
                                st.messages.success("已录制完成，可点击下方回放");
                            }
                        } else if let Ok(()) = st.paths.ensure_dirs() {
                            let out = st.paths.next_recording_path();
                            if let Ok(mut hybrid) = st.hybrid_audio.lock()
                                && hybrid.audio_mut().start_recording(&out).is_ok()
                            {
                                st.speaking_is_recording = true;
                            }
                        }
                    })
                    .build(ui),
                )
                .children(gs.speaking_last_audio_path.clone().map(|p| {
                    Button::new("回放录音")
                        .key("guided-speak-replay")
                        .on_press(move |st: &mut AppState| {
                            if let Ok(mut hybrid) = st.hybrid_audio.lock()
                                && hybrid.audio_mut().load_audio(&p).is_ok()
                            {
                                hybrid.audio_mut().play();
                                st.listening_is_playing = true;
                            }
                        })
                        .build(ui)
                })),
        )
        .child(
            TextArea::new("guided-speak-text", &gs.speaking_user_edit)
                .rows(3)
                .placeholder("也可以先写下你的英文回答（选填）...")
                .on_edit(|st: &mut AppState| {
                    &mut st.guided.as_mut().expect("guided active").speaking_user_edit
                })
                .build(ui),
        )
}

fn render_summary(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let score = gs.final_score.unwrap_or(100);
    let next_unit = s.recommended_unit().cloned();
    let sub = format!(
        "单元：{} · 练习得分 {score}% · 新增复习词 {} 个 · 连续学习 {} 天",
        gs.unit.title, gs.words_added_count, s.stats.streak_days
    );

    let mut actions = row().gap(10.0);
    actions = actions.child(
        Button::new("返回学习路线")
            .key("guided-summary-back")
            .primary()
            .size(ComponentSize::Large)
            .on_press(|st: &mut AppState| st.exit_guided_session())
            .build(ui),
    );
    if let Some(next) = next_unit
        && next.id != gs.unit.id
    {
        let next_id = next.id.clone();
        actions = actions.child(
            Button::new(format!("开启下一课：{}", next.title))
                .key("guided-summary-next")
                .size(ComponentSize::Large)
                .on_press(move |st: &mut AppState| st.start_guided_session(&next_id))
                .build(ui),
        );
    }

    ResultView::new(ResultStatus::Success, "今日引导课完成！")
        .key("guided-summary-result")
        .sub_title(sub)
        .extra(actions)
        .build(ui)
}
