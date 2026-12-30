//! What whoever draws the dock gets from the surface, all in pixels of the
//! buffer.

use std::time::Instant;

use muelle_core::{
    frame::{DockEdge, Frame},
    layout::Rect,
};

use crate::{
    geometry::{Geometry, oriented},
    hover::Pose,
    scale::Scale,
};

/// What is on the bar at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// With so many dots, one for each open window as far as there is room.
    Icon {
        dots: u8,
    },
    Separator,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// How much larger than an icon, at each end, the frame around it may be. In
/// parts of its side.
pub const AROUND: f32 = 0.1;

/// The bytes of a pixel in memory. Colors are premultiplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelOrder {
    Rgba,
    Bgra,
}

/// A buffer to fill, every pixel of it: it holds what was drawn before.
#[derive(Debug)]
pub struct Canvas<'a> {
    /// The connector name of the output the dock is on, or else of the last
    /// one; `None` while that is not known. With `Options::items_by_output` it
    /// is the one that `Options::placement` was last asked for.
    pub output: Option<&'a str>,
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    pub bar: Area,
    /// In the order of `Placement::items`, at the sizes that fit the screen.
    /// On whole pixels at rest, between them while magnification moves them;
    /// parts may lie outside the buffer.
    pub items: &'a [(Item, Rect)],
    /// Where they are to be drawn while they bounce, and else the same places.
    /// What belongs to the bar, such as a dot, stays with `items`.
    pub raised: &'a [Rect],
    /// The item that is dragged, whose place is empty. The others are not in
    /// their order meanwhile.
    pub absent: Option<usize>,
    /// The item that the dragged one would be put together with. What is drawn
    /// around it may go beyond it by `AROUND` of its side.
    pub onto: Option<usize>,
    /// Before which item one would come that is dragged but not yet in the dock:
    /// a line tells that. The number of all items for the end.
    pub line: Option<usize>,
    /// Side of an icon at rest, and at its largest.
    pub icon_sides: (u32, u32),
    pub edge: DockEdge,
    pub scale: f64,
    pub order: PixelOrder,
    /// Whether the compositor can blur what is behind the bar.
    pub blur: bool,
}

/// Draws a dock. Returns the radius of the bar's corners, in pixels, if what
/// is behind it is to be blurred, which takes `Canvas::blur`.
pub type Draw = Box<dyn FnMut(Canvas<'_>) -> Option<f32>>;

/// Told instead of `Draw` while a dock is hidden, with its `icon_sides` and its
/// `scale`: it comes back with these.
pub type DrawAway = Box<dyn FnMut((u32, u32), f64)>;

/// How high each item of the dock on this output is at this time, from 0 to 1
/// for the top of a bounce. `None` if none of them bounces: then, and only
/// then, no frame follows. Asked after each round of events and for each frame.
pub type Lifts = Box<dyn Fn(Option<&str>, Instant) -> Option<Vec<f32>>>;

/// The places of the items while they bounce by up to `height`.
pub(crate) fn raised(
    edge: DockEdge,
    items: &[(Item, Rect)],
    lifts: &[f32],
    height: f32,
) -> Vec<Rect> {
    let lifts = lifts.iter().copied().chain(std::iter::repeat(0.0));
    let raise = |(&(_, rect), lift): (&(Item, Rect), f32)| {
        let by = lift * height;
        match edge {
            DockEdge::Bottom => Rect {
                y: rect.y - by,
                ..rect
            },
            DockEdge::Left => Rect {
                x: rect.x + by,
                ..rect
            },
            DockEdge::Right => Rect {
                x: rect.x - by,
                ..rect
            },
        }
    };
    items.iter().zip(lifts).map(raise).collect()
}

/// A box of the surface, each side at the nearest pixel.
pub(crate) fn in_pixels(area: Area, scale: Scale) -> Area {
    let (x, y) = (scale.pixels(area.x), scale.pixels(area.y));
    Area {
        x,
        y,
        width: scale.pixels(area.x + area.width) - x,
        height: scale.pixels(area.y + area.height) - y,
    }
}

/// What a dock shows in one frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placed {
    pub bar: Area,
    pub items: Vec<(Item, Rect)>,
}

/// Where everything is on a surface of `size`. At rest it is rounded as on
/// Windows, first the place, then the size. Magnification is added to that,
/// so nothing jumps when it starts or ends, and only the ends of the bar are
/// rounded again. A bar that would be longer than the surface is cut.
pub(crate) fn placed(geometry: &Geometry, size: (u32, u32), scale: Scale, pose: Pose) -> Placed {
    let factor = scale.factor() as f32;
    let edge = geometry.edge();
    let mut bar = in_pixels(geometry.bar(size), scale);
    let (_, thickness) = oriented(edge, bar.width, bar.height);
    let origin = (bar.x as f32, bar.y as f32);
    let frame = Frame::new(edge, origin, thickness as f32);
    let on_surface = |rect: Rect| {
        frame.rect(Rect {
            x: rect.x * factor,
            y: rect.y * factor,
            width: rect.width * factor,
            height: rect.height * factor,
        })
    };
    let at_rest = |rect: Rect| Rect {
        x: rect.x.round(),
        y: rect.y.round(),
        width: rect.width.round().max(1.0),
        height: rect.height.round().max(1.0),
    };
    if pose == Pose::REST {
        let slots = geometry.slots();
        return Placed {
            bar,
            items: slots
                .map(|(item, rect)| (item, at_rest(on_surface(rect))))
                .collect(),
        };
    }
    let magnified = geometry.magnified(pose);
    let grown = |(item, rest): (Item, Rect), &rect: &Rect| {
        let (from, to) = (on_surface(rest), on_surface(rect));
        let rest = at_rest(from);
        let rect = Rect {
            x: rest.x + to.x - from.x,
            y: rest.y + to.y - from.y,
            width: rest.width + to.width - from.width,
            height: rest.height + to.height - from.height,
        };
        (item, rect)
    };
    let slots = geometry.slots().zip(&magnified.rects);
    let items = slots.map(|(slot, rect)| grown(slot, rect)).collect();
    let (before, after) = geometry.stretch(&magnified);
    let (room, _) = oriented(edge, scale.pixels(size.0), scale.pixels(size.1));
    let (start, length) = if edge.is_vertical() {
        (&mut bar.y, &mut bar.height)
    } else {
        (&mut bar.x, &mut bar.width)
    };
    let end = (*start + *length) as f32 + after * factor;
    *start = (*start as f32 - before * factor).round().max(0.0) as u32;
    *length = (end.round() as u32).min(room).saturating_sub(*start);
    Placed { bar, items }
}

#[cfg(test)]
mod tests {
    use muelle_core::layout::Metrics;

    use super::*;
    use crate::Placement;

    fn dock(edge: DockEdge, scale: u32) -> (Area, Vec<(Item, Rect)>) {
        let icon = Item::Icon { dots: 1 };
        let placement = Placement {
            edge,
            items: vec![icon, Item::Separator, icon],
            keys: Vec::new(),
            metrics: Metrics::DEFAULT,
            max_scale: 1.0,
            edge_gap: 8,
            window_gap: 8,
            hide: None,
        };
        let scale = Scale::from_120ths(scale).unwrap_or(Scale::ONE);
        let geometry = Geometry::new(&placement, None, scale);
        let Placed { bar, items } = placed(&geometry, geometry.size, scale, Pose::REST);
        (bar, items)
    }

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x: x as f32,
            y: y as f32,
            width: width as f32,
            height: height as f32,
        }
    }

    #[test]
    fn items_lie_on_the_bar() {
        // 9 + 48 + 12 + 7 + 1 + 7 + 12 + 48 + 9
        let (bar, items) = dock(DockEdge::Bottom, 120);
        assert_eq!(bar, area(44, 44, 153, 66));
        let areas: Vec<_> = items.iter().map(|&(_, area)| area).collect();
        let line = rect(44 + 76, 44 + 14, 1, 38);
        let expected = [rect(53, 53, 48, 48), line, rect(44 + 96, 53, 48, 48)];
        assert_eq!(areas, expected);
        assert_eq!(items[1].0, Item::Separator);
    }

    #[test]
    fn a_side_dock_has_them_from_top_to_bottom() {
        for (edge, left) in [(DockEdge::Left, 8), (DockEdge::Right, 44)] {
            let (bar, items) = dock(edge, 120);
            assert_eq!(bar, area(left, 44, 66, 153), "{edge:?}");
            assert_eq!(items[0].1, rect(left + 9, 53, 48, 48), "{edge:?}");
            assert_eq!(items[1].1, rect(left + 14, 44 + 76, 38, 1), "{edge:?}");
        }
    }

    /// The room for the dots is at the screen's edge, on either side.
    #[test]
    fn a_side_dock_is_mirrored_with_its_edge() {
        for (edge, left) in [(DockEdge::Left, 8 + 9), (DockEdge::Right, 44 + 6)] {
            let placement = Placement {
                edge,
                items: vec![Item::Separator, Item::Icon { dots: 1 }],
                keys: Vec::new(),
                metrics: Metrics {
                    padding: 6.0,
                    edge_padding: 9.0,
                    ..Metrics::DEFAULT
                },
                max_scale: 1.0,
                edge_gap: 8,
                window_gap: 8,
                hide: None,
            };
            let geometry = Geometry::new(&placement, None, Scale::ONE);
            let Placed { bar, items } = placed(&geometry, geometry.size, Scale::ONE, Pose::REST);
            let icon = items[1].1;
            assert_eq!(
                (bar.width, icon.x, icon.width),
                (63, left as f32, 48.0),
                "{edge:?}"
            );
        }
    }

    #[test]
    fn they_grow_with_the_scale() {
        let (bar, items) = dock(DockEdge::Bottom, 240);
        assert_eq!(bar, area(88, 88, 306, 132));
        assert_eq!(items[0].1, rect(106, 106, 96, 96));
        assert_eq!(items[1].1, rect(88 + 152, 88 + 28, 2, 77));
        // 1.25 pixels are still a line.
        assert_eq!(dock(DockEdge::Bottom, 150).1[1].1.width, 1.0);
    }

    fn twelve(edge: DockEdge, span: u32, scale: Scale) -> Geometry {
        let placement = Placement {
            edge,
            items: vec![Item::Icon { dots: 0 }; 12],
            keys: Vec::new(),
            metrics: Metrics::DEFAULT,
            max_scale: 77.0 / 48.0,
            edge_gap: 8,
            window_gap: 8,
            hide: None,
        };
        Geometry::new(&placement, Some(span), scale)
    }

    /// Magnification changes nothing by more than it moves, so the first and
    /// the last of its frames do not jump.
    #[test]
    fn magnification_starts_from_the_dock_at_rest() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for scale in [120, 150, 175, 240] {
                let scale = Scale::from_120ths(scale).unwrap_or(Scale::ONE);
                let geometry = twelve(edge, 1920, scale);
                let at = |amount| {
                    let pose = Pose {
                        cursor: 200.0,
                        amount,
                    };
                    placed(&geometry, geometry.size, scale, pose)
                };
                let rest = placed(&geometry, geometry.size, scale, Pose::REST);
                let first = at(0.0005);
                assert_eq!(first.bar, rest.bar);
                for ((_, a), (_, b)) in rest.items.iter().zip(&first.items) {
                    let most = [a.x - b.x, a.y - b.y, a.width - b.width];
                    assert!(
                        most.iter().all(|by| by.abs() < 0.2),
                        "{edge:?}: {a:?} {b:?}"
                    );
                }
                // Icons grow from their base, which stays on whole pixels.
                for (_, rect) in at(1.0).items {
                    let base = match edge {
                        DockEdge::Bottom => rect.y + rect.height,
                        DockEdge::Left => rect.x,
                        DockEdge::Right => rect.x + rect.width,
                    };
                    assert!((base - base.round()).abs() < 1e-3, "{edge:?}: {rect:?}");
                }
            }
        }
    }

    /// Also the largest one, at the top of its bounce.
    #[test]
    fn a_bouncing_icon_stays_on_the_surface() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for (scale, max_scale) in [(120, 1.0), (150, 1.2), (180, 77.0 / 48.0), (240, 2.0)] {
                let scale = Scale::from_120ths(scale).unwrap_or(Scale::ONE);
                let placement = Placement {
                    edge,
                    items: vec![Item::Icon { dots: 0 }; 3],
                    keys: Vec::new(),
                    metrics: Metrics::DEFAULT,
                    max_scale,
                    edge_gap: 8,
                    window_gap: 8,
                    hide: None,
                };
                let geometry = Geometry::new(&placement, None, scale);
                let pose = Pose {
                    cursor: geometry.reach().length / 2.0,
                    amount: 1.0,
                };
                let items = placed(&geometry, geometry.size, scale, pose).items;
                let factor = scale.factor() as f32;
                let height = geometry.bounce() * factor;
                let up = raised(edge, &items, &[0.0, 1.0], height);
                assert_eq!([up[0], up[2]], [items[0].1, items[2].1]);
                let (from, to) = (items[1].1, up[1]);
                let (width, whole) = (scale.pixels(geometry.size.0), scale.pixels(geometry.size.1));
                assert!(to.x >= 0.0 && to.y >= 0.0, "{edge:?}: {to:?}");
                assert!(to.x + to.width <= width as f32 && to.y + to.height <= whole as f32);
                let by = (to.x - from.x, from.y - to.y);
                let expected = match edge {
                    DockEdge::Bottom => (0.0, height),
                    DockEdge::Left => (height, 0.0),
                    DockEdge::Right => (-height, 0.0),
                };
                assert!((by.0 - expected.0).abs() < 1e-3 && (by.1 - expected.1).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn the_bar_grows_at_both_ends_and_is_cut_at_the_surface() {
        let pose = Pose {
            cursor: 363.0,
            amount: 1.0,
        };
        let bar = |span| {
            let geometry = twelve(DockEdge::Bottom, span, Scale::ONE);
            let bar = placed(&geometry, geometry.size, Scale::ONE, pose).bar;
            (geometry.size.0, bar.x, bar.width)
        };
        // 108.75 longer than 726.
        assert_eq!(bar(1920), (924, 45, 834));
        assert_eq!(bar(760), (760, 0, 760));
    }
}
