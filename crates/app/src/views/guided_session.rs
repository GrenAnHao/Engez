use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    ExerciseKind, GuidedStep, SpeakingHintLevel, WordFamiliarity, compare_dictation,
};
use rune::{El, TextStyle, col, el, row, text};

use crate::events::AsyncStatus;
use crate::state::AppState;
use crate::state_v2::{
    GuidedSessionState, resolve_exercise_compare_target, shuffled_exercise_options,
};
use crate::views::active_recall::{RecallHost, render_active_recall_body};
use crate::views::common::{
    elevated_card_pad, render_recording_level_meter, render_wavy_diff_panel, soft_shadow,
    wavy_error_input,
};
use crate::views::right_panel;
use crate::views::word_lookup::{cefr_tag_color, render_clickable_line};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let Some(gs) = s.curriculum.guided.as_ref() else {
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
                .grow(1.0)
                .min_w(0.0)
                .gap(10.0)
                .center_y()
                .child(
                    el().shrink_by(0.0).child(
                        Tag::new(gs.unit.cefr.as_str())
                            .color(cefr_tag_color(gs.unit.cefr))
                            .build(ui),
                    ),
                )
                .child(
                    el().grow(1.0).min_w(0.0).child(
                        text(&gs.unit.title)
                            .font(TextStyle::new(20.0, 600.0).lh(28.0))
                            .color(theme.color_text)
                            .wrap(),
                    ),
                ),
        )
        .child(
            el().shrink_by(0.0).child(
                Button::new("退出回到学习")
                    .key("guided-exit-btn")
                    .icon(&icons::CLOSE)
                    .on_press(|st: &mut AppState| st.exit_guided_session())
                    .build(ui),
            ),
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
                Button::new(
                    if gs.session.current_step_idx + 2 == gs.session.steps.len() {
                        "完成并查看总结"
                    } else {
                        "下一步"
                    },
                )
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
        .children(s.settings.tts_state.notice.as_deref().map(|note| {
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
    if gs.recall.queue.is_empty() {
        return col()
            .w_full()
            .gap(12.0)
            .child(Text::new("热身复习已完成，继续进入本节内容。").build(ui));
    }
    if gs.recall.challenge.is_none() {
        return col()
            .w_full()
            .gap(12.0)
            .child(Text::new("正在准备热身复习题...").secondary().build(ui));
    }
    render_active_recall_body(s, ui, RecallHost::GuidedWarmup)
}

fn render_listen_read(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let all_lines: Vec<String> = gs
        .unit
        .payload
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect();
    let lines_view = gs.unit.payload.lines.iter().enumerate().map(|(idx, line)| {
        render_clickable_line(
            s,
            ui,
            idx,
            line,
            gs.lookup_popover.as_ref(),
            "guided-reader",
            gs.show_translation,
            s.settings.tts_state.active_line_idx == Some(idx),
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
                            text(format!(
                                "材料语速 {:.2}×",
                                s.practice.listening_material_rate
                            ))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary),
                        )
                        .child(
                            Slider::new("guided-rate-slider", s.practice.listening_material_rate)
                                .range(0.5, 1.5)
                                .step(0.05)
                                .width(120.0)
                                .on_change::<AppState>(|st, v, _| st.set_listening_material_rate(v))
                                .on_change_complete::<AppState>(|st, v, _| {
                                    st.commit_listening_material_rate_preference(v)
                                })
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
                                    if let Some(g) = st.curriculum.guided.as_mut() {
                                        g.show_translation = !g.show_translation;
                                    }
                                })
                                .build(ui),
                        ),
                ),
        )
        .child(
            Paragraph::new(
                "提示：点击任意英文单词可离线查词并加入复习（蓝色=陌生 · 琥珀色=学习中）。",
            )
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
                                        Paragraph::new(&kv.phrase)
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
                                        .shrink_by(0.0)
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
                        .children(
                            kv.note
                                .as_deref()
                                .map(|n| Paragraph::new(n).secondary().build(ui)),
                        )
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

    let unit_for_batch = gs.unit.clone();
    let batch_disabled = gs.unit.payload.key_vocab.is_empty();
    col()
        .w_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(12.0)
                .child(
                    text("本课核心表达")
                        .font(theme.font_lg_strong())
                        .color(theme.color_text),
                )
                .child(
                    Button::new("一键全部加入复习")
                        .key("guided-vocab-add-all")
                        .primary()
                        .icon(&icons::PLUS)
                        .disabled(batch_disabled)
                        .on_press(move |st: &mut AppState| {
                            st.add_unit_key_vocab_to_review(&unit_for_batch);
                        })
                        .build(ui),
                ),
        )
        .child(Row::new().gutter(14.0, 14.0).cols(cards).build(ui))
}

fn render_drill(gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_indices = gs.active_drill_indices();
    let total = active_indices.len();
    if total == 0 {
        return Empty::new()
            .simple(true)
            .description("本单元暂无练习题")
            .build(ui);
    }
    let idx = gs.exercise_idx.min(total - 1);
    let ex = &gs.unit.payload.exercises[active_indices[idx]];
    let result = gs.exercise_results.get(&ex.id);
    let ex_id = ex.id.clone();

    let answer_ui = match ex.kind {
        ExerciseKind::MultipleChoice => {
            col()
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
                        .on_press(move |st: &mut AppState| {
                            st.guided_check_exercise(&id_c, ans_c.clone())
                        });
                    if is_picked {
                        btn = btn.primary();
                    }
                    btn.build(ui)
                }))
        }
        ExerciseKind::Cloze | ExerciseKind::WordOrder | ExerciseKind::Dictation => {
            let tiles_bank =
                (ex.kind == ExerciseKind::WordOrder && !ex.options.is_empty()).then(|| {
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
                                .gap(12.0)
                                .child(
                                    el().grow(1.0).min_w(0.0).child(
                                        Paragraph::new(
                                            "点击词块按顺序组句，也可直接在下方输入框编辑",
                                        )
                                        .secondary()
                                        .build(ui),
                                    ),
                                )
                                .child(
                                    row()
                                        .shrink_by(0.0)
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
                });

            let cloze_chips =
                (ex.kind == ExerciseKind::Cloze && !ex.options.is_empty()).then(|| {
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
                        .child(
                            Text::new("点击词卡快速填入，或直接输入")
                                .secondary()
                                .build(ui),
                        )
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
                            .curriculum
                            .guided
                            .as_mut()
                            .expect("guided active")
                            .exercise_input_edit
                    },
                    move |st: &mut AppState, _| {
                        let ans = st
                            .curriculum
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
                                    .curriculum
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
        return Empty::new()
            .simple(true)
            .description("本单元暂无口语提示")
            .build(ui);
    };

    let hint_kind = english_core::StageProfile::for_level(gs.unit.cefr).speaking_hint;
    let hint_box = match hint_kind {
        SpeakingHintLevel::FullTemplate => Alert::new(format!("参考句型模板：{}", sp.template_a1))
            .alert_type(AlertType::Info)
            .show_icon(true)
            .build(ui),
        SpeakingHintLevel::KeyPhrases => {
            Alert::new(format!("关键词提示：{}", sp.keywords_a2.join(" · ")))
                .alert_type(AlertType::Info)
                .show_icon(true)
                .build(ui)
        }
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

    let total_prompts = gs.unit.payload.speaking_prompts.len();
    let cur_prompt_idx = gs.speaking_idx.min(total_prompts.saturating_sub(1));
    let prompt_switcher = (total_prompts > 1).then(|| {
        row()
            .w_full()
            .justify_between()
            .center_y()
            .child(
                Tag::new(format!("口语任务 {} / {total_prompts}", cur_prompt_idx + 1))
                    .color(TagColor::Processing)
                    .build(ui),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("上一题")
                            .key("guided-speak-prev")
                            .size(ComponentSize::Small)
                            .disabled(cur_prompt_idx == 0)
                            .on_press(move |st: &mut AppState| {
                                if cur_prompt_idx > 0 {
                                    st.guided_switch_speaking_prompt(cur_prompt_idx - 1);
                                }
                            })
                            .build(ui),
                    )
                    .child(
                        Button::new("下一题")
                            .key("guided-speak-next")
                            .size(ComponentSize::Small)
                            .disabled(cur_prompt_idx + 1 >= total_prompts)
                            .on_press(move |st: &mut AppState| {
                                if cur_prompt_idx + 1 < total_prompts {
                                    st.guided_switch_speaking_prompt(cur_prompt_idx + 1);
                                }
                            })
                            .build(ui),
                    ),
            )
    });

    let demo_text = sp.template_a1.clone();
    let prompt_en = sp.prompt_en.clone();
    col()
        .w_full()
        .gap(16.0)
        .children(prompt_switcher)
        .child(
            text(&sp.prompt_zh)
                .font(TextStyle::new(18.0, 600.0).lh(26.0))
                .color(theme.color_text)
                .wrap(),
        )
        .child(Paragraph::new(&sp.prompt_en).secondary().build(ui))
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
                .child({
                    let speaking_recording = s.practice.speaking_is_recording
                        && s.recording_owner == Some(crate::state::RecordingOwner::GuidedSpeaking);
                    let mut rec_btn = Button::new(if speaking_recording {
                        "停止录音"
                    } else {
                        "录音作答"
                    })
                    .key("guided-speak-rec")
                    .danger(speaking_recording)
                    .icon(&icons::AUDIO)
                    .on_press(|st: &mut AppState| st.guided_speaking_toggle_recording());
                    if !speaking_recording {
                        rec_btn = rec_btn.primary();
                    }
                    rec_btn.build(ui)
                })
                .children(gs.speaking_last_audio_path.clone().map(|p| {
                    Button::new("回放录音")
                        .key("guided-speak-replay")
                        .on_press(move |st: &mut AppState| {
                            st.stop_local_tts();
                            let play_res =
                                st.hybrid_audio.lock().map_err(|e| e.to_string()).and_then(
                                    |mut hybrid| {
                                        hybrid
                                            .audio_mut()
                                            .load_audio(&p)
                                            .map_err(|e| e.to_string())?;
                                        hybrid.audio_mut().play();
                                        Ok(())
                                    },
                                );
                            match play_res {
                                Ok(()) => {
                                    st.practice.listening_is_playing = true;
                                }
                                Err(err) => {
                                    st.messages.error(format!("回放录音失败：{err}"));
                                }
                            }
                        })
                        .build(ui)
                })),
        )
        .children(
            (s.practice.speaking_is_recording
                && s.recording_owner == Some(crate::state::RecordingOwner::GuidedSpeaking))
            .then(|| {
                render_recording_level_meter(
                    ui,
                    s.recording_level,
                    s.practice.speaking_recording_elapsed_ms,
                )
            }),
        )
        .children(match &gs.speaking_asr_status {
            AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
            AsyncStatus::Error { message, .. } => Some(
                Alert::new(format!("语音转写未成功：{message}"))
                    .alert_type(AlertType::Warning)
                    .show_icon(true)
                    .build(ui),
            ),
            AsyncStatus::Idle | AsyncStatus::Ready(_) => None,
        })
        .child(
            TextArea::new("guided-speak-text", &gs.speaking_user_edit)
                .rows(3)
                .placeholder("录音后自动转写（如已配置 ASR），或直接输入你的英文回答...")
                .on_edit(|st: &mut AppState| {
                    &mut st
                        .curriculum
                        .guided
                        .as_mut()
                        .expect("guided active")
                        .speaking_user_edit
                })
                .build(ui),
        )
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    Button::new("离线检查表达")
                        .key("guided-speak-check-offline")
                        .icon(&icons::CHECK_CIRCLE)
                        .on_press(|st: &mut AppState| st.guided_speaking_check_text())
                        .build(ui),
                )
                .child(
                    Button::new("AI 表达点评")
                        .key("guided-speak-check-ai")
                        .primary()
                        .disabled(!s.ai.has_api_key() || gs.speaking_ai_status.is_loading())
                        .on_press(|st: &mut AppState| st.guided_speaking_request_ai_feedback())
                        .build(ui),
                ),
        )
        .children(gs.speaking_check.as_ref().map(|chk| {
            let status_msg = if chk.passed {
                format!(
                    "离线检查通过：共 {} 词，关键词覆盖率 {}%",
                    chk.word_count, chk.coverage_pct
                )
            } else {
                format!(
                    "再丰富一点表达：当前 {} 词，关键词覆盖率 {}%",
                    chk.word_count, chk.coverage_pct
                )
            };
            let mut tags = row().gap(6.0).center_y();
            for kw in &chk.matched_keywords {
                tags = tags.child(
                    Tag::new(format!("✓ {kw}"))
                        .color(TagColor::Success)
                        .build(ui),
                );
            }
            for kw in &chk.missing_keywords {
                tags = tags.child(
                    Tag::new(format!("待补: {kw}"))
                        .color(TagColor::Warning)
                        .build(ui),
                );
            }
            col()
                .w_full()
                .gap(8.0)
                .child(
                    Alert::new(status_msg)
                        .key("guided-speak-offline-result")
                        .alert_type(if chk.passed {
                            AlertType::Success
                        } else {
                            AlertType::Warning
                        })
                        .show_icon(true)
                        .build(ui),
                )
                .children(
                    (!chk.matched_keywords.is_empty() || !chk.missing_keywords.is_empty())
                        .then_some(tags),
                )
        }))
        .children(match &gs.speaking_ai_status {
            AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
            AsyncStatus::Error { message, .. } => Some(
                Alert::new(format!("AI 点评失败：{message}"))
                    .alert_type(AlertType::Error)
                    .show_icon(true)
                    .build(ui),
            ),
            AsyncStatus::Ready(fb) => {
                let mut fb_col = col().w_full().gap(8.0).child(
                    Alert::new(format!("AI 点评：{}", fb.overall_comment))
                        .key("guided-speak-ai-result")
                        .alert_type(AlertType::Success)
                        .show_icon(true)
                        .build(ui),
                );
                for (ii, issue) in fb.issues.iter().take(3).enumerate() {
                    let issue_c = issue.clone();
                    fb_col = fb_col.child(
                        el().w_full()
                            .radius(8.0)
                            .fill(theme.warning.bg)
                            .border(1.0, theme.warning.border)
                            .padding(10.0)
                            .child(
                                row()
                                    .w_full()
                                    .justify_between()
                                    .center_y()
                                    .gap(8.0)
                                    .child(
                                        col()
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .gap(2.0)
                                            .child(
                                                text(format!(
                                                    "{} → {}",
                                                    issue.original, issue.corrected
                                                ))
                                                .font(theme.font_strong())
                                                .color(theme.color_text)
                                                .wrap(),
                                            )
                                            .child(
                                                text(&issue.explanation)
                                                    .font(theme.font_sm())
                                                    .color(theme.color_text_secondary)
                                                    .wrap(),
                                            ),
                                    )
                                    .child(
                                        el().shrink_by(0.0).child(
                                            Button::new("存入错题本")
                                                .key(format!("guided-speak-save-issue-{ii}"))
                                                .size(ComponentSize::Small)
                                                .on_press(move |st: &mut AppState| {
                                                    st.save_roleplay_issue_to_mistake(
                                                        issue_c.clone(),
                                                        true,
                                                    );
                                                })
                                                .build(ui),
                                        ),
                                    ),
                            ),
                    );
                }
                Some(fb_col)
            }
            AsyncStatus::Idle => None,
        })
}

fn render_summary(s: &AppState, gs: &GuidedSessionState, ui: &UiCtx) -> El {
    let score = gs.final_score.unwrap_or(100);
    let has_drills = !gs.active_drill_indices().is_empty();
    let passed_mastery = !has_drills || score >= 60;
    let next_unit = s.recommended_unit();
    let sub = format!(
        "单元：{} · 练习得分 {score}% · 新增复习词 {} 个 · 连续学习 {} 天",
        gs.unit.title, gs.words_added_count, s.stats.streak_days
    );

    let mut actions = row().gap(10.0);
    if !passed_mastery {
        actions = actions.child(
            Button::new("返回巩固练习")
                .key("guided-summary-retry-drill")
                .primary()
                .size(ComponentSize::Large)
                .on_press(|st: &mut AppState| st.guided_return_to_drill())
                .build(ui),
        );
    }
    let mut back_btn = Button::new("返回学习路线")
        .key("guided-summary-back")
        .size(ComponentSize::Large)
        .on_press(|st: &mut AppState| st.exit_guided_session());
    if passed_mastery {
        back_btn = back_btn.primary();
    }
    actions = actions.child(back_btn.build(ui));
    if passed_mastery
        && let Some(next) = next_unit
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

    let (status, title) = if passed_mastery {
        (ResultStatus::Success, "今日引导课完成！")
    } else {
        (
            ResultStatus::Warning,
            "本课练习尚未达标，建议再巩固一次（需 ≥60%）",
        )
    };

    ResultView::new(status, title)
        .key("guided-summary-result")
        .sub_title(sub)
        .extra(actions)
        .build(ui)
}
