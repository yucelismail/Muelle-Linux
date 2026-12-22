use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::PathBuf,
};

use muelle_config::{Glass, Look, Material};
use muelle_core::{
    frame::Frame,
    layout::{ItemKind, Metrics, layout},
};

use super::*;
use crate::palette::PAIRS;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const EDGES: [DockEdge; 3] = [DockEdge::Bottom, DockEdge::Left, DockEdge::Right];

fn palette((material, light): (Material, bool), glass: Glass) -> Palette {
    Palette::new(Look {
        material,
        light,
        glass,
    })
}

/// A dock as the settings make it, with some room around it.
struct Dock {
    size: (usize, usize),
    plate: Area,
    items: Vec<Item>,
    edge: DockEdge,
    scale: f32,
}

impl Dock {
    /// Icon (running), divider, icon, icon (running).
    fn new(edge: DockEdge, scale: f32) -> Self {
        use ItemKind::{Icon, Separator};
        let metrics = Metrics {
            edge_padding: 9.0,
            ..Metrics::DEFAULT
        };
        let layout = layout(&[Icon, Separator, Icon, Icon], &metrics.scaled(scale));
        let pixels = |length: f32| length.round() as usize;
        let room = 44.0 * scale;
        let gap = 8.0 * scale;
        let (length, thickness) = (layout.width.round(), layout.height.round());
        let (along, across) = (length + 2.0 * room, thickness + room + gap);
        let (width, height) = turned(edge, along, across);
        let origin = match edge {
            DockEdge::Bottom => (room, room),
            DockEdge::Left => (gap, room),
            DockEdge::Right => (room, room),
        };
        let origin = (origin.0.round(), origin.1.round());
        let frame = Frame::new(edge, origin, thickness);
        let (plate_width, plate_height) = turned(edge, length, thickness);
        let items = layout.slots.iter().enumerate().filter_map(|(index, slot)| {
            let rect = frame.rect(slot.rect);
            let area = Area {
                x: pixels(rect.x),
                y: pixels(rect.y),
                width: pixels(rect.width),
                height: pixels(rect.height),
            };
            match slot.kind {
                Separator => Some(Item::Separator(area)),
                Icon => (index != 2).then_some(Item::Running(area)),
            }
        });
        Self {
            size: (pixels(width), pixels(height)),
            plate: Area {
                x: pixels(origin.0),
                y: pixels(origin.1),
                width: pixels(plate_width),
                height: pixels(plate_height),
            },
            items: items.collect(),
            edge,
            scale,
        }
    }

    /// Nothing but a plate of this size.
    fn bare(edge: DockEdge, scale: f32, length: usize, thickness: usize) -> Self {
        let room = (44.0 * scale).ceil() as usize;
        let (width, height) = turned(edge, length, thickness);
        Self {
            size: (width + 2 * room, height + 2 * room),
            plate: Area {
                x: room,
                y: room,
                width,
                height,
            },
            items: Vec::new(),
            edge,
            scale,
        }
    }

    fn scene(&self) -> Scene<'_> {
        Scene {
            size: self.size,
            plate: self.plate,
            items: &self.items,
            edge: self.edge,
            scale: self.scale,
            order: Order::Rgba,
        }
    }

    /// Filled with rubbish first: every pixel must be written.
    fn buffer(&self) -> Vec<u8> {
        vec![0xA5; self.size.0 * self.size.1 * 4]
    }

    fn drawn(&self, palette: &Palette) -> Vec<u8> {
        let mut pixels = self.buffer();
        Painter::default().draw(&mut pixels, &self.scene(), palette);
        pixels
    }
}

fn pixel(pixels: &[u8], size: (usize, usize), x: usize, y: usize) -> [u8; 4] {
    pixels.as_chunks::<4>().0[y * size.0 + x]
}

#[test]
fn masks_are_the_same_from_every_side() {
    let shape = Masks::shape(66, 66, 1.0);
    let masks = Masks::new(shape);
    assert_eq!(shape.length, Some(66));
    for one in 0..33 {
        for other in 0..33 {
            let (a, b) = (masks.covers.row(one)[other], masks.covers.row(other)[one]);
            assert!((a.plate - b.plate).abs() < 1e-4, "{one} {other}");
            assert!((a.rim - b.rim).abs() < 1e-4, "{one} {other}");
        }
    }
    for one in 0..33 + masks.reach {
        for other in 0..33 + masks.reach {
            let (a, b) = (masks.shadow.row(one)[other], masks.shadow.row(other)[one]);
            assert!((a - b).abs() < 1e-4, "{one} {other}: {a} {b}");
        }
    }
}

#[test]
fn a_plate_covers_what_its_outline_holds() {
    let masks = Masks::new(Masks::shape(66, 66, 1.0));
    let covers = masks.covers.cells.iter();
    let covered: f32 = covers.map(|cover| cover.plate).sum::<f32>() * 4.0;
    let radius = 66.0 * CORNER;
    let area = 66.0 * 66.0 - (4.0 - std::f32::consts::PI) * radius * radius;
    assert!((covered - area).abs() < 2.0, "{covered}, not {area}");
    // The blur moves the shadow but loses none of it.
    let shadow: f32 = masks.shadow.cells.iter().sum::<f32>() * 4.0;
    assert!((shadow - area).abs() < 5.0, "{shadow}, not {area}");
}

/// The stretched middle must not show: a mask made for the full length gives
/// the same picture.
#[test]
fn slices_make_the_same_plate_as_one_piece() {
    for edge in EDGES {
        for scale in [1.0, 1.25, 2.0] {
            let thickness = (66.0 * scale) as usize;
            let least = 2 * Masks::end(thickness, scale);
            for length in [least, least + 1, least + 150] {
                let dock = Dock::bare(edge, scale, length, thickness);
                let scene = dock.scene();
                let palette = palette((Material::LiquidGlass, true), Glass::Blurred);
                let whole = Masks::new(Shape {
                    thickness,
                    scale,
                    length: Some(length),
                });
                let mut expected = dock.buffer();
                Plate::new(&whole, &scene, &palette).draw(&mut expected);
                assert_eq!(Masks::shape(length, thickness, scale).length, None);
                let same = dock.drawn(&palette) == expected;
                assert!(same, "{edge:?} at {scale}, {length} long");
            }
        }
    }
}

/// `draw` fills long runs at once; each pixel must be what it is by itself.
#[test]
fn runs_have_the_color_of_their_pixels() {
    for edge in EDGES {
        for scale in [1.0, 1.25] {
            for (length, thickness) in [
                (1, 1),
                (7, 20),
                (66, 66),
                (67, 67),
                (301, 66),
                (301, 1),
                (301, 3),
            ] {
                for (pair, glass) in PAIRS.into_iter().zip(Glass::ALL.into_iter().cycle()) {
                    let dock = Dock::bare(edge, scale, length, thickness);
                    let palette = palette(pair, glass);
                    let scene = dock.scene();
                    let masks = Masks::new(Masks::shape(length, thickness, scale));
                    let plate = Plate::new(&masks, &scene, &palette);
                    let pixels = dock.drawn(&palette);
                    let Area {
                        x: left,
                        y: top,
                        width,
                        height,
                    } = dock.plate;
                    for y in 0..dock.size.1 {
                        for x in 0..dock.size.0 {
                            let inside = (left..left + width).contains(&x)
                                && (top..top + height).contains(&y);
                            let color = if inside {
                                plate.color(x, y, None)
                            } else {
                                plate.shadow(x, y)
                            };
                            assert_eq!(
                                pixel(&pixels, dock.size, x, y),
                                bytes(color, Order::Rgba),
                                "{edge:?} at {scale}, {length}x{thickness}, {pair:?}: {x} {y}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// The blur gets its corners from `corner`, the plate from its masks. A bar
/// with one icon can be shorter than it is thick.
#[test]
fn the_blur_has_the_corners_of_the_plate() {
    for (length, thickness, expected) in [
        (300, 66, 23.76),
        (60, 63, 22.68),
        (40, 66, 20.0),
        (0, 9, 0.0),
    ] {
        for edge in EDGES {
            let plate = Dock::bare(edge, 1.0, length, thickness).plate;
            let radius = corner(plate, edge);
            assert!((radius - expected).abs() < 1e-3, "{edge:?}: {radius}");
        }
    }
}

#[test]
fn no_shadow_lies_under_the_glass() {
    for pair in PAIRS {
        let mut with = palette(pair, Glass::Blurred);
        let mut without = with;
        with.shadow = Color([0, 0, 0, 255]);
        without.shadow = Color([0; 4]);
        let dock = Dock::new(DockEdge::Bottom, 1.0);
        let (with, without) = (dock.drawn(&with), dock.drawn(&without));
        let middle = dock.plate.y + dock.plate.height / 2;
        for x in dock.plate.x..dock.plate.x + dock.plate.width {
            let at = |pixels| pixel(pixels, dock.size, x, middle);
            assert_eq!(at(&with), at(&without), "{pair:?}: {x}");
        }
        let below = |pixels| pixel(pixels, dock.size, 150, dock.plate.y + dock.plate.height + 2);
        assert!(below(&with)[3] > 100 && below(&without) == [0; 4]);
    }
}

/// Half a pixel of plate keeps half of the shadow, not a quarter.
#[test]
fn the_outline_cuts_plate_and_shadow_once() {
    let solid = palette((Material::Standard, false), Glass::Solid);
    let dock = Dock::bare(DockEdge::Bottom, 1.0, 300, 66);
    let scene = dock.scene();
    let masks = Masks::new(Masks::shape(300, 66, 1.0));
    let plate = Plate::new(&masks, &scene, &solid);
    let mut cut = 0;
    for y in 0..66 {
        for x in 0..40 {
            let cover = plate.cover(x, y).plate;
            if cover <= 0.0 || cover >= 1.0 {
                continue;
            }
            cut += 1;
            let (x, y) = (x + dock.plate.x, y + dock.plate.y);
            let expected = cover * 255.0 + (1.0 - cover) * plate.shadow(x, y)[3];
            let alpha = plate.color(x, y, None)[3];
            assert!((alpha - expected).abs() < 0.01, "{alpha}, not {expected}");
        }
    }
    assert!(cut > 20, "{cut}");
}

#[test]
fn both_orders_hold_the_same_colors() {
    let dock = Dock::new(DockEdge::Left, 1.25);
    let palette = palette((Material::LiquidGlass, false), Glass::Blurred);
    let mut turned = dock.buffer();
    let scene = Scene {
        order: Order::Bgra,
        ..dock.scene()
    };
    Painter::default().draw(&mut turned, &scene, &palette);
    for pixel in turned.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    assert!(turned == dock.drawn(&palette));
}

#[test]
fn screens_do_not_drop_each_others_masks() {
    let palette = palette((Material::Standard, false), Glass::Solid);
    let docks = [(1.0, 300), (1.25, 400), (2.0, 700), (1.0, 500)]
        .map(|(scale, length)| Dock::bare(DockEdge::Bottom, scale, length, 66));
    let mut painter = Painter::default();
    for _ in 0..2 {
        for dock in &docks {
            painter.draw(&mut dock.buffer(), &dock.scene(), &palette);
        }
        // The two at 1x share one: the length does not matter.
        assert_eq!(painter.masks.len(), 3);
    }
    let kept = |painter: &Painter, index: usize| painter.masks[index].covers.cells.as_ptr();
    let first = kept(&painter, 0);
    painter.draw(&mut docks[1].buffer(), &docks[1].scene(), &palette);
    assert_eq!(kept(&painter, 2), first);
    for length in 1..20 {
        let short = Dock::bare(DockEdge::Bottom, 1.0, length, 66);
        painter.draw(&mut short.buffer(), &short.scene(), &palette);
        assert!(painter.masks.len() <= KEPT);
    }
}

/// The compositor may leave less room than the dock asked for.
#[test]
fn a_plate_without_room_is_still_drawn() {
    for (size, plate) in [((1, 1), (1, 1)), ((30, 5), (30, 5)), ((9, 9), (0, 9))] {
        for edge in EDGES {
            let plate = Area {
                width: plate.0,
                height: plate.1,
                ..Area::default()
            };
            let dock = Dock {
                size,
                plate,
                items: vec![Item::Running(plate), Item::Separator(plate)],
                edge,
                scale: 1.0,
            };
            dock.drawn(&palette((Material::LiquidGlass, true), Glass::Blurred));
        }
    }
}

/// What a case is called, and how it is drawn.
fn cases() -> Vec<(String, Dock, Palette)> {
    let mut cases = Vec::new();
    let mut add = |pair: (Material, bool), glass, edge, scale: f32| {
        let light = if pair.1 { "light" } else { "dark" };
        let glass_name = if glass == Glass::Solid {
            "solid"
        } else {
            "glass"
        };
        let name = format!("{:?}-{light}-{glass_name}-{edge:?}-{scale}", pair.0);
        let dock = Dock::new(edge, scale);
        cases.push((name.to_lowercase(), dock, palette(pair, glass)));
    };
    for pair in PAIRS {
        for glass in [Glass::Blurred, Glass::Solid] {
            add(pair, glass, DockEdge::Bottom, 1.0);
        }
    }
    for pair in [(Material::Standard, false), (Material::LiquidGlass, true)] {
        for scale in [1.25, 2.0] {
            add(pair, Glass::Blurred, DockEdge::Bottom, scale);
        }
        for edge in [DockEdge::Left, DockEdge::Right] {
            add(pair, Glass::Blurred, edge, 1.0);
        }
    }
    cases
}

/// On light and dark squares: over one color a wrong alpha could hide behind
/// a wrong color. Opaque, since a PNG would round premultiplied colors.
fn on_squares(pixels: &[u8], width: usize) -> Vec<u8> {
    let pixels = pixels.as_chunks::<4>().0.iter().enumerate();
    pixels
        .flat_map(|(index, &[red, green, blue, alpha])| {
            let dark = (index % width / 8 + index / width / 8).is_multiple_of(2);
            let behind: u32 = if dark { 48 } else { 208 };
            let through = (behind * (255 - u32::from(alpha)) + 127) / 255;
            [red, green, blue].map(|part| (u32::from(part) + through).min(255) as u8)
        })
        .collect()
}

/// After a change that is meant to show, `MUELLE_BLESS=1 cargo test -p
/// muelle-linux` writes the pictures anew; look at them before the commit.
#[test]
fn plates_look_like_their_pictures() -> TestResult {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/plates");
    let bless = std::env::var_os("MUELLE_BLESS").is_some_and(|value| value == "1");
    let mut wrong = Vec::new();
    for (name, dock, palette) in cases() {
        let pixels = dock.drawn(&palette);
        for &[red, green, blue, alpha] in pixels.as_chunks::<4>().0 {
            let most = red.max(green).max(blue);
            assert!(most <= alpha, "{name}: {most} with alpha {alpha}");
        }
        let (width, height) = dock.size;
        let shown = on_squares(&pixels, width);
        let path = folder.join(format!("{name}.png"));
        if bless {
            let file = BufWriter::new(File::create(&path)?);
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_compression(png::Compression::High);
            encoder.write_header()?.write_image_data(&shown)?;
            continue;
        }
        let file = File::open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut reader = png::Decoder::new(BufReader::new(file)).read_info()?;
        let mut expected = vec![0; reader.output_buffer_size().ok_or("too large")?];
        let info = reader.next_frame(&mut expected)?;
        if (info.width as usize, info.height as usize) != dock.size {
            wrong.push(format!("{name}: another size"));
            continue;
        }
        assert_eq!(info.buffer_size(), shown.len(), "{name}: not RGB");
        // The last bit may differ between processors.
        let most = shown
            .iter()
            .zip(&expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        if most > Some(1) {
            wrong.push(format!("{name}: off by up to {most:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// `cargo test --release -p muelle-linux -- --ignored --nocapture time`
#[test]
#[ignore = "a measurement"]
fn time_of_a_wide_plate() {
    for (edge, length) in [(DockEdge::Bottom, 3600), (DockEdge::Left, 1900)] {
        for pair in [(Material::Standard, false), (Material::LiquidGlass, true)] {
            let dock = Dock::bare(edge, 2.0, length, 132);
            let palette = palette(pair, Glass::Blurred);
            let mut painter = Painter::default();
            let mut pixels = dock.buffer();
            let mut times: Vec<_> = (0..101)
                .map(|_| {
                    let start = std::time::Instant::now();
                    painter.draw(&mut pixels, &dock.scene(), &palette);
                    start.elapsed()
                })
                .collect();
            let first = times.remove(0);
            times.sort();
            println!(
                "{edge:?} {:?} {pair:?}: {:?}, first {first:?}",
                dock.size, times[50]
            );
        }
    }
}
