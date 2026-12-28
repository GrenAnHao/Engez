use antd_rune::prelude::*;
use chrono::Datelike;
use english_core::ActivityHeatmap;
use rune::{El, LineCap, Shape, canvas_with, col, el, row, text};

const CELL: f32 = 18.0;
const GAP: f32 = 5.0;
const PAD: f32 = 2.0;

/// Theme-adaptive native vector 12-week activity heatmap rendered via `rune::canvas_with`
/// with 1:1 aligned month/weekday headers and a 4-source activity breakdown panel.
pub fn activity_heatmap_canvas(heatmap: &ActivityHeatmap, ui: &UiCtx) -> El {
    let theme = ui.theme();
    let weeks = heatmap.weeks.max(1);
    let end_date = heatmap.end_date;
    let grid_w = weeks as f32 * CELL + weeks.saturating_sub(1) as f32 * GAP + PAD * 2.0;
    let grid_h = 7.0 * CELL + 6.0 * GAP + PAD * 2.0;

    let levels: Vec<Option<(u8, bool)>> = heatmap
        .cells
        .iter()
        .map(|slot| slot.as_ref().map(|d| (d.level, d.date == end_date)))
        .collect();

    let (mut sum_rv, mut sum_sp, mut sum_sh, mut sum_un) = (0usize, 0usize, 0usize, 0usize);
    for day in heatmap.cells.iter().flatten() {
        sum_rv += day.review_count;
        sum_sp += day.speaking_count;
        sum_sh += day.shadowing_count;
        sum_un += day.unit_events;
    }

    let empty_fill = if theme.dark {
        theme.color_fill_secondary
    } else {
        theme.color_bg_layout
    };
    let empty_border = theme.color_border_secondary;
    let today_ring = theme.primary.base;
    let level_fills = [
        empty_fill,
        theme.success.base.alpha(0.24),
        theme.success.base.alpha(0.46),
        theme.success.base.alpha(0.72),
        theme.success.base,
    ];

    let canvas = canvas_with(move |_size, _scale| {
        let radius = 4.0_f32;
        let mut shape = Shape::new();
        for c in 0..weeks {
            for r in 0..7 {
                let idx = c * 7 + r;
                let Some(Some((level, is_today))) = levels.get(idx).copied() else {
                    continue;
                };
                let x = PAD + c as f32 * (CELL + GAP);
                let y = PAD + r as f32 * (CELL + GAP);
                let fill = level_fills[(level as usize).min(4)];
                shape = shape.rounded_rect([x, y, CELL, CELL], radius, fill);
                if level == 0 {
                    shape = shape.stroke_with(
                        vec![
                            [x + 0.5, y + radius],
                            [x + 0.5, y + CELL - radius],
                            [x + radius, y + CELL - 0.5],
                            [x + CELL - radius, y + CELL - 0.5],
                            [x + CELL - 0.5, y + CELL - radius],
                            [x + CELL - 0.5, y + radius],
                            [x + CELL - radius, y + 0.5],
                            [x + radius, y + 0.5],
                        ],
                        true,
                        1.0,
                        LineCap::Round,
                        empty_border,
                    );
                }
                if is_today {
                    let rx = x - 1.0;
                    let ry = y - 1.0;
                    let rc = CELL + 2.0;
                    let rr = radius + 1.0;
                    shape = shape.stroke_with(
                        vec![
                            [rx, ry + rr],
                            [rx, ry + rc - rr],
                            [rx + rr, ry + rc],
                            [rx + rc - rr, ry + rc],
                            [rx + rc, ry + rc - rr],
                            [rx + rc, ry + rr],
                            [rx + rc - rr, ry],
                            [rx + rr, ry],
                        ],
                        true,
                        1.5,
                        LineCap::Round,
                        today_ring,
                    );
                }
            }
        }
        shape
    })
    .w(grid_w)
    .h(grid_h);

    // Month header row aligned 1:1 with each fixed-width week column.
    let mut last_month: Option<u32> = None;
    let month_labels = (0..weeks).map(|c| {
        let col_date = heatmap.start_date + chrono::Duration::days((c * 7) as i64);
        let m = col_date.month();
        let label = if last_month != Some(m) {
            last_month = Some(m);
            format!("{m}月")
        } else {
            String::new()
        };
        el().w(CELL + GAP).shrink_by(0.0).child(
            text(label)
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        )
    });

    let month_row = row().w(grid_w).gap(0.0).pl(PAD).children(month_labels);

    let weekday_col = col()
        .w(20.0)
        .shrink_by(0.0)
        .h(grid_h)
        .justify_between()
        .py(PAD)
        .child(
            text("一")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        )
        .child(
            text("三")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        )
        .child(
            text("五")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        )
        .child(
            text("日")
                .font(theme.font_sm())
                .color(theme.color_text_tertiary),
        );

    let heatmap_block = col()
        .shrink_by(0.0)
        .gap(6.0)
        .child(
            row()
                .gap(8.0)
                .child(el().w(20.0).shrink_by(0.0))
                .child(month_row),
        )
        .child(row().gap(8.0).center_y().child(weekday_col).child(canvas));

    let source_pill = |label: &str, count: usize, color: TagColor| {
        Tag::new(format!("{label} {count}")).color(color).build(ui)
    };

    let legend_swatches = (0..5).map(|lvl| {
        let fill = level_fills[lvl];
        el().w(12.0).h(12.0).radius(3.0).fill(fill).border(
            1.0,
            if lvl == 0 {
                empty_border
            } else {
                rune::Color::TRANSPARENT
            },
        )
    });

    let breakdown_panel = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(8.0)
                .child(
                    text(format!(
                        "统计周期：{} 至 {}",
                        heatmap.start_date.format("%Y-%m-%d"),
                        heatmap.end_date.format("%Y-%m-%d")
                    ))
                    .font(theme.font_sm())
                    .color(theme.color_text_secondary),
                )
                .child(
                    Tag::new(format!("单日最高 {} 次", heatmap.max_day_events))
                        .color(TagColor::Default)
                        .build(ui),
                ),
        )
        .child(
            el().w_full()
                .radius(8.0)
                .fill(theme.color_fill_quaternary)
                .padding(12.0)
                .child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(
                            text("4 源活跃事件构成")
                                .font(theme.font_sm())
                                .color(theme.color_text_secondary),
                        )
                        .child(
                            Flex::new()
                                .wrap(true)
                                .gap(FlexGap::Px(8.0))
                                .child(source_pill("FSRS 复习", sum_rv, TagColor::Processing))
                                .child(source_pill("口语练习", sum_sp, TagColor::Success))
                                .child(source_pill("跟读对比", sum_sh, TagColor::Warning))
                                .child(source_pill(
                                    "微课进度",
                                    sum_un,
                                    TagColor::Custom(hex(0x722ED1)),
                                ))
                                .build(ui),
                        ),
                ),
        )
        .child(
            Flex::new()
                .wrap(true)
                .align(FlexAlign::Center)
                .gap(FlexGap::Px(14.0))
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(
                            text("少")
                                .font(theme.font_sm())
                                .color(theme.color_text_tertiary),
                        )
                        .children(legend_swatches)
                        .child(
                            text("多")
                                .font(theme.font_sm())
                                .color(theme.color_text_tertiary),
                        ),
                )
                .child(
                    row()
                        .gap(5.0)
                        .center_y()
                        .child(
                            el().w(12.0)
                                .h(12.0)
                                .radius(3.0)
                                .fill(empty_fill)
                                .border(1.5, today_ring),
                        )
                        .child(
                            text("主色边框 = 今日")
                                .font(theme.font_sm())
                                .color(theme.color_text_tertiary),
                        ),
                )
                .build(ui),
        );

    row()
        .w_full()
        .gap(24.0)
        .center_y()
        .child(heatmap_block)
        .child(breakdown_panel)
}
