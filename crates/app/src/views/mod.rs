pub mod active_recall;
pub mod common;
pub mod graded_listening;
pub mod graded_reader;
pub mod growth_charts;
pub mod growth_settings;
pub mod guided_session;
pub mod learn;
pub mod library;
pub mod listening;
pub mod onboarding;
pub mod phonetics;
pub mod phonetics_diagrams;
pub mod practice;
pub mod quick_dict;
pub mod reader;
pub mod review;
pub mod right_panel;
pub mod roleplay;
pub mod shadowing_charts;
pub mod speaking;
pub mod startup_error;
pub mod stats;
pub mod today;
pub mod vocabulary;
pub mod word_lookup;
pub mod wordbook;

use std::rc::Rc;

use antd_rune::desktop::{TitleBar, WindowFrame};
use antd_rune::icons;
use antd_rune::prelude::*;
use rune::{Color, Cx, El, TextStyle, col, el, row, text};

use crate::TITLEBAR_H;
use crate::events::ErrorScope;
use crate::state::{AppState, NavRoute, PracticeTab};
use crate::views::word_lookup::cefr_tag_color;

const SIDER_W: f32 = 224.0;
const CANVAS_PAD: f32 = 32.0;

pub fn root_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let win_w = cx.window_size().0;
    let theme = s.theme().with_viewport(win_w);
    configure_cx(cx, &theme);

    let ui_ctx = UiCtx::new(theme, s.locale.clone(), s.store.clone(), Rc::clone(&s.host))
        .with_rune_window_titlebar_height(cx, TITLEBAR_H);
    let ui = &ui_ctx;

    s.messages
        .render(ui, |st: &mut AppState, id| st.messages.dismiss(id));
    s.notifications
        .render(ui, |st: &mut AppState, id| st.notifications.dismiss(id));

    let shell = build_shell_with_width(s, ui, win_w);
    AntApp::new(shell).build(ui).on_window_focus(
        |st: &mut AppState, focused: bool, tx: &mut rune::Tx| {
            st.set_active_study_focus_with_tx(focused, crate::state::now_utc_ms(), tx);
        },
    )
}

/// Builds the desktop shell with default window metrics (used by headless tests).
pub fn build_shell(s: &AppState, ui: &UiCtx) -> El {
    build_shell_with_width(s, ui, 1360.0)
}

pub fn build_shell_with_width(s: &AppState, ui: &UiCtx, window_width: f32) -> El {
    let theme = ui.theme();
    if let Some(fatal_error) = s.fatal_startup_error.as_deref() {
        let body = startup_error::view(s, ui, fatal_error, window_width);
        let hint = s.startup_retrying.then_some("正在重新初始化数据库...");
        return build_window_frame(ui, body, hint);
    }

    let canvas_bg = hex(0xF6F7FA);
    let distraction_free = matches!(s.route, NavRoute::Onboarding | NavRoute::GuidedSession);

    let center_content = match s.route {
        NavRoute::Onboarding => onboarding::view(s, ui),
        NavRoute::Learn => learn::view(s, ui),
        NavRoute::GuidedSession => guided_session::view(s, ui),
        NavRoute::Practice(tab) => practice::view(s, ui, tab),
        NavRoute::Library => library::view(s, ui),
        NavRoute::GrowthSettings => growth_settings::view(s, ui),
        NavRoute::ReviewQueue => review::view(s, ui),
    };

    let global_error = s
        .last_error
        .as_ref()
        .filter(|(sc, _, _)| *sc == ErrorScope::Global)
        .map(|(_, msg, retryable)| {
            let mut alert = Alert::new(msg)
                .key("global-error-alert")
                .alert_type(AlertType::Error)
                .show_icon(true);
            let mut act_row = row().gap(8.0);
            if *retryable {
                act_row = act_row.child(
                    Button::new("重试")
                        .key("global-error-retry")
                        .size(ComponentSize::Small)
                        .on_press(|st: &mut AppState| {
                            st.last_error = None;
                            st.refresh_all();
                        })
                        .build(ui),
                );
            }
            act_row = act_row.child(
                Button::new("关闭")
                    .key("global-error-dismiss")
                    .size(ComponentSize::Small)
                    .on_press(|st: &mut AppState| st.last_error = None)
                    .build(ui),
            );
            alert = alert.action(act_row);
            alert.build(ui)
        });

    let sider_w = if distraction_free { 0.0 } else { SIDER_W };
    let avail_w = (window_width - sider_w - CANVAS_PAD * 2.0).max(520.0);
    let content_w = match s.route {
        NavRoute::Onboarding => avail_w.min(760.0),
        NavRoute::GuidedSession | NavRoute::ReviewQueue => avail_w.min(860.0),
        NavRoute::Learn | NavRoute::Library | NavRoute::GrowthSettings => avail_w.min(1120.0),
        NavRoute::Practice(_) => avail_w.min(1120.0),
    };

    let centered_column = col()
        .key("content-frame")
        .w(content_w)
        .gap(24.0)
        .children(global_error)
        .child(
            el().key("route-content-slot")
                .w_full()
                .child(center_content),
        );

    let center_pane = ScrollArea::new("center-pane")
        .grow(1.0)
        .padding(CANVAS_PAD)
        .child(
            row()
                .w_full()
                .child(el().grow(1.0))
                .child(centered_column)
                .child(el().grow(1.0)),
        )
        .build(ui);

    let body = if distraction_free {
        Layout::new()
            .key("app-layout-focus")
            .bg(canvas_bg)
            .child(
                row()
                    .key("focus-main-area")
                    .grow(1.0)
                    .h_full()
                    .min_w(0.0)
                    .min_h(0.0)
                    .fill(canvas_bg)
                    .child(center_pane),
            )
            .build(ui)
    } else {
        let nav_items = vec![
            MenuItem::new("learn", "学习").icon(&icons::HOME),
            MenuItem::new("practice", "专项练").icon(&icons::BOOK),
            MenuItem::new("library", "词库与错题").icon(&icons::FILE_TEXT),
            MenuItem::new("growth", "成长与设置").icon(&icons::BAR_CHART),
        ];

        let streak_card = el()
            .w_full()
            .radius(10.0)
            .fill(theme.primary.bg)
            .border(1.0, theme.primary.border)
            .padding(14.0)
            .child(
                col()
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(
                                Tag::new(s.profile.cefr_level.as_str())
                                    .color(cefr_tag_color(s.profile.cefr_level))
                                    .build(ui),
                            )
                            .child(
                                text(format!("{} 词", s.estimated_vocab()))
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary),
                            ),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                AntIcon::new(&icons::FIRE)
                                    .size(16.0)
                                    .color(theme.primary.base)
                                    .build(ui),
                            )
                            .child(
                                text(format!("连续学习 {} 天", s.stats.streak_days))
                                    .font(theme.font_strong())
                                    .color(theme.color_text),
                            ),
                    )
                    .child(
                        text(format!("今日已复习 {} 次", s.stats.reviews_today))
                            .font(theme.font_sm())
                            .color(theme.color_text_secondary),
                    ),
            );

        let quick_dict_trigger = el()
            .key("sidebar-quick-dict-btn")
            .w_full()
            .radius(8.0)
            .fill(theme.color_bg_layout)
            .border(1.0, theme.color_border_secondary)
            .px(12.0)
            .py(8.0)
            .cursor(rune::Cursor::Pointer)
            .hover_fill(theme.primary.bg)
            .on_press(rune::TxHandler::new(|st: &mut AppState, tx| {
                st.open_quick_dict(Some(tx));
            }))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .gap(8.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(
                                AntIcon::new(&icons::SEARCH)
                                    .size(14.0)
                                    .color(theme.color_text_secondary)
                                    .build(ui),
                            )
                            .child(
                                text("快速查词")
                                    .font(theme.font_sm())
                                    .color(theme.color_text_secondary),
                            ),
                    )
                    .child(
                        el().px(6.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(theme.color_bg_container)
                            .border(1.0, theme.color_border_secondary)
                            .child(
                                text("Ctrl+K")
                                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                                    .color(theme.color_text_tertiary),
                            ),
                    ),
            );

        let sider = Sider::new("app-sider")
            .width(SIDER_W)
            .sider_theme(SiderTheme::Light)
            .collapsible(false)
            .child(
                col()
                    .key("nav-pane")
                    .w_full()
                    .h_full()
                    .padding(14.0)
                    .gap(16.0)
                    .fill(theme.color_bg_container)
                    .child(quick_dict_trigger)
                    .child(
                        Menu::new("app-nav-menu", nav_items)
                            .bordered(false)
                            .selected(s.route.menu_key())
                            .on_select(|st: &mut AppState, key, _| match key {
                                "practice" => st.open_practice(PracticeTab::Wordbook),
                                "library" => st.navigate(NavRoute::Library),
                                "growth" => st.navigate(NavRoute::GrowthSettings),
                                _ => st.navigate(NavRoute::Learn),
                            })
                            .build(ui),
                    )
                    .child(el().grow(1.0))
                    .child(streak_card),
            )
            .build(ui);

        let main_area = row()
            .key("main-area")
            .grow(1.0)
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .fill(canvas_bg)
            .child(center_pane);

        Layout::new()
            .key("app-layout")
            .has_sider(true)
            .bg(canvas_bg)
            .child(sider)
            .child(main_area)
            .build(ui)
    };

    let _ = quick_dict::render_drawer(s, ui);
    build_window_frame(ui, body, s.loading_hint.as_deref())
}

fn build_window_frame(ui: &UiCtx, body: El, loading_hint: Option<&str>) -> El {
    let theme = ui.theme();
    let brand_badge = el()
        .w(24.0)
        .h(24.0)
        .radius(6.0)
        .fill(theme.primary.base)
        .center()
        .child(
            AntIcon::new(&icons::BOOK)
                .size(13.0)
                .color(Color::WHITE)
                .build(ui),
        );

    let brand = row().gap(8.0).center_y().child(brand_badge).child(
        text("English Studio")
            .font(TextStyle::new(14.0, 600.0).lh(20.0))
            .color(theme.color_text),
    );

    let mut title_bar = TitleBar::new("main-titlebar")
        .title(brand)
        .height(TITLEBAR_H);
    if let Some(hint) = loading_hint {
        title_bar = title_bar.trailing(
            row()
                .key("titlebar-loading-indicator")
                .gap(6.0)
                .center_y()
                .child(
                    Spin::new()
                        .size(ComponentSize::Small)
                        .spinning(true)
                        .build(ui),
                )
                .child(
                    text(hint)
                        .font(theme.font_sm())
                        .color(theme.color_text_secondary),
                ),
        );
    }

    WindowFrame::new("main-window")
        .title_bar(title_bar)
        .body(body)
        .build(ui)
}
