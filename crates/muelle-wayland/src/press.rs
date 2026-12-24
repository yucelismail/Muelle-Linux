//! What a press of a button is for: the item under the pointer, as the dock
//! was last drawn. A newer list or place that is not on the surface yet does
//! not count.

use std::sync::Arc;

use muelle_core::frame::{DockEdge, Frame};
use wayland_client::protocol::wl_seat::WlSeat;

use crate::{
    geometry::{Geometry, oriented},
    hover::Pose,
};

/// `BTN_LEFT` of `linux/input-event-codes.h`.
pub(crate) const LEFT: u32 = 0x110;

/// Names an item for as long as it is in the dock, wherever it stands.
pub type Key = Arc<str>;

/// The left button went down and up again over the same item.
#[derive(Debug)]
pub struct Click {
    pub key: Key,
    /// The connector name of the dock's output, as in `Canvas::output`.
    pub output: Option<String>,
    pub seat: WlSeat,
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

    /// The item at a place of the surface: along the bar with half of the gap
    /// on either side, as for the labels; across it from the edge of the
    /// screen as far as the bar or the icon goes, whichever is larger.
    pub fn at(&self, pose: Pose, (x, y): (f64, f64)) -> Option<&Key> {
        let geometry = &self.geometry;
        let edge = geometry.edge();
        let bar = geometry.bar(self.size);
        let (_, thickness) = oriented(edge, bar.width, bar.height);
        let frame = Frame::new(edge, (bar.x as f32, bar.y as f32), thickness as f32);
        let (along, across) = frame.to_dock(x as f32, y as f32);
        let (_, far) = oriented(edge, bar.x, bar.y);
        let (_, depth) = oriented(edge, self.size.0, self.size.1);
        // While the button is down, places beyond the screen are told too.
        let outward = match edge {
            DockEdge::Left => far + thickness,
            DockEdge::Bottom | DockEdge::Right => depth.saturating_sub(far),
        };
        let (index, icon) = geometry.icon_under(pose, along)?;
        let inward = icon.y.min(0.0);
        let within = across >= inward && across < outward as f32;
        within.then(|| self.keys.get(index)?.as_ref()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use muelle_core::layout::Metrics;

    use super::*;
    use crate::{canvas::Item, geometry::Placement, scale::Scale};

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
            assert_eq!(hit(33.0, 73.0), Some("a"), "at the edge, {edge:?}");
            assert_eq!(hit(33.0, 75.0), None, "beyond it, {edge:?}");
            assert_eq!(hit(33.0, -2.0), None, "above the bar, {edge:?}");
            assert_eq!(hit(-30.0, 30.0), None, "beside it, {edge:?}");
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
