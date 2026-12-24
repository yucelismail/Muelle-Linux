//! What is pinned when there are no settings yet: a browser, a file manager
//! and a terminal, those that the user or the distribution prefers.

use std::{collections::BTreeMap, ffi::OsStr};

use muelle_xdg::{BaseDirs, DesktopEntry, defaults};

/// The IDs of what is there. `path` and `current_desktop` are the values of
/// `PATH` and `XDG_CURRENT_DESKTOP`.
pub fn pins(
    dirs: &BaseDirs,
    entries: &BTreeMap<String, DesktopEntry>,
    path: &OsStr,
    current_desktop: &str,
) -> Vec<String> {
    let usable = |id: &str| {
        entries
            .get(id)
            .is_some_and(|entry| entry.is_shown(current_desktop) && entry.is_installed(path))
    };
    let of_type = |kind| defaults::for_type(dirs, current_desktop, kind);
    let terminals = defaults::terminals(dirs, current_desktop);
    // The last are those not to be taken by the category.
    let wanted = [
        (of_type("x-scheme-handler/http"), "WebBrowser", Vec::new()),
        (of_type("inode/directory"), "FileManager", Vec::new()),
        (terminals.preferred, "TerminalEmulator", terminals.excluded),
    ];
    let mut pins = Vec::new();
    for (preferred, category, excluded) in wanted {
        let any = || {
            let kin = entries.iter().filter(|(id, entry)| {
                entry.categories.iter().any(|name| name == category)
                    && !excluded.contains(id)
                    && usable(id)
            });
            // The main one of several usually has the shortest name.
            kin.map(|(id, _)| id).min_by_key(|id| id.len()).cloned()
        };
        let best = preferred.into_iter().find(|id| usable(id)).or_else(any);
        pins.extend(best.filter(|id| !pins.contains(id)));
    }
    pins
}

#[cfg(test)]
mod tests {
    use std::{fs, io, path::Path};

    use muelle_xdg::Locale;

    use super::*;

    fn entries(apps: &[(&str, &str)]) -> BTreeMap<String, DesktopEntry> {
        let read = |(id, lines): &(&str, &str)| {
            let text = format!("[Desktop Entry]\nType=Application\nName=A\n{lines}\n");
            let entry = DesktopEntry::parse(text.as_bytes(), Path::new(id), &Locale::default());
            Some((format!("{id}.desktop"), entry.ok()?))
        };
        apps.iter().filter_map(read).collect()
    }

    #[test]
    fn the_preferred_ones_are_pinned_if_they_are_there() -> io::Result<()> {
        let home = std::env::temp_dir().join(format!("muelle-first-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home)?;
        fs::write(
            home.join("mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/http=no.desktop;gone.desktop;web.desktop\n\
            inode/directory=hidden.desktop\n",
        )?;
        fs::write(
            home.join("xdg-terminals.list"),
            "-tty.desktop\n-files.desktop\n",
        )?;
        let dirs = BaseDirs {
            config_home: home.clone(),
            config_dirs: Vec::new(),
            data_home: home.clone(),
            data_dirs: Vec::new(),
            ..BaseDirs::new(|_| None, None)
        };
        let there = "DBusActivatable=true";
        let kind = |name: &str| format!("{there}\nCategories=System;{name};");
        let (files, terminal) = (kind("FileManager"), kind("TerminalEmulator"));
        let hidden = format!("{files}\nNoDisplay=true");
        let elsewhere = format!("{files}\nOnlyShowIn=Other");
        let mut apps = vec![
            ("web", there),
            ("gone", "Exec=/nonexistent/program"),
            ("hidden", &hidden),
            ("a", &elsewhere),
            ("files", &files),
            ("term-server", &terminal),
            ("term", &terminal),
            ("tty", &terminal),
        ];
        let pinned = |apps: &[_]| pins(&dirs, &entries(apps), OsStr::new(""), "KDE");
        assert_eq!(
            pinned(&apps),
            ["web.desktop", "files.desktop", "term.desktop"]
        );
        // One that is everything is pinned once, and nothing is no error.
        let all = kind("FileManager;TerminalEmulator;WebBrowser");
        apps = vec![("all", &all)];
        assert_eq!(pinned(&apps), ["all.desktop"]);
        assert!(pinned(&[]).is_empty());
        fs::remove_dir_all(&home)
    }
}
