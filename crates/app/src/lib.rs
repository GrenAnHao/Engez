#![forbid(unsafe_code)]

pub mod asr_manager;
pub mod backup;
pub mod curriculum;
pub mod ecdict_manager;
pub mod events;
pub mod lexicon;
pub mod logging;
pub mod mistakes;
pub mod paths;
pub mod practice;
pub mod refresh;
pub mod request_guard;
pub mod review;
pub mod roleplay;
pub mod settings;
pub mod shortcuts;
pub mod state;
pub mod state_deletion;
pub mod state_mistakes;
pub mod state_phonetics;
pub mod state_quick_dict;
pub mod state_shadowing;
pub mod state_study_time;
pub mod state_v2;
pub mod state_wordbook;
pub mod views;
pub mod wordbook;
pub mod wordbook_study;

use antd_rune::prelude::*;
use rune::AppSpec;

pub use request_guard::LatestRequestGuard;
pub use state::{AppState, GrowthTab, LibraryTab, NavRoute, PracticeTab};

pub const TITLEBAR_H: f32 = 44.0;
const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/branding/icon.png");

pub fn build_app() -> rune::App<AppState> {
    let _ = rune::set_app_icon(APP_ICON_PNG.to_vec());
    rune::text::set_language(Some("zh-CN"));
    antd_rune::desktop::sync_rune_caption_labels(&AntLocale::zh_cn());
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
    .on_window_event(|st, ev, _tx| {
        st.handle_active_study_window_event(ev, crate::state::now_utc_ms());
        false
    })
    .on_quit_cleanup(std::time::Duration::from_secs(2), |st, cleanup, _tx| {
        st.flush_active_study_on_quit(cleanup);
    })
    .font_smoothing(default_font_smoothing())
    .script_fallback(*b"Hani", "Microsoft YaHei, PingFang SC, Noto Sans CJK SC")
}
