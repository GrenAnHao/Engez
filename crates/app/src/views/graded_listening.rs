use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::ListeningDrillKind;
use rune::{El, TextStyle, col, el, row, text};

use crate::state::{AppState, SegmentPracticeStatus};
use crate::views::common::{elevated_card, elevated_card_pad, empty_block, page, soft_shadow};
use crate::views::word_lookup::cefr_tag_color;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_unit = s
        .graded_listening
        .unit_id
        .as_deref()
        .and_then(|id| s.curriculum_units.iter().find(|u| u.id == id))
        .or_else(|| s.recommended_unit())
        .or_else(|| s.curriculum_units.first())
        .cloned();

    let options: Vec<SelectOption> = s
        .curriculum_units
        .iter()
        .map(|u| SelectOption::new(u.id.clone(), format!("[{}] {}", u.cefr.as_str(), u.title)))
        .collect();
    let selected_val = active_unit.as_ref().map(|u| u.id.as_str());

    let mode_key = match s.graded_listening.drill_mode {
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
                                            st.graded_listening.unit_id = Some(val.to_owned());
                                            st.graded_listening.active_line_idx = Some(0);
                                            st.graded_listening.line_status.clear();
                                            st.graded_listening.dictation_edit =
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
                                st.graded_listening.drill_mode = match val {
                                    "choice" => ListeningDrillKind::Choice,
                                    "cloze" => ListeningDrillKind::Cloze,
                                    "full" => ListeningDrillKind::FullDictation,
                                    _ => ListeningDrillKind::ShortDictation,
                                };
                            })
                            .build(ui),
                        ),
                )
                .child(
                    row()
                        .gap(16.0)
                        .center_y()
                        .child(
                            text(format!("语速 {:.2}×", s.listening_rate))
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            Slider::new("gl-rate-slider", s.listening_rate)
                                .range(0.5, 1.5)
                                .step(0.05)
                                .width(160.0)
                                .on_change::<AppState>(|st, v, _| st.set_listening_rate(v))
                                .build(ui),
                        )
                        .child(Text::new("单句循环").secondary().build(ui))
                        .child(
                            Switch::new("gl-loop-switch", s.listening_loop)
                                .on_change(|st: &mut AppState| {
                                    let next = !st.listening_loop;
                                    st.set_listening_loop(next);
                                })
                                .build(ui),
                        )
                        .child(Text::new("盲听隐藏原文").secondary().build(ui))
                        .child(
                            Switch::new("gl-blind-switch", s.graded_listening.blind_mode)
                                .on_change(|st: &mut AppState| {
                                    st.graded_listening.blind_mode =
                                        !st.graded_listening.blind_mode;
                                })
                                .build(ui),
                        ),
                ),
        ),
        16.0,
        ui,
    );

    let body = if let Some(unit) = active_unit {
        let active_idx = s.graded_listening.active_line_idx.unwrap_or(0);
        let line_rows = unit.payload.lines.iter().enumerate().map(|(idx, line)| {
            let is_active = idx == active_idx;
            let is_speaking = s.tts_state.active_line_idx == Some(idx);
            let status = s.graded_listening.line_status.get(&idx);
            let play_txt = line.text.clone();
            let line_card = soft_shadow(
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
                                            .children(status.map(|st_val| match st_val {
                                                SegmentPracticeStatus::Passed => {
                                                    Tag::new("通过").color(TagColor::Success).build(ui)
                                                }
                                                SegmentPracticeStatus::Failed(_) => {
                                                    Tag::new("已入复习卡").color(TagColor::Warning).build(ui)
                                                }
                                                SegmentPracticeStatus::Unpracticed => {
                                                    Tag::new("未练").color(TagColor::Default).build(ui)
                                                }
                                            }))
                                            .child(
                                                text(if s.graded_listening.blind_mode && !is_active {
                                                    "••••••••••（盲听中）"
                                                } else {
                                                    line.text.as_str()
                                                })
                                                .font(theme.font_base())
                                                .color(theme.color_text)
                                                .wrap(),
                                            ),
                                    )
                                    .children((!s.graded_listening.blind_mode).then(|| {
                                        text(&line.translation)
                                            .font(theme.font_sm())
                                            .color(theme.color_text_secondary)
                                    })),
                            )
                            .child(
                                row()
                                    .gap(8.0)
                                    .child(
                                        Button::new("播放")
                                            .key(format!("gl-play-{idx}"))
                                            .size(ComponentSize::Small)
                                            .icon(&icons::PLAY_CIRCLE)
                                            .on_press(move |st: &mut AppState| {
                                                st.graded_listening.active_line_idx = Some(idx);
                                                st.speak_english_line(&play_txt, idx);
                                            })
                                            .build(ui),
                                    )
                                    .child(
                                        Button::new("练习")
                                            .key(format!("gl-select-{idx}"))
                                            .size(ComponentSize::Small)
                                            .on_press(move |st: &mut AppState| {
                                                st.graded_listening.active_line_idx = Some(idx);
                                                st.graded_listening.dictation_edit =
                                                    rune::TextEdit::default();
                                                st.graded_listening.choice_selected = None;
                                            })
                                            .build(ui),
                                    ),
                            ),
                    ),
                theme,
            );
            line_card
        });

        let drill_panel = if let Some(target_line) = unit.payload.lines.get(active_idx) {
            let play_target = target_line.text.clone();
            let unit_for_submit = unit.clone();
            let status_alert = s.graded_listening.line_status.get(&active_idx).and_then(|st| {
                match st {
                    SegmentPracticeStatus::Passed => Some(
                        Alert::new(format!("听写正确：{}", target_line.text))
                            .alert_type(AlertType::Success)
                            .show_icon(true)
                            .build(ui),
                    ),
                    SegmentPracticeStatus::Failed(diff) => Some(
                        Alert::new(format!(
                            "有遗漏或拼写偏差（缺词：{}），已自动加入 FSRS listening 复习卡片。原文：{}",
                            diff.missing_words.join(", "),
                            target_line.text
                        ))
                        .alert_type(AlertType::Warning)
                        .show_icon(true)
                        .build(ui),
                    ),
                    SegmentPracticeStatus::Unpracticed => None,
                }
            });

            let interactive = match s.graded_listening.drill_mode {
                ListeningDrillKind::Choice => {
                    let mut opts: Vec<String> = vec![target_line.translation.clone()];
                    for other in &unit.payload.lines {
                        if other.translation != target_line.translation && opts.len() < 3 {
                            opts.push(other.translation.clone());
                        }
                    }
                    let correct_zh = target_line.translation.clone();
                    col().gap(8.0).children(opts.into_iter().enumerate().map(|(oi, opt)| {
                        let picked_val = opt.clone();
                        let corr = correct_zh.clone();
                        let is_picked = s.graded_listening.choice_selected.as_deref() == Some(&opt);
                        Button::new(opt)
                            .key(format!("gl-choice-{oi}"))
                            .block(true)
                            .on_press(move |st: &mut AppState| {
                                st.graded_listening.choice_selected = Some(picked_val.clone());
                                if picked_val == corr {
                                    st.graded_listening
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
                    let masked = mask_middle_word(&target_line.text);
                    col()
                        .gap(10.0)
                        .child(
                            text(masked)
                                .font(TextStyle::new(16.0, 500.0).lh(26.0))
                                .color(theme.color_text)
                                .wrap(),
                        )
                        .child(
                            Input::new("gl-cloze-input", &s.graded_listening.dictation_edit)
                                .placeholder("补全缺失句子或输入完整原文...")
                                .on_edit(|st: &mut AppState| &mut st.graded_listening.dictation_edit)
                                .build(ui),
                        )
                        .child(
                            row().child(
                                Button::new("核对并记录")
                                    .key("gl-cloze-submit")
                                    .primary()
                                    .on_press(move |st: &mut AppState| {
                                        let attempt =
                                            st.graded_listening.dictation_edit.text.clone();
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
                ListeningDrillKind::ShortDictation | ListeningDrillKind::FullDictation => col()
                    .gap(10.0)
                    .child(
                        TextArea::new("gl-dict-input", &s.graded_listening.dictation_edit)
                            .rows(3)
                            .placeholder("点击播放后听写整句内容；听错自动生成 listening 复习卡片")
                            .on_edit(|st: &mut AppState| &mut st.graded_listening.dictation_edit)
                            .build(ui),
                    )
                    .child(
                        row().child(
                            Button::new("提交听写核对")
                                .key("gl-dict-submit")
                                .primary()
                                .on_press(move |st: &mut AppState| {
                                    let attempt = st.graded_listening.dictation_edit.text.clone();
                                    st.submit_graded_listening_attempt(
                                        &unit_for_submit,
                                        active_idx,
                                        attempt,
                                    );
                                })
                                .build(ui),
                        ),
                    ),
            };

            elevated_card(
                Card::new()
                    .key("gl-active-drill-card")
                    .title(format!("当前练习句 #{}", active_idx + 1))
                    .extra(
                        Button::new("重播本句")
                            .key("gl-replay-active")
                            .icon(&icons::PLAY_CIRCLE)
                            .on_press(move |st: &mut AppState| {
                                st.speak_english_line(&play_target, active_idx)
                            })
                            .build(ui),
                    )
                    .child(col().gap(12.0).child(interactive).children(status_alert)),
                ui,
            )
        } else {
            el()
        };

        col().w_full().gap(16.0).child(controls).child(drill_panel).children(line_rows)
    } else {
        col().w_full().gap(16.0).child(controls).child(empty_block(
            ui,
            "暂无内置听力单元",
            None,
        ))
    };

    page(
        ui,
        Some("专项练 · 混合有声精听".to_owned()),
        "阶梯精听",
        Some("无需先导入 MP3/SRT：基于内置课程与本地/缓存 TTS 随点随听，听错自动入库复习".to_owned()),
        None,
        body,
    )
}

fn mask_middle_word(sentence: &str) -> String {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if words.len() < 3 {
        return sentence.to_owned();
    }
    let mask_idx = words.len() / 2;
    words
        .into_iter()
        .enumerate()
        .map(|(i, w)| if i == mask_idx { "_____" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}
