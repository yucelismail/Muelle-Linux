//! What whoever draws the dock gets from the surface, all in pixels of the
//! buffer.

use muelle_core::{
    frame::{DockEdge, Frame},
    layout::Rect,
};

use crate::{geometry::Geometry, scale::Scale};

/// What is on the bar at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Icon { running: bool },
    Separator,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The bytes of a pixel in memory. Colors are premultiplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelOrder {
    Rgba,
    Bgra,
}

/// A buffer to fill, every pixel of it: it holds what was drawn before.
#[derive(Debug)]
pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    pub bar: Area,
    /// In the order of `Placement::items`, at the sizes that fit the screen.
    pub items: &'a [(Item, Area)],
    pub edge: DockEdge,
    pub scale: f64,
    pub order: PixelOrder,
    /// Whether the compositor can blur what is behind the bar.
    pub blur: bool,
}

/// Draws a dock. Returns the radius of the bar's corners, in pixels, if what
/// is behind it is to be blurred, which takes `Canvas::blur`.
pub type Draw = Box<dyn FnMut(Canvas<'_>) -> Option<f32>>;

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

/// Where the items are on a bar at this place, rounded as on Windows: first
/// the place, then the size.
pub(crate) fn items(geometry: &Geometry, bar: Area, scale: Scale) -> Vec<(Item, Area)> {
    let factor = scale.factor() as f32;
    let thickness = if geometry.edge().is_vertical() {
        bar.width
    } else {
        bar.height
    };
    let origin = (bar.x as f32, bar.y as f32);
    let frame = Frame::new(geometry.edge(), origin, thickness as f32);
    let place = |rect: Rect| {
        let rect = frame.rect(Rect {
            x: rect.x * factor,
            y: rect.y * factor,
            width: rect.width * factor,
            height: rect.height * factor,
        });
        Area {
            x: rect.x.round() as u32,
            y: rect.y.round() as u32,
            width: rect.width.round().max(1.0) as u32,
            height: rect.height.round().max(1.0) as u32,
        }
    };
    let slots = geometry.slots().iter();
    slots.map(|&(item, rect)| (item, place(rect))).collect()
}

#[cfg(test)]
mod tests {
    use muelle_core::layout::Metrics;

    use super::*;
    use crate::Placement;

    fn placed(edge: DockEdge, scale: u32) -> (Area, Vec<(Item, Area)>) {
        let icon = Item::Icon { running: true };
        let placement = Placement {
            edge,
            items: vec![icon, Item::Separator, icon],
            metrics: Metrics::DEFAULT,
            max_scale: 1.0,
            edge_gap: 8,
            window_gap: 8,
        };
        let scale = Scale::from_120ths(scale).unwrap_or(Scale::ONE);
        let geometry = Geometry::new(&placement, None, scale);
        let bar = in_pixels(geometry.bar(geometry.size), scale);
        let items = items(&geometry, bar, scale);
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

    #[test]
    fn items_lie_on_the_bar() {
        // 9 + 48 + 12 + 7 + 1 + 7 + 12 + 48 + 9
        let (bar, items) = placed(DockEdge::Bottom, 120);
        assert_eq!(bar, area(44, 44, 153, 66));
        let areas: Vec<_> = items.iter().map(|&(_, area)| area).collect();
        let line = area(44 + 76, 44 + 14, 1, 38);
        let expected = [area(53, 53, 48, 48), line, area(44 + 96, 53, 48, 48)];
        assert_eq!(areas, expected);
        assert_eq!(items[1].0, Item::Separator);
    }

    #[test]
    fn a_side_dock_has_them_from_top_to_bottom() {
        for (edge, left) in [(DockEdge::Left, 8), (DockEdge::Right, 44)] {
            let (bar, items) = placed(edge, 120);
            assert_eq!(bar, area(left, 44, 66, 153), "{edge:?}");
            assert_eq!(items[0].1, area(left + 9, 53, 48, 48), "{edge:?}");
            assert_eq!(items[1].1, area(left + 14, 44 + 76, 38, 1), "{edge:?}");
        }
    }

    /// The room for the dots is at the screen's edge, on either side.
    #[test]
    fn a_side_dock_is_mirrored_with_its_edge() {
        for (edge, left) in [(DockEdge::Left, 8 + 9), (DockEdge::Right, 44 + 6)] {
            let placement = Placement {
                edge,
                items: vec![Item::Separator, Item::Icon { running: true }],
                metrics: Metrics {
                    padding: 6.0,
                    edge_padding: 9.0,
                    ..Metrics::DEFAULT
                },
                max_scale: 1.0,
                edge_gap: 8,
                window_gap: 8,
            };
            let geometry = Geometry::new(&placement, None, Scale::ONE);
            let bar = in_pixels(geometry.bar(geometry.size), Scale::ONE);
            let icon = items(&geometry, bar, Scale::ONE)[1].1;
            assert_eq!((bar.width, icon.x, icon.width), (63, left, 48), "{edge:?}");
        }
    }

    #[test]
    fn they_grow_with_the_scale() {
        let (bar, items) = placed(DockEdge::Bottom, 240);
        assert_eq!(bar, area(88, 88, 306, 132));
        assert_eq!(items[0].1, area(106, 106, 96, 96));
        assert_eq!(items[1].1, area(88 + 152, 88 + 28, 2, 77));
        // 1.25 pixels are still a line.
        assert_eq!(placed(DockEdge::Bottom, 150).1[1].1.width, 1);
    }
}
