use antd_rune::icons;
use antd_rune::prelude::*;
use rune::{El, col, el, row, text};

use crate::state::AppState;
use crate::views::common::{elevated_card_pad, empty_block, page};
use crate::views::right_panel;
use crate::views::word_lookup::{cefr_tag_color, render_clickable_line};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let active_unit = s
        .practice
        .graded_reader_unit_id
        .as_deref()
        .and_then(|id| s.curriculum.curriculum_units.iter().find(|u| u.id == id))
        .or_else(|| s.recommended_unit())
        .or_else(|| s.curriculum.curriculum_units.first());

    let options: Vec<SelectOption> = s
        .curriculum
        .curriculum_units
        .iter()
        .map(|u| SelectOption::new(u.id.clone(), format!("[{}] {}", u.cefr.as_str(), u.title)))
        .collect();
    let selected_val = active_unit.map(|u| u.id.as_str());

    let all_lines: Vec<String> = active_unit
        .map(|u| u.payload.lines.iter().map(|l| l.text.clone()).collect())
        .unwrap_or_default();

    let toolbar = elevated_card_pad(
        Card::new().key("graded-reader-toolbar").child(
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
                            Select::new("gr-unit-select", options)
                                .value(selected_val)
                                .width(240.0)
                                .on_choose::<AppState>(|st, val, _| {
                                    st.practice.graded_reader_unit_id = Some(val.to_owned());
                                    st.lexicon.reader_lookup_popover = None;
                                    st.stop_all_audio();
                                })
                                .build(ui),
                        )
                        .children(active_unit.map(|u| {
                            Tag::new(u.cefr.as_str())
                                .color(cefr_tag_color(u.cefr))
                                .build(ui)
                        }))
                        .child(
                            Button::new("朗读整段")
                                .key("gr-read-all")
                                .icon(&icons::PLAY_CIRCLE)
                                .disabled(all_lines.is_empty())
                                .on_press(move |st: &mut AppState| st.speak_lines_queue(&all_lines))
                                .build(ui),
                        )
                        .child(
                            Button::new("停止")
                                .key("gr-read-stop")
                                .text_btn()
                                .on_press(|st: &mut AppState| st.stop_all_audio())
                                .build(ui),
                        )
                        .children(active_unit.filter(|u| !u.payload.key_vocab.is_empty()).map(
                            |u| {
                                let unit_clone = u.clone();
                                let count = u.payload.key_vocab.len();
                                Button::new(format!("核心词组全入复习 ({count})"))
                                    .key("gr-vocab-add-all")
                                    .size(ComponentSize::Small)
                                    .icon(&icons::PLUS)
                                    .on_press(move |st: &mut AppState| {
                                        st.add_unit_key_vocab_to_review(&unit_clone);
                                    })
                                    .build(ui)
                            },
                        )),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(Text::new("显示中文").secondary().build(ui))
                        .child(
                            Switch::new(
                                "gr-trans-switch",
                                s.practice.graded_reader_show_translation,
                            )
                            .on_change(|st: &mut AppState| {
                                st.practice.graded_reader_show_translation =
                                    !st.practice.graded_reader_show_translation;
                            })
                            .build(ui),
                        ),
                ),
        ),
        14.0,
        ui,
    );

    let body = if let Some(unit) = active_unit {
        let lines = unit.payload.lines.iter().enumerate().map(|(idx, line)| {
            render_clickable_line(
                s,
                ui,
                idx,
                line,
                s.lexicon.reader_lookup_popover.as_ref(),
                "gr",
                s.practice.graded_reader_show_translation,
                s.settings.tts_state.active_line_idx == Some(idx),
            )
        });
        col()
            .w_full()
            .gap(14.0)
            .child(toolbar)
            .children(right_panel::render_ai_explain_card(s, ui))
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        el().w_full().shrink().min_w(0.0).child(
                            text(&unit.summary)
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary)
                                .w_full()
                                .wrap(),
                        ),
                    )
                    .child(
                        el().w_full().shrink().min_w(0.0).child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text("词态图例：")
                                        .font(theme.font_sm())
                                        .color(theme.color_text_tertiary)
                                        .shrink_by(0.0),
                                )
                                .child(crate::views::common::subtle_tag_pill("蓝色底=陌生", ui))
                                .child(crate::views::common::subtle_tag_pill("琥珀色底=学习中", ui))
                                .child(crate::views::common::subtle_state_pill(
                                    "无底色=已掌握",
                                    ui,
                                )),
                        ),
                    ),
            )
            .children(lines)
    } else {
        col()
            .w_full()
            .gap(14.0)
            .child(toolbar)
            .child(empty_block(ui, "暂无内置精读单元", None))
    };

    page(
        ui,
        Some("专项练 · LingQ 染色精读".to_owned()),
        "分级精读",
        Some("点击任意英文单词即可离线查词、切换词态，所有课程同步高亮".to_owned()),
        None,
        body,
    )
}
