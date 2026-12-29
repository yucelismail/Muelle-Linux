//! Reading `.desktop` files (Desktop Entry specification 1.5).
//!
//! The reader is forgiving where desktops are: a line it cannot read is
//! skipped, a repeated key keeps its last value, and a repeated group adds to
//! the first one.

use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::{
    exec::{self, CommandLine, ExecError, Fields, Target},
    files::open_regular,
    locale::{Locale, without_encoding},
};

/// The largest entries in use are about 30 KB, almost all of it translations.
const MAX_BYTES: u64 = 1024 * 1024;
/// Apps have a handful. Each may take a look into several catalogs.
const MAX_ACTIONS: usize = 64;
const MAIN_GROUP: &str = "Desktop Entry";
const ACTION_PREFIX: &str = "Desktop Action ";
/// Which gettext catalog has the texts that the entry itself does not
/// translate. Not in the specification, but GLib and KDE follow them where
/// distributions use them.
const CATALOG_KEYS: [&str; 3] = [
    "X-Ubuntu-Gettext-Domain",
    "X-GNOME-Gettext-Domain",
    "X-Debian-Gettext-Domain",
];

#[derive(Debug, Error)]
pub enum EntryError {
    #[error("could not read the desktop entry: {0}")]
    Io(#[from] io::Error),
    #[error("the desktop entry is larger than {MAX_BYTES} bytes")]
    TooLarge,
    #[error("the file has no [{MAIN_GROUP}] group")]
    NoMainGroup,
    #[error("the desktop entry does not describe an application")]
    NotAnApplication,
    #[error("the desktop entry has no name")]
    NoName,
}

/// An application, with its texts already in the user's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The file it was read from.
    pub path: PathBuf,
    pub name: String,
    /// An icon name or an absolute path.
    pub icon: Option<String>,
    /// Still quoted; [`DesktopEntry::command_lines`] turns it into arguments.
    pub exec: Option<String>,
    /// If this program is missing, the application is not really installed.
    pub try_exec: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    pub dbus_activatable: bool,
    pub startup_wm_class: Option<String>,
    /// `X-SnapInstanceName`: the Snap package the entry belongs to.
    pub snap_instance: Option<String>,
    /// Installed, but not meant for menus.
    pub no_display: bool,
    /// Deleted by the user: the same as having no file at all.
    pub hidden: bool,
    /// `None` without the key, which is not the same as an empty list.
    pub only_show_in: Option<Vec<String>>,
    pub not_show_in: Vec<String>,
    /// What kind of application it is, such as `WebBrowser`.
    pub categories: Vec<String>,
    pub actions: Vec<DesktopAction>,
}

/// An extra way to start the application, such as "New private window".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// Missing only if the application is started through D-Bus.
    pub exec: Option<String>,
}

impl DesktopEntry {
    pub fn read(path: &Path, locale: &Locale) -> Result<Self, EntryError> {
        let mut bytes = Vec::new();
        open_regular(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(EntryError::TooLarge);
        }
        Self::parse(&bytes, path, locale)
    }

    pub fn parse(bytes: &[u8], path: &Path, locale: &Locale) -> Result<Self, EntryError> {
        let groups = groups(bytes);
        let main = groups.get(MAIN_GROUP).ok_or(EntryError::NoMainGroup)?;
        if main.text("Type").as_deref() != Some("Application") {
            return Err(EntryError::NotAnApplication);
        }
        let dbus_activatable = main.flag("DBusActivatable");
        Ok(Self {
            path: path.to_owned(),
            name: main.name(main, locale).ok_or(EntryError::NoName)?,
            icon: main.localized("Icon", locale),
            exec: main.text("Exec"),
            try_exec: main.text("TryExec"),
            working_dir: main.text("Path").map(PathBuf::from),
            terminal: main.flag("Terminal"),
            dbus_activatable,
            startup_wm_class: main.text("StartupWMClass"),
            snap_instance: main.text("X-SnapInstanceName"),
            no_display: main.flag("NoDisplay"),
            hidden: main.flag("Hidden"),
            only_show_in: main.list("OnlyShowIn"),
            not_show_in: main.list("NotShowIn").unwrap_or_default(),
            categories: main.list("Categories").unwrap_or_default(),
            actions: actions(&groups, main, dbus_activatable, locale),
        })
    }

    /// Whether the entry belongs in a list of applications. `current_desktop`
    /// is the value of `XDG_CURRENT_DESKTOP`, such as `ubuntu:GNOME`.
    #[must_use]
    pub fn is_shown(&self, current_desktop: &str) -> bool {
        !self.hidden && !self.no_display && self.belongs_to(current_desktop)
    }

    /// Whether the entry's program really is installed: what `TryExec` names,
    /// if it is there, and also the first word of `Exec`. An `Exec` that
    /// cannot be read is not installed; without one the entry has to be
    /// `DBusActivatable`. `path` is the value of the `PATH` variable; the
    /// environment is not read.
    #[must_use]
    pub fn is_installed(&self, path: &OsStr) -> bool {
        let installed = |program: &str| program_installed(program, path);
        if self
            .try_exec
            .as_deref()
            .is_some_and(|name| !installed(name))
        {
            return false;
        }
        let Some(exec) = self.exec.as_deref() else {
            return self.dbus_activatable;
        };
        exec::first_word(exec).is_some_and(|program| installed(&program))
    }

    /// The first desktop named in either list decides.
    fn belongs_to(&self, current_desktop: &str) -> bool {
        let only = self.only_show_in.as_deref();
        for desktop in current_desktop.split(':') {
            let listed = |list: &[String]| list.iter().any(|name| name == desktop);
            if only.is_some_and(listed) {
                return true;
            }
            if listed(&self.not_show_in) {
                return false;
            }
        }
        only.is_none()
    }

    /// The programs to run to open `targets`, usually one. There are several
    /// when the application takes a single file and more were given.
    pub fn command_lines(&self, targets: &[Target]) -> Result<Vec<CommandLine>, ExecError> {
        self.expand(self.exec.as_deref(), targets)
    }

    /// The program to run for one of this entry's actions.
    pub fn action_command_lines(
        &self,
        action: &DesktopAction,
    ) -> Result<Vec<CommandLine>, ExecError> {
        self.expand(action.exec.as_deref(), &[])
    }

    fn expand(
        &self,
        exec: Option<&str>,
        targets: &[Target],
    ) -> Result<Vec<CommandLine>, ExecError> {
        let fields = Fields {
            name: &self.name,
            icon: self.icon.as_deref(),
            path: OsString::from(&self.path),
        };
        exec::command_lines(exec.unwrap_or_default(), &fields, targets)
    }
}

/// Only the actions named in `Actions` count, in that order. One without a
/// required key is left out, and so is what follows after the first few.
fn actions(
    groups: &HashMap<&str, Group<'_>>,
    main: &Group<'_>,
    dbus_activatable: bool,
    locale: &Locale,
) -> Vec<DesktopAction> {
    let mut actions = Vec::new();
    let mut seen = HashSet::new();
    let listed = main.list("Actions").unwrap_or_default();
    for id in listed.into_iter().take(MAX_ACTIONS) {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(group) = groups.get(format!("{ACTION_PREFIX}{id}").as_str()) else {
            continue;
        };
        let exec = group.text("Exec");
        if exec.is_none() && !dbus_activatable {
            continue;
        }
        let Some(name) = group.name(main, locale) else {
            continue;
        };
        actions.push(DesktopAction {
            id,
            name,
            icon: group.localized("Icon", locale),
            exec,
        });
    }
    actions
}

/// Whether `program` is installed: an absolute path is checked where it is,
/// a bare name is looked up in the folders of `path` in order, and any other
/// relative path counts as not installed.
fn program_installed(program: &str, path: &OsStr) -> bool {
    let program = Path::new(program);
    if program.is_absolute() {
        runnable(program)
    } else if program.components().count() != 1 {
        false
    } else {
        env::split_paths(path)
            .filter(|folder| !folder.as_os_str().is_empty())
            .any(|folder| runnable(&folder.join(program)))
    }
}

/// A regular file this user may execute, a link followed. On
/// Windows a regular file is enough.
fn runnable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) && may_execute(path)
}

#[cfg(unix)]
fn may_execute(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

#[cfg(not(unix))]
const fn may_execute(_: &Path) -> bool {
    true
}

/// The raw values of a group, by key and locale tag (empty without one).
#[derive(Default)]
struct Group<'a>(HashMap<(&'a str, String), &'a str>);

impl Group<'_> {
    fn raw(&self, key: &str, tag: &str) -> Option<&str> {
        self.0.get(&(key, tag.to_owned())).copied()
    }

    /// An empty value counts as a missing key.
    fn text(&self, key: &str) -> Option<String> {
        self.raw(key, "")
            .map(unescape)
            .filter(|value| !value.is_empty())
    }

    /// The entry's own translation comes first, then the one in the catalog
    /// that its `main` group names.
    fn name(&self, main: &Group<'_>, locale: &Locale) -> Option<String> {
        self.translated("Name", locale).or_else(|| {
            let name = self.text("Name")?;
            let mut domains: Vec<_> = CATALOG_KEYS
                .iter()
                .filter_map(|key| main.text(key))
                .collect();
            // Usually the same one, if there are several.
            domains.dedup();
            let mut domains = domains.iter();
            let translated = domains.find_map(|domain| locale.translate(domain, &name));
            Some(translated.unwrap_or(name))
        })
    }

    fn localized(&self, key: &str, locale: &Locale) -> Option<String> {
        self.translated(key, locale).or_else(|| self.text(key))
    }

    fn translated(&self, key: &str, locale: &Locale) -> Option<String> {
        locale
            .tags()
            .iter()
            .filter_map(|tag| self.raw(key, tag))
            .map(unescape)
            .find(|value| !value.is_empty())
    }

    /// Old entries wrote `1` for `true`.
    fn flag(&self, key: &str) -> bool {
        matches!(self.raw(key, ""), Some("true" | "1"))
    }

    fn list(&self, key: &str) -> Option<Vec<String>> {
        self.raw(key, "").map(split_list)
    }
}

/// The groups this reader uses. Lines that are not UTF-8 are skipped, so an
/// old translation in another encoding does not cost the whole entry.
fn groups(bytes: &[u8]) -> HashMap<&str, Group<'_>> {
    let mut groups: HashMap<&str, Group<'_>> = HashMap::new();
    let mut current = None;
    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(line) = std::str::from_utf8(line).map(str::trim) else {
            // What follows a header is not the group's before it.
            if line.trim_ascii_start().starts_with(b"[") {
                current = None;
            }
            continue;
        };
        if line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            current = header
                .strip_suffix(']')
                .filter(|name| *name == MAIN_GROUP || name.starts_with(ACTION_PREFIX));
            if let Some(name) = current {
                groups.entry(name).or_default();
            }
            continue;
        }
        let Some(group) = current.and_then(|name| groups.get_mut(name)) else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim_end();
        let (key, tag) = match key.split_once('[') {
            // A tag without a language must not replace the untranslated value.
            Some((key, tag)) => match tag.strip_suffix(']').map(without_encoding) {
                Some(tag) if !tag.is_empty() => (key, tag),
                _ => continue,
            },
            None => (key, String::new()),
        };
        group.0.insert((key, tag), value.trim_start());
    }
    groups
}

fn unescaped(code: char) -> Option<char> {
    Some(match code {
        's' => ' ',
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '\\' => '\\',
        _ => return None,
    })
}

/// An unknown escape stays as written: entries often have `\$` in `Exec` where
/// the specification asks for `\\$`, and both then mean the same.
fn unescape(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            text.push(char);
            continue;
        }
        match chars.next() {
            Some(code) => match unescaped(code) {
                Some(char) => text.push(char),
                None => text.extend(['\\', code]),
            },
            None => text.push('\\'),
        }
    }
    text
}

/// Splits at `;` but not at `\;`. Empty items are dropped.
fn split_list(raw: &str) -> Vec<String> {
    let mut items = vec![String::new()];
    let mut chars = raw.chars();
    while let Some(char) = chars.next() {
        if char == ';' {
            items.push(String::new());
            continue;
        }
        let Some(item) = items.last_mut() else { break };
        if char != '\\' {
            item.push(char);
            continue;
        }
        match chars.next() {
            Some(';') => item.push(';'),
            Some(code) => match unescaped(code) {
                Some(char) => item.push(char),
                None => item.extend(['\\', code]),
            },
            None => item.push('\\'),
        }
    }
    items.retain(|item| !item.is_empty());
    items
}

#[cfg(test)]
mod tests;
