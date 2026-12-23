//! Which apps stand in the dock, in order, and which windows are theirs. The
//! bar's layout, the drawing and the labels all follow the one list that is
//! made here, so that a place and its picture cannot drift apart.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    sync::Arc,
};

use muelle_config::{Config, DockGroup};
use muelle_core::roster::{Group, MAX_RECENT, Roster, is_group_id, is_separator_id};
use muelle_xdg::{AppMatcher, DesktopEntry, matcher};

use crate::{label::name, proc::Process};

/// Before the app ID of windows that belong to no installed app. They have a
/// place all the same (plan-linux.md D-16), but cannot be started again.
const UNMATCHED: &str = "muelle:unmatched:";
/// Before the number of a window that does not even have an app ID.
const NAMELESS: &str = "muelle:window:";
/// What both have for an icon, from the freedesktop.org icon names.
const PROGRAM_ICON: &str = "application-x-executable";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Separator,
    /// A gray box: a group, whose picture comes later, or the room of one
    /// icon in a dock that would have none.
    Box {
        running: bool,
    },
    App {
        /// `Icon=`, if there is one.
        icon: Option<Arc<str>>,
        /// What the label says; empty for none.
        name: Arc<str>,
        running: bool,
    },
}

#[derive(Clone, Debug)]
struct App {
    icon: Option<Arc<str>>,
    name: Arc<str>,
    /// Whether its program is there.
    installed: bool,
    /// Not a mere helper of another one, as the menu does not show it either.
    lasting: bool,
}

impl App {
    fn new(id: &str, entry: &DesktopEntry, path: &OsStr) -> Self {
        Self {
            icon: entry.icon.as_deref().map(Into::into),
            name: name::shown(&entry.name, id).into(),
            installed: entry.is_installed(path),
            lasting: !entry.no_display,
        }
    }
}

/// What is known of the apps on this computer. `path` is always the value of
/// the `PATH` variable.
#[derive(Debug, Default)]
pub struct Catalog {
    apps: HashMap<String, App>,
    /// `None` until all apps are known: a window that belongs to one that is
    /// not would stand there as unmatched, and then change.
    matcher: Option<AppMatcher>,
}

impl Catalog {
    /// Only these apps, for the first drawing.
    fn of<'a>(
        ids: impl Iterator<Item = &'a String>,
        path: &OsStr,
        find: impl Fn(&str) -> Option<DesktopEntry>,
    ) -> Self {
        let mut apps = HashMap::new();
        for id in ids {
            if !is_separator_id(id)
                && !is_group_id(id)
                && !apps.contains_key(id)
                && let Some(entry) = find(id)
            {
                apps.insert(id.clone(), App::new(id, &entry, path));
            }
        }
        Self {
            apps,
            matcher: None,
        }
    }

    /// Reading so many files takes too long for the thread of the docks.
    pub fn all(entries: &BTreeMap<String, DesktopEntry>, path: &OsStr) -> Self {
        let apps = entries
            .iter()
            .map(|(id, entry)| (id.clone(), App::new(id, entry, path)));
        Self {
            apps: apps.collect(),
            matcher: Some(AppMatcher::new(entries)),
        }
    }

    pub fn len(&self) -> usize {
        self.apps.len()
    }

    /// Stands for a window of no app.
    fn made_up(number: u64, app_id: &str) -> String {
        match app_id.trim() {
            "" => format!("{NAMELESS}{number}"),
            app_id => format!("{UNMATCHED}{app_id}"),
        }
    }

    fn installs(&self, id: &str) -> bool {
        self.apps.get(id).is_some_and(|app| app.installed)
    }

    /// What cannot be started again is not worth remembering.
    fn remembers(&self, id: &str) -> bool {
        self.apps
            .get(id)
            .is_some_and(|app| app.installed && app.lasting)
    }

    /// `None` for an app that has no place in the dock.
    fn slot(&self, id: &str, running: bool) -> Option<Slot> {
        if let Some(app) = self.apps.get(id) {
            // Its window is there, whatever became of the program.
            return (app.installed || running).then(|| Slot::App {
                icon: app.icon.clone(),
                name: Arc::clone(&app.name),
                running,
            });
        }
        let name = match id.strip_prefix(UNMATCHED) {
            Some(app_id) => name::shown(app_id, ""),
            None if id.starts_with(NAMELESS) => String::new(),
            None => return None,
        };
        Some(Slot::App {
            icon: Some(PROGRAM_ICON.into()),
            name: name.into(),
            running,
        })
    }
}

/// What the dock itself changes in the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lists {
    pub pinned: Vec<String>,
    pub groups: Vec<DockGroup>,
    pub recent: Vec<String>,
}

impl Lists {
    pub fn of(config: &Config) -> Self {
        Self {
            pinned: config.pinned.clone(),
            groups: config.groups.clone(),
            recent: config.recent.clone(),
        }
    }

    pub fn put_into(&self, config: &mut Config) {
        config.pinned.clone_from(&self.pinned);
        config.groups.clone_from(&self.groups);
        config.recent.clone_from(&self.recent);
    }

    fn roster(self) -> Roster {
        let groups = self.groups.into_iter().map(|group| Group {
            id: group.id,
            apps: group.apps,
        });
        // Which may pin apps of a group that is not whole.
        Roster::new(self.pinned, self.recent).with_groups(groups.collect())
    }
}

/// Of a window whose app ID says nothing.
struct Origin {
    pid: u32,
    /// `None` until it is known, and for good if it cannot be read.
    process: Option<Process>,
}

/// An open window: its number, app ID and process.
pub type Open<'a> = (u64, &'a str, Option<u32>);

pub struct Apps {
    roster: Roster,
    catalog: Catalog,
    /// By the number of the window.
    origins: HashMap<u64, Origin>,
    /// The windows and processes that are to be looked at.
    asks: Vec<(u64, u32)>,
    show_recents: bool,
    separate_pinned: bool,
    list: Vec<Slot>,
}

impl Apps {
    /// With the apps that `find` reads. Until `set_catalog` no other is known.
    pub fn new(config: &Config, path: &OsStr, find: impl Fn(&str) -> Option<DesktopEntry>) -> Self {
        let roster = Lists::of(config).roster();
        let recent = roster.recent().iter().filter(|_| config.show_recents);
        let catalog = Catalog::of(roster.pinned().iter().chain(recent), path, find);
        let mut apps = Self {
            roster,
            catalog,
            origins: HashMap::new(),
            asks: Vec::new(),
            show_recents: config.show_recents,
            separate_pinned: config.separate_pinned,
            list: Vec::new(),
        };
        apps.list = apps.listed();
        apps
    }

    /// `follow` then takes what has changed. Apps that are no longer there
    /// are only hidden: an update takes them away for a moment. Returns whether
    /// all apps were known before.
    pub fn set_catalog(&mut self, catalog: Catalog) -> bool {
        std::mem::replace(&mut self.catalog, catalog)
            .matcher
            .is_some()
    }

    /// Starts anew with these, before any window has been followed.
    pub fn set_lists(&mut self, lists: Lists) {
        self.roster = lists.roster();
    }

    /// As the settings are to have them.
    pub fn lists(&self) -> Lists {
        let groups = self.roster.groups().iter().map(|group| DockGroup {
            id: group.id.clone(),
            apps: group.apps.clone(),
        });
        Lists {
            pinned: self.roster.pinned().to_vec(),
            groups: groups.collect(),
            recent: self.roster.recent().to_vec(),
        }
    }

    /// The windows and processes that `set_process` is to tell about, each
    /// once.
    pub fn take_asks(&mut self) -> Vec<(u64, u32)> {
        std::mem::take(&mut self.asks)
    }

    /// `follow` then takes what has changed. Returns whether the window is
    /// still there: its number does not come again, but that of the process
    /// may.
    pub fn set_process(&mut self, number: u64, pid: u32, process: Process) -> bool {
        let origin = self.origins.get_mut(&number);
        let Some(origin) = origin.filter(|origin| origin.pid == pid) else {
            return false;
        };
        origin.process = Some(process);
        true
    }

    /// All apps cannot be known: windows are shown without.
    pub fn give_up(&mut self) {
        self.catalog.matcher.get_or_insert_default();
    }

    /// Takes every open window, in the order in which they opened. Returns
    /// whether the list is another one.
    pub fn follow<'a>(&mut self, windows: impl Iterator<Item = Open<'a>>) -> bool {
        let Some(matcher) = &self.catalog.matcher else {
            return false;
        };
        let mut before = std::mem::take(&mut self.origins);
        let mut owners: Vec<String> = Vec::new();
        for (number, app_id, pid) in windows {
            let window = matcher::Window {
                app_id,
                ..matcher::Window::default()
            };
            let mut found = matcher.find(window);
            if let (None, Some(pid)) = (found, pid) {
                let known = before.remove(&number).filter(|origin| origin.pid == pid);
                let origin = known.unwrap_or_else(|| {
                    self.asks.push((number, pid));
                    Origin { pid, process: None }
                });
                found = origin.process.as_ref().and_then(|process| {
                    matcher.find(matcher::Window {
                        exe: process.exe.as_deref(),
                        args: &process.args,
                        ..window
                    })
                });
                self.origins.insert(number, origin);
            }
            owners.push(found.map_or_else(
                || Catalog::made_up(number, app_id),
                |found| found.id.to_owned(),
            ));
        }
        self.make_room(&owners);
        let catalog = &self.catalog;
        self.roster
            .sync_with_recent(owners.iter().map(String::as_str), |id| {
                catalog.remembers(id)
            });
        let list = self.listed();
        let changed = self.list != list;
        self.list = list;
        changed
    }

    /// Forgets last used apps that are no longer installed, but only as many
    /// as those that close now push out: they go before any that is shown.
    fn make_room(&mut self, owners: &[String]) {
        let is_open = |id: &str| owners.iter().any(|owner| owner == id);
        let closed = self.roster.apps().into_iter().filter(|app| {
            app.running
                && !self.roster.is_pinned(&app.id)
                && !is_open(&app.id)
                && self.catalog.remembers(&app.id)
        });
        let stay = self.roster.recent().iter().filter(|id| !is_open(id));
        let excess = (closed.count() + stay.count()).saturating_sub(MAX_RECENT);
        let gone = self.roster.recent().iter().rev();
        let gone = gone.filter(|id| !is_open(id) && !self.catalog.installs(id));
        let gone: Vec<String> = gone.take(excess).cloned().collect();
        for id in gone {
            self.roster.forget_recent(&id);
        }
    }

    /// Never empty.
    pub fn list(&self) -> &[Slot] {
        &self.list
    }

    /// The icons in the list, each once.
    pub fn icons(&self) -> Vec<Arc<str>> {
        once(self.list.iter().filter_map(|slot| match slot {
            Slot::App { icon, .. } => icon.as_ref(),
            _ => None,
        }))
    }

    /// The names in the list, each once.
    pub fn names(&self) -> Vec<Arc<str>> {
        once(self.list.iter().filter_map(|slot| match slot {
            Slot::App { name, .. } if !name.is_empty() => Some(name),
            _ => None,
        }))
    }

    /// The pinned apps that are not installed. They have no place, but the
    /// settings keep them, so they are back once they are installed again.
    pub fn hidden(&self) -> Vec<&str> {
        let mut hidden = Vec::new();
        for id in self.roster.pinned() {
            let known = is_separator_id(id) || is_group_id(id) || self.catalog.installs(id);
            if !known && !hidden.contains(&id.as_str()) {
                hidden.push(id);
            }
        }
        hidden
    }

    /// The order of `current_entries` in `apps/dock/src/app/rendering.rs`:
    /// what is pinned, what else is open, what was open last.
    fn listed(&self) -> Vec<Slot> {
        let mut list = Vec::new();
        let pinned = self.roster.pinned().len();
        for (index, app) in self.roster.apps().iter().enumerate() {
            if index == pinned && self.separate_pinned {
                list.push(Slot::Separator);
            }
            let slot = if is_separator_id(&app.id) {
                Some(Slot::Separator)
            } else if self.roster.is_group(&app.id) {
                Some(Slot::Box {
                    running: app.running,
                })
            } else {
                self.catalog.slot(&app.id, app.running)
            };
            list.extend(slot);
        }
        if self.show_recents {
            list.push(Slot::Separator);
            let recent = self.roster.recent().iter();
            list.extend(recent.filter_map(|id| self.catalog.slot(id, false)));
        }
        // What is not shown may leave a separator with nothing to separate.
        let mut after_separator = true;
        list.retain(|slot| {
            let separator = *slot == Slot::Separator;
            let keep = !(separator && after_separator);
            after_separator = separator;
            keep
        });
        if list.last() == Some(&Slot::Separator) {
            list.pop();
        }
        if list.is_empty() {
            list.push(Slot::Box { running: false });
        }
        list
    }
}

fn once<'a>(texts: impl Iterator<Item = &'a Arc<str>>) -> Vec<Arc<str>> {
    let mut once: Vec<Arc<str>> = Vec::new();
    for text in texts {
        if !once.contains(text) {
            once.push(Arc::clone(text));
        }
    }
    once
}

#[cfg(test)]
mod tests;
