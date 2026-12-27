//! Where an item that is dragged would have its place, and what that means for
//! the lists of the settings. For now it stays among the items of its own kind.

use muelle_wayland::DragOver;

/// What an item of the dock is to a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An app or a group that stays.
    Pinned,
    /// An app that is only there while it is open.
    Open,
    /// One that the user has put between pinned items.
    Separator,
    /// Nothing that a drag moves or orders: an app that was open last, a line
    /// or a room of the dock's own.
    Fixed,
}

/// The place among all items that the dragged one would have: behind all whose
/// middle the pointer has passed, as far as its kind goes.
pub fn place(kinds: &[Kind], over: &DragOver<'_>, item: usize) -> usize {
    let Some(&kind) = kinds.get(item) else {
        return item;
    };
    let mut others = over.items.to_vec();
    others.retain(|&(index, _)| index != item);
    let has_passed = |&&(_, middle): &&(usize, f32)| middle < over.along;
    let passed = others.iter().filter(has_passed).count();
    let is_like = |&(index, _): &(usize, f32)| kinds.get(index) == Some(&kind);
    let first = others.iter().position(is_like);
    let last = others.iter().rposition(is_like);
    // Its own place is always one: before it there are all that are now.
    let first = first.map_or(item, |first| first.min(item));
    let last = last.map_or(item, |last| (last + 1).max(item));
    passed.clamp(first, last)
}

/// An item of the dock without the dragged one.
#[derive(Clone, Copy, Debug)]
pub struct Shown<'a> {
    pub kind: Kind,
    /// As in the lists of the settings.
    pub id: Option<&'a str>,
}

/// Before which one of its list an item comes that is let go at the place `to`
/// of `shown`; `None` for the end. `list` has all of its kind, also those that
/// the dock does not show, without the dragged one.
pub fn before<'a>(kind: Kind, shown: &[Shown<'a>], to: usize, list: &[&'a str]) -> Option<&'a str> {
    let is_like = |item: &&Shown<'a>| item.kind == kind;
    let (left, right) = shown.split_at(to.min(shown.len()));
    match left.last() {
        // Right behind it, and so before those that are not shown there.
        Some(left) if left.kind == kind => {
            let at = list.iter().position(|id| Some(*id) == left.id)?;
            list.get(at + 1).copied()
        }
        Some(left) if left.kind == Kind::Separator && kind == Kind::Pinned => {
            right.first().filter(is_like)?.id
        }
        _ => shown.iter().find(is_like)?.id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use Kind::{Fixed, Open, Pinned, Separator};

    /// With items of 60 that begin at 0, in this order.
    fn placed(kinds: &[Kind], order: &[usize], item: usize, along: f32) -> usize {
        let middle = |(place, &item): (usize, &usize)| (item, place as f32 * 60.0 + 30.0);
        let items: Vec<_> = order.iter().enumerate().map(middle).collect();
        let over = DragOver {
            output: None,
            key: "",
            items: &items,
            along,
        };
        place(kinds, &over, item)
    }

    #[test]
    fn an_item_is_behind_all_that_the_pointer_has_passed() {
        let kinds = [Pinned; 4];
        let order = [0, 1, 2, 3];
        for (along, to) in [(-500.0, 0), (30.0, 0), (89.0, 0), (91.0, 1), (151.0, 2)] {
            assert_eq!(placed(&kinds, &order, 0, along), to, "{along}");
        }
        assert_eq!(placed(&kinds, &order, 0, 5000.0), 3);
        assert_eq!(placed(&kinds, &order, 3, 5000.0), 3);
        assert_eq!(placed(&kinds, &order, 3, 29.0), 0);
    }

    #[test]
    fn an_opened_place_stays_while_the_pointer_is_in_it() {
        let kinds = [Pinned; 4];
        // The first one goes right, and the others make room.
        assert_eq!(placed(&kinds, &[0, 1, 2, 3], 0, 91.0), 1);
        for along in [31.0, 60.0, 91.0, 120.0, 149.0] {
            assert_eq!(placed(&kinds, &[1, 0, 2, 3], 0, along), 1, "{along}");
        }
        assert_eq!(placed(&kinds, &[1, 0, 2, 3], 0, 29.0), 0);
    }

    #[test]
    fn an_item_stays_among_its_kind() {
        let kinds = [Pinned, Separator, Pinned, Fixed, Open, Open, Fixed, Fixed];
        let order: Vec<_> = (0..kinds.len()).collect();
        assert_eq!(placed(&kinds, &order, 0, 5000.0), 2);
        assert_eq!(placed(&kinds, &order, 2, 5000.0), 2);
        assert_eq!(placed(&kinds, &order, 2, 0.0), 0);
        // One that is open does not come among the pinned ones.
        assert_eq!(placed(&kinds, &order, 5, -5000.0), 4);
        assert_eq!(placed(&kinds, &order, 4, 5000.0), 5);
        // There is nobody to change places with.
        let kinds = [Pinned, Fixed, Open];
        for along in [-5000.0, 0.0, 5000.0] {
            assert_eq!(placed(&kinds, &[0, 1, 2], 0, along), 0);
            assert_eq!(placed(&kinds, &[0, 1, 2], 2, along), 2);
        }
    }

    fn shown<'a>(items: &[(Kind, &'a str)]) -> Vec<Shown<'a>> {
        let item = |&(kind, id): &(Kind, &'a str)| Shown { kind, id: Some(id) };
        items.iter().map(item).collect()
    }

    #[test]
    fn those_that_are_not_shown_keep_their_neighbors() {
        let two = shown(&[(Pinned, "a"), (Pinned, "b")]);
        let hidden = ["a", "h", "b"];
        assert_eq!(before(Pinned, &two, 0, &hidden), Some("a"));
        assert_eq!(before(Pinned, &two, 1, &hidden), Some("h"));
        assert_eq!(before(Pinned, &two, 2, &hidden), None);
        let hidden = ["h", "a", "b"];
        assert_eq!(before(Pinned, &two, 0, &hidden), Some("a"));
        assert_eq!(before(Pinned, &two, 1, &hidden), Some("b"));
        // A separator that nothing follows is not shown.
        let hidden = ["a", "b", "s"];
        assert_eq!(before(Pinned, &two, 1, &hidden), Some("b"));
        assert_eq!(before(Pinned, &two, 2, &hidden), Some("s"));
    }

    #[test]
    fn a_separator_keeps_what_is_on_its_sides() {
        let items = shown(&[(Pinned, "a"), (Separator, "s1"), (Pinned, "b")]);
        let list = ["a", "s1", "h", "s2", "b"];
        assert_eq!(before(Pinned, &items, 0, &list), Some("a"));
        assert_eq!(before(Pinned, &items, 1, &list), Some("s1"));
        assert_eq!(before(Pinned, &items, 2, &list), Some("b"));
        assert_eq!(before(Pinned, &items, 3, &list), None);
        let last = shown(&[(Pinned, "a"), (Separator, "s1"), (Open, "o")]);
        assert_eq!(before(Pinned, &last, 2, &["a", "s1"]), None);
    }

    #[test]
    fn open_ones_have_their_own_list() {
        let items = shown(&[(Pinned, "a"), (Separator, "s"), (Open, "x"), (Open, "y")]);
        // `z` is open on another output.
        let list = ["x", "z", "y"];
        assert_eq!(before(Open, &items, 2, &list), Some("x"));
        assert_eq!(before(Open, &items, 3, &list), Some("z"));
        assert_eq!(before(Open, &items, 4, &list), None);
    }
}
