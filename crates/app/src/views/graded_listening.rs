use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{
    LISTENING_CAUSE_TAGS, ListeningDrillKind, ShadowingSourceKind, compare_dictation,
};
use rune::{El, TextStyle, col, el, row, text};

use crate::state::{AppState, SegmentPracticeStatus};
use crate::state_v2::{
    graded_listening_choice_options, graded_listening_cloze_mask, resolve_graded_listening_target,
};
use crate::views::common::{
    elevated_card, elevated_card_pad, empty_block, page, render_wavy_diff_panel, soft_shadow,
    wavy_error_input,
};
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_unit = s
        .practice
        .graded_listening
        .unit_id
        .as_deref()
        .and_then(|id| s.curriculum.curriculum_units.iter().find(|u| u.id == id))
        .or_else(|| s.recommended_unit())
        .or_else(|| s.curriculum.curriculum_units.first())
        .cloned();

    let options: Vec<SelectOption> = s
        .curriculum
        .curriculum_units
        .iter()
        .map(|u| SelectOption::new(u.id.clone(), format!("[{}] {}", u.cefr.as_str(), u.title)))
        .collect();
    let selected_val = active_unit.as_ref().map(|u| u.id.as_str());

    let mode_key = match s.practice.graded_listening.drill_mode {
        ListeningDrillKind::Choice => "choice",
        ListeningDrillKind::Cloze => "cloze",
        ListeningDrillKind::ShortDictation => "short",
        ListeningDrillKind::FullDictation => "full",
    };

    let controls = elevated_card_pad(
        Card::new().key("gl-controls-card").child(
            col()
                .w_full()
                .gap(12.0)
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
                                    Select::new("gl-unit-select", options)
                                        .value(selected_val)
                                        .width(260.0)
                                        .on_choose::<AppState>(|st, val, _| {
                                            st.practice.graded_listening.unit_id =
                                                Some(val.to_owned());
                                            st.practice.graded_listening.active_line_idx = Some(0);
                                            st.practice.graded_listening.line_status.clear();
                                            st.practice
                                                .graded_listening
                                                .last_attempt_by_line
                                                .clear();
                                            st.practice.graded_listening.choice_selected = None;
                                            st.practice.graded_listening.dictation_edit =
                                                rune::TextEdit::default();
                                            st.stop_all_audio();
                                        })
                                        .build(ui),
                                )
                                .children(active_unit.as_ref().map(|u| {
                                    Tag::new(u.cefr.as_str())
                                        .color(cefr_tag_color(u.cefr))
                                        .build(ui)
                                })),
                        )
                        .child(
                            Segmented::new(
                                "gl-drill-mode",
                                vec![
                                    SegmentedOption::new("choice", "听音选义"),
                                    SegmentedOption::new("cloze", "挖空填空"),
                                    SegmentedOption::new("short", "短句听写"),
                                    SegmentedOption::new("full", "整句听写"),
                                ],
                                mode_key,
                            )
                            .on_change::<AppState>(|st, val, _| {
                                st.practice.graded_listening.drill_mode = match val {
                                    "choice" => ListeningDrillKind::Choice,
                                    "cloze" => ListeningDrillKind::Cloze,
                                    "full" => ListeningDrillKind::FullDictation,
                                    _ => ListeningDrillKind::ShortDictation,
                                };
                                st.practice.graded_listening.choice_selected = None;
                                st.practice.graded_listening.dictation_edit =
                                    rune::TextEdit::default();
                            })
                            .build(ui),
                        ),
                )
                .child(
                    row()
                        .gap(16.0)
                        .center_y()
                        .child(
                            text(format!(
                                "材料语速 {:.2}×",
                                s.practice.listening_material_rate
                            ))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary),
                        )
                        .child(
                            Slider::new("gl-rate-slider", s.practice.listening_material_rate)
                                .range(0.5, 1.5)
                                .step(0.05)
                                .width(160.0)
                                .on_change::<AppState>(|st, v, _| st.set_listening_material_rate(v))
                                .on_change_complete::<AppState>(|st, v, _| {
                                    st.commit_listening_material_rate_preference(v)
                                })
                                .build(ui),
                        )
                        .child(Text::new("单句循环").secondary().build(ui))
                        .child(
                            Switch::new("gl-loop-switch", s.practice.listening_loop)
                                .on_change(|st: &mut AppState| {
                                    let next = !st.practice.listening_loop;
                                    st.set_listening_loop(next);
                                })
                                .build(ui),
                        )
                        .child(Text::new("盲听隐藏原文").secondary().build(ui))
                        .child(
                            Switch::new("gl-blind-switch", s.practice.graded_listening.blind_mode)
                                .on_change(|st: &mut AppState| {
                                    st.practice.graded_listening.blind_mode =
                                        !st.practice.graded_listening.blind_mode;
                                })
                                .build(ui),
                        ),
                ),
        ),
        16.0,
        ui,
    );

    let body = if let Some(unit) = active_unit {
        let active_idx = s.practice.graded_listening.active_line_idx.unwrap_or(0);
        let line_rows = unit.payload.lines.iter().enumerate().map(|(idx, line)| {
            let is_active = idx == active_idx;
            let is_speaking = s.settings.tts_state.active_line_idx == Some(idx);
            let status = s.practice.graded_listening.line_status.get(&idx);
            let play_txt = line.text.clone();

            soft_shadow(
                el().key(format!("gl-line-{idx}"))
                    .w_full()
                    .radius(10.0)
                    .fill(if is_active || is_speaking {
                        theme.primary.bg
                    } else {
                        theme.color_bg_container
                    })
                    .border(
                        1.0,
                        if is_active || is_speaking {
                            theme.primary.border
                        } else {
                            theme.color_border_secondary
                        },
                    )
                    .padding(14.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .gap(12.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(4.0)
                                    .child(
                                        row()
                                            .gap(8.0)
                                            .center_y()
                                            .child(
                                                Tag::new(format!("#{}", idx + 1))
                                                    .color(if is_speaking {
                                                        TagColor::Success
                                                    } else {
                                                        TagColor::Default
                                                    })
                                                    .build(ui),
                                            )
                                            .children(status.map(|st_val| {
                                                match st_val {
                                                    SegmentPracticeStatus::Passed => {
                                                        Tag::new("通过")
                                                            .color(TagColor::Success)
                                                            .build(ui)
                                                    }
                                                    SegmentPracticeStatus::Failed(_) => {
                                                        Tag::new("已入复习卡")
                                                            .color(TagColor::Warning)
                                                            .build(ui)
                                                    }
                                                    SegmentPracticeStatus::Unpracticed => {
                                                        Tag::new("未练")
                                                            .color(TagColor::Default)
                                                            .build(ui)
                                                    }
                                                }
                                            }))
                                            .child(
                                                el().grow(1.0).min_w(0.0).child(
                                                    text(
                                                        if s.practice.graded_listening.blind_mode
                                                            && !matches!(
                                                                status,
                                                                Some(SegmentPracticeStatus::Passed)
                                                            )
                                                        {
                                                            "••••••••••（盲听中）"
                                                        } else {
                                                            line.text.as_str()
                                                        },
                                                    )
                                                    .font(theme.font_base())
                                                    .color(theme.color_text)
                                                    .wrap(),
                                                ),
                                            ),
                                    )
                                    .children(
                                        (!s.practice.graded_listening.blind_mode
                                            || matches!(
                                                status,
                                                Some(SegmentPracticeStatus::Passed)
                                            ))
                                        .then(|| {
                                            text(&line.translation)
                                                .font(theme.font_sm())
                                                .color(theme.color_text_secondary)
                                                .wrap()
                                        }),
                                    ),
                            )
                            .child(
                                row()
                                    .shrink_by(0.0)
                                    .gap(8.0)
                                    .child(
                                        Button::new("播放")
                                            .key(format!("gl-play-{idx}"))
                                            .size(ComponentSize::Small)
                                            .icon(&icons::PLAY_CIRCLE)
                                            .on_press(move |st: &mut AppState| {
                                                st.practice.graded_listening.active_line_idx =
                                                    Some(idx);
                                                st.speak_english_line(&play_txt, idx);
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new("练习")
                                            .key(format!("gl-select-{idx}"))
                                            .size(ComponentSize::Small)
                                            .on_press(move |st: &mut AppState| {
                                                st.practice.graded_listening.active_line_idx =
                                                    Some(idx);
                                                st.practice.graded_listening.dictation_edit =
                                                    rune::TextEdit::default();
                                                st.practice.graded_listening.choice_selected = None;
                                            })
                                            .build(ui),
                                    ),
                            ),
                    ),
                theme,
            )
        });

        let drill_panel = if let Some(target_line) = unit.payload.lines.get(active_idx) {
            let play_target = target_line.text.clone();
            let unit_for_submit = unit.clone();
            let line_status = s.practice.graded_listening.line_status.get(&active_idx);
            let is_failed = matches!(line_status, Some(SegmentPracticeStatus::Failed(_)));
            let is_passed = matches!(line_status, Some(SegmentPracticeStatus::Passed));
            let status_alert = line_status.and_then(|st| match st {
                SegmentPracticeStatus::Passed => Some(
                    Alert::new(format!("听写正确：{}", target_line.text))
                        .alert_type(AlertType::Success)
                        .show_icon(true)
                        .build(ui),
                ),
                SegmentPracticeStatus::Failed(diff) => {
                    let (user_attempt, target_used) = s
                        .practice
                        .graded_listening
                        .last_attempt_by_line
                        .get(&active_idx)
                        .map(|(u, t)| (u.as_str(), t.as_str()))
                        .unwrap_or((
                            s.practice.graded_listening.dictation_edit.text.as_str(),
                            target_line.text.as_str(),
                        ));
                    let explanation = format!(
                        "已自动加入 FSRS listening 复习卡片 · 完整原文：{}",
                        target_line.text
                    );
                    let override_btn = Button::new("忽略小错，标为通过")
                        .key(format!("gl-override-{active_idx}"))
                        .size(ComponentSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.accept_graded_listening_override(active_idx);
                        })
                        .build(ui);
                    let cause_bar = s
                        .mistakes
                        .ui
                        .last_graded_listening_mistake_id
                        .get(&active_idx)
                        .copied()
                        .map(|mid| {
                            let selected = s
                                .mistakes
                                .ui
                                .tagged_listening_causes
                                .get(&mid)
                                .map(String::as_str);
                            let mut chips = row().gap(6.0).center_y();
                            for (tag_key, label) in LISTENING_CAUSE_TAGS {
                                chips = chips.child(
                                    CheckableTag::new(
                                        format!("gl-cause-{active_idx}-{tag_key}"),
                                        label,
                                        selected == Some(tag_key),
                                    )
                                    .on_change(move |st: &mut AppState| {
                                        st.tag_listening_mistake(mid, tag_key);
                                    })
                                    .build(ui),
                                );
                            }
                            Flex::new()
                                .wrap(true)
                                .align(FlexAlign::Center)
                                .gap(FlexGap::Px(8.0))
                                .child(Text::new("标记听错原因：").secondary().build(ui))
                                .child(chips)
                                .build(ui)
                        });
                    Some(
                        col()
                            .w_full()
                            .gap(8.0)
                            .child(render_wavy_diff_panel(
                                ui,
                                user_attempt,
                                target_used,
                                diff,
                                Some(&explanation),
                                Some(override_btn),
                            ))
                            .children(cause_bar),
                    )
                }
                SegmentPracticeStatus::Unpracticed => None,
            });

            let interactive = match s.practice.graded_listening.drill_mode {
                ListeningDrillKind::Choice => {
                    let opts = graded_listening_choice_options(
                        &unit,
                        active_idx,
                        &s.curriculum.curriculum_units,
                    );
                    let correct_zh = target_line.translation.clone();
                    col()
                        .gap(8.0)
                        .children(opts.into_iter().enumerate().map(|(oi, opt)| {
                            let picked_val = opt.clone();
                            let corr = correct_zh.clone();
                            let is_picked = s.practice.graded_listening.choice_selected.as_deref()
                                == Some(&opt);
                            Button::new(opt)
                                .key(format!("gl-choice-{oi}"))
                                .block(true)
                                .on_press(move |st: &mut AppState| {
                                    st.practice.graded_listening.choice_selected =
                                        Some(picked_val.clone());
                                    if picked_val == corr {
                                        st.practice
                                            .graded_listening
                                            .line_status
                                            .insert(active_idx, SegmentPracticeStatus::Passed);
                                        st.messages.success("选对了！");
                                    } else {
                                        st.messages.warning("再听一遍试试");
                                    }
                                })
                                .build(ui)
                                .border(
                                    1.0,
                                    if is_picked {
                                        theme.primary.base
                                    } else {
                                        rune::Color::TRANSPARENT
                                    },
                                )
                        }))
                }
                ListeningDrillKind::Cloze => {
                    let (masked, _) = graded_listening_cloze_mask(&target_line.text);
                    let live_error_ranges = if is_failed
                        && !s
                            .practice
                            .graded_listening
                            .dictation_edit
                            .text
                            .trim()
                            .is_empty()
                    {
                        let target = resolve_graded_listening_target(
                            ListeningDrillKind::Cloze,
                            &target_line.text,
                            &s.practice.graded_listening.dictation_edit.text,
                        );
                        compare_dictation(&target, &s.practice.graded_listening.dictation_edit.text)
                            .wrong_actual_ranges
                    } else {
                        Vec::new()
                    };
                    let submit_unit = unit_for_submit.clone();
                    col()
                        .gap(10.0)
                        .child(
                            text(masked)
                                .font(TextStyle::new(16.0, 500.0).lh(26.0))
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .child(wavy_error_input(
                            ui,
                            "gl-cloze-input",
                            &s.practice.graded_listening.dictation_edit,
                            "只填缺失单词或输入完整原文，回车核对...",
                            &live_error_ranges,
                            is_passed,
                            |st: &mut AppState| &mut st.practice.graded_listening.dictation_edit,
                            move |st: &mut AppState, _| {
                                let attempt =
                                    st.practice.graded_listening.dictation_edit.text.clone();
                                st.submit_graded_listening_attempt(
                                    &submit_unit,
                                    active_idx,
                                    attempt,
                                );
                            },
                        ))
                        .child(
                            row().child(
                                Button::new("核对并记录")
                                    .key("gl-cloze-submit")
                                    .primary()
                                    .on_press(move |st: &mut AppState| {
                                        let attempt = st
                                            .practice
                                            .graded_listening
                                            .dictation_edit
                                            .text
                                            .clone();
                                        st.submit_graded_listening_attempt(
                                            &unit_for_submit,
                                            active_idx,
                                            attempt,
                                        );
                                    })
                                    .build(ui),
                            ),
                        )
                }
                ListeningDrillKind::ShortDictation | ListeningDrillKind::FullDictation => {
                    let live_error_ranges = if is_failed
                        && !s
                            .practice
                            .graded_listening
                            .dictation_edit
                            .text
                            .trim()
                            .is_empty()
                    {
                        compare_dictation(
                            &target_line.text,
                            &s.practice.graded_listening.dictation_edit.text,
                        )
                        .wrong_actual_ranges
                    } else {
                        Vec::new()
                    };
                    let submit_unit = unit_for_submit.clone();
                    col()
                        .gap(10.0)
                        .child(wavy_error_input(
                            ui,
                            "gl-dict-input",
                            &s.practice.graded_listening.dictation_edit,
                            "点击播放后听写整句内容，回车核对；听错自动生成 listening 复习卡片",
                            &live_error_ranges,
                            is_passed,
                            |st: &mut AppState| &mut st.practice.graded_listening.dictation_edit,
                            move |st: &mut AppState, _| {
                                let attempt =
                                    st.practice.graded_listening.dictation_edit.text.clone();
                                st.submit_graded_listening_attempt(
                                    &submit_unit,
                                    active_idx,
                                    attempt,
                                );
                            },
                        ))
                        .child(
                            row().child(
                                Button::new("提交听写核对")
                                    .key("gl-dict-submit")
                                    .primary()
                                    .on_press(move |st: &mut AppState| {
                                        let attempt = st
                                            .practice
                                            .graded_listening
                                            .dictation_edit
                                            .text
                                            .clone();
                                        st.submit_graded_listening_attempt(
                                            &unit_for_submit,
                                            active_idx,
                                            attempt,
                                        );
                                    })
                                    .build(ui),
                            ),
                        )
                }
            };

            let shadow_text = target_line.text.clone();
            let shadow_zh = target_line.translation.clone();
            elevated_card(
                Card::new()
                    .key("gl-active-drill-card")
                    .title(format!("当前练习句 #{}", active_idx + 1))
                    .extra(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                Button::new("送去跟读对比")
                                    .key("gl-send-shadowing")
                                    .icon(&icons::AUDIO)
                                    .on_press(move |st: &mut AppState| {
                                        st.open_shadowing_with_target(
                                            ShadowingSourceKind::Unit,
                                            shadow_text.clone(),
                                            Some(shadow_zh.clone()),
                                            None,
                                            None,
                                        );
                                    })
                                    .build(ui),
                            )
                            .child(
                                Button::new("重播本句")
                                    .key("gl-replay-active")
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(move |st: &mut AppState| {
                                        st.speak_english_line(&play_target, active_idx)
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(col().gap(12.0).child(interactive).children(status_alert)),
                ui,
            )
        } else {
            el()
        };

        col()
            .w_full()
            .gap(16.0)
            .child(controls)
            .child(drill_panel)
            .children(line_rows)
    } else {
        col()
            .w_full()
            .gap(16.0)
            .child(controls)
            .child(empty_block(ui, "暂无内置听力单元", None))
    };

    page(
        ui,
        Some("专项练 · 混合有声精听".to_owned()),
        "阶梯精听",
        Some(
            "无需先导入 MP3/SRT：基于内置课程与本地/缓存 TTS 随点随听，听错自动入库复习".to_owned(),
        ),
        None,
        body,
    )
}
