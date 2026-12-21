//! Lists the installed applications with the icon file each would get.
//!
//! cargo run -p muelle-xdg --example apps -- [icon theme] [size] [scale]
//!
//! Tab-separated: desktop file ID, name, icon file (or `-`). The theme
//! defaults to `hicolor`; the dock will take it from the desktop's settings.

use std::{env, path::PathBuf};

use muelle_xdg::{BaseDirs, IconDirs, IconLookup, Locale, installed};

fn main() {
    let mut args = env::args().skip(1);
    let theme = args.next().unwrap_or_else(|| "hicolor".to_owned());
    let size = args.next().and_then(|size| size.parse().ok()).unwrap_or(48);
    let scale = args
        .next()
        .and_then(|scale| scale.parse().ok())
        .unwrap_or(1);

    let dirs = BaseDirs::from_env();
    let icons = IconLookup::new(&IconDirs::new(&dirs, env::home_dir().as_deref()), &theme);
    let themes: Vec<&str> = icons.themes().collect();
    eprintln!("themes: {}", themes.join(" → "));
    for (id, entry) in installed(&dirs, &Locale::from_env()) {
        let icon = entry
            .icon
            .as_deref()
            .and_then(|icon| icons.find(icon, size, scale))
            .map_or_else(
                || "-".to_owned(),
                |path: PathBuf| path.display().to_string(),
            );
        println!("{id}\t{}\t{icon}", entry.name);
    }
}
