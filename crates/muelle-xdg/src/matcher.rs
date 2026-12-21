//! Which installed application a window belongs to (plan-linux.md §7.7).
//!
//! A Wayland window names itself with an `app_id`, an XWayland one with its
//! `WM_CLASS`; both are passed as [`Window::app_id`]. They usually, but not
//! always, match a desktop file. The rules below are tried in order and the
//! first that finds one application wins. A name that two applications could
//! claim under the same rule is left to the next rule, so a guess never picks
//! one of them at random.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    path::Path,
};

use crate::DesktopEntry;

/// Programs that start other programs. Their name says nothing about the
/// application, so the `Exec` and process rules look past or skip them.
const LAUNCHERS: [&str; 22] = [
    "env",
    "sh",
    "bash",
    "dash",
    "zsh",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "java",
    "mono",
    "electron",
    "wine",
    "wine64",
    "flatpak",
    "snap",
    "sudo",
    "pkexec",
    "xdg-open",
    "gtk-launch",
    "kioclient",
];

/// What the window system says about a window.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window<'a> {
    /// The Wayland `app_id`, or the class of `WM_CLASS` for XWayland.
    pub app_id: &'a str,
    /// The program of the window's process, when the backend gives a pid
    /// (`/proc/<pid>/exe`).
    pub exe: Option<&'a Path>,
    /// The process's command line (`/proc/<pid>/cmdline`), when known.
    pub args: &'a [String],
}

/// The rule that found the application, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// `app_id` is the desktop file ID, with or without `.desktop`.
    DesktopId,
    /// `StartupWMClass` is `app_id`.
    WmClass,
    /// One of them is the last part of the other's reverse-DNS name, such as
    /// `org.gnome.Nautilus` and `nautilus`.
    ReverseDns,
    /// The same after ignoring case and treating `_`, `-` and spaces alike.
    Loose,
    /// A Steam game: `steam_app_<id>` and an entry that runs
    /// `steam://rungameid/<id>`.
    Steam,
    /// A Chromium web app: `crx_<id>` or `<browser>-<id>-<profile>`.
    WebApp,
    /// The application ID that `flatpak run` starts.
    Flatpak,
    /// A Snap: desktop file `<snap>_<app>.desktop`.
    Snap,
    /// A Windows program that Wine starts: `<name>.exe`.
    Wine,
    /// The program in `Exec`.
    Exec,
    /// The window's process.
    Process,
}

/// A match: the desktop file ID, such as `org.gnome.Nautilus.desktop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match<'a> {
    pub id: &'a str,
    pub rule: Rule,
}

/// Finds applications for windows. Build it again when the installed
/// applications change.
#[derive(Debug, Default)]
pub struct AppMatcher {
    /// ID without `.desktop` → ID.
    ids: HashMap<String, String>,
    wm_classes: Index,
    /// Loose form of the last part of reverse-DNS IDs.
    short_ids: Index,
    /// Loose form of IDs and `StartupWMClass`.
    loose: Index,
    steam: Index,
    web_apps: Index,
    flatpak: Index,
    snap: Index,
    /// Lower-case `.exe` names started through Wine.
    wine: Index,
    /// Loose form of the program in `Exec`.
    programs: Index,
}

impl AppMatcher {
    /// `entries` as [`crate::installed`] returns them. Hidden entries are
    /// already gone there; entries kept out of menus count, since their
    /// windows still need a name and an icon.
    #[must_use]
    pub fn new(entries: &BTreeMap<String, DesktopEntry>) -> Self {
        let mut matcher = Self::default();
        for (id, entry) in entries {
            let stem = id.strip_suffix(".desktop").unwrap_or(id);
            matcher.ids.insert(stem.to_owned(), id.clone());
            matcher.loose.add(loose(stem), id);
            if let Some(class) = &entry.startup_wm_class {
                matcher.wm_classes.add(class.clone(), id);
                matcher.loose.add(loose(class), id);
            }
            if let Some(short) = reverse_dns_tail(stem) {
                matcher.short_ids.add(loose(short), id);
            }
            if let Some(web_app) = web_app_id(stem) {
                matcher.web_apps.add(web_app.to_owned(), id);
            }
            if let Some((snap, app)) = stem.split_once('_')
                && !snap.is_empty()
                && !app.is_empty()
                && !app.contains('_')
            {
                matcher.snap.add(loose(snap), id);
                if app != snap {
                    matcher.snap.add(loose(app), id);
                }
            }
            matcher.index_exec(id, entry);
        }
        matcher
    }

    fn index_exec(&mut self, id: &str, entry: &DesktopEntry) {
        let Some(exec) = entry.exec.as_deref() else {
            return;
        };
        if let Some(game) = exec
            .split("steam://rungameid/")
            .nth(1)
            .map(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|digits| digits.filter(|digits| !digits.is_empty()))
        {
            self.steam.add(game.to_owned(), id);
        }
        let Ok(lines) = entry.command_lines(&[]) else {
            return;
        };
        let Some(line) = lines.first() else {
            return;
        };
        let words: Vec<&str> = std::iter::once(line.program.as_os_str())
            .chain(line.args.iter().map(|arg| arg.as_os_str()))
            .filter_map(OsStr::to_str)
            .collect();
        let program = words.iter().position(|word| {
            let name = file_name(word);
            !word.contains('=') && name != "env"
        });
        let Some(start) = program else {
            return;
        };
        let name = file_name(words[start]);
        match name {
            "flatpak" => {
                if let Some(app) = flatpak_app(&words[start + 1..]) {
                    self.flatpak.add(app.to_owned(), id);
                }
            }
            "wine" | "wine64" => {
                for word in &words[start + 1..] {
                    if let Some(exe) = windows_exe(word) {
                        self.wine.add(exe, id);
                    }
                }
            }
            _ if !is_launcher(name) => self.programs.add(loose(name), id),
            _ => {}
        }
    }

    /// The application of `window`, or `None` when no rule finds exactly one.
    #[must_use]
    pub fn find(&self, window: Window<'_>) -> Option<Match<'_>> {
        let app_id = window.app_id.trim();
        let by_app_id = (!app_id.is_empty())
            .then(|| self.find_app_id(app_id))
            .flatten();
        by_app_id.or_else(|| found(self.find_process(window), Rule::Process))
    }

    fn find_app_id(&self, app_id: &str) -> Option<Match<'_>> {
        let stem = app_id.strip_suffix(".desktop").unwrap_or(app_id);
        let folded = loose(stem);
        found(self.ids.get(stem), Rule::DesktopId)
            .or_else(|| found(self.wm_classes.get(app_id), Rule::WmClass))
            .or_else(|| {
                let tail = reverse_dns_tail(stem).map(loose);
                found(
                    tail.as_deref()
                        .and_then(|tail| self.loose.get(tail))
                        .or_else(|| self.short_ids.get(&folded)),
                    Rule::ReverseDns,
                )
            })
            .or_else(|| found(self.loose.get(&folded), Rule::Loose))
            .or_else(|| {
                let game = stem.strip_prefix("steam_app_")?;
                found(self.steam.get(game), Rule::Steam)
            })
            .or_else(|| {
                let web_app = stem
                    .strip_prefix("crx_")
                    .filter(|id| is_extension_id(id))
                    .or_else(|| web_app_id(stem))?;
                found(self.web_apps.get(web_app), Rule::WebApp)
            })
            .or_else(|| found(self.flatpak.get(stem), Rule::Flatpak))
            .or_else(|| found(self.snap.get(&folded), Rule::Snap))
            .or_else(|| {
                let exe = windows_exe(app_id)?;
                found(self.wine.get(&exe), Rule::Wine)
            })
            .or_else(|| found(self.programs.get(&folded), Rule::Exec))
    }

    /// The program, then the first argument that is not a launcher: a Wine
    /// program's `.exe` or an interpreter's script.
    fn find_process(&self, window: Window<'_>) -> Option<&String> {
        let exe = window
            .exe
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .filter(|name| !is_launcher(name));
        if let Some(id) = exe.and_then(|name| self.programs.get(&loose(name))) {
            return Some(id);
        }
        for arg in window.args {
            if let Some(id) = windows_exe(arg).and_then(|exe| self.wine.get(&exe)) {
                return Some(id);
            }
            let name = file_name(arg);
            if arg.starts_with('-') || is_launcher(name) {
                continue;
            }
            return self.programs.get(&loose(name));
        }
        None
    }
}

fn found(id: Option<&String>, rule: Rule) -> Option<Match<'_>> {
    id.map(|id| Match { id, rule })
}

/// Names that point to one application; a name that two claim points to none.
#[derive(Debug, Default)]
struct Index(HashMap<String, Option<String>>);

impl Index {
    fn add(&mut self, key: String, id: &str) {
        if key.is_empty() {
            return;
        }
        self.0
            .entry(key)
            .and_modify(|found| {
                if found.as_deref() != Some(id) {
                    *found = None;
                }
            })
            .or_insert_with(|| Some(id.to_owned()));
    }

    fn get(&self, key: &str) -> Option<&String> {
        self.0.get(key).and_then(Option::as_ref)
    }
}

/// Lower case, with `_` and spaces written as `-`.
fn loose(name: &str) -> String {
    name.trim()
        .chars()
        .map(|char| match char {
            '_' | ' ' => '-',
            _ => char.to_ascii_lowercase(),
        })
        .collect()
}

/// `Nautilus` for `org.gnome.Nautilus`. Names with fewer than three parts are
/// not reverse-DNS: `org.kde` is not, and `1.2` in a version is not either.
fn reverse_dns_tail(name: &str) -> Option<&str> {
    let parts: Vec<&str> = name.split('.').collect();
    (parts.len() >= 3 && parts.iter().all(|part| !part.is_empty())).then(|| parts[parts.len() - 1])
}

/// Chromium extension IDs are 32 letters from `a` to `p`.
fn is_extension_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
}

/// The extension ID in `chrome-<id>-Default`, `brave-<id>-Profile_1` and
/// the like.
fn web_app_id(name: &str) -> Option<&str> {
    name.split('-').find(|part| is_extension_id(part))
}

/// The application ID in the arguments after `flatpak`: the first word after
/// `run` that is not an option.
fn flatpak_app<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut args = args.iter().copied();
    args.by_ref().find(|arg| *arg == "run")?;
    args.find(|arg| !arg.starts_with('-'))
}

/// `notepad.exe` for `C:\Windows\notepad.exe` or `NOTEPAD.EXE`, in lower case.
fn windows_exe(text: &str) -> Option<String> {
    let name = text.rsplit(['\\', '/']).next()?.trim().to_ascii_lowercase();
    (name.len() > 4 && name.ends_with(".exe")).then_some(name)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `python3.12` counts as `python3`.
fn is_launcher(name: &str) -> bool {
    let base = name.split_once('.').map_or(name, |(base, version)| {
        if version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            base
        } else {
            name
        }
    });
    LAUNCHERS.contains(&base)
}

#[cfg(test)]
mod tests;
