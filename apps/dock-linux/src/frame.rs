//! The frame around an app or a group that a dragged app would join: `place_merge`
//! of `apps/dock/src/scene.rs`. And the line where one would come that is not
//! in the dock yet.

use muelle_core::{frame::DockEdge, layout::Rect};
use muelle_wayland::AROUND;

use crate::{
    badge::blend,
    palette,
    picture::{Pixel, Place, Target},
    plate::{Area, covered, distance},
};

/// Of its line, in logical pixels.
const LINE: f32 = 2.0;
/// Of its corners, in parts of its side.
const RADIUS: f32 = 0.26;

/// How thick the line is between two items, how far from one at the end of the
/// dock, and how long it is, in parts of how thick the bar is.
const THICK: f32 = 3.0;
const ASIDE: f32 = 4.0;
const LONG: f32 = 0.7;

/// A rectangle: corner and size.
type Rectangle = (f32, f32, f32, f32);

/// Draws it where the icon will be, which comes over it.
pub fn draw(target: &mut Target<'_>, icon: Place, scale: f32, light: bool) {
    let by = (icon.side * AROUND).round();
    let side = icon.side + 2.0 * by;
    let line = (LINE * scale).max(1.0);
    let (fill, accent) = palette::frame(light);
    let order = target.order;
    let around = (icon.x - by, icon.y - by, side, side);
    each(target, around, side * RADIUS, |pixel, from_edge| {
        let (whole, inner) = (covered(from_edge), covered(from_edge + line));
        blend(pixel, fill, inner, order);
        blend(pixel, accent, whole - inner, order);
    });
}

/// Where a line tells that an app would come before this one of the items, or
/// behind the last one.
pub fn between(
    items: &[Rect],
    before: usize,
    bar: Area,
    edge: DockEdge,
    scale: f32,
) -> Option<Rectangle> {
    let vertical = edge.is_vertical();
    let ends = |item: &Rect| {
        if vertical {
            (item.y, item.y + item.height)
        } else {
            (item.x, item.x + item.width)
        }
    };
    let left = before.checked_sub(1).and_then(|left| items.get(left));
    let middle = match (left.map(ends), items.get(before).map(ends)) {
        (Some((_, left)), Some((right, _))) => f32::midpoint(left, right),
        (Some((_, left)), None) => ASIDE.mul_add(scale, left),
        (None, Some((right, _))) => ASIDE.mul_add(-scale, right),
        (None, None) => return None,
    };
    let thick = (THICK * scale).round().max(1.0);
    let from = (middle - thick / 2.0).round();
    let across = |corner: usize, size: usize| {
        let long = (size as f32 * LONG).round();
        (
            (size as f32 - long).mul_add(0.5, corner as f32).round(),
            long,
        )
    };
    Some(if vertical {
        let (x, long) = across(bar.x, bar.width);
        (x, from, long, thick)
    } else {
        let (y, long) = across(bar.y, bar.height);
        (from, y, thick, long)
    })
}

/// Draws that line.
pub fn line(target: &mut Target<'_>, place: Rectangle, light: bool) {
    let (_, accent) = palette::frame(light);
    let order = target.order;
    let radius = place.2.min(place.3) / 2.0;
    each(target, place, radius, |pixel, from_edge| {
        blend(pixel, accent, covered(from_edge), order);
    });
}

/// Each pixel of a rectangle with round corners, and how far it is from the
/// edge of that.
fn each(
    target: &mut Target<'_>,
    (left, top, wide, high): Rectangle,
    radius: f32,
    mut draw: impl FnMut(&mut Pixel, f32),
) {
    let height = target.pixels.len() / 4 / target.width.max(1);
    let range = |start: f32, length: f32, room: usize| {
        let to = ((start + length).ceil().max(0.0) as usize).min(room);
        (start.floor().max(0.0) as usize).min(to)..to
    };
    let columns = range(left, wide, target.width);
    let lines = target.pixels.as_chunks_mut::<4>().0;
    for row in range(top, high, height) {
        let pixels = &mut lines[row * target.width..][columns.clone()];
        for (pixel, column) in pixels.iter_mut().zip(columns.clone()) {
            let at = (column as f32 + 0.5 - left, row as f32 + 0.5 - top);
            draw(pixel, distance(at, (wide, high), radius));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plate::Order;

    fn drawn(icon: Place, order: Order) -> Vec<[u8; 4]> {
        let mut pixels = vec![0; 64 * 64 * 4];
        let mut target = Target {
            pixels: &mut pixels,
            width: 64,
            order,
        };
        draw(&mut target, icon, 1.0, false);
        pixels.as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn it_is_a_line_around_the_icon() {
        let icon = Place {
            x: 10.0,
            y: 10.0,
            side: 40.0,
        };
        for (order, accent) in [
            (Order::Rgba, [72, 135, 230, 230]),
            (Order::Bgra, [230, 135, 72, 230]),
        ] {
            let pixels = drawn(icon, order);
            let at = |x: usize, y: usize| pixels[y * 64 + x];
            // From 6 to 54, and the line has 2.
            assert_eq!(
                (at(5, 30), at(54, 30), at(30, 54)),
                ([0; 4], [0; 4], [0; 4])
            );
            assert_eq!((at(6, 30), at(53, 30)), (accent, accent));
            assert_eq!((at(30, 7), at(30, 52)), (accent, accent));
            assert_eq!((at(8, 30), at(30, 30)), ([46; 4], [46; 4]));
            // Its corners are round.
            assert_eq!(at(6, 6), [0; 4]);
        }
    }

    #[test]
    fn it_stays_within_what_is_drawn_anew() {
        for (x, y, side) in [(10.3, 12.7, 37.4), (-20.0, 30.0, 48.0), (40.5, 41.5, 45.5)] {
            let by = side * AROUND + 1.0;
            let is_near = |at: usize, from: f32| {
                let at = at as f32;
                at + 1.0 >= from - by && at <= from + side + by
            };
            for (index, pixel) in drawn(Place { x, y, side }, Order::Rgba).iter().enumerate() {
                let (column, row) = (index % 64, index / 64);
                assert!(pixel.iter().all(|part| *part <= pixel[3]), "{pixel:?}");
                assert!(pixel[3] == 0 || (is_near(column, x) && is_near(row, y)));
            }
        }
    }

    #[test]
    fn the_line_is_in_the_middle_between_two() {
        let item = |x: f32, y: f32| Rect {
            x,
            y,
            width: 20.0,
            height: 20.0,
        };
        let bar = Area {
            x: 0,
            y: 10,
            width: 64,
            height: 30,
        };
        let items = [item(8.0, 15.0), item(36.0, 15.0)];
        let place = |before| between(&items, before, bar, DockEdge::Bottom, 1.0);
        // Rounded to whole pixels: the middles are 4, 32 and 60.
        assert_eq!(place(0), Some((3.0, 15.0, 3.0, 21.0)));
        assert_eq!(place(1), Some((31.0, 15.0, 3.0, 21.0)));
        assert_eq!(place(2), Some((59.0, 15.0, 3.0, 21.0)));
        assert_eq!(between(&[], 0, bar, DockEdge::Bottom, 1.0), None);
        let items = [item(5.0, 8.0), item(5.0, 36.0)];
        let bar = Area {
            x: 0,
            y: 0,
            width: 30,
            height: 64,
        };
        let aside = between(&items, 1, bar, DockEdge::Left, 1.0);
        assert_eq!(aside, Some((5.0, 31.0, 21.0, 3.0)));
    }

    #[test]
    fn the_line_has_the_color_of_the_frame() {
        let mut pixels = vec![0; 64 * 64 * 4];
        let mut target = Target {
            pixels: &mut pixels,
            width: 64,
            order: Order::Rgba,
        };
        line(&mut target, (30.0, 10.0, 3.0, 40.0), false);
        let pixels = pixels.as_chunks::<4>().0;
        assert_eq!(pixels[30 * 64 + 31], [72, 135, 230, 230]);
        assert_eq!(
            (pixels[30 * 64 + 29], pixels[30 * 64 + 33]),
            ([0; 4], [0; 4])
        );
    }
}
