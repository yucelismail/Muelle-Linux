//! Which installed application a window belongs to (plan-linux.md §7.7).
//!
//! A Wayland window names itself with an `app_id`, an XWayland one with its
//! `WM_CLASS`; both are passed as [`Window::app_id`]. They usually, but not
//! always, match a desktop file. The rules below are tried in order and the
//! first that finds one application wins.
//!
//! When several applications claim a name under one rule, the one shown in
//! menus wins if it is the only one shown: a program's helper entries, such
//! as a URL handler with `NoDisplay=true`, often share its name. Otherwise the
//! name is left to the next rule, so a guess never picks one at random.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    path::Path,
    sync::Arc,
};

use crate::DesktopEntry;

/// Programs that start another program named in their arguments: an
/// interpreter's script.
const INTERPRETERS: &[&str] = &[
    "python", "perl", "ruby", "node", "nodejs", "java", "mono", "gjs", "electron",
];
/// Programs that run the command after their options as another user.
const ADMIN: &[&str] = &["sudo", "pkexec"];
/// Programs whose name says nothing about the application, and whose
/// arguments are not a program either (a shell command, a file to open).
const OTHER_LAUNCHERS: &[&str] = &[
    "env",
    "sh",
    "bash",
    "dash",
    "zsh",
    "wine",
    "wine-preloader",
    "wine64-preloader",
    "flatpak",
    "snap",
    "xdg-open",
    "gtk-launch",
    "kioclient",
];
/// Programs that come with Wine. Generated entries start the application
/// through `start.exe`, so these never name it.
const WINE_HELPERS: &[&str] = &[
    "start.exe",
    "cmd.exe",
    "explorer.exe",
    "rundll32.exe",
    "winebrowser.exe",
    "wineconsole.exe",
    "winemenubuilder.exe",
];
/// Script and package endings dropped from program names.
const PROGRAM_ENDINGS: &[&str] = &[".py", ".pl", ".rb", ".js", ".jar", ".exe"];
/// Scripts whose name says nothing about the application, as [`program_key`]
/// gives them: Electron's archive, and the usual names of a first file.
const COMMON_SCRIPTS: &[&str] = &[
    "app", "app.asar", "index", "main", "--main--", "run", "start",
];
/// Architecture and system words in AppImage file names, as
/// [`program_key`] sees them (`_` already `-`).
const BUILD_WORDS: &[&str] = &[
    "linux", "x86", "x64", "amd64", "aarch64", "arm64", "armhf", "i386", "i686",
];
/// `flatpak run` options whose value is the next word when not given with `=`.
const FLATPAK_VALUES: &[&str] = &[
    "--arch",
    "--branch",
    "--command",
    "--commit",
    "--cwd",
    "--env",
    "--filesystem",
    "--own-name",
    "--runtime",
    "--runtime-commit",
    "--runtime-version",
    "--talk-name",
    "--system-talk-name",
    "--system-own-name",
    "--persist",
    "--socket",
    "--device",
    "--share",
];
/// What Linux adds to `/proc/<pid>/exe` when the program file was replaced,
/// as a package update does while the application runs.
const DELETED: &str = " (deleted)";

/// What the window system says about a window.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window<'a> {
    /// The Wayland `app_id`, or the class of `WM_CLASS` for XWayland.
    pub app_id: &'a str,
    /// The program of the window's process, when the backend gives a pid
    /// (`/proc/<pid>/exe`). A ` (deleted)` at its end is ignored.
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
    /// One of these two after ignoring case and treating `_`, `-` and spaces
    /// alike.
    Loose,
    /// One of them is the last part of the other's reverse-DNS name, such as
    /// `org.gnome.Nautilus` and `nautilus`.
    ReverseDns,
    /// A Steam game: `steam_app_<id>` and an entry that runs
    /// `steam://rungameid/<id>`.
    Steam,
    /// A Chromium web app: `crx_<id>` or `<browser>-<id>-<profile>`.
    WebApp,
    /// The application ID that `flatpak run` starts.
    Flatpak,
    /// A Snap: an entry with `X-SnapInstanceName`, desktop file
    /// `<snap>_<app>.desktop`.
    Snap,
    /// A Windows program that Wine starts: `<name>.exe`.
    Wine,
    /// An AppImage: `Exec` runs `<Name>-<version>.AppImage`, or the entry is
    /// one AppImageLauncher made (`appimagekit_<hash>-<Name>.desktop`).
    AppImage,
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
    ids: HashMap<Box<str>, Arc<str>>,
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
    /// AppImage names, as [`program_key`] gives them.
    app_images: Index,
    /// The program in `Exec`, as [`program_key`] gives it.
    programs: Index,
    /// The whole path of a script that an interpreter in `Exec` runs, and of
    /// a program with one of [`COMMON_SCRIPTS`], which may be a script too.
    scripts: Index,
}

impl AppMatcher {
    /// `entries` as [`crate::installed`] returns them. Hidden entries are
    /// already gone there; entries kept out of menus count, since their
    /// windows still need a name and an icon.
    #[must_use]
    pub fn new(entries: &BTreeMap<String, DesktopEntry>) -> Self {
        let mut matcher = Self::default();
        for (id, entry) in entries {
            let id: &Arc<str> = &id.as_str().into();
            let candidate = Candidate {
                id,
                shown: !entry.no_display,
            };
            let stem = id.strip_suffix(".desktop").unwrap_or(id);
            matcher.ids.insert(stem.into(), Arc::clone(id));
            matcher.loose.add(loose(stem), candidate);
            if let Some(class) = &entry.startup_wm_class {
                matcher.wm_classes.add(class.clone(), candidate);
                matcher.loose.add(loose(class), candidate);
            }
            if let Some(short) = reverse_dns_tail(stem) {
                matcher.short_ids.add(loose(short), candidate);
            }
            if let Some(instance) = &entry.snap_instance {
                matcher.snap.add(loose(instance), candidate);
                if let Some(app) = stem.strip_prefix(&format!("{instance}_")) {
                    matcher.snap.add(loose(app), candidate);
                }
            }
            if let Some(name) = app_image_entry_name(stem) {
                matcher.app_images.add(program_key(name), candidate);
            }
            matcher.index_exec(candidate, stem, entry);
        }
        matcher
    }

    fn index_exec(&mut self, candidate: Candidate<'_>, stem: &str, entry: &DesktopEntry) {
        let exec = entry.exec.as_deref().unwrap_or_default();
        let game = exec
            .split("steam://rungameid/")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .filter(|digits| !digits.is_empty());
        if let Some(game) = game {
            self.steam.add(game.to_owned(), candidate);
        }
        let line = entry
            .command_lines(&[])
            .ok()
            .and_then(|lines| lines.into_iter().next());
        let words: Vec<&str> = line
            .iter()
            .flat_map(|line| {
                std::iter::once(line.program.as_os_str())
                    .chain(line.args.iter().map(|arg| arg.as_os_str()))
            })
            .filter_map(OsStr::to_str)
            .collect();
        let web_app = web_app_id(stem)
            .or_else(|| {
                let class = entry.startup_wm_class.as_deref()?;
                class
                    .strip_prefix("crx_")
                    .filter(|id| is_extension_id(id))
                    .or_else(|| web_app_id(class))
            })
            .or_else(|| {
                words.iter().find_map(|word| {
                    word.strip_prefix("--app-id=")
                        .filter(|id| is_extension_id(id))
                })
            });
        if let Some(web_app) = web_app {
            self.web_apps.add(web_app.to_owned(), candidate);
        }
        // A game or web app runs Steam or the browser; those names belong to
        // the programs' own entries.
        let runs_another = game.is_some() || web_app.is_some();
        // A page in a window of its own: the program's own entry goes before
        // it. But the program may also be one that is only for this page.
        let shows_page = words.iter().any(|word| {
            word.strip_prefix("--app=")
                .is_some_and(|page| page.contains("://"))
        });
        let candidate = Candidate {
            shown: candidate.shown && !shows_page,
            ..candidate
        };
        let Some((program, rest)) = program_and_rest(&words) else {
            return;
        };
        let before = words.len() - rest.len() - 1;
        let by_admin = words
            .iter()
            .take(before)
            .any(|word| ADMIN.contains(&file_name(word)));
        let name = file_name(program);
        match launcher(name) {
            Some("flatpak") if !runs_another => {
                if let Some(app) = flatpak_app(rest) {
                    self.flatpak.add(app.to_ascii_lowercase(), candidate);
                }
            }
            Some("wine") => {
                for word in rest {
                    if let Some(exe) =
                        windows_exe(word).filter(|exe| !WINE_HELPERS.contains(&exe.as_str()))
                    {
                        self.wine.add(exe, candidate);
                    }
                }
            }
            Some(base) if INTERPRETERS.contains(&base) && !runs_another => {
                if let Some(target) = interpreted_program(base, rest) {
                    if target.starts_with('/') {
                        self.scripts.add(target.to_owned(), candidate);
                    }
                    if !is_common_script(target) {
                        self.add_program(file_name(target), candidate);
                    }
                }
            }
            None if !runs_another => {
                if program.starts_with('/') && (by_admin || is_common_script(program)) {
                    self.scripts.add(program.to_owned(), candidate);
                }
                if !is_any_script(name) {
                    self.add_program(name, candidate);
                }
            }
            _ => {}
        }
    }

    fn add_program(&mut self, name: &str, candidate: Candidate<'_>) {
        let key = program_key(name);
        if is_app_image(name) {
            self.app_images.add(key, candidate);
        } else {
            self.programs.add(key, candidate);
        }
    }

    /// The application of `window`, or `None` when no rule finds one.
    #[must_use]
    pub fn find(&self, window: Window<'_>) -> Option<Match<'_>> {
        let app_id = window.app_id.trim();
        let by_app_id = (!app_id.is_empty())
            .then(|| self.find_app_id(app_id))
            .flatten();
        by_app_id
            .or_else(|| found(self.find_process(window), Rule::Process))
            // Its process tells more than the last part of its name, but not
            // every compositor tells of that.
            .or_else(|| {
                let stem = app_id.strip_suffix(".desktop").unwrap_or(app_id);
                let tail = loose(reverse_dns_tail(stem)?);
                found(self.snap.get(&tail), Rule::Snap)
            })
    }

    fn find_app_id(&self, app_id: &str) -> Option<Match<'_>> {
        let stem = app_id.strip_suffix(".desktop").unwrap_or(app_id);
        let folded = loose(stem);
        // An ID may itself end with `.desktop`, such as `org.telegram.desktop`.
        let id = self.ids.get(app_id).or_else(|| self.ids.get(stem));
        found(id, Rule::DesktopId)
            .or_else(|| {
                let (id, shown) = self.wm_classes.claim(app_id)?;
                let other = (!shown).then(|| self.find_shown(&folded)).flatten();
                other.or_else(|| found(Some(id), Rule::WmClass))
            })
            // Before the last part of a name: another application may have
            // that one.
            .or_else(|| {
                let whole = self.loose.claim(&loose(app_id));
                let (id, shown) = whole.or_else(|| self.loose.claim(&folded))?;
                // One that is in no menu leaves the name to one that is.
                let other = (!shown).then(|| self.find_shown(&folded)).flatten();
                other.or_else(|| found(Some(id), Rule::Loose))
            })
            // Before the last part, too: it is the whole name of a Flatpak.
            .or_else(|| {
                let whole = self.flatpak.get(&app_id.to_ascii_lowercase());
                let flatpak = whole.or_else(|| self.flatpak.get(&stem.to_ascii_lowercase()));
                found(flatpak, Rule::Flatpak)
            })
            .or_else(|| {
                let tail = reverse_dns_tail(stem).map(loose);
                found(
                    tail.as_deref()
                        .and_then(|tail| self.loose.get(tail))
                        .or_else(|| self.short_ids.get(&folded)),
                    Rule::ReverseDns,
                )
            })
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
            .or_else(|| found(self.snap.get(&folded), Rule::Snap))
            .or_else(|| {
                let exe = windows_exe(app_id)?;
                found(self.wine.get(&exe), Rule::Wine)
            })
            .or_else(|| found(self.app_images.get(&program_key(stem)), Rule::AppImage))
            .or_else(|| {
                // The process tells whose script it is.
                let key = (!is_any_script(stem)).then(|| program_key(stem))?;
                found(self.programs.get(&key), Rule::Exec)
            })
    }

    /// The application in the menus that has this name, as [`loose`] gives it.
    fn find_shown(&self, name: &str) -> Option<Match<'_>> {
        [
            (&self.loose, Rule::Loose),
            (&self.short_ids, Rule::ReverseDns),
            (&self.snap, Rule::Snap),
        ]
        .into_iter()
        .find_map(|(index, rule)| {
            let (id, shown) = index.claim(name)?;
            shown.then_some(Match { id, rule })
        })
    }

    /// The program, then the command line: any Wine `.exe` in it, and the
    /// first argument that is neither an option nor a launcher, such as an
    /// interpreter's script.
    fn find_process(&self, window: Window<'_>) -> Option<&Arc<str>> {
        let exe = window
            .exe
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .map(|name| name.strip_suffix(DELETED).unwrap_or(name))
            .filter(|name| launcher(name).is_none());
        if let Some(name) = exe {
            // Of several programs with one name, the one at this path.
            let path = window.exe.and_then(Path::to_str).unwrap_or_default();
            let path = path.strip_suffix(DELETED).unwrap_or(path);
            if let Some(id) = self.scripts.get(path).or_else(|| self.program(name)) {
                return Some(id);
            }
        }
        let is_wine = |name: &str| launcher(name).is_some_and(|base| base.starts_with("wine"));
        let mut wine = window
            .exe
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .is_some_and(|name| is_wine(name.strip_suffix(DELETED).unwrap_or(name)));
        let mut program_seen = false;
        // The last launcher before the program.
        let mut launched = None;
        let mut args = window.args.iter();
        while let Some(arg) = args.next() {
            // After the program it is only a word.
            wine = wine || !program_seen && is_wine(file_name(arg));
            if let Some(id) = windows_exe(arg)
                .filter(|_| wine)
                .and_then(|exe| self.wine.get(&exe))
            {
                return Some(id);
            }
            let name = file_name(arg);
            let base = launcher(name);
            if program_seen || arg.starts_with('-') || base.is_some() {
                if !program_seen {
                    if launched.is_some_and(|base| takes_value(base, arg)) {
                        args.next();
                    }
                    launched = base.or(launched);
                }
                continue;
            }
            program_seen = true;
            let common = is_common_script(arg);
            if launched.is_some() || common {
                if let Some(id) = self.scripts.get(arg) {
                    return Some(id);
                }
                // Any application may have a script of this name.
                if launched.is_some() && common {
                    continue;
                }
            }
            if let Some(id) = self.program(name) {
                return Some(id);
            }
        }
        None
    }

    fn program(&self, name: &str) -> Option<&Arc<str>> {
        let key = program_key(name);
        self.programs
            .get(&key)
            .or_else(|| self.app_images.get(&key))
    }
}

fn found(id: Option<&Arc<str>>, rule: Rule) -> Option<Match<'_>> {
    id.map(|id| Match { id, rule })
}

#[derive(Debug, Clone, Copy)]
struct Candidate<'a> {
    id: &'a Arc<str>,
    /// Not `NoDisplay`.
    shown: bool,
}

/// The applications that claim each name.
#[derive(Debug, Default)]
struct Index(HashMap<Box<str>, Vec<(Arc<str>, bool)>>);

impl Index {
    fn add(&mut self, key: String, candidate: Candidate<'_>) {
        if key.is_empty() {
            return;
        }
        let claims = self.0.entry(key.into()).or_default();
        if !claims.iter().any(|(id, _)| id == candidate.id) {
            // Nearly every name has one, and a list starts with room for four.
            claims.reserve_exact(1);
            claims.push((Arc::clone(candidate.id), candidate.shown));
        }
    }

    /// The only claim, or the only one shown in menus.
    fn get(&self, key: &str) -> Option<&Arc<str>> {
        self.claim(key).map(|(id, _)| id)
    }

    /// The same, and whether it is shown in menus.
    fn claim(&self, key: &str) -> Option<(&Arc<str>, bool)> {
        match self.0.get(key)?.as_slice() {
            [(id, shown)] => Some((id, *shown)),
            claims => {
                let mut shown = claims.iter().filter(|(_, shown)| *shown);
                let (id, _) = shown.next()?;
                shown.next().is_none().then_some((id, true))
            }
        }
    }
}

/// The program and its arguments, after `env` and `sudo` and what is theirs.
fn program_and_rest<'a, 'b>(words: &'b [&'a str]) -> Option<(&'a str, &'b [&'a str])> {
    let mut rest = words;
    loop {
        let (first, tail) = rest.split_first()?;
        rest = match file_name(first) {
            "env" => skip_env_settings(tail),
            name if ADMIN.contains(&name) => skip_admin_options(name, tail),
            _ => return Some((first, tail)),
        };
    }
}

/// The options of `sudo` and `pkexec`, and `NAME=value` settings.
fn skip_admin_options<'a, 'b>(base: &str, mut words: &'b [&'a str]) -> &'b [&'a str] {
    while let Some((word, tail)) = words.split_first() {
        words = match *word {
            "--" => return tail,
            _ if takes_value(base, word) => tail.get(1..).unwrap_or_default(),
            _ if word.starts_with('-') || is_setting(base, word) => tail,
            _ => break,
        };
    }
    words
}

/// `NAME=value` for `sudo`, but not a path with `=` in it. `pkexec` takes none.
fn is_setting(base: &str, word: &str) -> bool {
    let name = word.split_once('=').map(|(name, _)| name);
    base == "sudo" && name.is_some_and(|name| !name.contains('/'))
}

/// `env`'s options and `NAME=value` settings.
fn skip_env_settings<'a, 'b>(mut words: &'b [&'a str]) -> &'b [&'a str] {
    while let Some((word, tail)) = words.split_first() {
        words = match *word {
            "--" => return tail,
            "--unset" | "--chdir" | "--argv0" | "--split-string" => {
                tail.get(1..).unwrap_or_default()
            }
            // Short options, alone or together (`-iu NAME`): only the last
            // can take the next word.
            _ if word.starts_with('-') && !word.starts_with("--") => {
                if word.ends_with(['u', 'C', 'a', 'S']) {
                    tail.get(1..).unwrap_or_default()
                } else {
                    tail
                }
            }
            _ if word.starts_with('-') || word.contains('=') => tail,
            _ => break,
        };
    }
    words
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

/// How program names are compared: loose, without a script or `.exe` ending
/// and, for an AppImage, without its version and architecture:
/// `Obsidian-1.5.12.AppImage` and `obsidian` are both `obsidian`.
fn program_key(name: &str) -> String {
    let name = loose(file_name(name));
    if let Some(stem) = strip_suffix_ignore_case(&name, ".appimage") {
        // The name ends at the first version (`1.2`, `v1.2`) or build word.
        let name: Vec<&str> = stem
            .split('-')
            .take_while(|part| {
                let version = part.strip_prefix('v').unwrap_or(part);
                !version.starts_with(|char: char| char.is_ascii_digit())
                    && !BUILD_WORDS.contains(part)
            })
            .collect();
        return if name.is_empty() {
            stem.to_owned()
        } else {
            name.join("-")
        };
    }
    PROGRAM_ENDINGS
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .filter(|stem| !stem.is_empty())
        .unwrap_or(&name)
        .to_owned()
}

fn is_common_script(path: &str) -> bool {
    COMMON_SCRIPTS.contains(&program_key(path).as_str())
}

/// `main.py`, but not `main`, which may be a program's own name.
fn is_any_script(name: &str) -> bool {
    is_common_script(name) && program_key(name) != loose(file_name(name))
}

fn is_app_image(name: &str) -> bool {
    strip_suffix_ignore_case(name, ".appimage").is_some_and(|stem| !stem.is_empty())
}

/// `Name` for `appimagekit_<hash>-Name`, the IDs AppImageLauncher gives.
fn app_image_entry_name(stem: &str) -> Option<&str> {
    let rest = stem.strip_prefix("appimagekit_")?;
    let (hash, name) = rest.split_once('-')?;
    let is_hash = !hash.is_empty() && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    (is_hash && !name.is_empty()).then_some(name)
}

fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let at = text.len().checked_sub(suffix.len())?;
    let (stem, end) = (text.get(..at)?, text.get(at..)?);
    end.eq_ignore_ascii_case(suffix).then_some(stem)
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

/// The application ID after `flatpak run`. Flatpak IDs have at least three
/// parts, which tells them from option values (`--branch stable`); a
/// `//branch` or `/arch/branch` after the ID is dropped.
fn flatpak_app<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut args = args.iter().copied();
    args.by_ref().find(|arg| *arg == "run")?;
    while let Some(arg) = args.next() {
        if FLATPAK_VALUES.contains(&arg) {
            args.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let app = arg.split('/').next().unwrap_or(arg);
        let parts: Vec<&str> = app.split('.').collect();
        let valid = parts.len() >= 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            });
        if valid {
            return Some(app);
        }
    }
    None
}

/// Whether the word after this option of a launcher is its value.
fn takes_value(base: &str, option: &str) -> bool {
    if ADMIN.contains(&base)
        && let Some(letters) = option.strip_prefix('-')
        && !letters.starts_with('-')
    {
        // Several may stand together, as in `-Eu root`. What follows such a
        // letter in the same word is its value: `-uroot`.
        return letters.find(['u', 'g', 'C', 'D']) == letters.len().checked_sub(1);
    }
    let options: &[&str] = match base {
        "sudo" | "pkexec" => &["--user", "--group", "--chdir"],
        "python" => &["-W", "-X"],
        "java" => &["-cp", "-classpath", "--class-path"],
        _ => &[],
    };
    options.contains(&option)
}

/// The program an interpreter runs: the first word that is not an option, a
/// setting, an option's value or another launcher. `base` is the
/// launcher, as [`launcher`] gives it.
fn interpreted_program<'a>(base: &str, words: &[&'a str]) -> Option<&'a str> {
    let mut words = words.iter().copied();
    while let Some(word) = words.next() {
        match word {
            // Code or a module follows, not a file.
            "-c" | "-e" | "-m" => return None,
            "-jar" => return words.next(),
            _ if takes_value(base, word) => {
                words.next();
            }
            _ if word.starts_with('-')
                || word.contains('=')
                || launcher(file_name(word)).is_some() => {}
            _ => return Some(word),
        }
    }
    None
}

/// `notepad.exe` for `C:\Windows\notepad.exe` or `NOTEPAD.EXE`, in lower case.
fn windows_exe(text: &str) -> Option<String> {
    let name = text.rsplit(['\\', '/']).next()?.trim().to_ascii_lowercase();
    (name.len() > 4 && name.ends_with(".exe")).then_some(name)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The launcher a program name is, if any. A version is ignored:
/// `python3.12`, `python3` and `electron28` are `python` and `electron`,
/// `wine64` is `wine`.
fn launcher(name: &str) -> Option<&'static str> {
    let base = match name.split_once('.') {
        Some((base, version))
            if !version.is_empty()
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.') =>
        {
            base
        }
        _ => name,
    };
    let base = base.trim_end_matches(|char: char| char.is_ascii_digit());
    INTERPRETERS
        .iter()
        .chain(ADMIN)
        .chain(OTHER_LAUNCHERS)
        .copied()
        .find(|launcher| *launcher == base || *launcher == name)
}

#[cfg(test)]
mod tests;
