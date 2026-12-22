//! How large the dock's surface is and where the bar lies in it, in logical
//! pixels. The numbers are those of the Windows dock.

use muelle_core::{
    frame::DockEdge,
    layout::{ItemKind, Layout, Metrics, Rect, layout},
    magnify::Magnifier,
};

use crate::{
    canvas::{Area, Item},
    scale::Scale,
};

/// Space for the shadow around the bar.
const SHADOW_ROOM: u32 = 44;
/// Kept free at both ends of a bar that is as long as the screen allows.
const END_MARGIN: u32 = 8;
/// How far magnification reaches, in icons to either side of the pointer.
const RANGE_IN_ICONS: f32 = 3.0;
/// Bounce height as a fraction of the icon size.
const BOUNCE_HEIGHT: f32 = 0.5;

/// What the settings say about one dock, in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub edge: DockEdge,
    pub items: Vec<Item>,
    /// Sizes at rest; smaller ones are used where the bar would not fit, but
    /// for `edge_padding`: the dots in it keep their size.
    pub metrics: Metrics,
    /// Scale of the icon under the pointer (1.0 = no magnification).
    pub max_scale: f32,
    /// Space between the bar and the edge.
    pub edge_gap: u32,
    /// Space kept free between the bar and maximized windows.
    pub window_gap: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Geometry {
    edge: DockEdge,
    /// Of the surface: width and height.
    pub size: (u32, u32),
    /// Of the bar, along the edge.
    length: u32,
    /// Of the bar, across the edge.
    thickness: u32,
    edge_gap: u32,
    window_gap: u32,
    /// In the coordinates of `muelle_core::frame`, from the bar's corner.
    slots: Vec<(Item, Rect)>,
}

impl Geometry {
    /// `span` is the length the compositor leaves along the edge, if known.
    pub fn new(placement: &Placement, span: Option<u32>, scale: Scale) -> Self {
        let span = span.unwrap_or(u32::MAX);
        let metrics = fitting(placement, span);
        let bar = laid_out(placement, &metrics);
        let length = whole(bar.width).clamp(1, span.max(1));
        let thickness = whole(bar.height).max(1);
        let side_growth = up(growth(placement, &metrics) / 2.0);
        let rise = up(metrics.icon * (placement.max_scale - 1.0));
        let bounce = up(metrics.icon * BOUNCE_HEIGHT);
        // No room for labels: they are surfaces of their own (plan-linux.md
        // §20, spike h).
        let inward = SHADOW_ROOM.max(rise.saturating_add(bounce));
        let step = scale.step();
        let along = along(length, SHADOW_ROOM.saturating_add(side_growth), span, step);
        let across = placement
            .edge_gap
            .saturating_add(thickness)
            .saturating_add(inward);
        let across = across.checked_next_multiple_of(step).unwrap_or(across);
        Self {
            edge: placement.edge,
            size: oriented(placement.edge, along, across),
            length,
            thickness,
            edge_gap: placement.edge_gap,
            window_gap: placement.window_gap,
            slots: placement
                .items
                .iter()
                .zip(&bar.slots)
                .map(|(&item, slot)| (item, slot.rect))
                .collect(),
        }
    }

    pub const fn edge(&self) -> DockEdge {
        self.edge
    }

    pub fn slots(&self) -> &[(Item, Rect)] {
        &self.slots
    }

    /// The surface reaches the screen edge, so the gap to it is part of what
    /// maximized windows leave free.
    pub fn exclusive_zone(&self) -> i32 {
        let zone = self
            .edge_gap
            .saturating_add(self.thickness)
            .saturating_add(self.window_gap);
        i32::try_from(zone).unwrap_or(i32::MAX)
    }

    /// The bar in a surface of `size`, which the compositor may have chosen
    /// smaller than asked for.
    pub fn bar(&self, size: (u32, u32)) -> Area {
        // Its own inverse.
        let (along, across) = oriented(self.edge, size.0, size.1);
        let length = self.length.min(along);
        let start = (along - length) / 2;
        let gap = self.edge_gap.min(across);
        let thickness = self.thickness.min(across - gap);
        let far = across - gap - thickness;
        match self.edge {
            DockEdge::Bottom => Area {
                x: start,
                y: far,
                width: length,
                height: thickness,
            },
            DockEdge::Left | DockEdge::Right => Area {
                x: if self.edge == DockEdge::Left {
                    gap
                } else {
                    far
                },
                y: start,
                width: thickness,
                height: length,
            },
        }
    }
}

/// Width and height of a box that is `along` the edge and `across` it.
pub(crate) const fn oriented(edge: DockEdge, along: u32, across: u32) -> (u32, u32) {
    if edge.is_vertical() {
        (across, along)
    } else {
        (along, across)
    }
}

fn laid_out(placement: &Placement, metrics: &Metrics) -> Layout {
    let kinds: Vec<ItemKind> = placement
        .items
        .iter()
        .map(|item| match item {
            Item::Icon { .. } => ItemKind::Icon,
            Item::Separator => ItemKind::Separator,
        })
        .collect();
    layout(&kinds, metrics)
}

/// The metrics at which the bar leaves its margin at both ends of `span`. The
/// settings stay as they are. A bar on a side often fills the height, so
/// there it also keeps the room into which magnification spreads it.
fn fitting(placement: &Placement, span: u32) -> Metrics {
    let metrics = placement.metrics;
    let bar = laid_out(placement, &metrics);
    let spread = if placement.edge.is_vertical() {
        growth(placement, &metrics)
    } else {
        0.0
    };
    let wanted = bar.width + spread;
    let available = span.saturating_sub(2 * END_MARGIN).max(1) as f32;
    if wanted > available {
        Metrics {
            edge_padding: metrics.edge_padding,
            ..metrics.scaled(available / wanted)
        }
    } else {
        metrics
    }
}

/// How much longer the bar gets under the pointer.
fn growth(placement: &Placement, metrics: &Metrics) -> f32 {
    Magnifier {
        range: RANGE_IN_ICONS * (metrics.icon + metrics.gap),
        max_scale: placement.max_scale,
    }
    .max_growth()
}

/// The surface's length: the bar and `room` at both ends, as far as the span
/// allows, in whole steps unless that would cut the bar.
fn along(bar: u32, room: u32, span: u32, step: u32) -> u32 {
    let full = bar.saturating_add(room.saturating_mul(2));
    if let Some(stepped) = full.checked_next_multiple_of(step)
        && stepped <= span
    {
        return stepped;
    }
    let most = full.min(span).max(1);
    let stepped = most - most % step;
    if stepped >= bar { stepped } else { most }
}

fn whole(length: f32) -> u32 {
    length.round() as u32
}

/// Rounds up, but not because of the last bits of a computed whole number.
fn up(length: f32) -> u32 {
    (length - 1e-3).ceil().max(0.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(edge: DockEdge, icons: usize) -> Placement {
        Placement {
            edge,
            items: vec![Item::Icon { running: false }; icons],
            metrics: Metrics::DEFAULT,
            max_scale: 77.0 / 48.0,
            edge_gap: 8,
            window_gap: 8,
        }
    }

    fn at(scale: f64) -> Scale {
        let scale = Scale::from_120ths((scale * 120.0).round() as u32);
        assert!(scale.is_some());
        scale.unwrap_or(Scale::ONE)
    }

    #[test]
    fn the_surface_has_room_for_shadow_growth_and_bounce() {
        let geometry = Geometry::new(&placement(DockEdge::Bottom, 12), Some(1920), at(1.0));
        // 726 of bar, 44 of shadow and 55 of growth at each end; 29 of
        // growth and 24 of bounce above it, 8 below.
        assert_eq!(geometry.size, (924, 127));
        assert_eq!(geometry.exclusive_zone(), 82);
        let bar = Area {
            x: 99,
            y: 53,
            width: 726,
            height: 66,
        };
        assert_eq!(geometry.bar(geometry.size), bar);
    }

    #[test]
    fn without_magnification_the_shadow_decides() {
        let still = Placement {
            max_scale: 1.0,
            ..placement(DockEdge::Bottom, 1)
        };
        let geometry = Geometry::new(&still, None, at(1.0));
        assert_eq!(geometry.size, (66 + 88, 8 + 66 + 44));
    }

    #[test]
    fn a_side_dock_is_the_same_box_turned() {
        let left = Geometry::new(&placement(DockEdge::Left, 12), Some(1080), at(1.0));
        assert_eq!(left.size, (127, 924));
        let mut bar = Area {
            x: 8,
            y: 99,
            width: 66,
            height: 726,
        };
        assert_eq!(left.bar(left.size), bar);
        let right = Geometry::new(&placement(DockEdge::Right, 12), Some(1080), at(1.0));
        assert_eq!(right.size, (127, 924));
        bar.x = 53;
        assert_eq!(right.bar(right.size), bar);
        assert_eq!(right.exclusive_zone(), 82);
    }

    #[test]
    fn the_buffer_is_a_whole_number_of_pixels_at_every_usual_scale() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for scale in [1.0, 1.05, 1.1, 1.25, 1.5, 1.75, 2.0, 2.25] {
                let geometry = Geometry::new(&placement(edge, 12), Some(1000), at(scale));
                let step = at(scale).step();
                assert_eq!(geometry.size.0 % step, 0, "{edge:?} at {scale}");
                assert_eq!(geometry.size.1 % step, 0, "{edge:?} at {scale}");
            }
        }
        let geometry = Geometry::new(&placement(DockEdge::Bottom, 12), Some(1920), at(1.25));
        assert_eq!(geometry.size, (924, 128));
        // What is added lies inward: the bar keeps its distance to the edge.
        assert_eq!(geometry.bar(geometry.size).y, 128 - 8 - 66);
    }

    #[test]
    fn a_step_never_cuts_the_bar_or_passes_the_screen() {
        assert_eq!(along(100, 50, 1000, 20), 200);
        assert_eq!(along(101, 50, 1000, 20), 220);
        // Rounding up would pass the span.
        assert_eq!(along(101, 50, 210, 20), 200);
        assert_eq!(along(101, 50, 150, 20), 140);
        // Rounding down would cut the bar.
        assert_eq!(along(150, 50, 159, 20), 159);
        assert_eq!(along(1, 0, 0, 20), 1);
        assert_eq!(along(u32::MAX, 50, u32::MAX, 20), u32::MAX);
    }

    #[test]
    fn icons_shrink_until_the_bar_leaves_its_margins() {
        for icons in [0, 1, 12, 200] {
            for span in [0, 1, 17, 100, 800, 4000] {
                for edge in [DockEdge::Bottom, DockEdge::Left] {
                    let geometry = Geometry::new(&placement(edge, icons), Some(span), at(1.0));
                    let bar = geometry.bar(geometry.size);
                    let (surface, _) = oriented(edge, geometry.size.0, geometry.size.1);
                    let (length, thickness) = oriented(edge, bar.width, bar.height);
                    let case = format!("{icons} icons in {span}, {edge:?}: {geometry:?}");
                    assert!(length >= 1 && thickness >= 1, "{case}");
                    assert!(surface <= span.max(1), "{case}");
                    assert!(length <= span.saturating_sub(16).max(1), "{case}");
                }
            }
        }
    }

    /// The dots below the icons keep their size, and so does their room.
    #[test]
    fn room_for_the_dots_does_not_shrink_with_the_icons() {
        let mut full = placement(DockEdge::Bottom, 40);
        let thickness = |placement: &Placement| {
            let geometry = Geometry::new(placement, Some(1280), at(1.0));
            (geometry.length, geometry.thickness)
        };
        // At 0.5256: 25.2 of icon and 4.7 on each side of it.
        assert_eq!(thickness(&full), (1264, 35));
        full.metrics.edge_padding = 9.0;
        assert_eq!(thickness(&full), (1264, 39));
        full.items.truncate(3);
        assert_eq!(thickness(&full).1, 66);
        full.metrics.padding = 6.0;
        assert_eq!(thickness(&full).1, 63);
    }

    #[test]
    fn a_divider_takes_less_room_than_an_icon() {
        let mut mixed = placement(DockEdge::Bottom, 3);
        mixed.items[1] = Item::Separator;
        let geometry = Geometry::new(&mixed, None, at(1.0));
        assert_eq!(geometry.length, 153);
        let items: Vec<Item> = geometry.slots().iter().map(|slot| slot.0).collect();
        assert_eq!(items, mixed.items);
    }

    #[test]
    fn only_a_side_dock_keeps_room_to_spread() {
        // 726 fit into 760 - 16, but not together with the growth of 109.
        let bottom = Geometry::new(&placement(DockEdge::Bottom, 12), Some(760), at(1.0));
        assert_eq!((bottom.length, bottom.thickness), (726, 66));
        let side = Geometry::new(&placement(DockEdge::Left, 12), Some(760), at(1.0));
        assert_eq!((side.length, side.thickness), (647, 59));
    }

    #[test]
    fn a_smaller_surface_than_asked_for_still_holds_the_bar() {
        let geometry = Geometry::new(&placement(DockEdge::Bottom, 12), None, at(1.0));
        let bar = geometry.bar((500, 50));
        let expected = Area {
            x: 0,
            y: 0,
            width: 500,
            height: 42,
        };
        assert_eq!(bar, expected);
        assert_eq!(geometry.bar((0, 0)).height, 0);
    }

    #[test]
    fn absurd_settings_do_not_overflow() {
        let scale = Scale::from_120ths(150).unwrap_or(Scale::ONE);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let mut absurd = placement(edge, 14);
            absurd.edge_gap = u32::MAX;
            absurd.window_gap = u32::MAX;
            absurd.max_scale = f32::MAX;
            for span in [None, Some(0), Some(1280)] {
                let geometry = Geometry::new(&absurd, span, scale);
                assert_eq!(geometry.exclusive_zone(), i32::MAX);
                assert_eq!(scale.buffer(geometry.size), None);
                geometry.bar(geometry.size);
            }
        }
    }
}
