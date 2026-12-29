use muelle_core::{
    layout::{ItemKind, Metrics, layout},
    magnify::{Magnifier, magnify},
};

use super::*;

/// Stripes on a disk with a soft edge: something of every kind of pixel.
fn striped(side: usize) -> Vec<Pixel> {
    let radius = side as f32 / 2.0;
    (0..side * side)
        .map(|index| {
            let (x, y) = (index % side, index / side);
            let from = |at: usize| at as f32 + 0.5 - radius;
            let cover = ((radius - from(x).hypot(from(y))) / 3.0).clamp(0.0, 1.0);
            let color = if (x * 16 / side + y * 16 / side).is_multiple_of(2) {
                [230.0, 60.0, 20.0, 255.0]
            } else {
                [20.0, 90.0, 240.0, 255.0]
            };
            color.map(|part: f32| (part * cover + 0.5) as u8)
        })
        .collect()
}

fn plain(color: Pixel) -> impl Fn(usize) -> Vec<Pixel> {
    move |side| vec![color; side * side]
}

const BACK: Pixel = [40, 80, 120, 255];

fn drawn(picture: &Picture, size: (usize, usize), place: Place, order: Order) -> Vec<Pixel> {
    let mut pixels = vec![BACK; size.0 * size.1];
    let mut target = Target {
        pixels: pixels.as_flattened_mut(),
        width: size.0,
        order,
    };
    picture.draw(&mut target, place);
    pixels
}

const fn place(x: f32, y: f32, side: f32) -> Place {
    Place { x, y, side }
}

#[test]
fn at_rest_it_is_copied_as_it_is() {
    let opaque = |side: usize| {
        let pixel = |at: usize| [at as u8, (at / 256) as u8, 7, 255];
        (0..side * side).map(pixel).collect::<Vec<_>>()
    };
    let picture = Picture::new(48, 77, opaque);
    let pixels = drawn(&picture, (60, 60), place(5.0, 6.0, 48.0), Order::Rgba);
    for (index, &pixel) in pixels.iter().enumerate() {
        let (x, y) = (index % 60, index / 60);
        let inside = (5..53).contains(&x) && (6..54).contains(&y);
        let expected = if inside {
            opaque(48)[(y - 6) * 48 + x - 5]
        } else {
            BACK
        };
        assert_eq!(pixel, expected, "{x} {y}");
    }
}

/// Whatever the size, the smallest level that is large enough is used.
#[test]
fn it_is_kept_at_the_largest_size_and_its_halves() {
    let sides = |rest, largest| {
        let picture = Picture::new(rest, largest, striped);
        let grown = picture.grown.iter().map(|level| level.side);
        (picture.rest.side, grown.collect::<Vec<_>>())
    };
    assert_eq!(sides(48, 77), (48, vec![77]));
    assert_eq!(sides(32, 160), (32, vec![40, 80, 160]));
    assert_eq!(sides(48, 48), (48, vec![]));
    assert_eq!(sides(0, 0), (1, vec![]));
}

#[test]
fn half_an_odd_size_shows_all_of_the_picture() {
    for side in [2, 5, 8, 97] {
        let color = [200, 100, 50, 255];
        let level = |pixels| Level { side, pixels };
        let half = level(plain(color)(side)).halved();
        assert_eq!(half.side, side / 2);
        assert!(half.pixels.iter().all(|&pixel| pixel == color), "{side}");
        // The same from both sides, down to the last row and column.
        let line = |lit: usize| {
            let pixel = |index: usize| [if index % side == lit { 255 } else { 0 }; 4];
            level((0..side * side).map(pixel).collect()).halved()
        };
        let (first, last) = (line(0), line(side - 1));
        assert!(last.pixels[side / 2 - 1][0] > 100, "{side}");
        for (index, &pixel) in first.pixels.iter().enumerate() {
            let (x, y) = (index % first.side, index / first.side);
            assert_eq!(pixel, last.row(y as isize)[first.side - 1 - x]);
        }
    }
}

#[test]
fn one_color_stays_that_color_at_every_size() {
    let color = [200, 100, 50, 255];
    let picture = Picture::new(48, 154, plain(color));
    for side in [48.0, 48.3, 60.0, 76.9, 77.0, 100.7, 154.0] {
        let pixels = drawn(&picture, (170, 170), place(3.4, 5.7, side), Order::Rgba);
        for y in 0..170 {
            for x in 0..170 {
                let within = |at: usize, start: f32, by: f32| {
                    let at = at as f32 + 0.5;
                    at > start - by && at < start + side + by
                };
                let pixel = pixels[y * 170 + x];
                if within(x, 3.4, -1.0) && within(y, 5.7, -1.0) {
                    assert_eq!(pixel, color, "{side}: {x} {y}");
                } else if !(within(x, 3.4, 1.0) && within(y, 5.7, 1.0)) {
                    assert_eq!(pixel, BACK, "{side}: {x} {y}");
                }
            }
        }
    }
}

/// An edge between two pixels shows in both, by how much of each it covers.
#[test]
fn edges_move_by_less_than_a_pixel() {
    let picture = Picture::new(20, 20, plain([255; 4]));
    let mut last = 0;
    for step in 0..=10 {
        let x = 10.0 - step as f32 / 10.0;
        let mut pixels = vec![[0; 4]; 40 * 40];
        let mut target = Target {
            pixels: pixels.as_flattened_mut(),
            width: 40,
            order: Order::Rgba,
        };
        picture.draw(&mut target, place(x, 10.0, 20.0));
        let line = &pixels[20 * 40..][..40];
        let sum: u32 = line.iter().map(|pixel| u32::from(pixel[3])).sum();
        assert!(sum.abs_diff(20 * 255) <= 2, "{x}: {sum}");
        assert!(line[9][3].abs_diff((step * 255 / 10) as u8) <= 2, "{x}");
        assert!(line[9][3] >= last);
        last = line[9][3];
    }
}

#[test]
fn both_orders_hold_the_same_colors() {
    let picture = Picture::new(48, 77, striped);
    for place in [place(4.0, 4.0, 48.0), place(4.3, 2.6, 61.2)] {
        let straight = drawn(&picture, (80, 80), place, Order::Rgba);
        let mut pixels: Vec<Pixel> = vec![[BACK[2], BACK[1], BACK[0], BACK[3]]; 80 * 80];
        let mut target = Target {
            pixels: pixels.as_flattened_mut(),
            width: 80,
            order: Order::Bgra,
        };
        picture.draw(&mut target, place);
        for pixel in &mut pixels {
            pixel.swap(0, 2);
        }
        assert!(pixels == straight, "{place:?}");
    }
}

/// What lies past the buffer is left out, and the rest is where it would be.
#[test]
fn it_is_cut_at_the_edges_of_the_buffer() {
    let picture = Picture::new(48, 77, striped);
    for side in [48.0, 60.5] {
        for (x, y) in [
            (-20.0, -10.0),
            (-20.4, 30.3),
            (40.0, 41.7),
            (-100.0, 5.0),
            (90.0, 90.0),
        ] {
            let large = drawn(
                &picture,
                (264, 264),
                place(x + 100.0, y + 100.0, side),
                Order::Rgba,
            );
            let small = drawn(&picture, (64, 64), place(x, y, side), Order::Rgba);
            for row in 0..64 {
                let expected = &large[(row + 100) * 264 + 100..][..64];
                let near = small[row * 64..][..64].iter().zip(expected);
                let most =
                    near.flat_map(|(a, b)| std::array::from_fn::<_, 4, _>(|i| a[i].abs_diff(b[i])));
                assert!(most.max() <= Some(2), "{side} at {x} {y}, row {row}");
            }
        }
    }
    drawn(&picture, (1, 1), place(0.0, 0.0, 0.0), Order::Rgba);
    drawn(&picture, (0, 0), place(0.0, 0.0, 48.0), Order::Rgba);
}

/// Premultiplied colors may never be brighter than their alpha.
#[test]
fn colors_never_pass_their_alpha() {
    let picture = Picture::new(48, 77, striped);
    for step in 0..60 {
        let step = step as f32;
        let mut pixels = vec![[0; 4]; 90 * 90];
        let mut target = Target {
            pixels: pixels.as_flattened_mut(),
            width: 90,
            order: Order::Rgba,
        };
        picture.draw(
            &mut target,
            place(3.0 + step * 0.07, 5.0, 48.0 + step / 2.0),
        );
        for [red, green, blue, alpha] in pixels {
            assert!(red.max(green).max(blue) <= alpha);
        }
    }
}

/// Twelve pictures, as a pointer that moves over the dock grows them.
///
/// `cargo test --release -p muelle-linux -- --ignored --nocapture time_of`
#[test]
#[ignore = "a measurement"]
fn time_of_twelve_pictures() {
    for (scale, limit) in [(1.0, 2.0), (2.0, 4.5)] {
        let metrics = Metrics::DEFAULT.scaled(scale);
        let layout = layout(&[ItemKind::Icon; 12], &metrics);
        let magnifier = Magnifier {
            range: 3.0 * (metrics.icon + metrics.gap),
            max_scale: 77.0 / 48.0,
        };
        let largest = (metrics.icon * magnifier.max_scale).ceil() as usize;
        let pictures: Vec<Picture> = (0..12)
            .map(|_| Picture::new(metrics.icon as usize, largest, striped))
            .collect();
        let (width, height) = ((924.0 * scale) as usize, (127.0 * scale) as usize);
        for order in [Order::Rgba, Order::Bgra] {
            let mut pixels = vec![0x80; width * height * 4];
            let mut times: Vec<f64> = (0..2000)
                .map(|frame| {
                    let cursor = layout.width * (frame % 500) as f32 / 500.0;
                    let state = magnify(&layout, cursor, 1.0, &magnifier);
                    let start = std::time::Instant::now();
                    let mut target = Target {
                        pixels: &mut pixels,
                        width,
                        order,
                    };
                    for (picture, rect) in pictures.iter().zip(&state.rects) {
                        let place = place(rect.x + 99.0 * scale, rect.y + 53.0 * scale, rect.width);
                        picture.draw(&mut target, place);
                    }
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "{scale}x {order:?}: p50 {:.2} ms, p99 {:.2} ms, most {:.2} ms, limit {limit} ms",
                times[1000], times[1980], times[1999]
            );
        }
    }
}

fn bitmap(width: usize, height: usize, pixel: impl Fn(usize, usize) -> Pixel) -> Bitmap {
    let pixels = (0..width * height).map(|index| pixel(index % width, index / width));
    Bitmap {
        width,
        height,
        pixels: pixels.collect(),
    }
}

#[test]
fn a_file_of_the_right_size_is_taken_as_it_is() {
    let picture = bitmap(48, 48, |x, y| [x as u8, y as u8, 7, 255]);
    assert_eq!(picture.fitted(48), picture.pixels);
}

#[test]
fn one_color_is_that_color_up_to_the_edge() {
    let color = [200, 100, 50, 255];
    for from in [1, 16, 47, 48, 64, 95, 96, 256, 1000] {
        let pixels = bitmap(from, from, |_, _| color).fitted(48);
        assert_eq!(pixels.len(), 48 * 48);
        assert!(pixels.iter().all(|&pixel| pixel == color), "{from}");
    }
}

#[test]
fn a_file_that_is_not_square_is_in_the_middle() {
    let color = [200, 100, 50, 255];
    for (width, height) in [(40, 20), (20, 40), (400, 200), (10, 20)] {
        let wide = width > height;
        let pixels = bitmap(width, height, |_, _| color).fitted(40);
        for (index, &pixel) in pixels.iter().enumerate() {
            let across = if wide { index / 40 } else { index % 40 };
            // Between them the edge is mixed when it was enlarged.
            if (11..29).contains(&across) {
                assert_eq!(pixel, color, "{width} x {height}, {index}");
            } else if !(9..31).contains(&across) {
                assert_eq!(pixel, [0; 4], "{width} x {height}, {index}");
            }
        }
    }
}

/// White on nothing: a dark edge would show as a color below its alpha.
#[test]
fn edges_are_not_darkened() {
    for from in [20, 48, 77, 300] {
        let half = from / 2;
        let picture = bitmap(from, from, |x, _| if x < half { [255; 4] } else { [0; 4] });
        for side in [24, 48, 77] {
            for [red, green, blue, alpha] in picture.fitted(side) {
                assert_eq!([red, green, blue], [alpha; 3], "{from} to {side}");
            }
        }
    }
}

#[test]
fn no_color_is_stronger_than_its_alpha() {
    let picture = bitmap(101, 101, |x, y| {
        let alpha = (x * y % 256) as u8;
        [alpha, alpha / 2, alpha / 3, alpha]
    });
    for side in [24, 50, 77, 154, 300] {
        for [red, green, blue, alpha] in picture.fitted(side) {
            assert!(red.max(green).max(blue) <= alpha, "{side}");
        }
    }
}

#[test]
fn two_sizes_are_the_same_as_each_by_itself() {
    let noise = |x: usize, y: usize| [(x * 37 + y * 11) as u8, (x * y) as u8, (y * 91) as u8, 255];
    for (width, height) in [(1, 1), (64, 64), (100, 38), (151, 151), (300, 257)] {
        let picture = bitmap(width, height, noise);
        for sides in [[48, 77], [77, 48], [24, 24], [9, 200], [1, 2]] {
            let expected = sides.map(|side| picture.fitted(side));
            assert_eq!(picture.both(sides), expected, "{width} {height} {sides:?}");
        }
    }
}

#[test]
fn half_an_even_size_is_the_mean_of_four() {
    let level = |side: usize| Level {
        side,
        pixels: (0..side * side)
            .map(|at| (at as u32).wrapping_mul(2_654_435_761).to_le_bytes())
            .collect(),
    };
    for side in [2, 6, 64] {
        let whole = level(side);
        let half = whole.halved();
        assert_eq!((half.side, half.pixels.len()), (side / 2, side * side / 4));
        for (index, pixel) in half.pixels.iter().enumerate() {
            let (x, y) = (index % half.side * 2, index / half.side * 2);
            for (part, &mean) in pixel.iter().enumerate() {
                let from = |x: usize, y: usize| u32::from(whole.pixels[y * side + x][part]);
                let sum = from(x, y) + from(x + 1, y) + from(x, y + 1) + from(x + 1, y + 1);
                assert_eq!(u32::from(mean), (sum + 2) / 4, "{side} {index}");
            }
        }
    }
    assert_eq!(level(1).halved().side, 0);
}

#[test]
fn nothing_can_be_fitted() {
    assert_eq!(bitmap(0, 0, |_, _| [9; 4]).fitted(2), [[0; 4]; 4]);
    assert!(bitmap(3, 3, |_, _| [9; 4]).fitted(0).is_empty());
}

#[test]
fn a_small_copy_is_made_from_a_size_that_is_enough() {
    // Another color for each size.
    let picture = Picture::new(24, 160, |side| vec![[side as u8, 0, 0, 255]; side * side]);
    let from = |side: usize| picture.small(side).rest.pixels[0][0];
    assert_eq!((from(11), from(24), from(34), from(68)), (24, 24, 160, 160));
    let sides = [11, 24, 34, 68, 200].map(|side| picture.side_for(side));
    assert_eq!(sides, [24, 24, 40, 80, 160]);
}
