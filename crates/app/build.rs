fn main() {
    #[cfg(target_os = "windows")]
    {
        let icon_path = std::path::Path::new("../../assets/branding/icon.ico");
        println!("cargo:rerun-if-changed=../../assets/branding/icon.ico");
        if icon_path.is_file() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/branding/icon.ico")
                .set("ProductName", "English Studio (Engez)")
                .set("FileDescription", "Engez — 本地优先的跨平台英语学习桌面应用");
            if let Err(err) = res.compile() {
                println!("cargo:warning=failed to embed Windows icon resource: {err}");
            }
        }
    }
}
