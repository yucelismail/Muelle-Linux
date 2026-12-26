//! The picture of a group: a piece of glass with the icons of its first apps
//! (`group_brush` in `apps/dock/src/gfx/tiles.rs`).

use crate::{
    palette::{TileColors, white},
    picture::{Picture, Pixel, Place, Target},
    plate::{Light, Order, bytes, covered, dimmed, distance, gradient, light, over},
};

/// Icons on the tile.
pub const SHOWN: usize = 4;

/// `icons` are those of the first apps, `None` where there is none (yet), and
/// `count` is how many apps the group has.
pub fn picture(
    (rest, largest): (usize, usize),
    icons: &[Option<&Picture>],
    count: usize,
    colors: TileColors,
) -> Picture {
    Picture::new(rest, largest, |side| painted(side, icons, count, colors))
}

fn painted(
    side: usize,
    icons: &[Option<&Picture>],
    count: usize,
    colors: TileColors,
) -> Vec<Pixel> {
    let size = side as f32;
    let inset = size * 0.02;
    let tile = size - 2.0 * inset;
    let (pad, gap) = (tile * 0.075, tile * 0.05);
    let cell = (tile - 2.0 * pad - gap) / 2.0;
    let stroke = (size * 0.012).max(0.8);
    let sheen = [
        (0.0, white(colors.sheen)),
        (0.6, white(0)),
        (1.0, white(colors.sheen)),
    ];
    let rim = [
        (0.0, colors.rim.0),
        (0.5, colors.rim.1),
        (1.0, colors.rim.0),
    ];
    let shown = count.min(SHOWN);
    let corner = |index: usize| {
        let at = |place: usize| (place as f32).mul_add(cell + gap, inset + pad);
        (at(index % 2), at(index / 2))
    };
    let icon = |index: usize| {
        let has_room = count <= SHOWN || index + 1 < SHOWN;
        icons.get(index).copied().flatten().filter(|_| has_room)
    };
    let color = |x: f32, y: f32| -> Light {
        let from_edge = distance((x - inset, y - inset), (tile, tile), tile * 0.225);
        let plate = covered(from_edge);
        if plate <= 0.0 {
            return [0.0; 4];
        }
        let along = ((x + y) / 2.0 - inset) / tile;
        let mut color = over(gradient(&sheen, along, light), light(colors.fill));
        let ring = 1.0 - covered(from_edge + stroke);
        color = over(dimmed(gradient(&rim, along, light), ring), color);
        for index in (0..shown).filter(|&index| icon(index).is_none()) {
            let (left, top) = corner(index);
            let slot = covered(distance((x - left, y - top), (cell, cell), cell * 0.22));
            color = over(dimmed(light(colors.slot), slot), color);
            if count > SHOWN && index + 1 == SHOWN {
                // There are more of them.
                let radius = cell * 0.08;
                for dot in [0.25, 0.5, 0.75] {
                    let from = (x - left - cell * dot).hypot(y - top - cell / 2.0);
                    let dot = covered(from - radius);
                    color = over(dimmed(light(colors.ink), dot), color);
                }
            }
        }
        dimmed(color, plate)
    };
    let mut pixels: Vec<Pixel> = (0..side * side)
        .map(|index| {
            let (x, y) = (index % side, index / side);
            bytes(color(x as f32 + 0.5, y as f32 + 0.5), Order::Rgba)
        })
        .collect();
    let mut target = Target {
        pixels: pixels.as_flattened_mut(),
        width: side,
        order: Order::Rgba,
    };
    for index in 0..shown {
        if let Some(icon) = icon(index) {
            let (left, top) = corner(index);
            let (side, x, y) = (cell.round(), left.round(), top.round());
            icon.small(side as usize)
                .draw(&mut target, Place { x, y, side });
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use muelle_config::{Glass, Look, Material};

    use super::*;
    use crate::palette;

    #[test]
    fn a_group_shows_its_first_apps_and_that_there_are_more() {
        let colors = palette::tile(Look {
            material: Material::Standard,
            light: false,
            glass: Glass::Solid,
        });
        let plain = |color: Pixel| Picture::new(48, 77, |side| vec![color; side * side]);
        let (red, blue) = (plain([255, 0, 0, 255]), plain([0, 0, 255, 255]));
        let of = |icons: &[Option<&Picture>], count| painted(100, icons, count, colors);
        let at = |pixels: &[Pixel], x: usize, y: usize| pixels[y * 100 + x];
        let two = of(&[Some(&red), Some(&blue)], 2);
        assert_eq!(at(&two, 0, 0), [0; 4]);
        assert_eq!(at(&two, 30, 30), [255, 0, 0, 255]);
        assert_eq!(at(&two, 70, 30), [0, 0, 255, 255]);
        // No icon there, whatever the light of the glass is.
        let is_gray =
            |[red, green, blue, _]: Pixel| red.abs_diff(blue).max(red.abs_diff(green)) < 9;
        assert!(is_gray(at(&two, 30, 70)) && is_gray(at(&two, 70, 70)));
        // The second one has no icon, but its place.
        let one = of(&[Some(&red), None], 2);
        assert!(is_gray(at(&one, 70, 30)));
        assert_ne!(at(&one, 70, 30), at(&two, 30, 70));
        let all = [Some(&red); 4];
        assert_eq!(at(&of(&all, 4), 70, 70), [255, 0, 0, 255]);
        assert!(is_gray(at(&of(&all, 5), 70, 70)));
        assert_eq!(at(&of(&all, 5), 30, 70), [255, 0, 0, 255]);
    }
}
