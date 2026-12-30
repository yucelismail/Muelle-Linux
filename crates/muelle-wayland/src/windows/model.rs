//! The windows as the compositor tells them, whatever its protocol. Only what
//! is complete and belongs in a dock is told on, all changes of one round of
//! events at once.

use std::{
    collections::{BTreeMap, HashSet},
    num::NonZeroU64,
};

use wayland_client::backend::ObjectId;

use super::cover::{Front, Spot};

/// Names come from other programs and are kept for as long as their window
/// is open, so nobody may make them any longer than this. In bytes.
const LONGEST_APP_ID: usize = 256;
const LONGEST_TITLE: usize = 512;
/// No more windows than this are followed, for the same reason.
const MOST_WINDOWS: usize = 512;

/// Names a window for as long as the dock runs; never used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(NonZeroU64);

impl WindowId {
    pub(super) const fn numbered(number: u64) -> Option<Self> {
        match NonZeroU64::new(number) {
            Some(number) => Some(Self(number)),
            None => None,
        }
    }

    pub const fn number(self) -> u64 {
        self.0.get()
    }
}

/// Where a window is, in the terms of the protocol that tells it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Place {
    #[default]
    Unknown,
    /// Its frame, without the shadow.
    Frame(Spot),
    /// The outputs it is on. Not their protocol numbers, which come again.
    On(Vec<ObjectId>),
}

/// The part of `Window` that is on or off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The window that gets the keyboard.
    pub active: bool,
    pub minimized: bool,
    /// It asks to be looked at.
    pub attention: bool,
    /// It fills the screen, over docks and panels.
    pub fullscreen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    /// Whatever the program says; may be empty.
    pub app_id: String,
    /// Private to the user: not for the log.
    pub title: String,
    pub pid: Option<u32>,
    pub state: State,
    /// Connector names, such as `DP-1`. None while it is on no output.
    pub outputs: Vec<String>,
    /// Empty if it is on all of them, or if the compositor does not tell.
    desktops: Vec<String>,
}

#[derive(Debug, Default)]
struct Entry {
    window: Window,
    place: Place,
    /// The window whose dialog this is, whatever program that belongs to.
    parent: Option<WindowId>,
    /// The first description is complete.
    ready: bool,
    /// Not for docks and the like: a panel, a desktop.
    skipped: bool,
    /// Whether `News` has told that it is open.
    told: bool,
    changed: bool,
    moved: bool,
}

impl Entry {
    const fn spot(&self) -> Option<Spot> {
        match self.place {
            Place::Frame(spot) => Some(spot),
            Place::Unknown | Place::On(_) => None,
        }
    }
}

/// What is new since the last time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// These are the windows that were open before the dock asked. Comes
    /// once, before any other news, also when there are none.
    pub first: bool,
    /// In the order in which they opened.
    pub opened: Vec<WindowId>,
    pub closed: Vec<WindowId>,
    /// Anything but the title.
    pub changed: Vec<WindowId>,
    /// Apart from the rest, because some programs change it all the time and
    /// the dock does not show it.
    pub retitled: bool,
    /// `Windows::order` is another one. Not told with the first list, nor
    /// when a window only left it.
    pub reordered: bool,
    /// The user is on another virtual desktop. Not told with the first list.
    pub desktop: bool,
}

impl News {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Default)]
pub(crate) struct Model {
    entries: BTreeMap<WindowId, Entry>,
    last: u64,
    /// From back to front.
    order: Vec<WindowId>,
    /// What `order()` was when `take_news` last looked.
    told_order: Vec<WindowId>,
    desktop: Option<String>,
    /// All windows are out of the way, though none of them is minimized.
    bare: bool,
    listed: bool,
    news: News,
    /// Whether `take_news` has entries to look at.
    touched: bool,
}

/// The start of `text` that is no longer than `most` bytes.
fn cut(mut text: String, most: usize) -> String {
    if text.len() > most {
        let end = (0..=most).rev().find(|&end| text.is_char_boundary(end));
        text.truncate(end.unwrap_or(0));
        text.shrink_to_fit();
    }
    text
}

impl Model {
    /// `None` when there are too many: whoever asks then leaves it out.
    pub fn add(&mut self) -> Option<WindowId> {
        if self.entries.len() >= MOST_WINDOWS {
            return None;
        }
        self.last += 1;
        let id = WindowId(NonZeroU64::new(self.last)?);
        self.entries.insert(id, Entry::default());
        Some(id)
    }

    pub fn remove(&mut self, id: WindowId) {
        let Some(entry) = self.entries.remove(&id) else {
            return;
        };
        self.order.retain(|other| *other != id);
        self.told_order.retain(|other| *other != id);
        if entry.told {
            self.news.closed.push(id);
        }
    }

    /// The compositor tells no more.
    pub fn clear(&mut self) {
        for id in self.entries.keys().copied().collect::<Vec<_>>() {
            self.remove(id);
        }
        self.desktop = None;
        self.bare = false;
    }

    fn change(&mut self, id: WindowId, change: impl FnOnce(&mut Entry) -> bool) {
        if let Some(entry) = self.entries.get_mut(&id)
            && change(entry)
        {
            entry.changed = true;
            self.touched = true;
        }
    }

    pub fn set_app_id(&mut self, id: WindowId, app_id: String) {
        let app_id = cut(app_id, LONGEST_APP_ID);
        self.change(id, |entry| {
            let old = std::mem::replace(&mut entry.window.app_id, app_id);
            old != entry.window.app_id
        });
    }

    pub fn set_title(&mut self, id: WindowId, title: String) {
        if let Some(entry) = self.entries.get_mut(&id) {
            let title = cut(title, LONGEST_TITLE);
            self.news.retitled |= entry.told && entry.window.title != title;
            entry.window.title = title;
        }
    }

    pub fn set_pid(&mut self, id: WindowId, pid: u32) {
        let pid = (pid != 0).then_some(pid);
        self.change(id, |entry| {
            std::mem::replace(&mut entry.window.pid, pid) != pid
        });
    }

    pub fn set_state(&mut self, id: WindowId, state: State, skipped: bool) {
        self.change(id, |entry| {
            let before = (entry.window.state, entry.skipped);
            (entry.window.state, entry.skipped) = (state, skipped);
            before != (state, skipped)
        });
    }

    /// News also for the dialogs of a window that is not told of: they are
    /// those of its parent.
    pub fn set_parent(&mut self, id: WindowId, parent: Option<WindowId>) {
        let old = self.entries.get(&id).and_then(|entry| entry.parent);
        self.change(id, |entry| {
            entry.parent = parent;
            old != parent
        });
        if old != parent && self.entries.get(&id).is_some_and(|entry| !entry.told) {
            for entry in self.entries.values_mut() {
                entry.changed |= entry.parent == Some(id);
            }
        }
    }

    pub fn enter_desktop(&mut self, id: WindowId, desktop: String) {
        self.change(id, |entry| {
            let new = !entry.window.desktops.contains(&desktop);
            if new {
                entry.window.desktops.push(desktop);
            }
            new
        });
    }

    pub fn leave_desktop(&mut self, id: WindowId, desktop: &str) {
        self.change(id, |entry| {
            let before = entry.window.desktops.len();
            entry.window.desktops.retain(|other| other != desktop);
            entry.window.desktops.len() != before
        });
    }

    /// Where it is only counts once `take_news` knows the output for it: a
    /// window that is dragged tells a new place with every frame.
    pub fn set_place(&mut self, id: WindowId, change: impl FnOnce(&mut Place)) {
        if let Some(entry) = self.entries.get_mut(&id) {
            let before = entry.place.clone();
            change(&mut entry.place);
            if before != entry.place {
                entry.moved = true;
                self.touched = true;
            }
        }
    }

    /// Outputs came, went or changed.
    pub fn outputs_changed(&mut self) {
        for entry in self.entries.values_mut() {
            entry.moved = true;
        }
        self.touched = true;
    }

    /// The first description is complete.
    pub fn set_ready(&mut self, id: WindowId) {
        self.change(id, |entry| !std::mem::replace(&mut entry.ready, true));
    }

    /// Every window that was already open has been described.
    pub fn set_listed(&mut self) {
        if !std::mem::replace(&mut self.listed, true) {
            self.news.first = true;
            self.touched = true;
        }
    }

    pub const fn is_listed(&self) -> bool {
        self.listed
    }

    pub fn set_order(&mut self, mut order: Vec<WindowId>) {
        let mut seen = HashSet::new();
        order.retain(|&id| self.entries.contains_key(&id) && seen.insert(id));
        if self.order != order {
            self.order = order;
            self.news.reordered = true;
        }
    }

    /// For compositors that do not tell the order.
    pub fn raise(&mut self, id: WindowId) {
        if self.order.last() != Some(&id) && self.entries.contains_key(&id) {
            self.order.retain(|other| *other != id);
            self.order.push(id);
            self.news.reordered = true;
        }
    }

    pub fn set_desktop(&mut self, desktop: Option<String>) {
        if self.desktop != desktop {
            self.desktop = desktop;
            self.news.desktop = true;
        }
    }

    pub const fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
    }

    /// What the user works in, as of the last `take_news`.
    pub fn front(&self) -> Front {
        if self.bare {
            return Front::Desktop;
        }
        // KWin may tell that a window is no longer active after another one is,
        // or after the desktop has changed.
        let place = |id: &WindowId| self.order.iter().position(|other| other == id);
        let active = self.entries.iter().filter(|(_, entry)| {
            let state = entry.window.state;
            state.active && !state.minimized && self.is_here(&entry.window)
        });
        let Some((&id, entry)) = active.max_by_key(|(id, _)| place(id)) else {
            return Front::Desktop;
        };
        // As on Windows a dialog changes nothing: the app is still behind it.
        if !entry.told || self.parent(id).is_some() {
            return Front::Other;
        }
        match entry.place {
            Place::Frame(spot) if spot.is_known() => Front::App(Some(spot)),
            Place::On(_) => Front::App(None),
            // Still to be told.
            Place::Frame(_) | Place::Unknown => Front::Other,
        }
    }

    /// Where the windows are that can be seen, as far as that is known.
    pub fn shown(&self) -> impl Iterator<Item = Spot> {
        let seen = |entry: &&Entry| {
            !self.bare && entry.told && !entry.window.state.minimized && self.is_here(&entry.window)
        };
        self.entries.values().filter(seen).filter_map(Entry::spot)
    }

    /// `outputs` names the outputs of a place. Nothing until the first list
    /// is complete.
    pub fn take_news(&mut self, outputs: impl Fn(&Place) -> Vec<String>) -> Option<News> {
        if !self.listed {
            return None;
        }
        let touched = std::mem::take(&mut self.touched);
        if touched {
            for (&id, entry) in &mut self.entries {
                if std::mem::take(&mut entry.moved) {
                    let outputs = outputs(&entry.place);
                    entry.changed |= outputs != entry.window.outputs;
                    entry.window.outputs = outputs;
                }
                let shows = entry.ready && !entry.skipped;
                let changed = std::mem::take(&mut entry.changed);
                match (entry.told, shows) {
                    (false, true) => self.news.opened.push(id),
                    (true, false) => {
                        self.news.closed.push(id);
                        self.told_order.retain(|other| *other != id);
                    }
                    (true, true) if changed => self.news.changed.push(id),
                    _ => {}
                }
                entry.told = shows;
            }
        }
        if touched || self.news.reordered {
            // Panels and the like also have a place in it.
            let order: Vec<_> = self.order().collect();
            self.news.reordered = order != self.told_order;
            self.told_order = order;
        }
        if self.news.first {
            (self.news.reordered, self.news.desktop) = (false, false);
        }
        let news = std::mem::take(&mut self.news);
        (!news.is_empty()).then_some(news)
    }

    pub fn get(&self, id: WindowId) -> Option<&Window> {
        let entry = self.entries.get(&id)?;
        entry.told.then_some(&entry.window)
    }

    pub fn iter(&self) -> impl Iterator<Item = (WindowId, &Window)> {
        let told = self.entries.iter().filter(|(_, entry)| entry.told);
        told.map(|(&id, entry)| (id, &entry.window))
    }

    pub fn order(&self) -> impl DoubleEndedIterator<Item = WindowId> {
        self.order
            .iter()
            .copied()
            .filter(|&id| self.get(id).is_some())
    }

    /// The nearest window that is told of and has this one for a dialog, or
    /// for a dialog of its dialog.
    pub fn parent(&self, id: WindowId) -> Option<WindowId> {
        let parent = |id: &WindowId| self.entries.get(id)?.parent;
        // Programs may name parents in a circle.
        std::iter::successors(parent(&id), parent)
            .take(self.entries.len())
            .find(|&parent| self.get(parent).is_some())
            .filter(|&parent| parent != id)
    }

    /// Whether the window is active, or a dialog of it that is not told of:
    /// some programs want theirs in no dock.
    pub fn has_focus(&self, id: WindowId) -> bool {
        let of_it = |(&dialog, entry): (&WindowId, &Entry)| {
            // First what is almost never so: to look for a parent takes long
            // if a program has opened hundreds of dialogs of dialogs.
            entry.window.state.active
                && (dialog == id || (!entry.told && self.parent(dialog) == Some(id)))
        };
        self.entries.iter().any(of_it)
    }

    /// Windows whose desktop is not known are on every one.
    pub fn is_here(&self, window: &Window) -> bool {
        window.desktops.is_empty()
            || self
                .desktop
                .as_ref()
                .is_none_or(|here| window.desktops.contains(here))
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a test may panic")]
mod tests {
    use super::*;

    fn nowhere(_: &Place) -> Vec<String> {
        Vec::new()
    }

    fn listed() -> Model {
        let mut model = Model::default();
        model.set_listed();
        assert!(model.take_news(nowhere).is_some_and(|news| news.first));
        model
    }

    fn open(model: &mut Model, app_id: &str) -> WindowId {
        let id = model.add().expect("there is room");
        model.set_app_id(id, app_id.into());
        model.set_ready(id);
        id
    }

    #[test]
    fn windows_from_before_come_at_once_and_marked() {
        let mut model = Model::default();
        let first = open(&mut model, "a");
        assert_eq!(model.take_news(nowhere), None, "the list is not complete");
        let second = open(&mut model, "b");
        model.set_listed();
        let news = model.take_news(nowhere).expect("the first list");
        assert!(news.first);
        assert_eq!(news.opened, [first, second]);
        let third = open(&mut model, "c");
        let news = model.take_news(nowhere).expect("one more");
        assert!(!news.first);
        assert_eq!(news.opened, [third]);
    }

    #[test]
    fn an_empty_first_list_is_news_once() {
        let mut model = listed();
        model.set_listed();
        assert_eq!(model.take_news(nowhere), None);
    }

    #[test]
    fn a_window_counts_once_it_is_described() {
        let mut model = listed();
        let id = model.add().expect("there is room");
        model.set_app_id(id, "a".into());
        model.set_title(id, "t".into());
        assert_eq!(model.take_news(nowhere), None);
        assert_eq!(model.get(id), None);
        model.remove(id);
        assert_eq!(model.take_news(nowhere), None, "nobody knew it");
    }

    #[test]
    fn titles_are_apart_from_other_changes() {
        let mut model = listed();
        let id = open(&mut model, "a");
        model.take_news(nowhere);
        model.set_title(id, "one".into());
        let news = model.take_news(nowhere).expect("a title");
        assert_eq!(
            news,
            News {
                retitled: true,
                ..News::default()
            }
        );
        model.set_title(id, "one".into());
        assert_eq!(model.take_news(nowhere), None, "the same again");
        model.set_app_id(id, "late".into());
        let news = model.take_news(nowhere).expect("a late app id");
        assert_eq!(news.changed, [id]);
        assert_eq!(model.get(id).expect("open").app_id, "late");
    }

    #[test]
    fn a_dialog_belongs_to_the_nearest_window_that_is_told_of() {
        let mut model = listed();
        let active = State {
            active: true,
            ..State::default()
        };
        let (window, hidden, dialog) = (
            open(&mut model, "a"),
            open(&mut model, "a"),
            open(&mut model, "a"),
        );
        model.set_state(hidden, State::default(), true);
        model.set_parent(dialog, Some(hidden));
        model.set_parent(hidden, Some(window));
        model.take_news(nowhere);
        assert_eq!(model.parent(dialog), Some(window));
        assert_eq!(model.parent(window), None);
        assert!(!model.has_focus(window));
        model.set_state(dialog, active, false);
        assert!(!model.has_focus(window), "the dialog has it by itself");
        model.set_state(dialog, State::default(), false);
        model.set_state(hidden, active, true);
        assert!(model.has_focus(window), "nobody else tells it");
        assert!(!model.has_focus(dialog));
        // A circle.
        model.set_parent(window, Some(dialog));
        assert_eq!(model.parent(dialog), Some(window));
        model.set_parent(window, Some(window));
        assert_eq!(model.parent(window), None);
        model.remove(window);
        assert_eq!(model.parent(dialog), None);
    }

    #[test]
    fn panels_are_left_out_and_may_change_their_mind() {
        let mut model = listed();
        let id = open(&mut model, "a");
        model.set_state(id, State::default(), true);
        assert_eq!(model.take_news(nowhere), None);
        model.raise(id);
        assert_eq!(model.take_news(nowhere), None, "nobody sees its place");
        assert_eq!(model.order().count(), 0);
        model.set_state(id, State::default(), false);
        assert_eq!(model.take_news(nowhere).expect("shown").opened, [id]);
        model.set_state(id, State::default(), true);
        assert_eq!(model.take_news(nowhere).expect("hidden").closed, [id]);
        model.remove(id);
        assert_eq!(model.take_news(nowhere), None, "already told");
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let mut model = listed();
        // Three bytes each, and neither limit is a multiple of three.
        let id = open(&mut model, &"\u{20ac}".repeat(100_000));
        model.set_title(id, "\u{20ac}".repeat(100_000));
        model.take_news(nowhere);
        let window = model.get(id).expect("open");
        assert_eq!(window.app_id.len(), LONGEST_APP_ID / 3 * 3);
        assert_eq!(window.title.len(), LONGEST_TITLE / 3 * 3);
        assert!(window.title.capacity() < 2 * LONGEST_TITLE);
        assert_eq!(cut("\u{20ac}".into(), 2), "");
        assert_eq!(cut("abc".into(), 3), "abc");
    }

    #[test]
    fn there_is_room_again_after_too_many() {
        let mut model = listed();
        let ids: Vec<_> = (0..MOST_WINDOWS).map(|_| open(&mut model, "a")).collect();
        assert_eq!(model.add(), None);
        model.remove(ids[7]);
        let id = model.add().expect("room for one");
        assert!(!ids.contains(&id), "an id comes only once");
    }

    #[test]
    fn a_dragged_window_is_news_only_on_another_output() {
        let outputs = |place: &Place| match place {
            Place::Frame(at) if at.x < 100 => vec!["left".to_owned()],
            Place::Frame(_) => vec!["right".to_owned()],
            _ => Vec::new(),
        };
        let mut model = listed();
        let id = open(&mut model, "a");
        model.set_place(id, |place| {
            *place = Place::Frame(Spot {
                x: 1,
                ..Spot::default()
            })
        });
        model.take_news(outputs);
        assert_eq!(model.get(id).expect("open").outputs, ["left"]);
        for x in 2..100 {
            model.set_place(id, |place| {
                *place = Place::Frame(Spot {
                    x,
                    ..Spot::default()
                })
            });
            assert_eq!(model.take_news(outputs), None);
        }
        model.set_place(id, |place| {
            *place = Place::Frame(Spot {
                x: 100,
                ..Spot::default()
            })
        });
        assert_eq!(model.take_news(outputs).expect("moved").changed, [id]);
        model.outputs_changed();
        assert_eq!(model.take_news(outputs), None, "still the same one");
        model.outputs_changed();
        assert_eq!(model.take_news(nowhere).expect("gone").changed, [id]);
    }

    #[test]
    fn windows_are_here_on_their_desktops_or_on_all() {
        let mut model = listed();
        let (one, all) = (open(&mut model, "one"), open(&mut model, "all"));
        model.enter_desktop(one, "1".into());
        model.enter_desktop(one, "1".into());
        model.take_news(nowhere);
        let here = |model: &Model| {
            let windows = model.iter().filter(|(_, window)| model.is_here(window));
            windows.map(|(id, _)| id).collect::<Vec<_>>()
        };
        assert_eq!(here(&model), [one, all], "the desktop is not known");
        model.set_desktop(Some("2".into()));
        assert!(model.take_news(nowhere).expect("a switch").desktop);
        assert_eq!(here(&model), [all]);
        model.enter_desktop(one, "2".into());
        assert_eq!(here(&model), [one, all]);
        model.leave_desktop(one, "2");
        assert_eq!(here(&model), [all]);
        model.leave_desktop(one, "1");
        assert_eq!(here(&model), [one, all], "on none means on all");
    }

    #[test]
    fn the_order_holds_only_open_windows() {
        let mut model = listed();
        let (a, b) = (open(&mut model, "a"), open(&mut model, "b"));
        model.take_news(nowhere);
        model.raise(a);
        model.raise(b);
        model.raise(a);
        assert!(model.take_news(nowhere).expect("raised").reordered);
        assert_eq!(model.order().collect::<Vec<_>>(), [b, a]);
        model.raise(a);
        assert_eq!(model.take_news(nowhere), None, "already in front");
        model.remove(b);
        model.take_news(nowhere);
        // Each window once, whatever the compositor says.
        model.set_order(vec![a, b, a]);
        assert_eq!(model.take_news(nowhere), None);
        assert_eq!(model.order().collect::<Vec<_>>(), [a]);
    }

    #[test]
    fn a_window_that_leaves_the_taskbar_is_no_other_order() {
        let mut model = listed();
        let (a, b) = (open(&mut model, "a"), open(&mut model, "b"));
        model.raise(a);
        model.raise(b);
        model.take_news(nowhere);
        model.set_state(a, State::default(), true);
        let news = model.take_news(nowhere).expect("it is gone");
        assert_eq!((news.closed, news.reordered), (vec![a], false));
    }

    #[test]
    fn the_first_list_comes_without_other_news() {
        let mut model = Model::default();
        let id = open(&mut model, "a");
        model.raise(id);
        model.set_desktop(Some("1".into()));
        model.set_listed();
        let first = News {
            first: true,
            opened: vec![id],
            ..News::default()
        };
        assert_eq!(model.take_news(nowhere), Some(first));
        assert_eq!(model.take_news(nowhere), None);
    }

    #[test]
    fn everything_closes_when_the_compositor_stops_telling() {
        let mut model = listed();
        let ids = [open(&mut model, "a"), open(&mut model, "b")];
        model.take_news(nowhere);
        model.clear();
        assert_eq!(model.take_news(nowhere).expect("closed").closed, ids);
        assert_eq!(model.iter().count(), 0);
    }

    #[test]
    fn the_front_is_an_app_something_else_or_the_desktop() {
        let mut model = Model::default();
        let ids: Vec<_> = (0..3).map(|_| model.add().expect("room")).collect();
        let at = |x| Spot {
            x,
            width: 10,
            height: 10,
            ..Spot::default()
        };
        for (&id, x) in ids.iter().zip([1, 2, 3]) {
            model.set_place(id, |place| *place = Place::Frame(at(x)));
            model.set_ready(id);
        }
        let active = State {
            active: true,
            ..State::default()
        };
        // The last one is in no dock.
        model.set_state(ids[2], State::default(), true);
        model.set_listed();
        model.take_news(|_| Vec::new());
        assert_eq!(model.front(), Front::Desktop);
        assert_eq!(model.shown().collect::<Vec<_>>(), [at(1), at(2)]);
        model.set_state(ids[2], active, true);
        assert_eq!(model.front(), Front::Other);
        // Two for a moment: the one above, whichever is older.
        model.set_state(ids[1], active, false);
        model.set_order(vec![ids[0], ids[2], ids[1]]);
        assert_eq!(model.front(), Front::App(Some(at(2))));
        model.set_order(vec![ids[0], ids[1], ids[2]]);
        assert_eq!(model.front(), Front::Other);
        model.set_state(ids[2], State::default(), true);
        assert_eq!(model.front(), Front::App(Some(at(2))));
        // A dialog of an app, though the dock knows it.
        model.set_parent(ids[1], Some(ids[0]));
        assert_eq!(model.front(), Front::Other);
        model.set_parent(ids[1], None);
        // Nothing is known of its place yet.
        model.set_place(ids[1], |place| *place = Place::Frame(Spot::default()));
        assert_eq!(model.front(), Front::Other);
        model.set_place(ids[1], |place| *place = Place::Unknown);
        assert_eq!(model.front(), Front::Other);
        model.set_place(ids[1], |place| *place = Place::Frame(at(2)));
        // Still active, but no longer to be seen.
        let left = State {
            minimized: true,
            ..active
        };
        model.set_state(ids[1], left, false);
        assert_eq!(model.front(), Front::Desktop);
        let minimized = State {
            minimized: true,
            ..State::default()
        };
        model.set_state(ids[1], minimized, false);
        assert_eq!(model.shown().collect::<Vec<_>>(), [at(1)]);
        model.set_bare(true);
        assert_eq!(model.shown().count(), 0);
        model.clear();
        assert!(!model.bare);
    }

    #[test]
    fn a_parent_that_is_told_late_is_news() {
        let mut model = listed();
        let ids = [(); 3].map(|()| open(&mut model, "a"));
        model.set_state(ids[1], State::default(), true);
        model.take_news(nowhere);
        let changed = |model: &mut Model| model.take_news(nowhere).map(|news| news.changed);
        model.set_parent(ids[2], Some(ids[1]));
        assert_eq!(changed(&mut model), Some(vec![ids[2]]));
        // The one between is in no dock, but has a parent now.
        model.set_parent(ids[1], Some(ids[0]));
        assert_eq!(changed(&mut model), Some(vec![ids[2]]));
        assert_eq!(model.parent(ids[2]), Some(ids[0]));
        model.set_parent(ids[1], Some(ids[0]));
        assert_eq!(changed(&mut model), None);
    }
}
