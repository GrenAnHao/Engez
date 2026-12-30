use std::rc::Rc;

use antd_rune::icons;
use antd_rune::prelude::*;
use english_core::{CardType, mistake_display_tag_label, mistake_summary_text};
use rune::{El, col, el, row, text};

use crate::events::{AsyncStatus, ErrorScope};
use crate::state::AppState;
use crate::views::common::{card_type_label, elevated_card, empty_block, subtle_tag_pill};

pub fn render_export_feedback(s: &AppState, ui: &UiCtx) -> Option<El> {
    match &s.backup.export_status {
        AsyncStatus::Idle => None,
        AsyncStatus::Loading(tip) => Some(Spin::new().spinning(true).tip(tip).build(ui)),
        AsyncStatus::Ready(path) => Some(
            Alert::new(format!(
                "已成功导出完整 v{} JSON 备份（21 张表）：{}",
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
            *sc == ErrorScope::Stats && !matches!(s.backup.export_status, AsyncStatus::Error { .. })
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
    let total_unresolved = s.mistakes.items.iter().filter(|m| !m.resolved).count();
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
        col()
            .gap(14.0)
            .children(s.stats.unresolved_mistakes_by_error_type.iter().map(
                |(error_type, count)| {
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
                },
            ))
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
    let unresolved: Vec<_> = s.mistakes.items.iter().filter(|m| !m.resolved).collect();
    if unresolved.is_empty() {
        return None;
    }
    let total = unresolved.len();

    // Dense single-line rows for short items (tag pill inline with text, plain `text` instead of
    // margin-carrying `Paragraph`, compact button), 2 tight lines only for long sentences.
    let list = col().gap(6.0).children(unresolved.into_iter().map(|m| {
        let mid = m.id;
        let tag_label = mistake_display_tag_label(m);
        let (primary, secondary) = mistake_summary_text(m);
        el().key(format!("stats-mistake-item-{mid}"))
            .w_full()
            .radius(6.0)
            .fill(theme.color_bg_container)
            .border(1.0, theme.color_border_secondary)
            .px(10.0)
            .py(6.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(10.0)
                    .child(
                        el().grow(1.0).flex_basis(0.0).shrink().min_w(0.0).child(
                            col()
                                .w_full()
                                .shrink()
                                .gap(2.0)
                                .child(
                                    row()
                                        .w_full()
                                        .center_y()
                                        .gap(8.0)
                                        .child(
                                            el().shrink_by(0.0)
                                                .child(subtle_tag_pill(tag_label, ui)),
                                        )
                                        .child(
                                            el().key(format!("stats-mistake-primary-{mid}"))
                                                .grow(1.0)
                                                .flex_basis(0.0)
                                                .shrink()
                                                .min_w(0.0)
                                                .child(
                                                    text(primary)
                                                        .font(theme.font_base())
                                                        .color(theme.color_text)
                                                        .w_full()
                                                        .wrap(),
                                                ),
                                        ),
                                )
                                .children(secondary.map(|sec| {
                                    text(sec)
                                        .font(theme.font_sm())
                                        .color(theme.color_text_secondary)
                                        .w_full()
                                        .wrap()
                                })),
                        ),
                    )
                    .child(
                        el().shrink_by(0.0).child(
                            Button::new("标记已解决")
                                .key(format!("stats-resolve-{mid}"))
                                .icon(&icons::CHECK_CIRCLE)
                                .size(ComponentSize::Small)
                                .text_btn()
                                .on_press(move |st: &mut AppState| {
                                    st.resolve_mistake(mid);
                                })
                                .build(ui),
                        ),
                    ),
            )
    }));

    Some(elevated_card(
        Card::new()
            .key("stats-mistakes-list-card")
            .title(format!("未解决错误明细（共 {total} 条）"))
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
