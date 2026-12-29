use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    Card, CardType, Rating, WarmupChallenge, WarmupDrillKind, WarmupEvalOutcome,
    WarmupModePreference, build_typing_hint, compare_dictation,
};
use rune::{Cursor, El, TextStyle, col, el, row, text};

use crate::events::AsyncStatus;
use crate::state::{AppState, format_mm_ss};
use crate::views::common::{
    card_type_label, render_recording_level_meter, render_wavy_diff_panel, subtle_tag_pill,
    wavy_error_input,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallHost {
    GuidedWarmup,
    StandaloneReview,
}

#[allow(clippy::too_many_arguments)]
pub fn render_active_recall_body(s: &AppState, ui: &UiCtx, host: RecallHost) -> El {
    let theme = ui.theme();
    let (
        card_opt,
        challenge_opt,
        mode_pref,
        evaluated,
        selected_choice,
        input_edit,
        hint_level,
        attempt_opt,
        voice_audio_path,
        voice_status,
        is_recording,
        rec_elapsed_ms,
        done_count,
        remaining_count,
        title_label,
        key_prefix,
    ) = match host {
        RecallHost::GuidedWarmup => {
            let Some(gs) = s.guided.as_ref() else {
                return col();
            };
            (
                gs.warmup_queue.first(),
                gs.warmup_challenge.as_ref(),
                gs.warmup_mode_pref,
                gs.warmup_answer_shown,
                gs.warmup_selected_choice,
                &gs.warmup_input_edit,
                gs.warmup_hint_level,
                gs.warmup_attempt.as_ref(),
                gs.warmup_voice_audio_path.as_ref(),
                &gs.warmup_voice_status,
                s.speaking_is_recording,
                s.speaking_recording_elapsed_ms,
                gs.warmup_done,
                gs.warmup_queue.len(),
                "热身复习",
                "guided-warmup",
            )
        }
        RecallHost::StandaloneReview => (
            s.current_review.as_ref(),
            s.review_recall.challenge.as_ref(),
            s.review_recall.mode_pref,
            s.review_answer_shown,
            s.review_recall.selected_choice,
            &s.review_recall.input_edit,
            s.review_recall.hint_level,
            s.review_recall.attempt.as_ref(),
            s.review_recall.voice_audio_path.as_ref(),
            &s.review_recall.voice_status,
            s.review_is_recording,
            s.review_recording_elapsed_ms,
            s.review_session_done,
            s.review_queue.len(),
            "主动回忆复习",
            "review-recall",
        ),
    };

    let Some(card) = card_opt else {
        return col();
    };
    let Some(challenge) = challenge_opt else {
        return col();
    };

    render_inner(
        s,
        ui,
        theme,
        host,
        card,
        challenge,
        mode_pref,
        evaluated,
        selected_choice,
        input_edit,
        hint_level,
        attempt_opt,
        voice_audio_path,
        voice_status,
        is_recording,
        rec_elapsed_ms,
        done_count,
        remaining_count,
        title_label,
        key_prefix,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_inner(
    s: &AppState,
    ui: &UiCtx,
    theme: &AntTheme,
    host: RecallHost,
    card: &Card,
    challenge: &WarmupChallenge,
    mode_pref: WarmupModePreference,
    evaluated: bool,
    selected_choice: Option<usize>,
    input_edit: &rune::TextEdit,
    hint_level: u8,
    attempt_opt: Option<&WarmupEvalOutcome>,
    voice_audio_path: Option<&std::path::PathBuf>,
    voice_status: &AsyncStatus<String>,
    is_recording: bool,
    rec_elapsed_ms: u64,
    done_count: usize,
    remaining_count: usize,
    title_label: &str,
    key_prefix: &str,
) -> El {
    let total = (done_count + remaining_count).max(1);
    let current_num = (done_count + 1).min(total);
    let pct = (done_count as f32 / total as f32) * 100.0;
    let meta = &challenge.meta;
    let is_guided = host == RecallHost::GuidedWarmup;

    let mode_segmented = Segmented::new(
        format!("{key_prefix}-mode"),
        vec![
            SegmentedOption::new(WarmupModePreference::Auto.as_str(), "智能"),
            SegmentedOption::new(WarmupModePreference::Choice.as_str(), "选义"),
            SegmentedOption::new(WarmupModePreference::Typing.as_str(), "拼写"),
            SegmentedOption::new(WarmupModePreference::Voice.as_str(), "语音"),
        ],
        mode_pref.as_str(),
    )
    .on_change::<AppState>(move |st, val, _| {
        let pref = match val {
            "choice" => WarmupModePreference::Choice,
            "typing" => WarmupModePreference::Typing,
            "voice" => WarmupModePreference::Voice,
            _ => WarmupModePreference::Auto,
        };
        if is_guided {
            st.guided_set_warmup_mode(pref);
        } else {
            st.review_set_mode(pref);
        }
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
                    text(title_label)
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
                .child(subtle_tag_pill(challenge.drill_kind.label_zh(), ui)),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(mode_segmented)
                .children(is_guided.then(|| {
                    Button::new("跳过热身")
                        .key("guided-skip-warmup")
                        .text_btn()
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.guided_next_step())
                        .build(ui)
                })),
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
                (
                    "请选择正确答案",
                    meta.english_target.as_str(),
                    true,
                    "朗读发音",
                )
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

    let prompt_meta_row =
        (meta.pos.is_some() || (show_phonetic_on_prompt && meta.phonetic.is_some())).then(|| {
            row()
                .gap(8.0)
                .center_y()
                .children(
                    meta.pos
                        .as_deref()
                        .map(|p| Tag::new(p).color(TagColor::Default).build(ui)),
                )
                .children(
                    show_phonetic_on_prompt
                        .then_some(meta.phonetic.as_deref())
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
    ) && challenge
        .cloze_example
        .as_deref()
        .is_some_and(|c| c.contains("____"));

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
                            el().grow(1.0).min_w(0.0).child(
                                text(instruction)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .w_full()
                                    .wrap(),
                            ),
                        )
                        .children(show_prompt_audio.then(|| {
                            el().shrink_by(0.0).child(
                                Button::new(audio_label)
                                    .key(format!("{key_prefix}-play-audio"))
                                    .size(ComponentSize::Small)
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(move |st: &mut AppState| {
                                        if is_guided {
                                            st.guided_warmup_play_audio();
                                        } else {
                                            st.review_play_audio();
                                        }
                                    })
                                    .build(ui),
                            )
                        })),
                )
                .child(
                    text(prompt_main)
                        .font(TextStyle::new(26.0, 600.0).lh(34.0))
                        .color(theme.color_text)
                        .w_full()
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
                            .w_full()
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
                    .w_full()
                    .wrap()
                })),
        );

    let interaction_body = match challenge.drill_kind {
        WarmupDrillKind::Choice => {
            let Some(choice) = challenge.choice.as_ref() else {
                return col().child(Text::new("选项生成失败").secondary().build(ui));
            };
            let mut option_cards: Vec<El> = Vec::with_capacity(choice.options.len());
            for (oi, opt) in choice.options.iter().enumerate() {
                let badge = (oi + 1).to_string();
                let is_picked = selected_choice == Some(oi);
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
                    .key(format!("{key_prefix}-choice-{oi}"))
                    .w_full()
                    .radius(8.0)
                    .fill(bg)
                    .border(1.0, border)
                    .px(12.0)
                    .py(10.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(10.0)
                            .child(
                                el().w(26.0)
                                    .h(26.0)
                                    .shrink_by(0.0)
                                    .radius(6.0)
                                    .fill(badge_bg)
                                    .center()
                                    .child(text(badge).font(theme.font_strong()).color(badge_fg)),
                            )
                            .child(
                                el().key(format!("{key_prefix}-choice-text-{oi}"))
                                    .grow(1.0)
                                    .flex_basis(0.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .child(
                                        text(opt)
                                            .font(theme.font_base())
                                            .color(text_color)
                                            .w_full()
                                            .wrap(),
                                    ),
                            ),
                    );
                if !evaluated {
                    opt_card =
                        opt_card
                            .cursor(Cursor::Pointer)
                            .on_press(move |st: &mut AppState| {
                                if is_guided {
                                    st.guided_warmup_choose_option(oi);
                                } else {
                                    st.review_choose_option(oi);
                                }
                            });
                }
                option_cards.push(opt_card);
            }

            // Plain flex rows with `flex_basis(0)` + `shrink()` prevent long text from measuring at
            // full single-line width (Rune defaults flex-shrink to 0), eliminating overflow.
            let mut option_rows = col().w_full().gap(10.0);
            let mut cards_iter = option_cards.into_iter();
            while let Some(first) = cards_iter.next() {
                let second = cards_iter.next();
                let right_cell = match second {
                    Some(sc) => el().grow(1.0).flex_basis(0.0).shrink().min_w(0.0).child(sc),
                    None => el().grow(1.0).flex_basis(0.0).shrink().min_w(0.0),
                };
                option_rows = option_rows.child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(
                            el().grow(1.0)
                                .flex_basis(0.0)
                                .shrink()
                                .min_w(0.0)
                                .child(first),
                        )
                        .child(right_cell),
                );
            }

            col()
                .w_full()
                .gap(12.0)
                .child(option_rows)
                .children((!evaluated).then(|| {
                    row().justify_end().child(
                        Button::new("不会，直接看答案")
                            .key(format!("{key_prefix}-giveup"))
                            .text_btn()
                            .size(ComponentSize::Small)
                            .on_press(move |st: &mut AppState| {
                                if is_guided {
                                    st.guided_warmup_reveal_answer();
                                } else {
                                    st.review_reveal_answer();
                                }
                            })
                            .build(ui),
                    )
                }))
        }
        WarmupDrillKind::Typing => {
            let hint_text = build_typing_hint(&meta.english_target, hint_level);
            let live_error_ranges =
                if matches!(attempt_opt, Some(WarmupEvalOutcome::Incorrect { .. }))
                    && !input_edit.text.trim().is_empty()
                {
                    compare_dictation(&meta.english_target, &input_edit.text).wrong_actual_ranges
                } else {
                    Vec::new()
                };
            let is_typing_ok = matches!(attempt_opt, Some(WarmupEvalOutcome::Correct { .. }));
            col()
                .w_full()
                .gap(12.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(el().grow(1.0).min_w(0.0).child(wavy_error_input(
                            ui,
                            format!("{key_prefix}-input-{}", card.id),
                            input_edit,
                            if card.card_type == CardType::Word {
                                "输入对应的英文单词，回车提交核对..."
                            } else {
                                "输入对应的英文句子，回车提交核对..."
                            },
                            &live_error_ranges,
                            is_typing_ok,
                            move |st: &mut AppState| {
                                if is_guided {
                                    &mut st
                                        .guided
                                        .as_mut()
                                        .expect("guided active")
                                        .warmup_input_edit
                                } else {
                                    &mut st.review_recall.input_edit
                                }
                            },
                            move |st: &mut AppState, _| {
                                if is_guided {
                                    st.guided_warmup_submit_typing();
                                } else {
                                    st.review_submit_typing();
                                }
                            },
                        )))
                        .child(
                            Button::new("提交核对")
                                .key(format!("{key_prefix}-submit"))
                                .primary()
                                .on_press(move |st: &mut AppState| {
                                    if is_guided {
                                        st.guided_warmup_submit_typing();
                                    } else {
                                        st.review_submit_typing();
                                    }
                                })
                                .build(ui),
                        ),
                )
                .children((hint_level > 0 && !hint_text.is_empty()).then(|| {
                    Alert::new(format!("提示：{hint_text}"))
                        .key(format!("{key_prefix}-hint-box"))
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
                                        .key(format!("{key_prefix}-typing-audio"))
                                        .size(ComponentSize::Small)
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(move |st: &mut AppState| {
                                            if is_guided {
                                                st.guided_warmup_play_audio();
                                            } else {
                                                st.review_play_audio();
                                            }
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new(if hint_level == 0 {
                                        "字母提示 (H)"
                                    } else {
                                        "更多提示 (H)"
                                    })
                                    .key(format!("{key_prefix}-hint-btn"))
                                    .size(ComponentSize::Small)
                                    .icon(&icons::BULB)
                                    .disabled(hint_level >= 2)
                                    .on_press(move |st: &mut AppState| {
                                        if is_guided {
                                            st.guided_warmup_request_hint();
                                        } else {
                                            st.review_request_hint();
                                        }
                                    })
                                    .build(ui),
                                ),
                        )
                        .child(
                            Button::new("不会，直接看答案")
                                .key(format!("{key_prefix}-giveup"))
                                .text_btn()
                                .size(ComponentSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    if is_guided {
                                        st.guided_warmup_reveal_answer();
                                    } else {
                                        st.review_reveal_answer();
                                    }
                                })
                                .build(ui),
                        )
                }))
        }
        WarmupDrillKind::Voice => {
            let rec_label = if is_recording {
                format!("停止录音 ({})", format_mm_ss(rec_elapsed_ms))
            } else {
                "开始录音朗读".to_owned()
            };
            let voice_status_view = match voice_status {
                AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
                AsyncStatus::Error { message, .. } => Some(
                    Alert::new(format!("语音识别失败：{message}"))
                        .key(format!("{key_prefix}-asr-err"))
                        .alert_type(AlertType::Warning)
                        .show_icon(true)
                        .action(
                            Button::new("改用离线自评")
                                .key(format!("{key_prefix}-voice-self-check"))
                                .size(ComponentSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    if is_guided {
                                        st.guided_warmup_use_voice_self_check();
                                    } else {
                                        st.review_voice_use_self_check();
                                    }
                                })
                                .build(ui),
                        )
                        .build(ui),
                ),
                AsyncStatus::Idle | AsyncStatus::Ready(_) => None,
            };
            let asr_available = s.ai.has_asr_backend();
            let offline_note = (!asr_available && !evaluated).then(|| {
                let msg = if s.ai.has_api_key() && !s.ai.uses_local_whisper() {
                    "当前 AI 接口仅提供对话能力（不支持远端 Whisper 语音转写）：录音后可回放自查对比示范发音；在「成长与设置」配置本地 whisper.cpp 路径与模型后可自动识别校验。"
                } else {
                    "当前未配置可用的 ASR 接口或本地 Whisper：录音后可回放自查对比示范发音；在「成长与设置」配置后可自动识别校验。"
                };
                Text::new(msg).secondary().build(ui)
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
                                        .key(format!("{key_prefix}-voice-demo"))
                                        .icon(&icons::PLAY_CIRCLE)
                                        .size(ComponentSize::Large)
                                        .on_press(move |st: &mut AppState| {
                                            if is_guided {
                                                st.guided_warmup_play_audio();
                                            } else {
                                                st.review_play_audio();
                                            }
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new(rec_label)
                                        .key(format!("{key_prefix}-voice-rec"))
                                        .primary()
                                        .danger(is_recording)
                                        .icon(&icons::AUDIO)
                                        .size(ComponentSize::Large)
                                        .on_press(move |st: &mut AppState| {
                                            if is_guided {
                                                st.guided_warmup_toggle_recording();
                                            } else {
                                                st.review_voice_toggle_recording();
                                            }
                                        })
                                        .build(ui),
                                )
                                .children((voice_audio_path.is_some() && !is_recording).then(
                                    || {
                                        Button::new("回放我的录音")
                                            .key(format!("{key_prefix}-voice-replay"))
                                            .size(ComponentSize::Large)
                                            .on_press(move |st: &mut AppState| {
                                                if is_guided {
                                                    st.guided_warmup_replay_recording();
                                                } else {
                                                    st.review_voice_replay_recording();
                                                }
                                            })
                                            .build(ui)
                                    },
                                )),
                        )
                        .children((!evaluated && !is_recording).then(|| {
                            Button::new("不会，直接看答案")
                                .key(format!("{key_prefix}-giveup"))
                                .text_btn()
                                .size(ComponentSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    if is_guided {
                                        st.guided_warmup_reveal_answer();
                                    } else {
                                        st.review_reveal_answer();
                                    }
                                })
                                .build(ui)
                        })),
                )
                .children(
                    is_recording.then(|| {
                        render_recording_level_meter(ui, s.recording_level, rec_elapsed_ms)
                    }),
                )
                .children(voice_status_view)
                .children(offline_note)
        }
    };

    let post_eval_block = evaluated.then(|| {
        let feedback_alert = attempt_opt.map(|attempt| {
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
                .key(format!("{key_prefix}-feedback"))
                .alert_type(alert_type)
                .show_icon(true)
                .build(ui)
        });

        let typing_diff_panel = (challenge.drill_kind == WarmupDrillKind::Typing
            && matches!(
                attempt_opt,
                Some(WarmupEvalOutcome::Incorrect { diff: Some(_), .. })
            )
            && !input_edit.text.trim().is_empty())
        .then(|| {
            let live_diff = compare_dictation(&meta.english_target, &input_edit.text);
            (!live_diff.passed).then(|| {
                render_wavy_diff_panel(
                    ui,
                    &input_edit.text,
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
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(4.0)
                                    .child(
                                        text(&meta.english_target)
                                            .font(theme.font_lg_strong())
                                            .color(theme.color_text)
                                            .w_full()
                                            .wrap(),
                                    )
                                    .children(meta.phonetic.as_deref().map(|ph| {
                                        text(ph)
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary)
                                            .w_full()
                                            .wrap()
                                    })),
                            )
                            .child(
                                el().shrink_by(0.0).child(
                                    Button::new("朗读")
                                        .key(format!("{key_prefix}-ref-tts"))
                                        .text_btn()
                                        .size(ComponentSize::Small)
                                        .icon(&icons::PLAY_CIRCLE)
                                        .on_press(move |st: &mut AppState| {
                                            if is_guided {
                                                st.guided_warmup_play_audio();
                                            } else {
                                                st.review_play_audio();
                                            }
                                        })
                                        .build(ui),
                                ),
                            ),
                    )
                    .children(
                        (!meta.meaning_zh.is_empty()
                            && meta.meaning_zh.trim() != meta.english_target.trim()
                            && meta.phonetic.as_deref().map(str::trim)
                                != Some(meta.meaning_zh.trim()))
                        .then(|| {
                            text(&meta.meaning_zh)
                                .font(theme.font_base())
                                .color(theme.color_text)
                                .w_full()
                                .wrap()
                        }),
                    )
                    .children(meta.example_en.as_deref().map(|ex| {
                        col()
                            .gap(2.0)
                            .child(
                                text(ex)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary)
                                    .w_full()
                                    .wrap(),
                            )
                            .children(meta.example_zh.as_deref().map(|ez| {
                                text(ez)
                                    .font(theme.font_sm())
                                    .color(theme.color_text_tertiary)
                                    .w_full()
                                    .wrap()
                            }))
                    })),
            );

        let suggested = attempt_opt
            .map(|a| a.suggested_rating(hint_level > 0))
            .unwrap_or(Rating::Good);

        let can_retry = matches!(attempt_opt, Some(WarmupEvalOutcome::Incorrect { .. }))
            && matches!(
                challenge.drill_kind,
                WarmupDrillKind::Typing | WarmupDrillKind::Voice
            );

        let rating_pending = if is_guided {
            s.guided
                .as_ref()
                .and_then(|g| g.warmup_queue.first())
                .map(|c| {
                    s.guided_warmup_last_rated_card == Some(c.id)
                        && s.review_rating_pending.contains(&c.id)
                })
                .unwrap_or(false)
        } else {
            s.current_review
                .as_ref()
                .map(|c| s.review_rating_pending.contains(&c.id))
                .unwrap_or(false)
        };

        let make_rate_btn = |rating: Rating, base_label: &str, key: &str, is_danger: bool| {
            let label = if rating == suggested {
                format!("{base_label}（推荐）")
            } else {
                base_label.to_owned()
            };
            let mut btn = Button::new(label)
                .key(key)
                .on_press(move |st: &mut AppState| {
                    if is_guided {
                        st.guided_rate_warmup_card(rating);
                    } else {
                        st.rate_current_card(rating);
                    }
                });
            if is_danger {
                btn = btn.danger(true);
            }
            if rating == suggested {
                btn = btn.primary();
            }
            if rating_pending {
                btn = btn.disabled(true);
            }
            btn.build(ui)
        };

        let rating_prefix = if is_guided { "guided-rate" } else { "rate" };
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
                        &format!("{rating_prefix}-again"),
                        true,
                    ))
                    .child(make_rate_btn(
                        Rating::Hard,
                        "困难 Hard",
                        &format!("{rating_prefix}-hard"),
                        false,
                    ))
                    .child(make_rate_btn(
                        Rating::Good,
                        "良好 Good",
                        &format!("{rating_prefix}-good"),
                        false,
                    ))
                    .child(make_rate_btn(
                        Rating::Easy,
                        "简单 Easy",
                        &format!("{rating_prefix}-easy"),
                        false,
                    )),
            )
            .children(can_retry.then(|| {
                Button::new("再试一次")
                    .key(format!("{key_prefix}-retry"))
                    .icon(&icons::RELOAD)
                    .on_press(move |st: &mut AppState| {
                        if is_guided {
                            st.guided_warmup_retry_current();
                        } else {
                            st.review_retry_current();
                        }
                    })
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
        .child(
            text("快捷键：Space 播音 · 1-4 选择/评分 · Enter 确认或采纳推荐")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        )
}
