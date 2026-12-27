//! The red dot on the icon of an app that asks for attention: `AttentionBadge`
//! and `attention_rect` of `apps/dock/src/scene.rs`.

use crate::{
    palette::{self, Color},
    picture::{Place, Target},
    plate::{Order, covered},
};

/// The dot has a line around it. In parts of the side of the box it is in:
/// where the dot ends, and the line begins and ends.
const FILL: f32 = 0.43;
const LINE: (f32, f32) = (0.37, 0.49);

/// The box of the dot at the icon's upper right corner.
fn place(icon: Place, scale: f32) -> Place {
    let side = (icon.side * 0.25)
        .clamp(8.0 * scale, 14.0 * scale)
        .min(icon.side * 0.45);
    let inset = scale.min((icon.side - side) / 2.0).max(0.0);
    let place = Place {
        x: icon.x + icon.side - side - inset,
        y: icon.y + inset,
        side,
    };
    // As the icon: on whole pixels at rest, and between them in motion.
    if [icon.x, icon.y, icon.side]
        .iter()
        .all(|at| at.fract() == 0.0)
    {
        Place {
            x: place.x.round(),
            y: place.y.round(),
            side: place.side.round(),
        }
    } else {
        place
    }
}

/// Draws it over an icon that is already there.
pub fn draw(target: &mut Target<'_>, icon: Place, scale: f32, light: bool) {
    let Place { x, y, side } = place(icon, scale);
    let (fill, line) = palette::attention(light);
    let middle = (x + side / 2.0, y + side / 2.0);
    let height = target.pixels.len() / 4 / target.width.max(1);
    let range = |start: f32, room: usize| {
        let to = ((start + side).ceil().max(0.0) as usize).min(room);
        (start.floor().max(0.0) as usize).min(to)..to
    };
    let columns = range(x, target.width);
    let lines = target.pixels.as_chunks_mut::<4>().0;
    for row in range(y, height) {
        let pixels = &mut lines[row * target.width..][columns.clone()];
        for (pixel, column) in pixels.iter_mut().zip(columns.clone()) {
            let from = |at: usize, middle: f32| at as f32 + 0.5 - middle;
            let distance = from(column, middle.0).hypot(from(row, middle.1));
            let within = |radius: f32| covered(distance - radius * side);
            blend(pixel, fill, within(FILL), target.order);
            blend(pixel, line, within(LINE.1) - within(LINE.0), target.order);
        }
    }
}

/// Lays a color over a premultiplied pixel, as far as it covers it.
pub fn blend(
    pixel: &mut [u8; 4],
    Color([red, green, blue, alpha]): Color,
    cover: f32,
    order: Order,
) {
    let part = f32::from(alpha) / 255.0 * cover;
    let color = match order {
        Order::Rgba => [red, green, blue, 0xFF],
        Order::Bgra => [blue, green, red, 0xFF],
    };
    for (below, over) in pixel.iter_mut().zip(color) {
        let mixed = f32::from(*below) * (1.0 - part) + f32::from(over) * part;
        *below = (mixed + 0.5) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICON: Place = Place {
        x: 10.0,
        y: 6.0,
        side: 48.0,
    };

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
    fn it_is_as_large_as_on_windows() {
        let side = |side, scale| place(Place { side, ..ICON }, scale).side;
        assert_eq!(side(48.0, 1.0), 12.0);
        assert_eq!((side(24.0, 1.0), side(77.0, 1.0)), (8.0, 14.0));
        assert_eq!(side(96.0, 2.0), 24.0);
        assert_eq!(side(16.5, 1.0), 16.5 * 0.45);
        let at = place(ICON, 1.0);
        assert_eq!((at.x, at.y), (10.0 + 48.0 - 12.0 - 1.0, 7.0));
    }

    #[test]
    fn it_is_a_red_dot_with_a_line_around_it() {
        for (order, red) in [
            (Order::Rgba, [255, 69, 58, 255]),
            (Order::Bgra, [58, 69, 255, 255]),
        ] {
            let pixels = drawn(ICON, order);
            assert_eq!(pixels[13 * 64 + 51], red);
            let count = pixels.iter().filter(|pixel| pixel[3] > 0).count();
            // A circle of 5.9 pixels, with those at its edge.
            assert!((104..=132).contains(&count), "{count}");
            // The line is dark: it is seen on a red icon, too.
            assert!(pixels[13 * 64 + 45][1] < 60 && pixels[13 * 64 + 45][3] > 100);
            let inside = |(index, pixel): (usize, &[u8; 4])| {
                let (x, y) = (index % 64, index / 64);
                pixel[3] == 0 || ((45..57).contains(&x) && (7..19).contains(&y))
            };
            assert!(pixels.iter().enumerate().all(inside));
        }
    }

    /// Premultiplied: no part is larger than alpha.
    #[test]
    fn it_can_lie_between_pixels_and_past_the_ends() {
        for (x, y) in [
            (10.3, 6.7),
            (30.0, 6.0),
            (30.5, -9.5),
            (-60.0, -60.0),
            (90.0, 90.0),
        ] {
            for pixel in drawn(Place { x, y, side: 50.5 }, Order::Rgba) {
                assert!(pixel.iter().all(|part| *part <= pixel[3]), "{pixel:?}");
            }
        }
    }
}
