//! What becomes of an item that is dragged: its place, whether it comes to stay
//! in the dock, or the item with which it makes a group; and what that means
//! for the lists of the settings.

use muelle_core::layout::Rect;
use muelle_wayland::{Aim, DragOver};

/// How much of an icon at each side only makes room, and joins nothing.
const BESIDE: f32 = 0.25;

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

/// An item of the dock.
#[derive(Clone, Copy, Debug)]
pub struct Shown<'a> {
    pub kind: Kind,
    /// As in the lists of the settings.
    pub id: Option<&'a str>,
}

/// What would follow if the item were let go where it is held. `is_app` is for
/// an installed app: only that can come to stay, and join others in a group.
pub fn aim(shown: &[Shown<'_>], over: &DragOver<'_>, item: usize, is_app: bool) -> Aim {
    let Some(&Shown { kind, .. }) = shown.get(item) else {
        return Aim::home(item);
    };
    let (along, _) = over.at;
    if is_app && let Some(onto) = joined(shown, over, Some(item)) {
        return Aim {
            onto: Some(onto),
            ..over.aim
        };
    }
    let is_on = |rect: &Rect| (rect.x..=rect.x + rect.width).contains(&along);
    let own = over.items.iter().find(|&&(index, _)| index == item);
    if over.aim.to != item && own.is_some_and(|(_, rect)| is_on(rect)) {
        // In the place that has opened for it.
        return Aim {
            onto: None,
            ..over.aim
        };
    }
    let others: Vec<_> = over
        .items
        .iter()
        .filter(|&&(index, _)| index != item)
        .filter_map(|&(index, rect)| Some((shown.get(index)?.kind, rect)))
        .collect();
    let pinned = others.iter().rev().find(|(kind, _)| *kind == Kind::Pinned);
    // As on Windows: up to the next place behind the last one that stays.
    let crosses = kind == Kind::Open
        && is_app
        && pinned.is_some_and(|(_, last)| along <= last.x + last.width + over.gap);
    let among = if crosses { Kind::Pinned } else { kind };
    let passed = |(_, rect): &&(Kind, Rect)| rect.x + rect.width / 2.0 < along;
    let passed = others.iter().filter(passed).count();
    let is_like = |(kind, _): &(Kind, Rect)| *kind == among;
    let first = others.iter().position(is_like);
    let last = others.iter().rposition(is_like).map(|last| last + 1);
    // In its own part its own place is always one: before it there are all that
    // are now.
    let (first, last) = if crosses {
        (first.unwrap_or(item), last.unwrap_or(item))
    } else {
        (
            first.map_or(item, |first| first.min(item)),
            last.map_or(item, |last| last.max(item)),
        )
    };
    Aim {
        to: passed.clamp(first, last),
        crosses,
        onto: None,
    }
}

/// The same for an app that is dragged out of a group. That is not in the dock,
/// where nothing makes room for it: it comes before the item `Aim::to` of all.
/// Over the middle of its own group it stays there.
pub fn aim_out(shown: &[Shown<'_>], over: &DragOver<'_>, group: usize) -> Aim {
    if let Some(onto) = joined(shown, over, None) {
        return Aim {
            onto: Some(onto),
            ..over.aim
        };
    }
    let is_pinned = |item: &Shown<'_>| item.kind == Kind::Pinned;
    let first = shown.iter().position(is_pinned).unwrap_or(group);
    let last = shown.iter().rposition(is_pinned).unwrap_or(group);
    let (along, _) = over.at;
    let passed = |(_, rect): &&(usize, Rect)| rect.x + rect.width / 2.0 < along;
    Aim {
        to: over
            .items
            .iter()
            .filter(passed)
            .count()
            .clamp(first, last + 1),
        crosses: false,
        onto: None,
    }
}

/// The app or group that stays under whose middle half the pointer is, as
/// `group_drop_contains` in `apps/dock/src/app/drag.rs`.
fn joined(shown: &[Shown<'_>], over: &DragOver<'_>, item: Option<usize>) -> Option<usize> {
    let (along, across) = over.at;
    let is_under = |rect: &Rect| {
        let side = rect.width * BESIDE;
        (rect.x + side..=rect.x + rect.width - side).contains(&along)
            && (rect.y..rect.y + rect.height).contains(&across)
    };
    let mut items = over.items.iter();
    let &(onto, _) = items.find(|(index, rect)| Some(*index) != item && is_under(rect))?;
    let target = shown.get(onto)?;
    // One that is there twice cannot be told from the other.
    let same = shown.iter().filter(|other| other.id == target.id);
    (target.kind == Kind::Pinned && same.count() == 1).then_some(onto)
}

/// Before which one of its list an item comes that is let go at the place `to`
/// of `shown`; `None` for the end. `list` has all of its kind, also those that
/// the dock does not show. Both are without the dragged one.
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

    const HOME: Aim = Aim::home(0);

    /// Items `a`, `b` and so on, with icons of 48 and 12 between them that begin
    /// at 0 and stand in the order that `now` gives. The pointer is at the
    /// height `across`.
    fn held(kinds: &[Kind], item: usize, is_app: bool, now: Aim, at: (f32, f32)) -> Aim {
        const IDS: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        let shown: Vec<_> = kinds
            .iter()
            .zip(IDS)
            .map(|(&kind, id)| Shown { kind, id: Some(id) })
            .collect();
        let mut order: Vec<_> = (0..kinds.len()).filter(|&other| other != item).collect();
        order.insert(now.to, item);
        let rect = |(place, &item): (usize, &usize)| {
            let rect = Rect {
                x: place as f32 * 60.0,
                y: 6.0,
                width: 48.0,
                height: 48.0,
            };
            (item, rect)
        };
        let items: Vec<_> = order.iter().enumerate().map(rect).collect();
        let over = DragOver {
            output: None,
            key: IDS[item],
            out_of: None,
            items: &items,
            gap: 12.0,
            at,
            aim: now,
        };
        aim(&shown, &over, item, is_app)
    }

    /// Of a group, which only finds a place.
    fn placed(kinds: &[Kind], to: usize, item: usize, along: f32) -> usize {
        let now = Aim {
            to,
            ..Aim::home(item)
        };
        let aim = held(kinds, item, false, now, (along, 30.0));
        assert!(!aim.crosses && aim.onto.is_none());
        aim.to
    }

    const fn to(to: usize) -> Aim {
        Aim::home(to)
    }

    const fn stays(to: usize) -> Aim {
        Aim {
            crosses: true,
            ..Aim::home(to)
        }
    }

    const fn onto(now: Aim, onto: usize) -> Aim {
        Aim {
            onto: Some(onto),
            ..now
        }
    }

    #[test]
    fn an_item_is_behind_all_that_the_pointer_has_passed() {
        let kinds = [Pinned; 4];
        for (along, to) in [(-500.0, 0), (24.0, 0), (83.0, 0), (85.0, 1), (145.0, 2)] {
            assert_eq!(placed(&kinds, 0, 0, along), to, "{along}");
        }
        assert_eq!(placed(&kinds, 0, 0, 5000.0), 3);
        assert_eq!(placed(&kinds, 3, 3, 5000.0), 3);
        assert_eq!(placed(&kinds, 3, 3, 23.0), 0);
    }

    #[test]
    fn an_opened_place_stays_while_the_pointer_is_in_it() {
        let kinds = [Pinned; 4];
        // The first one goes right, and the others make room.
        assert_eq!(placed(&kinds, 0, 0, 85.0), 1);
        for along in [25.0, 60.0, 85.0, 108.0, 143.0] {
            assert_eq!(placed(&kinds, 1, 0, along), 1, "{along}");
        }
        assert_eq!(placed(&kinds, 1, 0, 23.0), 0);
    }

    #[test]
    fn a_group_and_what_is_no_app_stay_among_their_kind() {
        let kinds = [Pinned, Separator, Pinned, Fixed, Open, Open, Fixed, Fixed];
        assert_eq!(placed(&kinds, 0, 0, 5000.0), 2);
        assert_eq!(placed(&kinds, 2, 2, 5000.0), 2);
        assert_eq!(placed(&kinds, 2, 2, 0.0), 0);
        // A window without an app cannot be pinned.
        assert_eq!(placed(&kinds, 5, 5, -5000.0), 4);
        assert_eq!(placed(&kinds, 5, 5, 24.0), 4);
        assert_eq!(placed(&kinds, 4, 4, 5000.0), 5);
        // There is nobody to change places with.
        let kinds = [Pinned, Fixed, Open];
        for along in [-5000.0, 0.0, 5000.0] {
            assert_eq!(placed(&kinds, 0, 0, along), 0);
            assert_eq!(placed(&kinds, 2, 2, along), 2);
        }
    }

    #[test]
    fn a_pinned_app_stays_pinned_wherever_it_is() {
        // Pinned, the line, open, the line, last used.
        let kinds = [Pinned, Pinned, Fixed, Open, Open, Fixed, Fixed];
        for along in [160.0, 204.0, 270.0, 400.0] {
            assert_eq!(held(&kinds, 0, true, HOME, (along, 30.0)), to(1), "{along}");
        }
    }

    #[test]
    fn an_open_app_comes_to_stay_among_the_pinned_ones() {
        let kinds = [Pinned, Pinned, Fixed, Open, Open, Fixed, Fixed];
        let from = |along| held(&kinds, 4, true, to(4), (along, 30.0));
        assert_eq!(from(-30.0), stays(0));
        assert_eq!(from(2.0), stays(0));
        assert_eq!(from(46.0), stays(1));
        assert_eq!(from(62.0), stays(1));
        assert_eq!(from(106.0), stays(2));
        // Up to one gap behind the last one.
        assert_eq!((from(120.0), from(121.0)), (stays(2), to(3)));
        assert_eq!(from(190.0), to(3));
        // And back from there, or on to those that were open last.
        assert_eq!(from(250.0), to(4));
        assert_eq!(from(5000.0), to(4));
        // The place that has opened behind the last one counts as a whole.
        let last = |along| held(&kinds, 4, true, stays(2), (along, 30.0));
        assert_eq!((last(121.0), last(168.0)), (stays(2), stays(2)));
        assert_eq!(last(169.0), to(3));
        // A separator at the end is not one that stays.
        let kinds = [Pinned, Separator, Open];
        assert_eq!(held(&kinds, 2, true, to(2), (61.0, 30.0)), to(2));
        assert_eq!(held(&kinds, 2, true, to(2), (59.0, 30.0)), stays(1));
    }

    /// Where no line is between the two parts, the place is the same.
    #[test]
    fn an_app_that_is_put_back_is_not_pinned() {
        let kinds = [Pinned, Pinned, Open, Open];
        let from = |now, along| held(&kinds, 2, true, now, (along, 30.0));
        assert_eq!(from(to(2), 119.0), stays(2));
        for along in [121.0, 144.0, 168.0] {
            assert_eq!(from(stays(2), along), to(2), "{along}");
        }
        // The next one does change its place there.
        let from = |now, along| held(&kinds, 3, true, now, (along, 30.0));
        assert_eq!(from(to(3), 119.0), stays(2));
        assert_eq!(from(stays(2), 144.0), stays(2));
        assert_eq!(from(stays(2), 170.0), to(2));
    }

    #[test]
    fn without_a_pinned_item_nothing_can_be_pinned_there() {
        let kinds = [Open, Open, Fixed, Fixed];
        for along in [-500.0, 0.0, 24.0] {
            assert_eq!(
                held(&kinds, 1, true, to(1), (along, 30.0)),
                to(0),
                "{along}"
            );
        }
    }

    #[test]
    fn an_app_joins_what_stays_under_its_middle_half() {
        let kinds = [Pinned, Pinned, Separator, Pinned, Open, Open];
        let from = |item, now, at| held(&kinds, item, true, now, at);
        for along in [72.0, 84.0, 96.0] {
            assert_eq!(from(0, HOME, (along, 30.0)), onto(HOME, 1), "{along}");
            // Its own place stays where it was last.
            assert_eq!(from(5, to(4), (along, 30.0)), onto(to(4), 1), "{along}");
        }
        assert_eq!(from(0, HOME, (71.0, 30.0)), HOME);
        assert_eq!(from(0, HOME, (97.0, 30.0)), to(1));
        // Above and below the icon it only finds a place.
        assert_eq!(from(0, HOME, (84.0, 5.0)), HOME);
        assert_eq!(from(0, HOME, (85.0, 54.0)), to(1));
        // Not itself, a separator, or one that is only open.
        assert_eq!(from(0, HOME, (24.0, 30.0)), HOME);
        assert_eq!(from(0, HOME, (143.0, 30.0)), to(1));
        assert_eq!(from(5, to(5), (264.0, 30.0)).onto, None);
        // The next moment it goes on from there.
        assert_eq!(from(0, onto(HOME, 1), (97.0, 30.0)), to(1));
        assert_eq!(from(0, onto(to(1), 1), (84.0, 30.0)), to(1));
        // A group, and a window without an app, join nothing.
        assert_eq!(held(&kinds, 0, false, HOME, (85.0, 30.0)), to(1));
        assert_eq!(held(&kinds, 5, false, to(5), (84.0, 30.0)), to(4));
    }

    #[test]
    fn nothing_joins_one_that_is_there_twice() {
        let item = |kind, id| Shown { kind, id: Some(id) };
        let shown = [item(Pinned, "a"), item(Pinned, "b"), item(Pinned, "a")];
        let rect = |place: usize| Rect {
            x: place as f32 * 60.0,
            y: 0.0,
            width: 48.0,
            height: 48.0,
        };
        let items = [(0, rect(0)), (1, rect(1)), (2, rect(2))];
        let over = DragOver {
            output: None,
            key: "b",
            out_of: None,
            items: &items,
            gap: 12.0,
            at: (144.0, 20.0),
            aim: to(1),
        };
        assert_eq!(aim(&shown, &over, 1, true).onto, None);
    }

    /// One of the group `c`, the third of five.
    #[test]
    fn an_app_out_of_a_group_comes_between_or_joins() {
        let shown = shown(&[
            (Fixed, "x"),
            (Pinned, "a"),
            (Pinned, "c"),
            (Pinned, "b"),
            (Open, "o"),
        ]);
        let rect = |place: usize| Rect {
            x: place as f32 * 60.0,
            y: 6.0,
            width: 48.0,
            height: 48.0,
        };
        let items: Vec<_> = (0..5).map(|place| (place, rect(place))).collect();
        let at = |along: f32, across: f32| {
            let over = DragOver {
                output: None,
                key: "m",
                out_of: Some("c"),
                items: &items,
                gap: 12.0,
                at: (along, across),
                aim: Aim::behind(2),
            };
            aim_out(&shown, &over, 2)
        };
        // Only where pinned ones are, however far it is to the side.
        assert_eq!((at(-50.0, 30.0), at(10.0, 30.0)), (to(1), to(1)));
        assert_eq!((at(114.0, 30.0), at(174.0, 30.0)), (to(2), to(3)));
        assert_eq!((at(234.0, 30.0), at(400.0, 30.0)), (to(4), to(4)));
        // On either side of its own group, and in it.
        assert_eq!((at(123.0, 30.0), at(165.0, 30.0)), (to(2), to(3)));
        assert_eq!(at(144.0, 30.0).onto, Some(2));
        assert_eq!(
            (at(84.0, 30.0).onto, at(204.0, 30.0).onto),
            (Some(1), Some(3))
        );
        // Not one that is only open, and not above the icons.
        assert_eq!((at(264.0, 30.0), at(86.0, -20.0)), (to(4), to(2)));
    }

    /// With each step the others stand where the last one has put them.
    #[test]
    fn a_slow_way_through_the_dock_never_turns_back() {
        let kinds = [Pinned, Pinned, Pinned, Fixed, Open, Open];
        let mut now = HOME;
        let mut seen = vec![now];
        for along in 24..400 {
            let next = held(&kinds, 0, true, now, (along as f32, 30.0));
            assert_eq!(held(&kinds, 0, true, next, (along as f32, 30.0)), next);
            if next != now {
                seen.push(next);
            }
            now = next;
        }
        let expected = [HOME, onto(HOME, 1), to(1), onto(to(1), 2), to(2)];
        assert_eq!(seen, expected);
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
