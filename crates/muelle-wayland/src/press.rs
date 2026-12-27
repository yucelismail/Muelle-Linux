//! What a press of a button is for: the item under the pointer, as the dock
//! was last drawn. A newer list or place that is not on the surface yet does
//! not count.

use std::sync::Arc;

use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};

use crate::{
    canvas::{Area, placed},
    geometry::Geometry,
    hover::Pose,
    scale::Scale,
};

/// The buttons that are for something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    pub(crate) const COUNT: usize = 3;

    /// From `linux/input-event-codes.h`.
    pub(crate) const fn from_code(code: u32) -> Option<Self> {
        match code {
            0x110 => Some(Self::Left),
            0x111 => Some(Self::Right),
            0x112 => Some(Self::Middle),
            _ => None,
        }
    }
}

/// What a button went down on.
pub(crate) struct Pressed {
    pub surface: WlSurface,
    pub key: Key,
    pub serial: u32,
    /// Where it was, and that on the icon, in parts of its side. `None` if it
    /// cannot be the start of a drag.
    pub at: (f64, f64),
    pub grip: Option<(f32, f32)>,
    /// Of the surface.
    pub size: (u32, u32),
    /// Where it was, if it has closed a menu. The dock stood still for that,
    /// and now follows the pointer: the icon may slide away under it.
    pub still: Option<(f64, f64)>,
}

impl Pressed {
    /// Whether it counts for its icon, whatever is there now.
    pub fn is_still(&self, now: (f64, f64)) -> bool {
        self.still.is_some_and(|at| is_near(at, now))
    }

    /// Whether the pointer has taken the icon along.
    pub fn pulls(&self, now: (f64, f64)) -> bool {
        self.grip.is_some() && !is_near(self.at, now)
    }
}

/// As far as a hand moves with a click.
pub(crate) fn is_near((from_x, from_y): (f64, f64), (x, y): (f64, f64)) -> bool {
    /// In logical pixels.
    const NEAR: f64 = 8.0;
    (x - from_x).hypot(y - from_y) <= NEAR
}

/// Names an item for as long as it is in the dock, wherever it stands.
pub type Key = Arc<str>;

/// A button went down and up again over the same item.
#[derive(Debug)]
pub struct Click {
    pub key: Key,
    pub button: Button,
    /// The connector name of the dock's output, as in `Canvas::output`.
    pub output: Option<String>,
    pub seat: WlSeat,
    /// The dock's own.
    pub(crate) surface: WlSurface,
    /// By which the compositor knows the click: that of the release, but for
    /// the right button that of the press.
    pub(crate) serial: u32,
    /// That of the press.
    pub(crate) pressed: u32,
}

impl Click {
    /// The same with the left button on another item.
    pub fn on(&self, key: Key) -> Self {
        Self {
            key,
            button: Button::Left,
            output: self.output.clone(),
            seat: self.seat.clone(),
            surface: self.surface.clone(),
            serial: self.serial,
            pressed: self.pressed,
        }
    }
}

/// The items of one drawing.
#[derive(Debug)]
pub(crate) struct Targets {
    geometry: Geometry,
    keys: Vec<Option<Key>>,
    /// Of the surface.
    size: (u32, u32),
}

impl Targets {
    pub fn new(geometry: &Geometry, keys: &[Option<Key>], size: (u32, u32)) -> Self {
        Self {
            geometry: geometry.clone(),
            keys: keys.to_vec(),
            size,
        }
    }

    /// The items that have a key, and where their icons are on the surface in
    /// this pose, in logical pixels. Only what is on it: the compositor may have
    /// made it smaller than asked for.
    pub fn icons(&self, pose: Pose) -> Vec<(&Key, Area)> {
        let placed = placed(&self.geometry, self.size, Scale::ONE, pose);
        let icons = self.keys.iter().zip(placed.items);
        let within = |from: f32, length: f32, most: u32| {
            let end = ((from + length).round().max(0.0) as u32).min(most);
            let from = from.round().max(0.0) as u32;
            Some((from, end.checked_sub(from).filter(|&length| length > 0)?))
        };
        let icons = icons.filter_map(|(key, (_, rect))| {
            let (x, width) = within(rect.x, rect.width, self.size.0)?;
            let (y, height) = within(rect.y, rect.height, self.size.1)?;
            let area = Area {
                x,
                y,
                width,
                height,
            };
            Some((key.as_ref()?, area))
        });
        icons.collect()
    }

    /// The item at a place of the surface: along the bar with half of the gap
    /// on either side, as for the labels; across it from the edge of the
    /// screen as far as the bar or the icon goes, whichever is larger.
    pub fn at(&self, pose: Pose, (x, y): (f64, f64)) -> Option<&Key> {
        let geometry = &self.geometry;
        let (along, across) = geometry.on_bar(self.size, (x, y));
        let (index, icon) = geometry.icon_under(pose, along)?;
        // While the button is down, places beyond the surface are told too.
        let (width, height) = self.size;
        let within = (0.0..f64::from(width)).contains(&x)
            && (0.0..f64::from(height)).contains(&y)
            && across >= icon.y.min(0.0);
        within.then(|| self.keys.get(index)?.as_ref()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use muelle_core::{frame::DockEdge, layout::Metrics};

    use super::*;
    use crate::{canvas::Item, geometry::Placement};

    /// Three icons of 48 px and a separator before the last. The bar is 66
    /// thick and 8 from the edge.
    fn targets(edge: DockEdge) -> Targets {
        let icon = Item::Icon { running: false };
        let key = |name: &str| Some(Key::from(name));
        let placement = Placement {
            edge,
            items: vec![icon, icon, Item::Separator, icon],
            keys: vec![key("a"), None, None, key("c")],
            metrics: Metrics::DEFAULT,
            max_scale: 77.0 / 48.0,
            edge_gap: 8,
            window_gap: 8,
            hide: None,
        };
        let geometry = Geometry::new(&placement, None, Scale::ONE);
        Targets::new(&geometry, &placement.keys, geometry.size)
    }

    /// The key at a place along the resting bar and across it, where 0 is the
    /// side that faces the screen.
    fn at(targets: &Targets, pose: Pose, along: f64, across: f64) -> Option<&str> {
        let edge = targets.geometry.edge();
        let bar = targets.geometry.bar(targets.size);
        let (x, y) = (f64::from(bar.x), f64::from(bar.y));
        let place = match edge {
            DockEdge::Bottom => (x + along, y + across),
            DockEdge::Left => (x + f64::from(bar.width) - across, y + along),
            DockEdge::Right => (x + across, y + along),
        };
        targets.at(pose, place).map(|key| &**key)
    }

    #[test]
    fn an_icon_is_hit_as_far_as_the_edge_of_the_screen() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let targets = targets(edge);
            let hit = |along, across| at(&targets, Pose::REST, along, across);
            assert_eq!(hit(33.0, 30.0), Some("a"), "{edge:?}");
            assert_eq!(hit(33.0, 1.0), Some("a"), "the padding, {edge:?}");
            // The pixel at the edge: the pointer stops at its left or top.
            let last = if edge == DockEdge::Left { 74.0 } else { 73.0 };
            assert_eq!(hit(33.0, last), Some("a"), "at the edge, {edge:?}");
            assert_eq!(hit(33.0, 75.0), None, "beyond it, {edge:?}");
            assert_eq!(hit(33.0, -2.0), None, "above the bar, {edge:?}");
            assert_eq!(hit(-30.0, 30.0), None, "beside it, {edge:?}");
        }
    }

    #[test]
    fn icons_are_told_where_they_rest_on_the_surface() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let targets = targets(edge);
            let icons = targets.icons(Pose::REST);
            let keys: Vec<&str> = icons.iter().map(|(key, _)| &***key).collect();
            assert_eq!(keys, ["a", "c"], "{edge:?}");
            for (key, icon) in icons {
                assert_eq!((icon.width, icon.height), (48, 48));
                let middle = (f64::from(icon.x + 24), f64::from(icon.y + 24));
                assert_eq!(targets.at(Pose::REST, middle), Some(key), "{edge:?}");
                let corner = (f64::from(icon.x) + 0.5, f64::from(icon.y) + 0.5);
                assert_eq!(targets.at(Pose::REST, corner), Some(key), "{edge:?}");
            }
        }
    }

    /// A window is minimized into the icon that is seen, also under the pointer.
    #[test]
    fn a_magnified_icon_is_told_where_it_is_drawn() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let targets = targets(edge);
            let pose = Pose {
                cursor: 33.0,
                amount: 1.0,
            };
            let drawn = placed(&targets.geometry, targets.size, Scale::ONE, pose).items;
            let (told, rest) = (targets.icons(pose), targets.icons(Pose::REST));
            assert_eq!(told.len(), 2, "{edge:?}");
            for ((key, icon), index) in told.iter().zip([0, 3]) {
                let rect = drawn[index].1;
                let near = |told: u32, drawn: f32| (told as f32 - drawn).abs() <= 0.5;
                assert!(near(icon.x, rect.x), "{key}, {edge:?}: {icon:?}, {rect:?}");
                assert!(near(icon.y, rect.y), "{key}, {edge:?}: {icon:?}, {rect:?}");
                assert!(near(icon.x + icon.width, rect.x + rect.width), "{edge:?}");
                assert!(near(icon.y + icon.height, rect.y + rect.height), "{edge:?}");
            }
            assert_eq!((rest[0].1.width, rest[0].1.height), (48, 48), "{edge:?}");
            assert!(told[0].1.width > 70 && told[0].1.height > 70, "{edge:?}");
        }
    }

    #[test]
    fn icons_beyond_a_surface_that_is_too_small_are_cut_or_left_out() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let whole = targets(edge);
            for size in [(20, 400), (400, 20), (60, 60), (1, 1)] {
                let targets = Targets::new(&whole.geometry, &whole.keys, size);
                for (_, icon) in targets.icons(Pose::REST) {
                    assert!(icon.width > 0 && icon.x + icon.width <= size.0, "{icon:?}");
                    assert!(
                        icon.height > 0 && icon.y + icon.height <= size.1,
                        "{icon:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn what_has_no_key_is_not_hit() {
        let targets = targets(DockEdge::Bottom);
        assert_eq!(at(&targets, Pose::REST, 93.0, 30.0), None);
        let hits = (0..300).filter_map(|along| at(&targets, Pose::REST, along.into(), 30.0));
        let mut hits: Vec<_> = hits.collect();
        hits.dedup();
        assert_eq!(hits, ["a", "c"]);
    }

    #[test]
    fn a_large_icon_is_hit_where_it_is_seen_and_the_air_beside_it_is_not() {
        let targets = targets(DockEdge::Bottom);
        let pose = Pose {
            cursor: 33.0,
            amount: 1.0,
        };
        assert_eq!(at(&targets, pose, 33.0, -15.0), Some("a"));
        assert_eq!(at(&targets, Pose::REST, 33.0, -15.0), None);
        // The last icon is small meanwhile, and nothing is above it.
        let far = (100..400).filter(|&along| at(&targets, pose, along.into(), 30.0) == Some("c"));
        let far: Vec<_> = far.collect();
        assert!(!far.is_empty());
        for along in far {
            assert_eq!(at(&targets, pose, along.into(), -15.0), None);
        }
    }
}
