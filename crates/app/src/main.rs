#![forbid(unsafe_code)]

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--data-dir" {
            if let Some(dir) = args.next() {
                english_app::paths::set_data_dir_override(PathBuf::from(dir));
            }
        } else if let Some(raw) = arg.to_str().and_then(|s| s.strip_prefix("--data-dir=")) {
            english_app::paths::set_data_dir_override(PathBuf::from(raw));
        } else if arg == "--user-dir" {
            if let Some(dir) = args.next() {
                english_app::paths::set_user_dir_override(PathBuf::from(dir));
            }
        } else if let Some(raw) = arg.to_str().and_then(|s| s.strip_prefix("--user-dir=")) {
            english_app::paths::set_user_dir_override(PathBuf::from(raw));
        }
    }
    let panic_log_dir = english_app::paths::AppPaths::default_app_dirs()
        .data_dir
        .join("logs");
    english_app::logging::install_panic_hook(panic_log_dir);
    english_app::build_app().run();
}
