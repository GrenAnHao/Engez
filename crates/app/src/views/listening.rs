use antd_rune::desktop::{
    FilePicker, GridColumn, GridRowClickEvent, GridRows, TimeBar, VirtualDataGrid,
};
use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{LISTENING_CAUSE_TAGS, ShadowingSourceKind};
use rune::{El, col, el, row, text};
use uuid::Uuid;

use crate::events::ErrorScope;
use crate::state::{AppState, SegmentPracticeStatus, format_mm_ss};
use crate::views::common::{
    elevated_card, elevated_card_pad, empty_block, page, render_wavy_diff_panel, wavy_error_input,
};

#[derive(Clone, Debug)]
struct SegmentRow {
    id: String,
    index: String,
    start_time: String,
    text: String,
    status: String,
    raw_id: Uuid,
}

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();

    let audio_mats: Vec<_> = s
        .practice
        .materials
        .iter()
        .filter(|m| {
            m.audio_path.is_some()
                || s.practice
                    .segments_by_material
                    .get(&m.id)
                    .is_some_and(|segs| !segs.is_empty())
        })
        .collect();

    let extra = (!audio_mats.is_empty()).then(|| {
        let options: Vec<SelectOption> = audio_mats
            .iter()
            .map(|m| SelectOption::new(m.id.to_string(), m.title.clone()))
            .collect();
        let selected = s.practice.listening_material_id.map(|id| id.to_string());
        row()
            .gap(10.0)
            .center_y()
            .child(
                Select::new("listening-material-select", options)
                    .value(selected.as_deref())
                    .width(260.0)
                    .on_choose::<AppState>(|st, v, _| {
                        if let Ok(id) = Uuid::parse_str(v) {
                            st.select_listening_material(id);
                        }
                    })
                    .build(ui),
            )
            .children(s.practice.listening_material_id.into_iter().map(|mid| {
                antd_rune::feedback::Popconfirm::uncontrolled(
                    format!("listening-delete-material-pop-{}", mid),
                    "删除当前听力材料？",
                    Button::new("删除材料")
                        .key(format!("listening-delete-material-btn-{}", mid))
                        .size(ComponentSize::Small)
                        .text_btn()
                        .danger(true)
                        .build(ui),
                )
                .description("将删除该材料与字幕片段；已收藏的词句与复习卡会保留。仅自动回收本应用目录内无其他引用的复制音频文件，外部原文件绝不删除。")
                .ok_text("删除")
                .cancel_text("取消")
                .ok_danger(true)
                .disabled(s.backup.pending_deletions > 0)
                .on_confirm(move |st: &mut AppState, _tx| st.request_delete_material(mid))
                .build(ui)
            }))
            .child(
                Button::new(if s.practice.listening_import_open {
                    "收起导入"
                } else {
                    "导入新材料"
                })
                .key("listening-toggle-import")
                .primary()
                .icon(&icons::PLUS)
                .on_press(|st: &mut AppState| {
                    st.practice.listening_import_open = !st.practice.listening_import_open;
                })
                .build(ui),
            )
    });

    let show_import = audio_mats.is_empty() || s.practice.listening_import_open;
    let import_card = show_import.then(|| {
        elevated_card(
            Card::new()
                .key("listening-import-card")
                .title("导入音频与字幕（SRT / VTT）")
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(
                            Input::new(
                                "listening-import-title",
                                &s.practice.listening_import_title_edit,
                            )
                            .placeholder("材料标题（可选）")
                            .width(200.0)
                            .on_edit(|st: &mut AppState| {
                                &mut st.practice.listening_import_title_edit
                            })
                            .build(ui),
                        )
                        .child(
                            FilePicker::new("listening-audio-picker")
                                .label("选择音频")
                                .allowed_extensions(["mp3", "wav", "m4a", "ogg", "flac"])
                                .on_change::<AppState>(|st, paths, _| {
                                    st.practice.listening_import_audio_path =
                                        paths.first().cloned();
                                })
                                .build(ui),
                        )
                        .child(
                            FilePicker::new("listening-sub-picker")
                                .label("选择字幕")
                                .allowed_extensions(["srt", "vtt"])
                                .on_change::<AppState>(|st, paths, _| {
                                    st.practice.listening_import_sub_path = paths.first().cloned();
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new("导入听力材料")
                                .key("listening-import-btn")
                                .primary()
                                .disabled(
                                    s.practice.listening_import_audio_path.is_none()
                                        || s.practice.listening_import_sub_path.is_none(),
                                )
                                .on_press(|st: &mut AppState| {
                                    if let (Some(audio), Some(sub)) = (
                                        st.practice.listening_import_audio_path.clone(),
                                        st.practice.listening_import_sub_path.clone(),
                                    ) {
                                        let title =
                                            st.practice.listening_import_title_edit.text.clone();
                                        st.import_audio_and_subtitles(title, audio, sub);
                                    }
                                })
                                .build(ui),
                        ),
                ),
            ui,
        )
    });

    let error_banner = s
        .last_error
        .as_ref()
        .filter(|(sc, _, _)| *sc == ErrorScope::Listening)
        .map(|(_, msg, _)| {
            Alert::new(msg)
                .key("listening-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .action(
                    Button::new("关闭")
                        .key("listening-error-dismiss")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.last_error = None)
                        .build(ui),
                )
                .build(ui)
        });

    let main_body = if audio_mats.is_empty() {
        col()
            .w_full()
            .gap(20.0)
            .children(import_card)
            .children(error_banner)
            .child(empty_block(
                ui,
                "尚无听力材料，请先导入音频与 SRT / VTT 字幕",
                None,
            ))
    } else {
        let dur_ms = s.practice.listening_duration_ms.max(10_000) as i64;
        let time_bar = TimeBar::new("listening-timebar")
            .bounds_ms(0, dur_ms)
            .window_ms(0, dur_ms)
            .span_limits(1_000, dur_ms)
            .selected_ms(s.practice.listening_position_ms as i64)
            .track_height(48.0)
            .on_time_change::<AppState>(|st, ts_ms, _| {
                st.seek_listening_ms(ts_ms);
            })
            .build(ui);

        let controls = row()
            .gap(20.0)
            .center_y()
            .child(
                Button::new(if s.practice.listening_is_playing {
                    "暂停"
                } else {
                    "播放 / 继续"
                })
                .key("listening-play-toggle")
                .primary()
                .icon(if s.practice.listening_is_playing {
                    &icons::PAUSE_CIRCLE
                } else {
                    &icons::PLAY_CIRCLE
                })
                .on_press(|st: &mut AppState| st.toggle_listening_play_pause())
                .build(ui),
            )
            .child(
                text(format!(
                    "{} / {}",
                    format_mm_ss(s.practice.listening_position_ms),
                    format_mm_ss(s.practice.listening_duration_ms)
                ))
                .font(theme.font_tabular(14.0))
                .color(theme.color_text),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(Text::new("单句循环").secondary().build(ui))
                    .child(
                        Switch::new("listening-loop-switch", s.practice.listening_loop)
                            .on_change(|st: &mut AppState| {
                                let next = !st.practice.listening_loop;
                                st.set_listening_loop(next);
                            })
                            .build(ui),
                    ),
            )
            .child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(
                        text(format!(
                            "材料语速 {:.2}×",
                            s.practice.listening_material_rate
                        ))
                        .font(theme.font_tabular(13.0))
                        .color(theme.color_text_secondary),
                    )
                    .child(
                        Slider::new("listening-rate-slider", s.practice.listening_material_rate)
                            .min(0.5)
                            .max(1.5)
                            .step(0.05)
                            .width(170.0)
                            .on_change::<AppState>(|st, v, _| st.set_listening_material_rate(v))
                            .on_change_complete::<AppState>(|st, v, _| {
                                st.commit_listening_material_rate_preference(v)
                            })
                            .build(ui),
                    ),
            );

        let player_card = elevated_card_pad(
            Card::new()
                .key("listening-player-card")
                .child(col().w_full().gap(16.0).child(time_bar).child(controls)),
            20.0,
            ui,
        );

        let rows: Vec<SegmentRow> = s
            .practice
            .listening_segments
            .iter()
            .map(|seg| {
                let status = match s.practice.listening_segment_status.get(&seg.id) {
                    Some(SegmentPracticeStatus::Passed) => "通过",
                    Some(SegmentPracticeStatus::Failed(_)) => "待复习",
                    _ => "未练",
                };
                let masked = s.practice.listening_dictating_segment_id == Some(seg.id);
                SegmentRow {
                    id: seg.id.to_string(),
                    index: (seg.idx + 1).to_string(),
                    start_time: format_start_time(seg.start_ms.max(0) as u64),
                    text: if masked {
                        "（听写中，已隐藏原文）".to_owned()
                    } else {
                        seg.text.clone()
                    },
                    status: status.to_owned(),
                    raw_id: seg.id,
                }
            })
            .collect();

        let cols = vec![
            GridColumn::text("index", "序号", |r: &SegmentRow| r.index.clone()).width(88.0),
            GridColumn::text("start_time", "起始时间", |r: &SegmentRow| {
                r.start_time.clone()
            })
            .width(104.0),
            GridColumn::text("text", "文本", |r: &SegmentRow| r.text.clone())
                .width(340.0)
                .flex(1.0)
                .show_overflow_tooltip(true),
            GridColumn::new("status", "状态")
                .width(150.0)
                .cell_text(|r: &SegmentRow, _| r.status.clone())
                .render(|r: &SegmentRow, _, cell_cx| {
                    let seg_id = r.raw_id;
                    let tag_color = match r.status.as_str() {
                        "通过" => TagColor::Success,
                        "待复习" => TagColor::Warning,
                        _ => TagColor::Default,
                    };
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(Tag::new(&r.status).color(tag_color).build(cell_cx))
                        .child(
                            Button::new("听写")
                                .key(format!("seg-dictate-btn-{seg_id}"))
                                .size(ComponentSize::Small)
                                .on_press(move |st: &mut AppState| {
                                    st.practice.listening_dictating_segment_id = Some(seg_id);
                                    st.practice.listening_dictation_edit =
                                        rune::TextEdit::default();
                                    st.play_listening_segment(seg_id);
                                })
                                .build(cell_cx),
                        )
                }),
        ];

        let selected_ids: Vec<String> = s
            .practice
            .listening_active_segment_id
            .map(|id| vec![id.to_string()])
            .unwrap_or_default();

        let grid = VirtualDataGrid::new(
            "listening-segments-grid",
            cols,
            GridRows::from(rows),
            |r: &SegmentRow| r.id.clone(),
        )
        .selection_mode(SelectionMode::Single)
        .selected_row_ids(selected_ids)
        .height(420.0)
        .on_row_click::<AppState>(|st, ev: &GridRowClickEvent, _| {
            if let Ok(id) = Uuid::parse_str(&ev.row_id) {
                st.play_listening_segment(id);
            }
        })
        .build(ui);

        let segments_card = elevated_card_pad(
            Card::new().key("listening-segments-card").child(grid),
            12.0,
            ui,
        );

        let dictation_panel = s
            .practice
            .listening_dictating_segment_id
            .and_then(|seg_id| {
                let seg = s
                    .practice
                    .listening_segments
                    .iter()
                    .find(|x| x.id == seg_id)?;
                let last_attempt = s
                    .practice
                    .listening_dictation_last_attempt
                    .get(&seg_id)
                    .map(String::as_str);
                let is_passed = matches!(
                    s.practice.listening_segment_status.get(&seg_id),
                    Some(SegmentPracticeStatus::Passed)
                );
                let current_error_ranges: Vec<std::ops::Range<usize>> =
                    match s.practice.listening_segment_status.get(&seg_id) {
                        Some(SegmentPracticeStatus::Failed(diff))
                            if last_attempt
                                == Some(s.practice.listening_dictation_edit.text.as_str()) =>
                        {
                            diff.wrong_actual_ranges.clone()
                        }
                        _ => Vec::new(),
                    };
                let diff_feedback = match s.practice.listening_segment_status.get(&seg_id) {
                    Some(SegmentPracticeStatus::Passed) => Some(
                        Alert::new("听写正确！")
                            .alert_type(AlertType::Success)
                            .show_icon(true)
                            .build(ui),
                    ),
                    Some(SegmentPracticeStatus::Failed(diff)) => {
                        let attempt_text = last_attempt
                            .unwrap_or(s.practice.listening_dictation_edit.text.as_str());
                        let override_btn = Button::new("我答对了，标记通过")
                            .key("listening-dictation-override")
                            .size(ComponentSize::Small)
                            .on_press(move |st: &mut AppState| {
                                st.override_listening_dictation_passed(seg_id);
                            })
                            .build(ui);
                        let cause_bar = s
                            .mistakes
                            .ui
                            .last_imported_listening_mistake_id
                            .get(&seg_id)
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
                                            format!("li-cause-{tag_key}"),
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
                                    attempt_text,
                                    &seg.text,
                                    diff,
                                    Some("已自动生成听力复习卡片"),
                                    Some(override_btn),
                                ))
                                .children(cause_bar),
                        )
                    }
                    _ => None,
                };
                Some(elevated_card_pad(
                    Card::new()
                        .key("listening-dictation-card")
                        .title(format!("正在听写第 {} 句", seg.idx + 1))
                        .child(
                            col()
                                .gap(12.0)
                                .child(
                                    row()
                                        .w_full()
                                        .gap(10.0)
                                        .center_y()
                                        .child(el().grow(1.0).min_w(0.0).child(wavy_error_input(
                                            ui,
                                            "listening-dictation-input",
                                            &s.practice.listening_dictation_edit,
                                            "输入你听到的英文句子",
                                            &current_error_ranges,
                                            is_passed,
                                            |st: &mut AppState| {
                                                &mut st.practice.listening_dictation_edit
                                            },
                                            move |st: &mut AppState, _| {
                                                let attempt = st
                                                    .practice
                                                    .listening_dictation_edit
                                                    .text
                                                    .clone();
                                                st.submit_listening_dictation(seg_id, attempt);
                                            },
                                        )))
                                        .child(
                                            Button::new("提交比对")
                                                .key("listening-dictation-submit")
                                                .primary()
                                                .on_press(move |st: &mut AppState| {
                                                    let attempt = st
                                                        .practice
                                                        .listening_dictation_edit
                                                        .text
                                                        .clone();
                                                    st.submit_listening_dictation(seg_id, attempt);
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("重播")
                                                .key("listening-dictation-replay")
                                                .on_press(move |st: &mut AppState| {
                                                    st.play_listening_segment(seg_id);
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("送去跟读对比")
                                                .key("listening-send-shadowing")
                                                .icon(&icons::AUDIO)
                                                .on_press({
                                                    let txt = seg.text.clone();
                                                    let tr = seg.translation.clone();
                                                    let audio_path = s
                                                        .practice
                                                        .listening_material_id
                                                        .and_then(|mid| {
                                                            s.practice
                                                                .materials
                                                                .iter()
                                                                .find(|m| m.id == mid)
                                                        })
                                                        .and_then(|m| m.audio_path.clone())
                                                        .map(std::path::PathBuf::from);
                                                    let bounds = Some((
                                                        seg.start_ms.max(0) as u64,
                                                        seg.end_ms.max(0) as u64,
                                                    ));
                                                    move |st: &mut AppState| {
                                                        st.open_shadowing_with_target(
                                                            ShadowingSourceKind::Listening,
                                                            txt.clone(),
                                                            tr.clone(),
                                                            audio_path.clone(),
                                                            bounds,
                                                        );
                                                    }
                                                })
                                                .build(ui),
                                        )
                                        .child(
                                            Button::new("收起")
                                                .key("listening-dictation-close")
                                                .on_press(|st: &mut AppState| {
                                                    st.practice.listening_dictating_segment_id =
                                                        None;
                                                })
                                                .build(ui),
                                        ),
                                )
                                .children(diff_feedback),
                        ),
                    20.0,
                    ui,
                ))
            });

        col()
            .w_full()
            .gap(20.0)
            .children(import_card)
            .children(error_banner)
            .child(player_card)
            .child(segments_card)
            .children(dictation_panel)
    };

    let subtitle = (!audio_mats.is_empty()).then(|| format!("共 {} 个听力材料", audio_mats.len()));

    page(ui, None, "听力", subtitle, extra, main_body)
}

fn format_start_time(ms: u64) -> String {
    let tenths = (ms % 1000) / 100;
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}
