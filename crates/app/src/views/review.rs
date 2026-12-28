use antd_rune::prelude::*;
use rune::{El, col, row};

use crate::state::{AppState, NavRoute};
use crate::views::active_recall::{RecallHost, render_active_recall_body};
use crate::views::common::{card_type_label, elevated_card_pad, page};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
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
    let exit_btn = Button::new("返回今日计划")
        .key("review-exit-btn")
        .on_press(|st: &mut AppState| st.navigate(NavRoute::Learn))
        .build(ui);

    let body = if s.review_recall.challenge.is_some() {
        render_active_recall_body(s, ui, RecallHost::StandaloneReview)
    } else {
        col().child(Text::new("正在准备主动回忆题目...").secondary().build(ui))
    };

    let centered = row().w_full().center().child(
        col().w(820.0).gap(20.0).child(elevated_card_pad(
            Card::new()
                .key("review-card-box")
                .title(format!(
                    "{}卡片 · 主动回忆",
                    card_type_label(card.card_type)
                ))
                .child(body),
            28.0,
            ui,
        )),
    );

    page(
        ui,
        None,
        "复习队列",
        Some(format!(
            "已完成 {} / {total}（剩余 {} 张）",
            s.review_session_done,
            s.review_queue.len()
        )),
        Some(exit_btn),
        centered,
    )
}
