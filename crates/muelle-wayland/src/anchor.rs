//! A second place from which to tell KWin where the icons are. Of all surfaces
//! that name a place for a window KWin takes the one whose corner is nearest to
//! the window's corner (see `icons`). Plasma's own panel begins in the corner of
//! the screen, and the dock in the middle of its edge: windows on the left
//! would minimize into the panel. So a surface that begins at the left end of
//! the screen, as high as the dock, names the same places.
//!
//! It never gets a buffer: it is not seen, takes no input and costs no memory.

use muelle_core::frame::DockEdge;
use smithay_client_toolkit::shell::{
    WaylandSurface,
    wlr_layer::{Anchor as Edges, KeyboardInteractivity, LayerSurface},
};
use wayland_client::protocol::wl_output::WlOutput;

use crate::canvas::Area;

/// An output with its logical size.
type Sized = (WlOutput, (i32, i32));

pub(crate) struct Anchor {
    pub layer: LayerSurface,
    /// For which output and size it was made.
    on: Sized,
    size: (u32, u32),
    /// Not before the compositor has answered, nor after it closed it.
    placed: bool,
    /// From the dock's corner to this one, once the dock was at rest.
    offset: Option<(i64, i64)>,
}

impl Anchor {
    /// A dock on the left needs none: it is at that end itself.
    pub const fn helps(edge: DockEdge) -> bool {
        !matches!(edge, DockEdge::Left)
    }

    /// `zone` is what the dock reserves.
    pub fn new(layer: LayerSurface, on: Sized, edge: DockEdge, zone: i32) -> Self {
        let size = size(edge, on.1, zone);
        // On the same side as the dock and in its middle, KWin places it right
        // after the dock and against it, whatever other panels there are: for
        // that it has to reserve something. The margin takes that back.
        layer.set_exclusive_zone(1);
        if edge.is_vertical() {
            layer.set_anchor(Edges::RIGHT);
            layer.set_margin(0, -1, 0, 0);
        } else {
            layer.set_anchor(Edges::BOTTOM);
            layer.set_margin(0, 0, -1, 0);
        }
        layer.set_size(size.0, size.1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Self {
            layer,
            on,
            size,
            placed: false,
            offset: None,
        }
    }

    pub fn is_on(&self, on: &Sized) -> bool {
        self.on == *on
    }

    pub fn configured(&mut self) {
        self.placed = true;
        // Only now does its place count.
        self.layer.commit();
    }

    /// It stays, so that no other one is made for this output.
    pub const fn closed(&mut self) {
        self.placed = false;
        self.offset = None;
    }

    /// The dock is at rest, with this size and exclusive zone.
    pub fn follow(&mut self, edge: DockEdge, dock: (u32, u32), zone: i32) {
        let offset = offset(edge, dock, zone, self.size);
        self.offset = self.placed.then_some(offset);
    }

    /// The same place on this surface.
    pub fn area(&self, area: Area) -> Option<Area> {
        self.offset.map(|offset| moved(area, offset))
    }
}

/// From the left end of the output to the other, or to the dock on the right.
/// At the bottom it is no higher than the dock.
fn size(edge: DockEdge, (width, height): (i32, i32), zone: i32) -> (u32, u32) {
    let whole = |length: i32| length.max(1).cast_unsigned();
    if edge.is_vertical() {
        (whole(width.saturating_sub(zone)), whole(height))
    } else {
        (whole(width), 1)
    }
}

/// Along the edge the dock is in the middle of the anchor. Across, its
/// far side is one pixel inside what the dock reserves.
fn offset(edge: DockEdge, dock: (u32, u32), zone: i32, anchor: (u32, u32)) -> (i64, i64) {
    let middle = |anchor: u32, dock: u32| (i64::from(anchor) - i64::from(dock)) / 2;
    let across = |anchor: u32, dock: u32| i64::from(zone) - 1 + i64::from(anchor) - i64::from(dock);
    if edge.is_vertical() {
        (across(anchor.0, dock.0), middle(anchor.1, dock.1))
    } else {
        (middle(anchor.0, dock.0), across(anchor.1, dock.1))
    }
}

/// The protocol knows no place before the corner.
fn moved(area: Area, (x, y): (i64, i64)) -> Area {
    let add =
        |at: u32, offset: i64| u32::try_from((i64::from(at) + offset).max(0)).unwrap_or(u32::MAX);
    Area {
        x: add(area.x, x),
        y: add(area.y, y),
        ..area
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: Area = Area {
        x: 100,
        y: 50,
        width: 48,
        height: 48,
    };

    #[test]
    fn an_icon_at_the_bottom_is_as_far_from_the_edge_as_on_the_dock() {
        // Of the dock's 120 it reserves 84. The icon begins 70 from the edge,
        // the anchor 84.
        let offset = offset(DockEdge::Bottom, (400, 120), 84, (1920, 1));
        assert_eq!(offset, (760, -36));
        let icon = moved(ICON, offset);
        assert_eq!((icon.x, icon.y), (860, 14));
        assert_eq!((icon.width, icon.height), (48, 48));
    }

    #[test]
    fn an_icon_on_the_right_is_as_far_from_the_edge_as_on_the_dock() {
        // The anchor ends 83 from the edge, one into what the dock reserves.
        let offset = offset(DockEdge::Right, (120, 400), 84, (1920, 1000));
        assert_eq!(offset, (1883, 300));
        assert_eq!((moved(ICON, offset).x, moved(ICON, offset).y), (1983, 350));
    }

    #[test]
    fn it_begins_at_the_left_end() {
        let output = (1920, 1080);
        assert_eq!(size(DockEdge::Bottom, output, 84), (1920, 1));
        assert_eq!(size(DockEdge::Right, output, 84), (1836, 1080));
        assert_eq!(size(DockEdge::Right, (50, 0), 84), (1, 1));
    }

    #[test]
    fn no_place_is_before_the_corner() {
        let icon = moved(ICON, (-101, -51));
        assert_eq!((icon.x, icon.y), (0, 0));
    }
}
