use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{CardType, Rating};
use rune::{El, TextStyle, col, el, row, text};

use crate::events::ErrorScope;
use crate::state::{AppState, NavRoute, format_mm_ss};
use crate::views::common::{card_type_label, elevated_card_pad, page};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();

    let Some(card) = &s.current_review else {
        let empty_result = if s.review_session_done == 0 {
            ResultView::new(ResultStatus::Info, "没有需要复习的卡片")
                .key("review-empty-result")
                .sub_title("在阅读器收藏词句，或在听力页听写，都会生成复习卡片")
                .extra(
                    Button::new("返回今日计划")
                        .key("review-back-today")
                        .primary()
                        .size(ComponentSize::Large)
                        .on_press(|st: &mut AppState| st.navigate(NavRoute::Learn))
                        .build(ui),
                )
                .build(ui)
        } else {
            ResultView::new(ResultStatus::Success, "本轮复习完成")
                .key("review-complete-result")
                .sub_title(format!(
                    "本次已完成 {} 张 · 今日累计 {} 次复习 · 连续学习 {} 天",
                    s.review_session_done, s.stats.reviews_today, s.stats.streak_days
                ))
                .extra(
                    Button::new("返回今日计划")
                        .key("review-back-today")
                        .primary()
                        .size(ComponentSize::Large)
                        .on_press(|st: &mut AppState| st.navigate(NavRoute::Learn))
                        .build(ui),
                )
                .build(ui)
        };
        return page(ui, None, "复习队列", None, None, empty_result);
    };

    let total = s.review_session_done + s.review_queue.len();
    let pct = if total == 0 {
        100.0
    } else {
        (s.review_session_done as f32 / total as f32) * 100.0
    };

    let linked_note = s
        .items
        .iter()
        .find(|i| i.id == card.item_id)
        .and_then(|i| i.note.as_deref());

    let front_body = match card.card_type {
        CardType::Word => {
            let cloze = linked_note.map(|n| make_cloze(n, &card.front));
            let speak_front = card.front.clone();
            col()
                .gap(14.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(
                            Tag::new(card_type_label(card.card_type))
                                .color(TagColor::Processing)
                                .build(ui),
                        )
                        .child(
                            Button::new("朗读发音")
                                .key("rev-word-tts")
                                .size(ComponentSize::Small)
                                .text_btn()
                                .icon(&icons::PLAY_CIRCLE)
                                .on_press(move |st: &mut AppState| st.speak_english(&speak_front))
                                .build(ui),
                        ),
                )
                .child(
                    Text::new(&card.front)
                        .key(format!("rev-word-front-{}", card.id))
                        .copyable_default()
                        .map_part(TypographyPart::Text, |node, _| {
                            node.font(TextStyle::new(28.0, 600.0).lh(36.0))
                        })
                        .build(ui),
                )
                .children(cloze.map(|c| {
                    el()
                        .w_full()
                        .radius(10.0)
                        .fill(theme.color_fill_quaternary)
                        .px(18.0)
                        .py(14.0)
                        .child(Paragraph::new(format!("例句填空：{c}")).secondary().build(ui))
                }))
        }
        CardType::Sentence => col()
            .gap(14.0)
            .child(
                Tag::new(card_type_label(card.card_type))
                    .color(TagColor::Success)
                    .build(ui),
            )
            .child(Text::new("请根据中文提示回忆英文句子：").secondary().build(ui))
            .child(
                el()
                    .w_full()
                    .radius(10.0)
                    .fill(theme.color_fill_quaternary)
                    .px(18.0)
                    .py(16.0)
                    .child(
                        text(&card.front)
                            .font(TextStyle::new(20.0, 600.0).lh(30.0))
                            .color(theme.color_text)
                            .wrap(),
                    ),
            ),
        CardType::Listening => {
            let diff_view = s.review_dictation_diff.as_ref().map(|diff| {
                if diff.passed {
                    Alert::new("听写正确！")
                        .alert_type(AlertType::Success)
                        .show_icon(true)
                        .build(ui)
                } else {
                    Alert::new(format!(
                        "仍有差异 — 缺失: [{}] · 误写/多余: [{}]",
                        diff.missing_words.join(", "),
                        diff.wrong_or_extra_words.join(", ")
                    ))
                    .alert_type(AlertType::Warning)
                    .show_icon(true)
                    .build(ui)
                }
            });
            col()
                .gap(14.0)
                .child(
                    Tag::new(card_type_label(card.card_type))
                        .color(TagColor::Warning)
                        .build(ui),
                )
                .child(
                    row().gap(10.0).center_y().child(
                        Button::new("播放音频片段")
                            .key("review-listen-play")
                            .primary()
                            .icon(&icons::PLAY_CIRCLE)
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| {
                                if let Err(e) = st.play_review_listening_card() {
                                    st.last_error = Some((ErrorScope::Review, e.clone(), false));
                                    st.messages.error(e);
                                }
                            })
                            .build(ui),
                    ),
                )
                .child(
                    row()
                        .gap(10.0)
                        .center_y()
                        .child(
                            Input::new("review-dictation-input", &s.review_dictation_edit)
                                .placeholder("输入你听到的英文句子")
                                .width(420.0)
                                .on_edit(|st: &mut AppState| &mut st.review_dictation_edit)
                                .on_submit(|st: &mut AppState, _| st.check_review_dictation())
                                .build(ui),
                        )
                        .child(
                            Button::new("校验听写")
                                .key("review-dictation-check")
                                .on_press(|st: &mut AppState| st.check_review_dictation())
                                .build(ui),
                        ),
                )
                .children(diff_view)
        }
        CardType::Speaking => {
            let prompt_text = card.front.clone();
            let rec_label = if s.review_is_recording {
                format!("停止录音 ({})", format_mm_ss(s.review_recording_elapsed_ms))
            } else {
                "开始录音".to_owned()
            };
            col()
                .gap(14.0)
                .child(
                    Tag::new(card_type_label(card.card_type))
                        .color(TagColor::Error)
                        .build(ui),
                )
                .child(
                    el()
                        .w_full()
                        .radius(10.0)
                        .fill(theme.color_fill_quaternary)
                        .px(18.0)
                        .py(16.0)
                        .child(
                            text(&card.front)
                                .font(TextStyle::new(20.0, 600.0).lh(30.0))
                                .color(theme.color_text)
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(
                            Button::new("播放示范")
                                .key("review-speaking-demo")
                                .icon(&icons::PLAY_CIRCLE)
                                .size(ComponentSize::Large)
                                .on_press(move |st: &mut AppState| {
                                    st.play_demo_for_text(&prompt_text);
                                })
                                .build(ui),
                        )
                        .child(
                            Button::new(rec_label)
                                .key("review-speaking-record")
                                .primary()
                                .danger(s.review_is_recording)
                                .icon(&icons::AUDIO)
                                .size(ComponentSize::Large)
                                .on_press(|st: &mut AppState| {
                                    st.toggle_review_speaking_recording();
                                })
                                .build(ui),
                        )
                        .children(
                            (s.review_last_recording_path.is_some() && !s.review_is_recording)
                                .then(|| {
                                    Button::new("回放录音")
                                        .key("review-speaking-replay")
                                        .size(ComponentSize::Large)
                                        .on_press(|st: &mut AppState| {
                                            st.play_review_speaking_recording();
                                        })
                                        .build(ui)
                                }),
                        ),
                )
        }
    };

    let answer_block = if s.review_answer_shown {
        let speak_back = card.back.clone();
        col()
            .gap(16.0)
            .child(Divider::new().build(ui))
            .child(
                col()
                    .gap(8.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(Text::new("参考答案").secondary().build(ui))
                            .children((card.card_type != CardType::Word).then(|| {
                                Button::new("朗读")
                                    .key("rev-back-tts")
                                    .size(ComponentSize::Small)
                                    .text_btn()
                                    .icon(&icons::PLAY_CIRCLE)
                                    .on_press(move |st: &mut AppState| st.speak_english(&speak_back))
                                    .build(ui)
                            })),
                    )
                    .child(
                        el()
                            .w_full()
                            .radius(10.0)
                            .fill(theme.color_fill_quaternary)
                            .px(18.0)
                            .py(14.0)
                            .child(
                                Paragraph::new(&card.back)
                                    .key(format!("rev-back-{}", card.id))
                                    .copyable_default()
                                    .build(ui),
                            ),
                    ),
            )
            .child(
                row()
                    .gap(12.0)
                    .child(
                        Button::new("重来")
                            .key("rate-again")
                            .danger(true)
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| st.rate_current_card(Rating::Again))
                            .build(ui),
                    )
                    .child(
                        Button::new("困难")
                            .key("rate-hard")
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| st.rate_current_card(Rating::Hard))
                            .build(ui),
                    )
                    .child(
                        Button::new("良好")
                            .key("rate-good")
                            .primary()
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| st.rate_current_card(Rating::Good))
                            .build(ui),
                    )
                    .child(
                        Button::new("简单")
                            .key("rate-easy")
                            .size(ComponentSize::Large)
                            .on_press(|st: &mut AppState| st.rate_current_card(Rating::Easy))
                            .build(ui),
                    ),
            )
    } else {
        row().child(
            Button::new("显示答案")
                .key("review-show-answer")
                .primary()
                .size(ComponentSize::Large)
                .on_press(|st: &mut AppState| st.review_answer_shown = true)
                .build(ui),
        )
    };

    let exit_btn = Button::new("返回今日计划")
        .key("review-exit-btn")
        .on_press(|st: &mut AppState| st.navigate(NavRoute::Learn))
        .build(ui);

    let centered = row().w_full().center().child(
        col()
            .w(780.0)
            .gap(20.0)
            .child(Progress::new(pct).build(ui))
            .child(elevated_card_pad(
                Card::new()
                    .key("review-card-box")
                    .title(format!("{}卡片", card_type_label(card.card_type)))
                    .child(col().gap(20.0).child(front_body).child(answer_block)),
                32.0,
                ui,
            )),
    );

    page(
        ui,
        None,
        "复习队列",
        Some(format!(
            "进度 {} / {}（剩余 {} 张）",
            s.review_session_done,
            total,
            s.review_queue.len()
        )),
        Some(exit_btn),
        centered,
    )
}

fn make_cloze(sentence: &str, target: &str) -> String {
    let target_trim = target.trim();
    if target_trim.is_empty() {
        return sentence.to_owned();
    }
    let lower_sent = sentence.to_ascii_lowercase();
    let lower_target = target_trim.to_ascii_lowercase();
    if let Some(pos) = lower_sent.find(&lower_target) {
        let mut out = String::new();
        out.push_str(&sentence[..pos]);
        out.push_str("____");
        out.push_str(&sentence[pos + lower_target.len()..]);
        out
    } else {
        sentence.to_owned()
    }
}
