use antd_rune::icons;
use antd_rune::prelude::*;
use rune::{El, TextStyle, col, el, row, text};

use crate::state::AppState;
use crate::views::common::elevated_card_pad;

pub fn view(s: &AppState, ui: &UiCtx, fatal_error: &str, window_width: f32) -> El {
    let theme = ui.theme();
    let canvas_bg = hex(0xF6F7FA);
    let content_w = (window_width - 64.0).clamp(480.0, 740.0);
    let user_dir_text = s.paths.user_dir.display().to_string();
    let db_path_text = s.paths.db_path.display().to_string();
    let log_dir_text = s.logger.log_dir().display().to_string();

    let header = col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(Tag::new("启动中断").color(TagColor::Error).build(ui))
                .child(
                    Tag::new("保护模式 · 未进入半迁移状态")
                        .color(TagColor::Warning)
                        .build(ui),
                ),
        )
        .child(Title::new("无法初始化本地学习数据", 2).build(ui))
        .child(
            Paragraph::new(
                "应用在打开或迁移本地数据库时遇到错误。为防止学习记录受损，应用已暂停进入主界面，你的原有数据文件未被自动清除。",
            )
            .secondary()
            .build(ui),
        );

    let error_alert = Alert::new(fatal_error)
        .key("startup-error-alert")
        .alert_type(AlertType::Error)
        .show_icon(true)
        .build(ui);

    let path_row = |label: &str, value: String, key: &'static str| {
        col()
            .key(key)
            .w_full()
            .gap(2.0)
            .child(
                text(label)
                    .font(TextStyle::new(12.0, 600.0).lh(18.0))
                    .color(theme.color_text_secondary),
            )
            .child(
                text(value)
                    .font(TextStyle::new(13.0, 400.0).lh(20.0))
                    .color(theme.color_text),
            )
    };

    let diagnostics_box = el()
        .key("startup-error-paths")
        .w_full()
        .radius(8.0)
        .fill(theme.color_bg_layout)
        .border(1.0, theme.color_border_secondary)
        .padding(16.0)
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(path_row(
                    "当前用户数据目录 (user_dir)",
                    user_dir_text,
                    "startup-user-dir-row",
                ))
                .child(path_row(
                    "数据库文件路径 (user-data.db)",
                    db_path_text,
                    "startup-db-path-row",
                ))
                .child(path_row(
                    "诊断日志目录 (logs/)",
                    log_dir_text,
                    "startup-log-dir-row",
                )),
        );

    let recovery_notice = s.startup_recovery_notice.as_ref().map(|(ok, msg)| {
        Alert::new(msg)
            .key("startup-recovery-notice")
            .alert_type(if *ok {
                AlertType::Info
            } else {
                AlertType::Warning
            })
            .show_icon(true)
            .build(ui)
    });

    let actions = row()
        .key("startup-error-actions")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            Button::new(if s.startup_retrying {
                "正在重试启动..."
            } else {
                "重试启动"
            })
            .key("startup-retry-btn")
            .primary()
            .icon(&icons::RELOAD)
            .disabled(s.startup_retrying)
            .on_press(|st: &mut AppState| st.retry_startup())
            .build(ui),
        )
        .child(
            Button::new("选择其他数据目录")
                .key("startup-pick-user-dir-btn")
                .disabled(s.startup_retrying)
                .on_press_tx(|st: &mut AppState, tx| st.choose_startup_user_dir(tx))
                .build(ui),
        )
        .child(
            Button::new("打开日志目录")
                .key("startup-open-logs-btn")
                .icon(&icons::FILE_TEXT)
                .on_press(|st: &mut AppState| st.open_startup_log_dir())
                .build(ui),
        );

    let guidance = Paragraph::new(
        "建议排查：检查数据目录的读写权限与磁盘剩余空间；若 user-data.db 已损坏，可先手工备份后再尝试恢复备份或切换到新的空白数据目录（切换目录在本次会话生效，如需长期生效请更新 --user-dir 或 ENGLISH_STUDIO_USER_DIR）。",
    )
    .secondary()
    .build(ui);

    let card = elevated_card_pad(
        Card::new().key("startup-error-card").child(
            col()
                .w_full()
                .gap(20.0)
                .child(header)
                .child(error_alert)
                .child(diagnostics_box)
                .children(recovery_notice)
                .child(Divider::new().build(ui))
                .child(actions)
                .child(guidance),
        ),
        28.0,
        ui,
    );

    let pane = ScrollArea::new("startup-error-pane")
        .grow(1.0)
        .padding(32.0)
        .child(
            row()
                .w_full()
                .child(el().grow(1.0))
                .child(col().key("startup-error-screen").w(content_w).child(card))
                .child(el().grow(1.0)),
        )
        .build(ui);

    Layout::new()
        .key("startup-error-layout")
        .bg(canvas_bg)
        .child(
            row()
                .key("startup-error-main-area")
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .fill(canvas_bg)
                .child(pane),
        )
        .build(ui)
}
