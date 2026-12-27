//! The frame around an app or a group that a dragged app would join: `place_merge`
//! of `apps/dock/src/scene.rs`.

use muelle_wayland::AROUND;

use crate::{
    badge::blend,
    palette,
    picture::{Place, Target},
    plate::{covered, distance},
};

/// Of its line, in logical pixels.
const LINE: f32 = 2.0;
/// Of its corners, in parts of its side.
const RADIUS: f32 = 0.26;

/// Draws it where the icon will be, which comes over it.
pub fn draw(target: &mut Target<'_>, icon: Place, scale: f32, light: bool) {
    let by = (icon.side * AROUND).round();
    let (left, top) = (icon.x - by, icon.y - by);
    let side = icon.side + 2.0 * by;
    let line = (LINE * scale).max(1.0);
    let (fill, accent) = palette::frame(light);
    let height = target.pixels.len() / 4 / target.width.max(1);
    let range = |start: f32, room: usize| {
        let to = ((start + side).ceil().max(0.0) as usize).min(room);
        (start.floor().max(0.0) as usize).min(to)..to
    };
    let columns = range(left, target.width);
    let lines = target.pixels.as_chunks_mut::<4>().0;
    for row in range(top, height) {
        let pixels = &mut lines[row * target.width..][columns.clone()];
        for (pixel, column) in pixels.iter_mut().zip(columns.clone()) {
            let at = (column as f32 + 0.5 - left, row as f32 + 0.5 - top);
            let from_edge = distance(at, (side, side), side * RADIUS);
            let (whole, inner) = (covered(from_edge), covered(from_edge + line));
            blend(pixel, fill, inner, target.order);
            blend(pixel, accent, whole - inner, target.order);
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
            // From 6 to 58, and the line has 2.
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
}
