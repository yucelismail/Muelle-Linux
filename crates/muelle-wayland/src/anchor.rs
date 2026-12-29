//! A second place from which to tell KWin where the icons are. Of all surfaces
//! that name a place for a window KWin takes the one whose corner is nearest to
//! the window's corner (see `icons`). Plasma's own panel begins in the corner of
//! the screen, and the dock in the middle of its edge: windows on the left
//! would minimize into the panel. So a surface that begins at the left end of
//! the screen, near the height of the dock, names the same places.
//!
//! It never gets a buffer: it is not seen, takes no input and costs no memory.

use muelle_core::frame::DockEdge;
use smithay_client_toolkit::shell::{
    WaylandSurface,
    wlr_layer::{Anchor as Edges, KeyboardInteractivity, LayerSurface},
};
use wayland_client::protocol::wl_output::WlOutput;

use crate::canvas::Area;

pub(crate) struct Anchor {
    /// `None` once the compositor closed it. The rest stays, so that no other
    /// one is made for this output.
    layer: Option<LayerSurface>,
    output: WlOutput,
    size: (u32, u32),
    /// The last one that the compositor answered with. It does not repeat it
    /// for a size that changes and at once changes back.
    answered: Option<(u32, u32)>,
    /// From the dock's corner to this one. `None` from a new size until the
    /// compositor has answered and the dock is at rest.
    offset: Option<(i64, i64)>,
}

impl Anchor {
    /// A dock on the left needs none: it is at that end itself.
    pub const fn helps(edge: DockEdge) -> bool {
        matches!(edge, DockEdge::Bottom | DockEdge::Right)
    }

    /// The output has this logical size, and the dock's surface that of `dock`;
    /// `zone` is what it reserves.
    pub fn new(
        layer: LayerSurface,
        output: WlOutput,
        edge: DockEdge,
        output_size: (i32, i32),
        dock: (u32, u32),
        zone: i32,
    ) -> Self {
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
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let mut anchor = Self {
            layer: Some(layer),
            output,
            size: (0, 0),
            answered: None,
            offset: None,
        };
        anchor.fit(edge, output_size, dock, zone);
        anchor
    }

    pub const fn layer(&self) -> Option<&LayerSurface> {
        self.layer.as_ref()
    }

    pub fn is_on(&self, output: &WlOutput) -> bool {
        self.output == *output
    }

    /// Takes the size for this output and dock. The surface stays the same
    /// one: a new one would come after panels that are younger than the dock.
    pub fn fit(&mut self, edge: DockEdge, output_size: (i32, i32), dock: (u32, u32), zone: i32) {
        let size = size(edge, output_size, dock, zone);
        if let Some(layer) = &self.layer
            && size != self.size
        {
            layer.set_size(size.0, size.1);
            layer.commit();
            self.size = size;
            self.offset = None;
        }
    }

    /// Returns whether that is news. Nothing is committed for it: KWin then
    /// has it as still under way, and does not send the same again whenever
    /// another panel changes.
    pub fn configured(&mut self, size: (u32, u32)) -> bool {
        let size = answer(size, self.size);
        if size != self.size {
            // Its corner is not where `follow` had it.
            self.offset = None;
        }
        self.answered.replace(size) != Some(size)
    }

    pub fn closed(&mut self) {
        self.layer = None;
        self.offset = None;
    }

    /// What is on the dock's surface has this size, and it reserves `zone`.
    pub fn follow(&mut self, edge: DockEdge, dock: (u32, u32), zone: i32) {
        if self.answered == Some(self.size) && self.layer.is_some() {
            self.offset = Some(offset(edge, dock, zone, self.size));
        }
    }

    /// The same place on this surface; `None` while that is not known.
    pub fn area(&self, area: Area) -> Option<Area> {
        self.offset.map(|offset| moved(area, offset))
    }
}

/// A length of 0 leaves it to the client.
fn answer(configured: (u32, u32), wanted: (u32, u32)) -> (u32, u32) {
    let pick = |configured, wanted| if configured == 0 { wanted } else { configured };
    (pick(configured.0, wanted.0), pick(configured.1, wanted.1))
}

/// From the left end of the output to the other, or to the dock on the right.
/// At the bottom it lies above what the dock reserves, and begins where the
/// dock's surface does: no place can be named before its corner, and a
/// magnified icon is higher than what is reserved.
fn size(edge: DockEdge, (width, height): (i32, i32), dock: (u32, u32), zone: i32) -> (u32, u32) {
    let whole = |length: i32| length.max(1).cast_unsigned();
    if edge.is_vertical() {
        (whole(width.saturating_sub(zone)), whole(height))
    } else {
        let above = dock.1.saturating_sub(zone.max(0).cast_unsigned());
        (whole(width), above.saturating_add(1))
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

    /// Where KWin puts the corner of a surface on an edge of `output`, of which
    /// `taken` is reserved by those before it.
    fn corner(edge: DockEdge, output: (i64, i64), size: (u32, u32), taken: i64) -> (i64, i64) {
        let (width, height) = (i64::from(size.0), i64::from(size.1));
        if edge.is_vertical() {
            (output.0 - taken - width, (output.1 - height) / 2)
        } else {
            ((output.0 - width) / 2, output.1 - taken - height)
        }
    }

    #[test]
    fn both_surfaces_name_the_same_place() {
        let output = (1920, 1080);
        // Another panel of 44 is before the dock.
        for (edge, dock, zone) in [
            (DockEdge::Bottom, (400, 120), 84),
            (DockEdge::Right, (120, 400), 84),
            (DockEdge::Bottom, (400, 120), 0),
            (DockEdge::Right, (120, 400), 0),
        ] {
            let anchor = size(edge, output, dock, zone);
            let whole = (i64::from(output.0), i64::from(output.1));
            let of_dock = corner(edge, whole, dock, 44);
            // One less for the margin.
            let of_anchor = corner(edge, whole, anchor, 44 + i64::from(zone) - 1);
            let icon = moved(ICON, offset(edge, dock, zone, anchor));
            let on_screen = |corner: (i64, i64), area: Area| {
                (corner.0 + i64::from(area.x), corner.1 + i64::from(area.y))
            };
            assert_eq!(on_screen(of_anchor, icon), on_screen(of_dock, ICON));
            assert_eq!((icon.width, icon.height), (48, 48));
            // As far from the edge as a magnified icon may be.
            let top = Area { x: 0, y: 0, ..ICON };
            let told = moved(top, offset(edge, dock, zone, anchor));
            assert_eq!(on_screen(of_anchor, told), on_screen(of_dock, top));
            assert!((-44..=1).contains(&of_anchor.0), "{of_anchor:?}");
        }
    }

    #[test]
    fn it_begins_at_the_left_end() {
        let output = (1920, 1080);
        assert_eq!(size(DockEdge::Bottom, output, (400, 120), 84), (1920, 37));
        assert_eq!(size(DockEdge::Bottom, output, (400, 80), 84), (1920, 1));
        assert_eq!(size(DockEdge::Right, output, (120, 400), 84), (1836, 1080));
        assert_eq!(size(DockEdge::Right, (50, 0), (120, 400), 84), (1, 1));
    }

    #[test]
    fn an_answer_may_leave_a_length_open() {
        assert_eq!(answer((0, 0), (1920, 1)), (1920, 1));
        assert_eq!(answer((800, 0), (1920, 1)), (800, 1));
    }

    #[test]
    fn no_place_is_before_the_corner() {
        let icon = moved(ICON, (-101, -51));
        assert_eq!((icon.x, icon.y), (0, 0));
    }
}
