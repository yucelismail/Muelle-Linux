//! Which apps stand in the dock, in order, and which windows are theirs. The
//! bar's layout, the drawing and the labels all follow the one list that is
//! made here, so that a place and its picture cannot drift apart.

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    sync::Arc,
    time::{Duration, Instant},
};

use muelle_config::{Config, DockApps, DockGroup};
use muelle_core::roster::{Group, MAX_RECENT, Roster, is_group_id, is_separator_id};
use muelle_wayland::{Aim, DragOver, Dropped};
use muelle_xdg::{AppMatcher, DesktopEntry, matcher};

use crate::drag::{self, Kind};
use crate::group::Member;
use crate::{label::name, launch::Command, menu, proc::Process};

/// Before the app ID of windows that belong to no installed app. They have a
/// place all the same (plan-linux.md D-16), but cannot be started again.
const UNMATCHED: &str = "muelle:unmatched:";
/// Before the number of a window that does not even have an app ID.
const NAMELESS: &str = "muelle:window:";
/// What all IDs start with that are the dock's own: these two, and those of
/// groups and separators.
const OWN: &str = "muelle:";
/// What both have for an icon, from the freedesktop.org icon names.
const PROGRAM_ICON: &str = "application-x-executable";

/// The worker may be busy with a folder that does not answer. A click is not
/// to wait for that.
const ANSWERED_WITHIN: Duration = Duration::from_secs(1);

/// Leaves out the files whose names would pass for something of the dock.
pub fn without_own(mut entries: BTreeMap<String, DesktopEntry>) -> BTreeMap<String, DesktopEntry> {
    entries.retain(|id, _| !id.starts_with(OWN));
    entries
}

/// More windows than this have no dots of their own.
pub const MAX_DOTS: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// With the ID it has among the pinned items; none for the dock's own.
    Separator(Option<Arc<str>>),
    /// A group, or the room of one icon in a dock that would have none.
    Box {
        /// Of the group.
        id: Option<Arc<str>>,
        /// The icons of its apps that are installed or open, as in `App`.
        icons: Vec<Option<Arc<str>>>,
        running: bool,
        attention: bool,
    },
    App {
        id: Arc<str>,
        /// `Icon=`, if there is one.
        icon: Option<Arc<str>>,
        /// What the label says; empty for none.
        name: Arc<str>,
        /// One for each open window, but no more than `MAX_DOTS`: what makes
        /// no difference to a dock is not to have it drawn.
        dots: u8,
        /// One of its windows asks for it.
        attention: bool,
    },
}

impl Slot {
    /// `None` for what is the dock's own.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Separator(id) | Self::Box { id, .. } => id.as_deref(),
            Self::App { id, .. } => Some(id),
        }
    }
}

#[derive(Clone, Debug)]
struct App {
    icon: Option<Arc<str>>,
    name: Arc<str>,
    /// Whether its program is there.
    installed: bool,
    /// Not a mere helper of another one, as the menu does not show it either.
    lasting: bool,
    /// `None` if nobody knows how to start it.
    command: Option<Command>,
    /// For one more window, if that is something else.
    new_window: Option<Command>,
}

impl App {
    fn new(id: &str, entry: &DesktopEntry, path: &OsStr) -> Self {
        Self {
            icon: entry.icon.as_deref().map(Into::into),
            name: name::shown(&entry.name, id).into(),
            installed: entry.is_installed(path),
            lasting: !entry.no_display,
            command: Command::of(entry),
            new_window: Command::of_new_window(entry),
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
            if !id.starts_with(OWN)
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

    /// Reading so many files takes too long for the thread of the docks. The
    /// entries are those that `without_own` leaves.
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
    fn slot(&self, id: &str, dots: u8, attention: bool) -> Option<Slot> {
        let running = dots > 0;
        if let Some(app) = self.apps.get(id) {
            // Its window is there, whatever became of the program.
            return (app.installed || running).then(|| Slot::App {
                id: id.into(),
                icon: app.icon.clone(),
                name: Arc::clone(&app.name),
                dots,
                attention,
            });
        }
        // Someone has written it into the settings: nothing could be done with
        // it there.
        if !running {
            return None;
        }
        let name = match id.strip_prefix(UNMATCHED) {
            Some(app_id) => name::shown(app_id, ""),
            None if id.starts_with(NAMELESS) => String::new(),
            None => return None,
        };
        Some(Slot::App {
            id: id.into(),
            icon: Some(PROGRAM_ICON.into()),
            name: name.into(),
            dots,
            attention,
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
    /// When it was asked for, until there is an answer.
    asked: Option<Instant>,
}

impl Origin {
    /// Whether there may soon be an answer.
    fn is_asked(&self, now: Instant) -> bool {
        let asked = self.asked;
        asked.is_some_and(|asked| now.duration_since(asked) < ANSWERED_WITHIN)
    }
}

/// An open window.
#[derive(Clone, Copy, Debug)]
pub struct Open<'a> {
    pub number: u64,
    /// The window whose dialog this one is.
    pub parent: Option<u64>,
    pub app_id: &'a str,
    pub pid: Option<u32>,
    /// On the virtual desktop that is shown, as far as that is known.
    pub here: bool,
    /// The names of the outputs it is on; none if that is not known.
    pub outputs: &'a [String],
    pub attention: bool,
    pub minimized: bool,
}

/// An open window whose app has been found.
struct Owned {
    number: u64,
    /// The window of the app whose dialog this one is, or a dialog of its
    /// dialog; else itself.
    root: u64,
    app: String,
    /// As far as the settings leave out other desktops.
    here: bool,
    outputs: Vec<String>,
    attention: bool,
    minimized: bool,
}

/// What has already been told about a window by `Apps::take_calls`.
#[derive(Clone, Copy, Default)]
struct Told {
    /// Whether it is the first one of its app.
    opened: bool,
    attention: bool,
    minimized: bool,
}

/// Something for which an icon bounces: an app, and the outputs its window is
/// on; none if that is not known.
pub type Call = (String, Vec<String>);

/// What is new since the windows of the start.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Calls {
    /// Apps that have their first window.
    pub opened: Vec<Call>,
    /// Apps of which a window asks for attention.
    pub asking: Vec<Call>,
    /// Apps of which a window has just been minimized.
    pub minimized: Vec<Call>,
}

impl Owned {
    /// `None` is an output whose name no window tells. A window that is on no
    /// known output is on every one, or it would be in no dock.
    fn is_on(&self, output: Option<&str>) -> bool {
        self.outputs.is_empty()
            || output.is_some_and(|output| self.outputs.iter().any(|on| on == output))
    }
}

/// The lists for the docks. None is ever empty.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shown {
    /// With the windows that the settings leave out. No dock has this one, but
    /// the pictures for it are kept: whoever goes to another desktop and back
    /// does not wait for them.
    whole: Vec<Slot>,
    /// For a dock of which nobody knows the output, and for all docks if they
    /// are not to differ.
    anywhere: Vec<Slot>,
    /// For the outputs whose windows make a difference, and for the others.
    /// Only if the docks are to differ.
    outputs: BTreeMap<String, Vec<Slot>>,
    others: Option<Vec<Slot>>,
}

pub struct Apps {
    roster: Roster,
    catalog: Catalog,
    /// By the number of the window.
    origins: HashMap<u64, Origin>,
    /// The windows and processes that are to be looked at.
    asks: Vec<(u64, u32)>,
    show_recents: bool,
    separate_pinned: bool,
    show_indicators: bool,
    /// Also the windows on virtual desktops that are not shown.
    other_desktops: bool,
    /// Each dock has only the windows on its output.
    by_output: bool,
    windows: Vec<Owned>,
    shown: Shown,
    /// Whether the open windows are all known, and then what has been told of
    /// each. `None` until they are followed with all apps known.
    listed: bool,
    told: Option<HashMap<u64, Told>>,
    calls: Calls,
}

impl Apps {
    /// With the apps that `find` reads. Until `set_catalog` no other is known.
    pub fn new(config: &Config, path: &OsStr, find: impl Fn(&str) -> Option<DesktopEntry>) -> Self {
        let roster = Lists::of(config).roster();
        let recent = roster.recent().iter().filter(|_| config.show_recents);
        let pinned = roster.pinned_apps();
        let catalog = Catalog::of(pinned.iter().chain(recent), path, find);
        let mut apps = Self {
            roster,
            catalog,
            origins: HashMap::new(),
            asks: Vec::new(),
            show_recents: config.show_recents,
            separate_pinned: config.separate_pinned,
            show_indicators: config.show_indicators,
            other_desktops: config.show_other_workspaces,
            by_output: config.dock_apps == DockApps::Display,
            windows: Vec::new(),
            shown: Shown::default(),
            listed: false,
            told: None,
            calls: Calls::default(),
        };
        apps.shown = apps.arranged(&[]);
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

    /// `follow` then takes what has changed. Returns whether there is anything:
    /// the window is still there, whose number does not come again, though that
    /// of the process may, and either it was waited for or can be read.
    pub fn set_process(&mut self, number: u64, pid: u32, process: Option<Process>) -> bool {
        let origin = self.origins.get_mut(&number);
        let Some(origin) = origin.filter(|origin| origin.pid == pid) else {
            return false;
        };
        origin.process = process;
        // Without a process the window's app is final now, too.
        origin.asked.take().is_some() || origin.process.is_some()
    }

    /// From now on `follow` gets all windows that are open. Those of the next
    /// time are the ones of the start.
    pub const fn windows_are_listed(&mut self) {
        self.listed = true;
    }

    /// What the last calls of `follow` have found, each once.
    pub fn take_calls(&mut self) -> Calls {
        std::mem::take(&mut self.calls)
    }

    /// All apps cannot be known: windows are shown without.
    pub fn give_up(&mut self) {
        self.catalog.matcher.get_or_insert_default();
    }

    /// Takes every open window, in the order in which they opened. Returns
    /// whether any list is another one.
    ///
    /// An app is open and does not become a last used one as long as it has a
    /// window anywhere: going to another desktop closes nothing, and is not to
    /// be saved. Only then the settings leave windows out. (On Windows an app
    /// whose windows are all on other desktops counts as closed.)
    pub fn follow<'a>(&mut self, windows: impl Iterator<Item = Open<'a>>) -> bool {
        let Some(matcher) = &self.catalog.matcher else {
            return false;
        };
        let mut before = std::mem::take(&mut self.origins);
        let mut owners = Vec::new();
        let mut parents = HashMap::new();
        for open in windows {
            parents.extend(open.parent.map(|parent| (open.number, parent)));
            let Open {
                number,
                app_id,
                pid,
                ..
            } = open;
            let window = matcher::Window {
                app_id,
                ..matcher::Window::default()
            };
            let mut found = matcher.find(window);
            if let (None, Some(pid)) = (found, pid) {
                let known = before.remove(&number).filter(|origin| origin.pid == pid);
                let origin = known.unwrap_or_else(|| {
                    self.asks.push((number, pid));
                    Origin {
                        pid,
                        process: None,
                        asked: Some(Instant::now()),
                    }
                });
                found = origin.process.as_ref().and_then(|process| {
                    matcher.find(matcher::Window {
                        exe: Some(&process.exe),
                        args: &process.args,
                        ..window
                    })
                });
                self.origins.insert(number, origin);
            }
            owners.push(Owned {
                number,
                root: number,
                app: found.map_or_else(
                    || Catalog::made_up(number, app_id),
                    |found| found.id.to_owned(),
                ),
                here: open.here || self.other_desktops,
                outputs: open.outputs.to_vec(),
                attention: open.attention,
                minimized: open.minimized,
            });
        }
        find_roots(&mut owners, &parents);
        self.make_room(&owners);
        self.call(&owners);
        let catalog = &self.catalog;
        self.roster
            .sync_with_recent(owners.iter().map(|owner| owner.app.as_str()), |id| {
                catalog.remembers(id)
            });
        let shown = self.arranged(&owners);
        let changed = self.shown != shown;
        self.shown = shown;
        self.windows = owners;
        changed
    }

    /// Finds what is new about these windows.
    fn call(&mut self, owners: &[Owned]) {
        if !self.listed {
            return;
        }
        let Some(before) = self.told.take() else {
            let told = |owner: &Owned| Told {
                opened: true,
                attention: owner.attention,
                minimized: owner.minimized,
            };
            let all = owners.iter().map(|owner| (owner.number, told(owner)));
            self.told = Some(all.collect());
            return;
        };
        let now = Instant::now();
        let mut told: HashMap<u64, Told> = owners
            .iter()
            .map(|owner| (owner.number, before.get(&owner.number).copied()))
            .map(|(number, known)| (number, known.unwrap_or_default()))
            .collect();
        for owner in owners {
            // Its app may turn out to be another one.
            let origin = self.origins.get(&owner.number);
            if origin.is_some_and(|origin| origin.is_asked(now)) {
                continue;
            }
            let was = told.get(&owner.number).copied().unwrap_or_default();
            let mut others = owners.iter().filter(|other| other.app == owner.app);
            let is_first = !others.any(|other| {
                let known = |told: &Told| told.opened;
                other.number != owner.number && told.get(&other.number).is_some_and(known)
            });
            let call = || (owner.app.clone(), owner.outputs.clone());
            // Going to another desktop is no news of what is there.
            if owner.here && !was.opened && is_first {
                self.calls.opened.push(call());
            }
            if owner.here && !was.attention && owner.attention {
                self.calls.asking.push(call());
            }
            // One that opens so was never seen.
            if owner.here && was.opened && !was.minimized && owner.minimized {
                self.calls.minimized.push(call());
            }
            let now = Told {
                opened: true,
                attention: owner.attention,
                minimized: owner.minimized,
            };
            told.insert(owner.number, now);
        }
        self.told = Some(told);
    }

    /// Forgets last used apps that are no longer installed, but only as many
    /// as those that close now push out: they go before any that is shown.
    fn make_room(&mut self, owners: &[Owned]) {
        let is_open = |id: &str| owners.iter().any(|owner| owner.app == id);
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

    /// Whether the docks on two outputs may have different lists.
    pub const fn differ_by_output(&self) -> bool {
        self.by_output
    }

    /// What the dock on this output has. Never empty.
    pub fn list(&self, output: Option<&str>) -> &[Slot] {
        let shown = &self.shown;
        let own = |output| shown.outputs.get(output).or(shown.others.as_ref());
        output.and_then(own).unwrap_or(&shown.anywhere)
    }

    /// The numbers of the windows for which this app has its dot in the dock on
    /// this output.
    pub fn windows_of<'a>(
        &'a self,
        app: &'a str,
        output: Option<&'a str>,
    ) -> impl Iterator<Item = u64> + 'a {
        let all = self.windows_in(output);
        all.filter_map(move |(owner, number)| (owner == app).then_some(number))
    }

    /// The windows that its dots stand for: a dialog is not one of its own.
    pub fn main_windows_of(&self, app: &str, output: Option<&str>) -> Vec<u64> {
        let mut roots = Vec::new();
        for number in self.windows_of(app, output) {
            let window = self.windows.iter().find(|window| window.number == number);
            let root = window.map_or(number, |window| window.root);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots
    }

    /// The windows that count in the dock on this output: their apps and
    /// numbers.
    pub fn windows_in<'a>(
        &'a self,
        output: Option<&'a str>,
    ) -> impl Iterator<Item = (&'a str, u64)> + 'a {
        // Without a name the dock has the list for `anywhere`.
        let anywhere = !self.by_output || output.is_none();
        let counts = move |window: &&Owned| window.here && (anywhere || window.is_on(output));
        self.windows
            .iter()
            .filter(counts)
            .map(|window| (window.app.as_str(), window.number))
    }

    /// The item that stands for this app: the group it is in, or itself.
    pub fn item_of<'a>(&'a self, app: &'a str) -> &'a str {
        self.roster.group_of(app).map_or(app, |group| &group.id)
    }

    /// Whether it is known which windows are whose, as far as that is soon to
    /// be known.
    pub fn knows_windows(&self, now: Instant) -> bool {
        let mut origins = self.origins.values();
        self.catalog.matcher.is_some() && !origins.any(|origin| origin.is_asked(now))
    }

    /// The lowest number above this one of a window of this app, wherever that
    /// is.
    pub fn window_after(&self, app: &str, number: u64) -> Option<u64> {
        let own = self.windows.iter().filter(|window| window.app == app);
        own.map(|window| window.number)
            .filter(|&own| own > number)
            .min()
    }

    /// The name of an app and how it is started; `None` for what stands for a
    /// window of no app. One that is open is to open one more window.
    pub fn to_start(&self, id: &str) -> Option<(Arc<str>, Option<Command>)> {
        let app = self.catalog.apps.get(id)?;
        let is_open = self.all_windows_of(id).next().is_some();
        let another = app.new_window.as_ref().filter(|_| is_open);
        let command = another.or(app.command.as_ref());
        Some((Arc::clone(&app.name), command.cloned()))
    }

    /// All windows of an app, also those that no dock counts.
    pub fn all_windows_of<'a>(&'a self, app: &'a str) -> impl Iterator<Item = u64> + 'a {
        let own = self.windows.iter().filter(move |window| window.app == app);
        own.map(|window| window.number)
    }

    /// What the menu of an app is about; `None` if it has none.
    pub fn menu_state(&self, app: &str) -> Option<menu::State> {
        if is_separator_id(app) || is_group_id(app) {
            return None;
        }
        let known = self.catalog.apps.get(app);
        let pinned = self.roster.is_pinned(app);
        // Before all apps are known, the lists may still be read anew.
        let lists = known.filter(|_| self.catalog.matcher.is_some());
        Some(menu::State {
            starts: known.is_some_and(|app| app.command.is_some()),
            open: self.all_windows_of(app).next().is_some(),
            kept: lists.map(|_| pinned),
            recent: lists.is_some() && self.roster.recent().iter().any(|recent| recent == app),
        })
    }

    /// The apps of a group that are installed or open, with the dots they would
    /// have in the dock on this output. `None` if it is no group, or not all
    /// apps are known yet: the lists may still be read anew.
    pub fn members(&self, group: &str, output: Option<&str>) -> Option<Vec<Member>> {
        let group = self.roster.group(group)?;
        self.catalog.matcher.as_ref()?;
        let known = |id: &String| {
            let app = self.catalog.apps.get(id.as_str())?;
            let running = self.windows_of(id, output).next().is_some();
            (app.installed || running).then(|| Member {
                app: id.as_str().into(),
                name: Arc::clone(&app.name),
                icon: app.icon.clone(),
                running,
            })
        };
        Some(group.apps.iter().filter_map(known).collect())
    }

    /// Has the apps of a group in its place. `follow` then takes what has
    /// changed.
    pub fn dissolve(&mut self, group: &str) {
        self.roster.dissolve(group);
    }

    /// Has the app in the dock for good, or only as long as it is open.
    /// `follow` then takes what has changed.
    pub fn keep(&mut self, app: &str, keep: bool) {
        if keep {
            self.roster.pin(app);
        } else {
            self.roster.unpin(app);
        }
    }

    /// Whether this item can be dragged. Before all apps are known none can:
    /// the lists may still be read anew.
    pub fn drags(&self, item: &str) -> bool {
        let kind = self.kind(Some(item));
        self.catalog.matcher.is_some() && matches!(kind, Kind::Pinned | Kind::Open)
    }

    fn kind(&self, item: Option<&str>) -> Kind {
        let Some(item) = item else {
            return Kind::Fixed;
        };
        if !self.roster.pinned().iter().any(|pinned| pinned == item) {
            let is_open = self.open().iter().any(|open| open == item);
            return if is_open { Kind::Open } else { Kind::Fixed };
        }
        if is_separator_id(item) {
            Kind::Separator
        } else {
            Kind::Pinned
        }
    }

    /// The apps that are only there while they are open, in order.
    fn open(&self) -> Vec<String> {
        let apps = self.roster.apps().into_iter();
        let open = apps.skip(self.roster.pinned().len());
        open.map(|app| app.id).collect()
    }

    /// The items of the dock on this output as a drag sees them, in order.
    pub fn to_drag(&self, output: Option<&str>) -> Vec<drag::Shown<'_>> {
        let ids = self.list(output).iter().map(Slot::id);
        let shown = |id| drag::Shown {
            kind: self.kind(id),
            id,
        };
        ids.map(shown).collect()
    }

    /// What would become of the dragged item in the dock on this output.
    pub fn aim(&self, over: &DragOver<'_>) -> Aim {
        let shown = self.to_drag(over.output);
        if let Some(group) = over.out_of {
            let group = shown.iter().position(|item| item.id == Some(group));
            return group.map_or(over.aim, |group| drag::aim_out(&shown, over, group));
        }
        let item = shown.iter().position(|item| item.id == Some(over.key));
        // It is still there, or the drag would have ended.
        item.map_or(over.aim, |item| {
            drag::aim(&shown, over, item, self.is_app(over.key))
        })
    }

    /// Not a group, and no window without an app.
    fn is_app(&self, item: &str) -> bool {
        self.catalog.apps.contains_key(item)
    }

    /// The icon of an app, wherever it is.
    pub fn icon_of(&self, app: &str) -> Option<&str> {
        self.catalog.apps.get(app)?.icon.as_deref()
    }

    /// The name in its label in the dock on this output; empty if it has none.
    pub fn name_of(&self, app: &str, output: Option<&str>) -> Arc<str> {
        let name = self.list(output).iter().find_map(|slot| match slot {
            Slot::App { id, name, .. } if **id == *app => Some(Arc::clone(name)),
            _ => None,
        });
        name.unwrap_or_default()
    }

    /// Lets go of an app that was dragged out of this group.
    fn take_out(&mut self, output: Option<&str>, item: &str, group: &str, aim: Aim) {
        // It may have left it meanwhile.
        if self.roster.group_of(item).is_none_or(|own| own.id != group) {
            return;
        }
        let shown = self.to_drag(output);
        if let Some(onto) = aim.onto {
            if let Some(target) = shown.get(onto).and_then(|target| target.id)
                && target != group
            {
                let target = target.to_owned();
                self.roster.group_with(item, &target);
            }
            return;
        }
        let pinned: Vec<&str> = self.roster.pinned().iter().map(String::as_str).collect();
        let before = drag::before(Kind::Pinned, &shown, aim.to, &pinned).map(str::to_owned);
        self.roster.ungroup(item);
        let before = if before.as_deref() == Some(group) && !self.roster.is_group(group) {
            // The app that was left alone has its place now, right before this one.
            let pinned = self.roster.pinned();
            let at = pinned.iter().position(|pinned| pinned == item);
            at.and_then(|at| pinned.get(at.checked_sub(1)?).cloned())
        } else {
            before
        };
        self.roster.pin_before(item, before.as_deref());
        self.roster.tidy_separators();
    }

    /// Lets go of an item of the dock on this output where it was aimed. `follow`
    /// then takes what has changed.
    pub fn drop_at(&mut self, dropped: &Dropped<'_>) {
        let &Dropped {
            output,
            key: item,
            out_of,
            aim,
        } = dropped;
        if let Some(group) = out_of {
            return self.take_out(output, item, group, aim);
        }
        let own = self.kind(Some(item));
        let joins = aim.onto.is_some() || aim.crosses;
        if !matches!(own, Kind::Pinned | Kind::Open) || (joins && !self.is_app(item)) {
            return;
        }
        let mut shown = self.to_drag(output);
        if let Some(onto) = aim.onto {
            // Still one that stays: `group_with` takes no other.
            if let Some(target) = shown.get(onto).and_then(|target| target.id) {
                let target = target.to_owned();
                self.roster.group_with(item, &target);
            }
            return;
        }
        let kind = if aim.crosses { Kind::Pinned } else { own };
        let mut list = match kind {
            Kind::Pinned => self.roster.pinned().to_vec(),
            _ => self.open(),
        };
        list.retain(|id| id != item);
        let list: Vec<&str> = list.iter().map(String::as_str).collect();
        shown.retain(|other| other.id != Some(item));
        let before = drag::before(kind, &shown, aim.to, &list).map(str::to_owned);
        if kind == Kind::Pinned {
            self.roster.pin_before(item, before.as_deref());
            self.roster.tidy_separators();
        } else {
            self.roster.move_running_before(item, before.as_deref());
        }
    }

    /// Takes a last used app out of the dock. `follow` then takes what has
    /// changed.
    pub fn forget(&mut self, app: &str) {
        self.roster.forget_recent(app);
    }

    /// For each item of the dock on this output the largest that `of` knows of
    /// its app, or of those of the group. `None` if it knows none of them.
    pub fn lifts(
        &self,
        output: Option<&str>,
        of: impl Fn(&str) -> Option<f32>,
    ) -> Option<Vec<f32>> {
        let mut any = false;
        let lifts = self.list(output).iter().map(|slot| {
            let lift = match slot {
                Slot::App { id, .. } => of(id),
                Slot::Box { id: Some(id), .. } => {
                    let apps = self
                        .roster
                        .group(id)
                        .into_iter()
                        .flat_map(|group| &group.apps);
                    apps.filter_map(|app| of(app)).reduce(f32::max)
                }
                Slot::Separator(_) | Slot::Box { id: None, .. } => None,
            };
            any |= lift.is_some();
            lift.unwrap_or(0.0)
        });
        let lifts = lifts.collect();
        any.then_some(lifts)
    }

    /// The icons of all apps that are or may soon be in a dock, each once.
    pub fn icons(&self) -> Vec<Arc<str>> {
        once(self.shown.whole.iter().flat_map(|slot| {
            let icons = match slot {
                Slot::App { icon, .. } => std::slice::from_ref(icon),
                Slot::Box { icons, .. } => icons,
                Slot::Separator(_) => &[],
            };
            icons.iter().flatten()
        }))
    }

    /// Their names, each once.
    pub fn names(&self) -> Vec<Arc<str>> {
        once(self.shown.whole.iter().filter_map(|slot| match slot {
            Slot::App { name, .. } if !name.is_empty() => Some(name),
            _ => None,
        }))
    }

    /// The pinned apps that are not installed. They have no place, but the
    /// settings keep them, so they are back once they are installed again.
    pub fn hidden(&self) -> Vec<String> {
        let mut hidden = Vec::new();
        for id in self.roster.pinned_apps() {
            if !self.catalog.installs(&id) && !hidden.contains(&id) {
                hidden.push(id);
            }
        }
        hidden
    }

    fn arranged(&self, windows: &[Owned]) -> Shown {
        let here = || windows.iter().filter(|window| window.here);
        let on = |output| self.listed(here().filter(|window| window.is_on(output)));
        let others = self.by_output.then(|| on(None));
        let mut outputs = BTreeMap::new();
        if self.by_output {
            for output in here().flat_map(|window| &window.outputs) {
                if !outputs.contains_key(output) {
                    outputs.insert(output.clone(), on(Some(output)));
                }
            }
            // What makes no difference to a dock is not to have it drawn.
            outputs.retain(|_, list| Some(&*list) != others.as_ref());
        }
        // How many windows there are elsewhere is nothing that a dock shows.
        let mut whole = self.listed(windows.iter());
        for slot in &mut whole {
            if let Slot::App { dots, .. } = slot {
                *dots = (*dots).min(1);
            }
        }
        Shown {
            whole,
            anywhere: self.listed(here()),
            outputs,
            others,
        }
    }

    /// The order of `current_entries` in `apps/dock/src/app/rendering.rs`:
    /// what is pinned, what else is open, what was open last. Only these
    /// windows count, as in `filter_entries` of `apps/dock/src/app/display_apps.rs`.
    fn listed<'a>(&self, windows: impl Iterator<Item = &'a Owned>) -> Vec<Slot> {
        // The windows without their dialogs, as far as they have dots, and
        // whether one asks for attention.
        let most = if self.show_indicators { MAX_DOTS } else { 1 };
        let mut open: HashMap<&str, (Vec<u64>, bool)> = HashMap::new();
        for window in windows {
            let (roots, attention) = open.entry(&window.app).or_default();
            if roots.len() < usize::from(most) && !roots.contains(&window.root) {
                roots.push(window.root);
            }
            *attention |= window.attention;
        }
        let mut list = Vec::new();
        let pinned = self.roster.pinned().len();
        for (index, app) in self.roster.apps().iter().enumerate() {
            if index == pinned && self.separate_pinned {
                list.push(Slot::Separator(None));
            }
            let slot = if is_separator_id(&app.id) {
                Some(Slot::Separator(Some(app.id.as_str().into())))
            } else if let Some(group) = self.roster.group(&app.id) {
                let apps = || group.apps.iter().filter_map(|app| open.get(app.as_str()));
                let icon = |id: &String| {
                    let app = self.catalog.apps.get(id.as_str())?;
                    let is_there = app.installed || open.contains_key(id.as_str());
                    is_there.then(|| app.icon.clone())
                };
                let icons: Vec<_> = group.apps.iter().filter_map(icon).collect();
                // One that would unfold to nothing has no place.
                (!icons.is_empty()).then(|| Slot::Box {
                    id: Some(group.id.as_str().into()),
                    icons,
                    running: apps().next().is_some(),
                    attention: apps().any(|&(_, asks)| asks),
                })
            } else {
                let window = open.get(app.id.as_str());
                let dots = window.map_or(0, |(roots, _)| {
                    u8::try_from(roots.len()).unwrap_or(MAX_DOTS)
                });
                let attention = window.is_some_and(|&(_, asks)| asks);
                // One that is not pinned is only there for its windows.
                let has_place = dots > 0 || index < pinned;
                has_place
                    .then(|| self.catalog.slot(&app.id, dots, attention))
                    .flatten()
            };
            list.extend(slot);
        }
        if self.show_recents {
            list.push(Slot::Separator(None));
            let recent = self.roster.recent().iter();
            list.extend(recent.filter_map(|id| self.catalog.slot(id, 0, false)));
        }
        // What is not shown may leave a separator with nothing to separate.
        let mut after_separator = true;
        list.retain(|slot| {
            let separator = matches!(slot, Slot::Separator(_));
            let keep = !(separator && after_separator);
            after_separator = separator;
            keep
        });
        if matches!(list.last(), Some(Slot::Separator(_))) {
            list.pop();
        }
        if list.is_empty() {
            list.push(Slot::Box {
                id: None,
                icons: Vec::new(),
                running: false,
                attention: false,
            });
        }
        list
    }
}

/// `parents` are those of the windows that have one.
fn find_roots(windows: &mut [Owned], parents: &HashMap<u64, u64>) {
    if parents.is_empty() {
        return;
    }
    let apps: HashMap<u64, String> = windows
        .iter()
        .map(|window| (window.number, window.app.clone()))
        .collect();
    for window in windows {
        let mut line = vec![window.number];
        window.root = loop {
            let last = line[line.len() - 1];
            let parent = parents.get(&last).copied();
            let Some(parent) = parent.filter(|parent| apps.get(parent) == Some(&window.app)) else {
                break last;
            };
            // Programs may name parents in a circle.
            if let Some(start) = line.iter().position(|&number| number == parent) {
                break line[start..].iter().copied().min().unwrap_or(last);
            }
            line.push(parent);
        };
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
