//! How large the dock's surface is and where the bar lies in it, in logical
//! pixels. The numbers are those of the Windows dock.

use muelle_core::{
    frame::{DockEdge, Frame},
    layout::{ItemKind, Layout, Metrics, Rect, layout},
    magnify::{Magnified, Magnifier, magnify},
};

use crate::{
    canvas::{Area, Item},
    hover::{ENTER_HALO, LEAVE_HALO, Pose, Reach},
    press::Key,
    scale::Scale,
    windows::Spot,
};

/// Space for the shadow around the bar.
pub(crate) const SHADOW_ROOM: u32 = 44;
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
    /// For each item what `Click` calls it; `None` if a click is not for it.
    pub keys: Vec<Option<Key>>,
    /// Sizes at rest; smaller ones are used where the bar would not fit, but
    /// for `edge_padding`: the dots in it keep their size.
    pub metrics: Metrics,
    /// Scale of the icon under the pointer (1.0 = no magnification).
    pub max_scale: f32,
    /// Space between the bar and the edge.
    pub edge_gap: u32,
    /// Space kept free between the bar and maximized windows.
    pub window_gap: u32,
    /// The dock hides by itself. It then keeps nothing free.
    pub hide: Option<Hiding>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hiding {
    /// Of the slide (`Spring::omega`).
    pub speed: f32,
    /// Only while a window is where the dock is.
    pub smart: bool,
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
    /// Whether windows keep clear of it.
    reserves: bool,
    items: Vec<Item>,
    /// The bar at rest, in the coordinates of `muelle_core::frame`.
    layout: Layout,
    magnifier: Magnifier,
    metrics: Metrics,
    /// Side of an icon at rest.
    icon: f32,
    /// Between two of them.
    gap: f32,
}

impl Geometry {
    /// `span` is the length the compositor leaves along the edge, if known.
    pub fn new(placement: &Placement, span: Option<u32>, scale: Scale) -> Self {
        let span = span.unwrap_or(u32::MAX);
        let metrics = fitting(placement, span);
        let bar = laid_out(placement, &metrics);
        let length = whole(bar.width).clamp(1, span.max(1));
        let thickness = whole(bar.height).max(1);
        let magnifier = magnifier(placement, &metrics);
        let side_growth = up(magnifier.max_growth() / 2.0);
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
            reserves: placement.hide.is_none(),
            items: placement.items.clone(),
            layout: bar,
            magnifier,
            metrics,
            icon: metrics.icon,
            gap: metrics.gap,
        }
    }

    pub const fn edge(&self) -> DockEdge {
        self.edge
    }

    /// The items and where they are on the bar at rest.
    pub fn slots(&self) -> impl Iterator<Item = (Item, Rect)> {
        let slots = self.items.iter().zip(&self.layout.slots);
        slots.map(|(&item, slot)| (item, slot.rect))
    }

    /// Where each item begins along the bar at rest if they stand in this order,
    /// which has each of them once.
    pub fn places_in(&self, order: &[usize]) -> Vec<f32> {
        let kind = |&index: &usize| self.layout.slots.get(index).map(|slot| slot.kind);
        let kinds: Vec<_> = order.iter().filter_map(kind).collect();
        let mut places = vec![0.0; self.layout.slots.len()];
        for (&index, slot) in order.iter().zip(layout(&kinds, &self.metrics).slots) {
            if let Some(place) = places.get_mut(index) {
                *place = slot.rect.x;
            }
        }
        places
    }

    /// The same with the items at these places. Their order stays.
    pub fn at_places(&self, places: &[f32]) -> Self {
        let mut moved = self.clone();
        for (slot, &place) in moved.layout.slots.iter_mut().zip(places) {
            slot.rect.x = place;
        }
        moved
    }

    /// Whether the other has the same items at the same places. Which of them
    /// run does not matter.
    pub fn is_like(&self, other: &Self) -> bool {
        (self.edge, self.size, &self.layout) == (other.edge, other.size, &other.layout)
    }

    /// Whether anything grows under the pointer.
    pub fn magnifies(&self) -> bool {
        self.magnifier.max_scale > 1.0 && !self.items.is_empty()
    }

    pub fn magnified(&self, pose: Pose) -> Magnified {
        magnify(&self.layout, pose.cursor, pose.amount, &self.magnifier)
    }

    /// The item whose icon is under a pointer at this place along the bar.
    pub fn icon_at(&self, pose: Pose, along: f32) -> Option<usize> {
        self.icon_under(pose, along).map(|(index, _)| index)
    }

    /// The same, and where that icon is on the bar.
    pub fn icon_under(&self, pose: Pose, along: f32) -> Option<(usize, Rect)> {
        let magnified = self.magnified(pose);
        let index = magnified.icon_at(&self.layout, along, self.gap)?;
        Some((index, *magnified.rects.get(index)?))
    }

    /// A place of a surface of `size` along the bar and across it.
    pub fn on_bar(&self, size: (u32, u32), (x, y): (f64, f64)) -> (f32, f32) {
        let bar = self.bar(size);
        let (_, thickness) = oriented(self.edge, bar.width, bar.height);
        let origin = (bar.x as f32, bar.y as f32);
        Frame::new(self.edge, origin, thickness as f32).to_dock(x as f32, y as f32)
    }

    /// How far such a place is from the bar at its largest. Towards the edge of
    /// the screen nothing is beyond it.
    pub fn beyond(&self, (along, across): (f32, f32)) -> f32 {
        let Reach { length, side, rise } = self.reach();
        let aside = (-side - along).max(along - length - side).max(0.0);
        aside.hypot((-rise - across).max(0.0))
    }

    /// How much longer the bar is at each end than at rest.
    pub fn stretch(&self, magnified: &Magnified) -> (f32, f32) {
        (-magnified.left, magnified.right - self.layout.width)
    }

    /// Of an icon: its side at rest and at its largest.
    pub fn icon_sides(&self) -> (f32, f32) {
        (self.icon, self.icon * self.magnifier.max_scale.max(1.0))
    }

    /// Between two icons at rest.
    pub const fn gap(&self) -> f32 {
        self.gap
    }

    /// How high an icon bounces.
    pub fn bounce(&self) -> f32 {
        self.icon * BOUNCE_HEIGHT
    }

    /// Where the middle of the screen's edge is along the bar. Compositors
    /// put the middle of the surface there, and round half a pixel up.
    pub fn middle(&self) -> f32 {
        let bar = self.bar(self.size);
        let (start, _) = oriented(self.edge, bar.x, bar.y);
        let (along, _) = oriented(self.edge, self.size.0, self.size.1);
        (along / 2).saturating_sub(start) as f32
    }

    /// Of the bar at rest.
    pub const fn thickness(&self) -> f32 {
        self.thickness as f32
    }

    pub fn reach(&self) -> Reach {
        let (rest, largest) = self.icon_sides();
        Reach {
            length: self.length as f32,
            side: self.magnifier.max_growth() / 2.0,
            rise: largest - rest,
        }
    }

    /// Where the dock takes the pointer in a surface of `size`; everywhere
    /// else it goes to what is below. Always as far as the screen's edge:
    /// the pointer may be thrown there.
    pub fn input_area(&self, size: (u32, u32), hovering: bool) -> Area {
        let Reach { side, rise, .. } = self.reach();
        let (ends, inward) = if hovering {
            (up(side + LEAVE_HALO), up(rise + LEAVE_HALO))
        } else {
            (up(ENTER_HALO), up(ENTER_HALO))
        };
        let bar = self.bar(size);
        let (start, far) = oriented(self.edge, bar.x, bar.y);
        let (length, thickness) = oriented(self.edge, bar.width, bar.height);
        let (along, across) = oriented(self.edge, size.0, size.1);
        let from = start.saturating_sub(ends);
        let to = start.saturating_add(length).saturating_add(ends).min(along);
        let (top, bottom) = match self.edge {
            DockEdge::Left => {
                let end = far.saturating_add(thickness).saturating_add(inward);
                (0, end.min(across))
            }
            DockEdge::Bottom | DockEdge::Right => (far.saturating_sub(inward), across),
        };
        let (x, y) = oriented(self.edge, from, top);
        let (width, height) = oriented(self.edge, to - from, bottom - top);
        Area {
            x,
            y,
            width,
            height,
        }
    }

    /// The surface reaches the screen edge, so the gap to it is part of what
    /// maximized windows leave free.
    pub fn exclusive_zone(&self) -> i32 {
        if !self.reserves {
            return 0;
        }
        let zone = self
            .edge_gap
            .saturating_add(self.thickness)
            .saturating_add(self.window_gap);
        i32::try_from(zone).unwrap_or(i32::MAX)
    }

    /// How far the dock slides until nothing of it is seen, its shadow
    /// included.
    pub const fn slide_distance(&self) -> u32 {
        self.edge_gap
            .saturating_add(self.thickness)
            .saturating_add(SHADOW_ROOM)
    }

    /// Where the hidden dock takes the pointer: as long as the bar and `depth`
    /// deep, at the edge.
    pub fn edge_strip(&self, size: (u32, u32), depth: u32) -> Area {
        let bar = self.bar(size);
        let (start, _) = oriented(self.edge, bar.x, bar.y);
        let (length, _) = oriented(self.edge, bar.width, bar.height);
        let (_, across) = oriented(self.edge, size.0, size.1);
        let depth = depth.min(across);
        let from = match self.edge {
            DockEdge::Left => 0,
            DockEdge::Bottom | DockEdge::Right => across - depth,
        };
        let (x, y) = oriented(self.edge, start, from);
        let (width, height) = oriented(self.edge, length, depth);
        Area {
            x,
            y,
            width,
            height,
        }
    }

    /// Where the bar at rest is on an output that lies at `output`: at its edge
    /// and in the middle of that. Of the surface nobody tells the place, and
    /// panels move it by up to `taken` along and across the edge: all of that
    /// counts as the bar.
    pub fn spot(&self, output: Spot, taken: (u32, u32)) -> Spot {
        let whole = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        let vertical = self.edge.is_vertical();
        let (from, span) = if vertical {
            (output.y, output.height)
        } else {
            (output.x, output.width)
        };
        let along = whole(self.length.saturating_add(taken.0)).min(span);
        let start = from.saturating_add((span - along) / 2);
        let (gap, thick) = (whole(self.edge_gap), whole(self.thickness));
        let across = thick.saturating_add(whole(taken.1));
        let far = |from: i32, length: i32| {
            let end = from.saturating_add(length);
            end.saturating_sub(gap).saturating_sub(across)
        };
        let (x, y, width, height) = match self.edge {
            DockEdge::Bottom => (start, far(output.y, output.height), along, across),
            DockEdge::Left => (output.x.saturating_add(gap), start, across, along),
            DockEdge::Right => (far(output.x, output.width), start, across, along),
        };
        Spot {
            x,
            y,
            width,
            height,
        }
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
        magnifier(placement, &metrics).max_growth()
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

const fn magnifier(placement: &Placement, metrics: &Metrics) -> Magnifier {
    Magnifier {
        range: RANGE_IN_ICONS * (metrics.icon + metrics.gap),
        max_scale: placement.max_scale,
    }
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
            keys: Vec::new(),
            metrics: Metrics::DEFAULT,
            max_scale: 77.0 / 48.0,
            edge_gap: 8,
            window_gap: 8,
            hide: None,
        }
    }

    fn at(scale: f64) -> Scale {
        let scale = Scale::from_120ths((scale * 120.0).round() as u32);
        assert!(scale.is_some());
        scale.unwrap_or(Scale::ONE)
    }

    #[test]
    fn the_bar_is_in_the_middle_of_its_edge() {
        let output = Spot {
            x: 1280,
            y: 100,
            width: 1280,
            height: 720,
        };
        let spot = |edge, taken| {
            let geometry = Geometry::new(&placement(edge, 3), None, Scale::ONE);
            let at = geometry.spot(output, taken);
            (at.x, at.y, at.width, at.height)
        };
        assert_eq!(spot(DockEdge::Bottom, (0, 0)), (1827, 746, 186, 66));
        assert_eq!(spot(DockEdge::Left, (0, 0)), (1288, 367, 66, 186));
        assert_eq!(spot(DockEdge::Right, (0, 0)), (2486, 367, 66, 186));
        // Above a panel of 62, or below one at the top.
        assert_eq!(spot(DockEdge::Bottom, (0, 62)), (1827, 684, 186, 128));
        assert_eq!(spot(DockEdge::Left, (62, 0)), (1288, 336, 66, 248));
    }

    #[test]
    fn a_dock_that_hides_keeps_nothing_free_and_leaves_a_strip() {
        for (edge, strip) in [
            (DockEdge::Bottom, (186, 2)),
            (DockEdge::Left, (2, 186)),
            (DockEdge::Right, (2, 186)),
        ] {
            let stays = Geometry::new(&placement(edge, 3), None, Scale::ONE);
            let hides = Placement {
                hide: Some(Hiding {
                    speed: 36.0,
                    smart: false,
                }),
                ..placement(edge, 3)
            };
            let hides = Geometry::new(&hides, None, Scale::ONE);
            assert_eq!((stays.exclusive_zone(), hides.exclusive_zone()), (82, 0));
            assert_eq!(stays.size, hides.size);
            // The bar, its gap and its shadow.
            assert_eq!(hides.slide_distance(), 8 + 66 + 44);
            let area = hides.edge_strip(hides.size, 2);
            let bar = hides.bar(hides.size);
            let (start, _) = oriented(edge, bar.x, bar.y);
            assert_eq!(oriented(edge, area.x, area.y).0, start);
            assert_eq!((area.width, area.height), strip);
            let ends = (area.x + area.width, area.y + area.height);
            match edge {
                DockEdge::Left => assert_eq!(area.x, 0),
                DockEdge::Right => assert_eq!(ends.0, hides.size.0),
                DockEdge::Bottom => assert_eq!(ends.1, hides.size.1),
            }
        }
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
        let items: Vec<Item> = geometry.slots().map(|slot| slot.0).collect();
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
    fn the_pointer_is_taken_as_far_as_the_edge_of_the_screen() {
        let geometry = |edge| Geometry::new(&placement(edge, 12), Some(1920), at(1.0));
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        // The bar is 726x66 at 99,53 of 924x127.
        let bottom = geometry(DockEdge::Bottom);
        let rest = area(94, 48, 736, 79);
        assert_eq!(bottom.input_area(bottom.size, false), rest);
        // 55 of growth and 15 at the ends; 29 of growth and 15 above.
        let hovering = area(29, 9, 866, 118);
        assert_eq!(bottom.input_area(bottom.size, true), hovering);
        let left = geometry(DockEdge::Left);
        assert_eq!(left.input_area(left.size, false), area(0, 94, 79, 736));
        let right = geometry(DockEdge::Right);
        assert_eq!(right.input_area(right.size, false), area(48, 94, 79, 736));
        // As much of it as there is.
        assert_eq!(bottom.input_area((500, 50), true), area(0, 0, 500, 50));
        assert_eq!(bottom.input_area((0, 0), true), area(0, 0, 0, 0));
    }

    /// Only a dock at the bottom may be longer than its surface, since it
    /// keeps no room to spread.
    #[test]
    fn what_grows_stays_on_the_surface() {
        let docks = [(12, 1920), (40, 1920), (1, 1920), (12, 760), (12, 300)];
        for edge in [DockEdge::Bottom, DockEdge::Left] {
            for (icons, span) in docks {
                let geometry = Geometry::new(&placement(edge, icons), Some(span), at(1.0));
                let (along, across) = oriented(edge, geometry.size.0, geometry.size.1);
                let bar = geometry.bar(geometry.size);
                let (start, _) = oriented(edge, bar.x, bar.y);
                let room = start as f32 + 0.5;
                for step in 0..=20 {
                    let pose = Pose {
                        cursor: geometry.length as f32 * step as f32 / 20.0,
                        amount: 1.0,
                    };
                    let case = format!("{icons} icons in {span}, {edge:?}, {pose:?}");
                    let magnified = geometry.magnified(pose);
                    let (before, after) = geometry.stretch(&magnified);
                    let fits = before <= room && after <= room;
                    let full = edge == DockEdge::Bottom && along == span;
                    assert!(fits || full, "{case}: {before} {after} in {room}");
                    for rect in &magnified.rects {
                        // Above the bar there is always room.
                        let above = across - geometry.edge_gap - geometry.thickness;
                        assert!(-rect.y <= above as f32, "{case}: {rect:?}");
                        assert!(rect.x >= magnified.left, "{case}: {rect:?}");
                        assert!(rect.x + rect.width <= magnified.right, "{case}: {rect:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_moves_at_rest_or_without_magnification() {
        let mut still = placement(DockEdge::Bottom, 12);
        let geometry = Geometry::new(&still, None, at(1.0));
        assert!(geometry.magnifies());
        let rest = geometry.magnified(Pose::REST);
        assert_eq!(geometry.stretch(&rest), (0.0, 0.0));
        let slots: Vec<Rect> = geometry.slots().map(|slot| slot.1).collect();
        assert_eq!(rest.rects, slots);
        still.max_scale = 1.0;
        assert!(!Geometry::new(&still, None, at(1.0)).magnifies());
        still.max_scale = 1.6;
        still.items.clear();
        assert!(!Geometry::new(&still, None, at(1.0)).magnifies());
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
                geometry.input_area(geometry.size, true);
            }
        }
    }
}
