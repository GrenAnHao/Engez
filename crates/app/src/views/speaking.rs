use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::ItemKind;
use rune::{El, TextStyle, col, el, row, text};
use uuid::Uuid;

use crate::events::{AsyncStatus, ErrorScope};
use crate::state::{AppState, format_mm_ss};
use crate::views::common::{elevated_card_pad, empty_block, page, render_recording_level_meter};
use crate::views::right_panel;

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();

    let prompt_items: Vec<_> = s
        .lexicon
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::SpeakingPrompt)
        .collect();

    let prompt_options: Vec<SelectOption> = prompt_items
        .iter()
        .map(|i| SelectOption::new(i.id.to_string(), truncate(&i.text, 72)))
        .collect();
    let selected_prompt_val = s
        .practice
        .speaking_selected_item_id
        .map(|id| id.to_string());
    let selected_translation = s
        .practice
        .speaking_selected_item_id
        .and_then(|id| s.lexicon.items.iter().find(|i| i.id == id))
        .and_then(|i| i.translation.as_deref())
        .filter(|t| !t.trim().is_empty());

    let mut seg_options = Vec::new();
    for mat in &s.practice.materials {
        if let Some(segs) = s.practice.segments_by_material.get(&mat.id) {
            for seg in segs {
                seg_options.push(SelectOption::new(
                    format!("{}|{}", mat.id, seg.id),
                    format!("[{}] {}", mat.title, truncate(&seg.text, 56)),
                ));
            }
        }
    }

    let has_target = !s.practice.speaking_target_text.trim().is_empty();
    let show_source = !has_target || s.practice.speaking_source_open;

    let source_picker = show_source.then(|| {
        col()
            .gap(12.0)
            .child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(Text::new("选择话题").secondary().build(ui))
                    .child(
                        Select::new("speaking-prompt-select", prompt_options)
                            .value(selected_prompt_val.as_deref())
                            .placeholder("选择已有口语话题")
                            .width(400.0)
                            .on_choose::<AppState>(|st, v, _| {
                                if let Ok(id) = Uuid::parse_str(v) {
                                    st.select_speaking_prompt_item(id);
                                    st.practice.speaking_source_open = false;
                                }
                            })
                            .build(ui),
                    ),
            )
            .children((!seg_options.is_empty()).then(|| {
                row()
                    .gap(10.0)
                    .center_y()
                    .child(Text::new("材料选句").secondary().build(ui))
                    .child(
                        Select::new("speaking-segment-select", seg_options)
                            .placeholder("选择材料片段作为目标句")
                            .width(400.0)
                            .on_choose::<AppState>(|st, v, _| {
                                if let Some((mat_s, seg_s)) = v.split_once('|')
                                    && let (Ok(mat_id), Ok(seg_id)) =
                                        (Uuid::parse_str(mat_s), Uuid::parse_str(seg_s))
                                {
                                    st.select_speaking_from_segment(mat_id, seg_id);
                                }
                            })
                            .build(ui),
                    )
            }))
            .child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(Text::new("自定义").secondary().build(ui))
                    .child(
                        Input::new(
                            "speaking-custom-input",
                            &s.practice.speaking_custom_prompt_edit,
                        )
                        .placeholder("输入自定义英文目标句")
                        .width(400.0)
                        .on_edit(|st: &mut AppState| &mut st.practice.speaking_custom_prompt_edit)
                        .on_submit(|st: &mut AppState, _| {
                            let val = st.practice.speaking_custom_prompt_edit.text.clone();
                            st.add_custom_speaking_prompt(val);
                        })
                        .build(ui),
                    )
                    .child(
                        Button::new("设为目标句")
                            .key("speaking-custom-add-btn")
                            .on_press(|st: &mut AppState| {
                                let val = st.practice.speaking_custom_prompt_edit.text.clone();
                                st.add_custom_speaking_prompt(val);
                            })
                            .build(ui),
                    ),
            )
            .child(Divider::new().build(ui))
    });

    let rec_label = if s.practice.speaking_is_recording {
        format!(
            "停止录音 ({})",
            format_mm_ss(s.practice.speaking_recording_elapsed_ms)
        )
    } else {
        "开始录音".to_owned()
    };

    let misc_error = s
        .last_error
        .as_ref()
        .filter(|(sc, _, _)| {
            *sc == ErrorScope::Speaking
                && !matches!(s.practice.speaking_status, AsyncStatus::Error { .. })
        })
        .map(|(_, msg, _)| {
            Alert::new(msg)
                .key("speaking-misc-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .action(
                    Button::new("关闭")
                        .key("speaking-misc-error-dismiss")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.last_error = None)
                        .build(ui),
                )
                .build(ui)
        });

    let has_status_detail = !matches!(s.practice.speaking_status, AsyncStatus::Idle)
        || s.practice.speaking_transcript.is_some()
        || misc_error.is_some();

    let status_block = if has_status_detail {
        col()
            .gap(12.0)
            .child(Divider::new().build(ui))
            .children(match &s.practice.speaking_status {
                AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
                AsyncStatus::Error { message, retryable } => {
                    let mut alert = Alert::new(message)
                        .key("speaking-error-alert")
                        .alert_type(AlertType::Error)
                        .show_icon(true);
                    if *retryable && s.practice.pending_speaking_retry.is_some() {
                        alert = alert.action(
                            Button::new("重试")
                                .key("speaking-retry-btn")
                                .size(ComponentSize::Small)
                                .on_press(|st: &mut AppState| st.retry_last_speaking())
                                .build(ui),
                        );
                    }
                    Some(alert.build(ui))
                }
                AsyncStatus::Ready(fb) => Some(
                    Alert::new(format!(
                        "已完成表达与语法分析，共 {} 条改进建议（详情见右侧辅助面板）",
                        fb.issues.len()
                    ))
                    .alert_type(AlertType::Success)
                    .show_icon(true)
                    .build(ui),
                ),
                AsyncStatus::Idle => None,
            })
            .children(misc_error)
            .children(s.practice.speaking_transcript.as_deref().map(|t| {
                col()
                    .gap(6.0)
                    .child(Text::new("转写文本").secondary().build(ui))
                    .child(
                        el().w_full()
                            .radius(10.0)
                            .fill(theme.color_fill_quaternary)
                            .px(18.0)
                            .py(14.0)
                            .child(
                                text(t)
                                    .font(theme.font_base())
                                    .color(theme.color_text)
                                    .wrap(),
                            ),
                    )
            }))
    } else {
        col().child(
            Paragraph::new("停止录音后自动转写并分析表达与语法（不做音素评分）。")
                .secondary()
                .build(ui),
        )
    };

    let target_body = if has_target {
        let quote_box = el()
            .w_full()
            .radius(12.0)
            .fill(theme.color_fill_quaternary)
            .padding(24.0)
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(10.0)
                    .child(
                        text(&s.practice.speaking_target_text)
                            .font(TextStyle::new(20.0, 600.0).lh(30.0))
                            .color(theme.color_text)
                            .wrap(),
                    )
                    .children(selected_translation.map(|tr| {
                        text(tr)
                            .font(theme.font_base())
                            .color(theme.color_text_secondary)
                            .wrap()
                    })),
            );

        col()
            .gap(20.0)
            .child(quote_box)
            .child(
                row()
                    .gap(12.0)
                    .center_y()
                    .child(
                        Button::new("播放示范")
                            .key("speaking-play-demo-btn")
                            .icon(&icons::PLAY_CIRCLE)
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| st.play_speaking_demo())
                            .build(ui),
                    )
                    .child(
                        Button::new(rec_label)
                            .key("speaking-record-toggle-btn")
                            .primary()
                            .danger(s.practice.speaking_is_recording)
                            .icon(&icons::AUDIO)
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| {
                                if st.practice.speaking_is_recording {
                                    if let Err(e) = st.stop_speaking_recording() {
                                        st.last_error =
                                            Some((ErrorScope::Speaking, e.clone(), false));
                                        st.messages.error(e);
                                    }
                                } else if let Err(e) = st.start_speaking_recording() {
                                    st.last_error = Some((ErrorScope::Speaking, e.clone(), false));
                                    st.messages.error(e);
                                }
                            })
                            .build(ui),
                    )
                    .children(
                        (s.practice.speaking_last_audio_path.is_some()
                            && !s.practice.speaking_is_recording)
                            .then(|| {
                                Button::new("回放上次录音")
                                    .key("speaking-replay-btn")
                                    .size(ComponentSize::Large)
                                    .on_press(|st: &mut AppState| st.play_last_speaking_recording())
                                    .build(ui)
                            }),
                    ),
            )
            .children(s.practice.speaking_is_recording.then(|| {
                render_recording_level_meter(
                    ui,
                    s.recording_level,
                    s.practice.speaking_recording_elapsed_ms,
                )
            }))
            .child(status_block)
    } else {
        empty_block(ui, "正在加载示例话题，或展开上方输入自定义目标句", None)
    };

    let practice_card = elevated_card_pad(
        Card::new()
            .key("speaking-practice-card")
            .title("跟读练习")
            .extra(
                Button::new(if show_source && has_target {
                    "收起选择"
                } else {
                    "更换目标句"
                })
                .key("speaking-toggle-source")
                .on_press(|st: &mut AppState| {
                    st.practice.speaking_source_open = !st.practice.speaking_source_open
                })
                .build(ui),
            )
            .child(col().gap(20.0).children(source_picker).child(target_body)),
        32.0,
        ui,
    );

    page(
        ui,
        None,
        "口语",
        None,
        None,
        col()
            .w_full()
            .gap(20.0)
            .child(practice_card)
            .children(right_panel::render_speaking_feedback_card(s, ui)),
    )
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
