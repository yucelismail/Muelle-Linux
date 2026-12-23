//! What stands in the dock, in order. The bar's layout and the drawing both
//! follow this one list, so that a place and its picture cannot drift apart.

use std::ffi::OsStr;

use muelle_core::roster::{is_group_id, is_separator_id};
use muelle_xdg::DesktopEntry;

use crate::label::name;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Separator,
    /// A gray box: a group, whose picture comes later, or the room of one
    /// icon in a dock that would have none.
    Box,
    /// The index of its icon.
    App(usize),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Slots {
    pub list: Vec<Slot>,
    /// `Icon=` of each app; one that is pinned twice is here once.
    pub icons: Vec<Option<String>>,
    /// What its label says, for each of `icons`.
    pub names: Vec<String>,
    /// The pinned apps that are not installed.
    pub hidden: Vec<String>,
}

impl Slots {
    /// An app whose program is gone has no place. The settings keep it, so it
    /// is back at the next start after it was installed again. `path` is the
    /// value of the `PATH` variable.
    pub fn new(
        pinned: &[String],
        path: &OsStr,
        find: impl Fn(&str) -> Option<DesktopEntry>,
    ) -> Self {
        let mut slots = Self::default();
        let mut known: Vec<(&str, usize)> = Vec::new();
        // Whether an app is missing since the last thing that is shown: then
        // a separator next to it may have nothing left to separate.
        let mut gap = false;
        for id in pinned {
            let slot = if is_separator_id(id) {
                if gap && matches!(slots.list.last(), None | Some(Slot::Separator)) {
                    continue;
                }
                Slot::Separator
            } else if is_group_id(id) {
                Slot::Box
            } else if let Some(&(_, index)) = known.iter().find(|(known, _)| known == id) {
                Slot::App(index)
            } else if let Some(entry) = find(id).filter(|entry| entry.is_installed(path)) {
                slots.icons.push(entry.icon);
                slots.names.push(name::shown(&entry.name, id));
                known.push((id, slots.icons.len() - 1));
                Slot::App(slots.icons.len() - 1)
            } else {
                gap = true;
                if !slots.hidden.contains(id) {
                    slots.hidden.push(id.clone());
                }
                continue;
            };
            gap &= slot == Slot::Separator;
            slots.list.push(slot);
        }
        if gap {
            while slots.list.last() == Some(&Slot::Separator) {
                slots.list.pop();
            }
        }
        if slots.list.is_empty() {
            slots.list.push(Slot::Box);
        }
        slots
    }
}

#[cfg(test)]
mod tests;
