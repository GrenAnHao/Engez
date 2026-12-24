use std::collections::HashSet;

use antd_rune::icons;
use antd_rune::prelude::*;
use chrono::{Datelike, Weekday};
use rune::{El, TextStyle, col, el, row, text};

use crate::state::{AppState, format_mm_ss};
use crate::views::common::{KpiItem, elevated_card_pad, empty_block, kpi_row, page, soft_shadow};

pub fn view(s: &AppState, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let now = chrono::Local::now();
    let weekday = match now.weekday() {
        Weekday::Mon => "星期一",
        Weekday::Tue => "星期二",
        Weekday::Wed => "星期三",
        Weekday::Thu => "星期四",
        Weekday::Fri => "星期五",
        Weekday::Sat => "星期六",
        Weekday::Sun => "星期日",
    };
    let date_eyebrow = format!("{}月{}日 · {weekday}", now.month(), now.day());
    let speaking_dur = format_mm_ss(s.stats.speaking_duration_ms_today.max(0) as u64);

    let refresh_btn = Button::new("刷新")
        .key("today-refresh-btn")
        .icon(&icons::RELOAD)
        .on_press(|st: &mut AppState| st.refresh_all())
        .build(ui);

    let mut unique_review_ids = HashSet::new();
    let mut new_in_queue = 0usize;
    for card in s.plan.due_cards.iter().chain(s.plan.new_cards.iter()) {
        if unique_review_ids.insert(card.id) && card.reps == 0 {
            new_in_queue += 1;
        }
    }
    let total_to_review = unique_review_ids.len();

    let hero = if total_to_review > 0 {
        soft_shadow(
            el().key("today-cta-card")
                .w_full()
                .radius(12.0)
                .fill(theme.primary.bg)
                .border(1.0, theme.primary.border)
                .px(28.0)
                .py(24.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(16.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(6.0)
                                .child(
                                    text(format!("今天有 {total_to_review} 张卡片待复习"))
                                        .font(TextStyle::new(20.0, 600.0).lh(28.0))
                                        .color(theme.color_text)
                                        .wrap(),
                                )
                                .child(
                                    text(format!(
                                        "其中新卡 {new_in_queue} 张 · 按 FSRS 记忆曲线自动排期"
                                    ))
                                    .font(theme.font_base())
                                    .color(theme.color_text_secondary)
                                    .wrap(),
                                ),
                        )
                        .child(
                            el().shrink_by(0.0).child(
                                Button::new(format!("开始复习（{total_to_review} 张）"))
                                    .key("today-start-review")
                                    .primary()
                                    .icon(&icons::PLAY_CIRCLE)
                                    .size(ComponentSize::Large)
                                    .on_press(|st: &mut AppState| st.start_review_queue())
                                    .build(ui),
                            ),
                        ),
                ),
            theme,
        )
    } else {
        let icon_badge = el()
            .w(44.0)
            .h(44.0)
            .radius(10.0)
            .fill(theme.primary.bg)
            .center()
            .child(
                AntIcon::new(&icons::BULB)
                    .size(20.0)
                    .color(theme.primary.base)
                    .build(ui),
            );
        soft_shadow(
            el().key("today-empty-review-alert")
                .w_full()
                .radius(12.0)
                .fill(theme.color_bg_container)
                .border(1.0, theme.color_border_secondary)
                .px(28.0)
                .py(24.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .gap(16.0)
                        .child(
                            row()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(16.0)
                                .center_y()
                                .child(icon_badge)
                                .child(
                                    col()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .gap(4.0)
                                        .child(
                                            text("今天还没有待复习的卡片")
                                                .font(TextStyle::new(18.0, 600.0).lh(26.0))
                                                .color(theme.color_text),
                                        )
                                        .child(
                                            Paragraph::new(
                                                "去材料库阅读并收藏词句，或在听力页听写错句，系统会自动加入复习队列。",
                                            )
                                            .secondary()
                                            .build(ui),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .shrink_by(0.0)
                                .gap(10.0)
                                .center_y()
                                .child(
                                    Button::new("去阅读材料")
                                        .key("today-go-materials")
                                        .primary()
                                        .on_press(|st: &mut AppState| {
                                            st.open_practice(crate::state::PracticeTab::MyMaterials)
                                        })
                                        .build(ui),
                                )
                                .child(
                                    Button::new("查看复习队列")
                                        .key("today-start-review")
                                        .on_press(|st: &mut AppState| st.start_review_queue())
                                        .build(ui),
                                ),
                        ),
                ),
            theme,
        )
    };

    let kpis = kpi_row(
        ui,
        vec![
            KpiItem {
                label: "到期卡",
                value: s.plan.due_cards.len().to_string(),
                hint: Some("今日需巩固"),
                icon: &icons::CLOCK_CIRCLE,
                accent_bg: theme.primary.bg,
                accent_fg: theme.primary.base,
            },
            KpiItem {
                label: "新卡",
                value: s.plan.new_cards.len().to_string(),
                hint: Some("每日上限 20"),
                icon: &icons::PLUS_CIRCLE,
                accent_bg: theme.success.bg,
                accent_fg: theme.success.base,
            },
            KpiItem {
                label: "今日已复习",
                value: s.stats.reviews_today.to_string(),
                hint: Some("累计完成次数"),
                icon: &icons::CHECK_CIRCLE,
                accent_bg: theme.info.bg,
                accent_fg: theme.info.base,
            },
            KpiItem {
                label: "口语时长",
                value: speaking_dur,
                hint: Some("今日录音累计"),
                icon: &icons::AUDIO,
                accent_bg: theme.warning.bg,
                accent_fg: theme.warning.base,
            },
        ],
    );

    let listening_body = if s.plan.listening_segments.is_empty() {
        empty_block(
            ui,
            "暂无待练习听力片段",
            Some(
                Button::new("前往听力导入")
                    .key("today-go-listening")
                    .on_press(|st: &mut AppState| st.open_practice(crate::state::PracticeTab::Listening))
                    .build(ui),
            ),
        )
    } else {
        let len = s.plan.listening_segments.len();
        col()
            .w_full()
            .gap(4.0)
            .children(
                s.plan
                    .listening_segments
                    .iter()
                    .enumerate()
                    .flat_map(|(idx, seg)| {
                        let mat_id = seg.material_id;
                        let seg_id = seg.id;
                        let mat_title = s
                            .materials
                            .iter()
                            .find(|m| m.id == mat_id)
                            .map(|m| m.title.as_str())
                            .unwrap_or("听力材料");
                        let start = format_mm_ss(seg.start_ms.max(0) as u64);
                        let time_pill = el()
                            .px(6.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(theme.color_fill_tertiary)
                            .child(
                                text(start)
                                    .font(theme.font_tabular(12.0))
                                    .color(theme.color_text_secondary),
                            );
                        let item_el = row()
                            .w_full()
                            .px(12.0)
                            .py(12.0)
                            .radius(8.0)
                            .hover_fill(theme.color_fill_quaternary)
                            .justify_between()
                            .center_y()
                            .gap(12.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(6.0)
                                    .child(
                                        row()
                                            .gap(8.0)
                                            .center_y()
                                            .child(time_pill)
                                            .child(
                                                text(mat_title)
                                                    .font(theme.font_sm())
                                                    .color(theme.color_text_tertiary),
                                            ),
                                    )
                                    .child(
                                        text(&seg.text)
                                            .font(theme.font_base())
                                            .color(theme.color_text)
                                            .wrap(),
                                    ),
                            )
                            .child(
                                Button::new("去听写")
                                    .key(format!("today-listen-{seg_id}"))
                                    .size(ComponentSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.open_listening_from_plan(mat_id, seg_id);
                                    })
                                    .build(ui),
                            );
                        let sep = (idx + 1 < len)
                            .then(|| el().w_full().h(1.0).fill(theme.color_split));
                        std::iter::once(item_el).chain(sep)
                    }),
            )
    };

    let speaking_body = if s.plan.speaking_prompts.is_empty() {
        empty_block(
            ui,
            "暂无待练习口语话题",
            Some(
                Button::new("前往口语")
                    .key("today-go-speaking")
                    .on_press(|st: &mut AppState| st.open_practice(crate::state::PracticeTab::Speaking))
                    .build(ui),
            ),
        )
    } else {
        let len = s.plan.speaking_prompts.len();
        col()
            .w_full()
            .gap(4.0)
            .children(
                s.plan
                    .speaking_prompts
                    .iter()
                    .enumerate()
                    .flat_map(|(idx, item)| {
                        let item_id = item.id;
                        let item_el = row()
                            .w_full()
                            .px(12.0)
                            .py(12.0)
                            .radius(8.0)
                            .hover_fill(theme.color_fill_quaternary)
                            .justify_between()
                            .center_y()
                            .gap(12.0)
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .child(
                                        text(&item.text)
                                            .font(theme.font_base())
                                            .color(theme.color_text)
                                            .wrap(),
                                    ),
                            )
                            .child(
                                Button::new("去跟读")
                                    .key(format!("today-speak-{item_id}"))
                                    .size(ComponentSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.open_speaking_from_plan(item_id);
                                    })
                                    .build(ui),
                            );
                        let sep = (idx + 1 < len)
                            .then(|| el().w_full().h(1.0).fill(theme.color_split));
                        std::iter::once(item_el).chain(sep)
                    }),
            )
    };

    let suggestions = Row::new()
        .gutter(20.0, 20.0)
        .cols([
            Col::new(
                12,
                elevated_card_pad(
                    Card::new()
                        .key("today-listening-card")
                        .title(format!(
                            "今日听力建议（{} 句）",
                            s.plan.listening_segments.len()
                        ))
                        .child(listening_body),
                    20.0,
                    ui,
                ),
            ),
            Col::new(
                12,
                elevated_card_pad(
                    Card::new()
                        .key("today-speaking-card")
                        .title(format!(
                            "今日口语建议（{} 题）",
                            s.plan.speaking_prompts.len()
                        ))
                        .child(speaking_body),
                    20.0,
                    ui,
                ),
            ),
        ])
        .build(ui);

    let body = col()
        .w_full()
        .gap(24.0)
        .child(hero)
        .child(kpis)
        .child(suggestions);

    page(
        ui,
        Some(date_eyebrow),
        "今日计划",
        None,
        Some(refresh_btn),
        body,
    )
}
