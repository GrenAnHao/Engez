fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    #[cfg(target_os = "windows")]
    {
        let icon_path = std::path::Path::new("../../assets/branding/icon.ico");
        println!("cargo:rerun-if-changed=../../assets/branding/icon.ico");

        let mut res = winresource::WindowsResource::new();
        if icon_path.is_file() {
            res.set_icon("../../assets/branding/icon.ico");
        }
        res.set("ProductName", "English Studio (Engez)").set(
            "FileDescription",
            "Engez — 本地优先的跨平台英语学习桌面应用",
        );
        embed_windows_version_info(&mut res);

        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to compile Windows resources: {err}");
        }
    }
}

/// Extracts the numeric `(major, minor, patch)` triplet from a semver-like string (ignoring
/// prerelease/build suffixes, clamping each component to 16-bit `u16` range for Windows resources).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_numeric_triplet(version_str: &str) -> (u64, u64, u64) {
    let core = version_str
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("0.1.0");
    let mut parts = core
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0).min(u64::from(u16::MAX)));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn pack_four_u16(major: u64, minor: u64, patch: u64, build: u64) -> u64 {
    (major << 48) | (minor << 32) | (patch << 16) | (build & 0xFFFF)
}

#[cfg(target_os = "windows")]
fn embed_windows_version_info(res: &mut winresource::WindowsResource) {
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let (major, minor, patch) = parse_numeric_triplet(&pkg_version);
    let numeric_version = pack_four_u16(major, minor, patch, 0);
    let display_version = format!("{major}.{minor}.{patch}");

    res.set_version_info(winresource::VersionInfo::FILEVERSION, numeric_version)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, numeric_version)
        .set("FileVersion", &format!("{display_version}.0"))
        .set("ProductVersion", &display_version);
}

#[cfg(test)]
mod tests {
    use super::{pack_four_u16, parse_numeric_triplet};

    #[test]
    fn version_parsing_and_packing_matches_winresource_layout() {
        assert_eq!(parse_numeric_triplet("0.2.0"), (0, 2, 0));
        assert_eq!(parse_numeric_triplet("v1.12.3-rc.1"), (1, 12, 3));
        assert_eq!(parse_numeric_triplet("70000.99999.2"), (65535, 65535, 2));
        assert_eq!(pack_four_u16(1, 2, 3, 0), 0x0001_0002_0003_0000u64);
        let v = pack_four_u16(0, 2, 5, 0);
        assert_eq!(
            (
                (v >> 48) as u16,
                (v >> 32) as u16,
                (v >> 16) as u16,
                v as u16
            ),
            (0, 2, 5, 0)
        );
    }
}
