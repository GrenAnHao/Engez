use std::rc::Rc;

use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::CardType;
use rune::{El, col, el, row, text};

use crate::events::{AsyncStatus, ErrorScope};
use crate::state::AppState;
use crate::views::common::{card_type_label, elevated_card, empty_block};

pub fn render_export_feedback(s: &AppState, ui: &UiCtx) -> Option<El> {
    match &s.export_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
        AsyncStatus::Ready(path) => Some(
            Alert::new(format!(
                "已成功导出完整 v{} JSON 备份（20 张表）：{}",
                english_storage::SCHEMA_VERSION,
                path.display()
            ))
            .key("stats-export-ok")
            .alert_type(AlertType::Success)
            .show_icon(true)
            .build(ui),
        ),
        AsyncStatus::Error { message, retryable } => {
            let mut alert = Alert::new(message)
                .key("stats-export-err")
                .alert_type(AlertType::Error)
                .show_icon(true);
            if *retryable {
                alert = alert.action(
                    Button::new("重试")
                        .key("stats-export-retry")
                        .size(ComponentSize::Small)
                        .on_press_tx(|st: &mut AppState, tx| prompt_export(st, tx))
                        .build(ui),
                );
            }
            Some(alert.build(ui))
        }
    }
}

pub fn render_error_banner(s: &AppState, ui: &UiCtx) -> Option<El> {
    s.last_error
        .as_ref()
        .filter(|(sc, _, _)| {
            *sc == ErrorScope::Stats && !matches!(s.export_status, AsyncStatus::Error { .. })
        })
        .map(|(_, msg, _)| {
            Alert::new(msg)
                .key("stats-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true)
                .action(
                    Button::new("关闭")
                        .key("stats-error-dismiss")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| st.last_error = None)
                        .build(ui),
                )
                .build(ui)
        })
}

pub fn render_distributions_row(s: &AppState, ui: &UiCtx) -> El {
    let total_unresolved = s.mistakes.iter().filter(|m| !m.resolved).count();
    let total_typed_reviews: usize = s.stats.reviews_by_card_type.values().sum();
    let card_types = [
        CardType::Word,
        CardType::Sentence,
        CardType::Listening,
        CardType::Speaking,
    ];
    let card_type_dist = col().gap(14.0).children(card_types.into_iter().map(|ct| {
        let count = s.stats.reviews_by_card_type.get(&ct).copied().unwrap_or(0);
        let pct = if total_typed_reviews == 0 {
            0.0
        } else {
            (count as f32 / total_typed_reviews as f32) * 100.0
        };
        let color = match ct {
            CardType::Word => TagColor::Processing,
            CardType::Sentence => TagColor::Success,
            CardType::Listening => TagColor::Warning,
            CardType::Speaking => TagColor::Error,
        };
        col()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .child(Tag::new(card_type_label(ct)).color(color).build(ui))
                    .child(Text::new(format!("{count} 次")).secondary().build(ui)),
            )
            .child(Progress::new(pct).build(ui))
    }));

    let mistake_dist_body = if s.stats.unresolved_mistakes_by_error_type.is_empty() {
        empty_block(ui, "暂无未解决错误", None)
    } else {
        col().gap(14.0).children(
            s.stats
                .unresolved_mistakes_by_error_type
                .iter()
                .map(|(error_type, count)| {
                    let pct = if total_unresolved == 0 {
                        0.0
                    } else {
                        (*count as f32 / total_unresolved as f32) * 100.0
                    };
                    col()
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .center_y()
                                .child(Tag::new(error_type).color(TagColor::Warning).build(ui))
                                .child(Text::new(format!("{count} 条")).secondary().build(ui)),
                        )
                        .child(Progress::new(pct).build(ui))
                }),
        )
    };

    Row::new()
        .gutter(20.0, 20.0)
        .cols([
            Col::new(
                12,
                elevated_card(
                    Card::new()
                        .key("stats-card-type-dist")
                        .title(format!(
                            "按卡片类型复习分布（累计 {total_typed_reviews} 次）"
                        ))
                        .child(card_type_dist),
                    ui,
                ),
            ),
            Col::new(
                12,
                elevated_card(
                    Card::new()
                        .key("stats-mistakes-dist-card")
                        .title(format!("未解决错误按类型分布（共 {total_unresolved} 条）"))
                        .child(mistake_dist_body),
                    ui,
                ),
            ),
        ])
        .build(ui)
}

pub fn render_unresolved_mistakes_card(s: &AppState, ui: &UiCtx) -> Option<El> {
    let theme = ui.theme();
    let unresolved: Vec<_> = s.mistakes.iter().filter(|m| !m.resolved).collect();
    if unresolved.is_empty() {
        return None;
    }

    let list = col().gap(12.0).children(unresolved.into_iter().map(|m| {
        let mid = m.id;
        el().w_full()
            .radius(8.0)
            .fill(theme.color_fill_quaternary)
            .border_sides([0.0, 0.0, 0.0, 3.0], theme.warning.base)
            .px(16.0)
            .py(14.0)
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                m.error_type
                                    .as_deref()
                                    .map(|et| Tag::new(et).color(TagColor::Warning).build(ui))
                                    .unwrap_or_else(|| {
                                        Tag::new("未分类")
                                            .color(TagColor::Default)
                                            .build(ui)
                                    }),
                            )
                            .child(
                                Button::new("标记已解决")
                                    .key(format!("stats-resolve-{mid}"))
                                    .icon(&icons::CHECK_CIRCLE)
                                    .size(ComponentSize::Small)
                                    .on_press(move |st: &mut AppState| {
                                        st.resolve_mistake(mid);
                                    })
                                    .build(ui),
                            ),
                    )
                    .child(
                        Paragraph::new(format!("原句：{}", m.original))
                            .secondary()
                            .build(ui),
                    )
                    .child(
                        text(format!("建议：{}", m.corrected))
                            .font(theme.font_base())
                            .color(theme.color_text)
                            .wrap(),
                    ),
            )
    }));

    Some(elevated_card(
        Card::new()
            .key("stats-mistakes-list-card")
            .title("未解决错误明细")
            .extra(
                Button::new("开始离线回炉")
                    .key("stats-start-remediation-btn")
                    .primary()
                    .size(ComponentSize::Small)
                    .on_press(|st: &mut AppState| st.open_mistake_remediation())
                    .build(ui),
            )
            .child(list),
        ui,
    ))
}

pub(crate) fn prompt_export(st: &mut AppState, tx: &mut rune::Tx) {
    let host = Rc::clone(&st.host);
    let opts = FileDialogOptions::new()
        .title("导出个人学习数据 (JSON)")
        .file_name("english-studio-user-data.json")
        .filter(FileFilter::new("JSON", ["json"]));
    host.request_save_file(
        HostState::Any(st),
        &opts,
        tx,
        Box::new(|state, picked, _| {
            if let Some(st) = state.cast::<AppState>()
                && let Some(path) = picked
            {
                st.export_user_data_to_path(path);
            }
        }),
    );
}
