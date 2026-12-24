#![forbid(unsafe_code)]

pub mod ecdict_manager;
pub mod events;
pub mod paths;
pub mod refresh;
pub mod review_engine;
pub mod shortcuts;
pub mod state;
pub mod state_v2;
pub mod views;
pub mod wordbook_study;

use antd_rune::prelude::*;
use rune::AppSpec;

pub use state::{AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab};

pub const TITLEBAR_H: f32 = 44.0;
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/branding/icon.png");

pub fn build_app() -> rune::App<AppState> {
    let _ = rune::set_app_icon(APP_ICON_PNG.to_vec());
    rune::text::set_language(Some("zh-CN"));
    rune::set_labels(|label| match label {
        rune::Label::Minimize => Some("最小化".into()),
        rune::Label::Maximize => Some("最大化".into()),
        rune::Label::Restore => Some("还原".into()),
        rune::Label::Close => Some("关闭".into()),
        _ => None,
    });
    rune::App::new(AppSpec {
        setup: Some(|st: &mut AppState, waker| st.on_setup(waker)),
        poll: Some(|st: &mut AppState, now, tx| st.poll(now, tx)),
        on_key: Some(|st: &mut AppState, ev, tx| st.handle_global_key(ev, tx)),
        families: default_font_families(),
        ..AppSpec::new(
            "English Studio",
            (1360.0, 860.0),
            AppState::new,
            views::root_view,
        )
    })
    .titlebar(rune::Titlebar::new(TITLEBAR_H))
    .font_smoothing(default_font_smoothing())
    .script_fallback(*b"Hani", "Microsoft YaHei, PingFang SC, Noto Sans CJK SC")
}
