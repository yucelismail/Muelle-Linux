//! Draws a label into a buffer: a rounded plate with an arrow that points at
//! the icon, and the name on it. Knows nothing of Wayland.

use muelle_core::frame::DockEdge;

use super::Text;
use crate::{
    palette::Color,
    plate::{Area, Order, covered, distance},
};

/// Those of `label_brush` in `apps/dock/src/gfx.rs`, in logical pixels: the
/// room beside and above the name, and the radius of the corners.
pub const PAD: (f32, f32) = (11.0, 5.0);
const CORNER: f32 = 7.0;

/// The size of the plate for a name.
pub fn plate(text: &Text, scale: f32) -> (usize, usize) {
    let with =
        |length: usize, pad: f32| (2.0f32.mul_add(pad * scale, length as f32)).ceil() as usize;
    (with(text.width, PAD.0), with(text.height, PAD.1))
}

#[derive(Clone, Copy, Debug)]
pub struct Pill {
    /// Of the buffer.
    pub width: usize,
    /// Without the arrow.
    pub plate: Area,
    /// Where the arrow ends, right at the icon.
    pub tip: (f32, f32),
    /// How far that is from the plate; the arrow is twice as wide there.
    pub arrow: f32,
    /// The edge of the screen that the dock is on.
    pub edge: DockEdge,
    pub scale: f32,
    pub order: Order,
}

impl Pill {
    /// Fills every pixel of the buffer.
    pub fn draw(&self, pixels: &mut [u8], text: &Text, (fill, ink): (Color, Color)) {
        let pixels = pixels.as_chunks_mut::<4>().0;
        let (fill, ink) = (premultiplied(fill), premultiplied(ink));
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let at = (index % self.width, index / self.width);
            *pixel = scaled(fill, self.cover(at));
        }
        let left = self.plate.x + self.plate.width.saturating_sub(text.width) / 2;
        let top = self.plate.y + self.plate.height.saturating_sub(text.height) / 2;
        let lines = pixels.chunks_exact_mut(self.width.max(1));
        for (line, letters) in lines
            .skip(top)
            .zip(text.mask.chunks_exact(text.width.max(1)))
        {
            for (pixel, &letter) in line.iter_mut().skip(left).zip(letters) {
                if letter > 0 {
                    *pixel = over(scaled(ink, letter), *pixel);
                }
            }
        }
        if let Some(patch) = &text.color {
            let lines = pixels
                .chunks_exact_mut(self.width.max(1))
                .skip(top + patch.y);
            for (line, colors) in lines.zip(patch.pixels.chunks_exact(patch.width.max(1))) {
                for (pixel, &color) in line.iter_mut().skip(left + patch.x).zip(colors) {
                    *pixel = over(color, *pixel);
                }
            }
        }
        if self.order == Order::Bgra {
            for pixel in pixels {
                pixel.swap(0, 2);
            }
        }
    }

    /// How much of this pixel the plate and its arrow cover.
    fn cover(&self, (x, y): (usize, usize)) -> u8 {
        let radius = CORNER * self.scale;
        let Area {
            x: left,
            y: top,
            width,
            height,
        } = self.plate;
        // The middle, which is most of it.
        let inner = |at: usize, from: usize, length: usize| {
            let room = radius.ceil() as usize;
            at >= from + room && at + room < from + length
        };
        let (across, down) = (x >= left && x < left + width, y >= top && y < top + height);
        if (inner(x, left, width) && down) || (inner(y, top, height) && across) {
            return 255;
        }
        let point = (x as f32 + 0.5, y as f32 + 0.5);
        let on_plate = (point.0 - left as f32, point.1 - top as f32);
        let plate = covered(distance(on_plate, (width as f32, height as f32), radius));
        // From the tip: along the edge, and away from it.
        let (along, away) = match self.edge {
            DockEdge::Bottom => (point.0 - self.tip.0, self.tip.1 - point.1),
            DockEdge::Left => (point.1 - self.tip.1, point.0 - self.tip.0),
            DockEdge::Right => (point.1 - self.tip.1, self.tip.0 - point.0),
        };
        // One pixel into the plate, so that no seam shows.
        let arrow = if away <= self.arrow + 1.0 {
            covered((along.abs() - away) * std::f32::consts::FRAC_1_SQRT_2)
        } else {
            0.0
        };
        plate.max(arrow).mul_add(255.0, 0.5) as u8
    }
}

pub const fn part(value: u8, by: u8) -> u8 {
    ((value as u16 * by as u16 + 127) / 255) as u8
}

pub fn scaled(color: [u8; 4], by: u8) -> [u8; 4] {
    color.map(|value| part(value, by))
}

pub fn premultiplied(Color([red, green, blue, alpha]): Color) -> [u8; 4] {
    scaled([red, green, blue, 255], alpha)
}

pub fn over(top: [u8; 4], below: [u8; 4]) -> [u8; 4] {
    std::array::from_fn(|index| top[index].saturating_add(part(below[index], 255 - top[3])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{label::Patch, palette};

    /// Two by two, the first column covered; its lower half has a color.
    fn text() -> Text {
        Text {
            width: 2,
            height: 2,
            mask: vec![255, 0, 0, 0],
            color: Some(Patch {
                x: 0,
                y: 1,
                width: 1,
                height: 1,
                pixels: vec![[200, 100, 0, 255]],
            }),
        }
    }

    fn drawn(edge: DockEdge, order: Order) -> (Vec<[u8; 4]>, usize) {
        let (width, height) = plate(&text(), 1.0);
        assert_eq!((width, height), (24, 12));
        let (x, y, tip, size) = match edge {
            DockEdge::Bottom => (0, 0, (12.0, 18.0), (24, 18)),
            DockEdge::Left => (6, 0, (0.0, 6.0), (30, 12)),
            DockEdge::Right => (0, 0, (30.0, 6.0), (30, 12)),
        };
        let pill = Pill {
            width: size.0,
            plate: Area {
                x,
                y,
                width,
                height,
            },
            tip,
            arrow: 6.0,
            edge,
            scale: 1.0,
            order,
        };
        let mut pixels = vec![0xA5; size.0 * size.1 * 4];
        pill.draw(&mut pixels, &text(), palette::label(false));
        (pixels.as_chunks::<4>().0.to_vec(), size.0)
    }

    #[test]
    fn the_name_is_in_the_middle_of_the_plate() {
        let (pixels, width) = drawn(DockEdge::Bottom, Order::Rgba);
        let at = |x: usize, y: usize| pixels[y * width + x];
        let fill = [28, 28, 31, 219];
        assert_eq!(at(3, 6), fill);
        assert_eq!(at(12, 5), fill);
        // The letter: white over the plate.
        let letter = at(11, 5);
        assert!(
            letter[0] > 235 && letter[0] == letter[1] && letter[3] > 250,
            "{letter:?}"
        );
        assert_eq!(at(11, 6), [200, 100, 0, 255]);
        let (swapped, _) = drawn(DockEdge::Bottom, Order::Bgra);
        for (one, other) in pixels.iter().zip(&swapped) {
            assert_eq!([one[2], one[1], one[0], one[3]], *other);
        }
    }

    #[test]
    fn the_arrow_points_at_the_icon() {
        let alpha = |edge, x: usize, y: usize| {
            let (pixels, width) = drawn(edge, Order::Rgba);
            pixels[y * width + x][3]
        };
        for (edge, tip, beside, base) in [
            (DockEdge::Bottom, (12, 17), (14, 17), (12, 12)),
            (DockEdge::Left, (0, 6), (0, 8), (5, 6)),
            (DockEdge::Right, (29, 6), (29, 8), (24, 6)),
        ] {
            assert!((1..219).contains(&alpha(edge, tip.0, tip.1)), "{edge:?}");
            assert_eq!(alpha(edge, beside.0, beside.1), 0, "{edge:?}");
            // No seam where it leaves the plate.
            assert_eq!(alpha(edge, base.0, base.1), 219, "{edge:?}");
        }
        // A corner is round.
        assert_eq!(alpha(DockEdge::Bottom, 0, 0), 0);
    }

    #[test]
    fn it_looks_the_same_on_both_sides() {
        let (left, width) = drawn(DockEdge::Left, Order::Rgba);
        let (right, _) = drawn(DockEdge::Right, Order::Rgba);
        let alphas = |line: &[[u8; 4]]| line.iter().map(|pixel| pixel[3]).collect::<Vec<_>>();
        for (one, other) in left
            .chunks_exact(width)
            .zip(right.chunks_exact(width))
            .take(4)
        {
            let mut other = alphas(other);
            other.reverse();
            assert_eq!(alphas(one), other);
        }
    }

    #[test]
    fn every_color_stays_below_its_alpha() {
        for light in [true, false] {
            let (fill, ink) = palette::label(light);
            for by in 0..=255 {
                let pixel = over(scaled(premultiplied(ink), by), premultiplied(fill));
                assert!(pixel[..3].iter().all(|&value| value <= pixel[3]));
            }
        }
    }

    /// Larger than its place, which no name should be.
    #[test]
    fn nothing_is_drawn_outside_of_the_buffer() {
        let pill = Pill {
            width: 1,
            plate: Area {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            tip: (0.5, 1.0),
            arrow: 6.0,
            edge: DockEdge::Bottom,
            scale: 1.0,
            order: Order::Rgba,
        };
        pill.draw(&mut [0; 8], &text(), palette::label(true));
        pill.draw(&mut [], &text(), palette::label(true));
    }
}
