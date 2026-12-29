//! Pictures of icons, and how they get into a buffer at any size and place
//! while magnification moves them.
//!
//! A picture is kept at the size at rest, which is copied as it is, and at
//! the largest one and its halves, from which everything between is taken
//! with bilinear filtering. So no frame has to scale a picture down by more
//! than two, or up at all.

use crate::plate::{Order, covered, distance};

/// Premultiplied, red first in memory.
pub type Pixel = [u8; 4];

/// A picture as it comes from a file: of any shape, and premultiplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
}

impl Bitmap {
    /// The whole picture in the middle of a square with `side` pixels on each
    /// side, as large as it fits.
    pub fn fitted(&self, side: usize) -> Vec<Pixel> {
        self.square().scaled(side).pixels
    }

    /// `fitted` for two sizes, with the halves that both need made once.
    pub fn both(&self, [first, second]: [usize; 2]) -> [Vec<Pixel>; 2] {
        let larger = first.max(second).max(1);
        let mut level = self.square();
        while level.side / 2 >= larger {
            level = level.halved();
        }
        [
            level.clone().scaled(first).pixels,
            level.scaled(second).pixels,
        ]
    }

    fn square(&self) -> Level {
        let longer = self.width.max(self.height);
        let mut square = vec![[0; 4]; longer * longer];
        let (left, top) = ((longer - self.width) / 2, (longer - self.height) / 2);
        if longer > 0 {
            let lines = square.chunks_exact_mut(longer).skip(top);
            for (line, from) in lines.zip(self.pixels.chunks_exact(self.width.max(1))) {
                line[left..][..self.width].copy_from_slice(from);
            }
        }
        Level {
            side: longer,
            pixels: square,
        }
    }
}

/// A picture in one size, square.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Level {
    side: usize,
    pixels: Vec<Pixel>,
}

impl Level {
    /// Half the size, rounded down; each pixel is the mean of what it covers.
    fn halved(&self) -> Self {
        let side = self.side / 2;
        if side > 0 && self.side.is_multiple_of(2) {
            // The same as below, where each part is then a whole pixel.
            let mut pixels = Vec::with_capacity(side * side);
            for lines in self.pixels.chunks_exact(self.side * 2) {
                let (upper, lower) = lines.split_at(self.side);
                let pairs = upper.as_chunks::<2>().0.iter().zip(lower.as_chunks().0);
                pixels.extend(pairs.map(|([a, b], [c, d])| -> Pixel {
                    std::array::from_fn(|part| {
                        let sum: u16 = [a, b, c, d].iter().map(|from| u16::from(from[part])).sum();
                        ((sum + 2) / 4) as u8
                    })
                }));
            }
            return Self { side, pixels };
        }
        // Of an odd size it covers a little more than two in each direction:
        // parts of three, in units of which it covers `self.side`.
        let odd = self.side % 2;
        let parts = |at: usize| [side - at * odd, side, (at + 1) * odd];
        let whole = (self.side * self.side) as u64;
        let pixel = |index: usize| {
            let (x, y) = (index % side, index / side);
            let mut sums = [whole / 2; 4];
            for (row, down) in parts(y).into_iter().enumerate() {
                for (column, along) in parts(x).into_iter().enumerate() {
                    if down * along == 0 {
                        continue;
                    }
                    let from = self.pixels[(y * 2 + row) * self.side + x * 2 + column];
                    for (sum, part) in sums.iter_mut().zip(from) {
                        *sum += u64::from(part) * (down * along) as u64;
                    }
                }
            }
            sums.map(|sum| (sum / whole) as u8)
        };
        Self {
            side,
            pixels: (0..side * side).map(pixel).collect(),
        }
    }

    /// By halves as long as that is large enough, then with bilinear
    /// filtering. Unlike in `draw`, the edge is the outermost pixel's color:
    /// one that is enlarged must not fade there.
    fn scaled(mut self, side: usize) -> Self {
        if self.side == 0 || side == 0 {
            let pixels = vec![[0; 4]; side * side];
            return Self { side, pixels };
        }
        while self.side / 2 >= side {
            self = self.halved();
        }
        if self.side == side {
            return self;
        }
        let last = self.side - 1;
        // Between centers, in 256ths of a pixel of this level.
        let places: Vec<(usize, usize, u32)> = (0..side)
            .map(|index| {
                let at = ((2 * index + 1) * self.side * 128 / side).saturating_sub(128);
                let at = at.min(last * 256);
                (at / 256, (at / 256 + 1).min(last), (at % 256) as u32)
            })
            .collect();
        let mut pixels = Vec::with_capacity(side * side);
        for &(upper, lower, down) in &places {
            let row = |row: usize| &self.pixels[row * self.side..][..self.side];
            let (upper, lower) = (row(upper), row(lower));
            pixels.extend(places.iter().map(|&(left, right, along)| {
                let between = |row: &[Pixel]| {
                    let color = |column: usize| u32::from_le_bytes(row[column]);
                    mixed(color(left), color(right), along)
                };
                mixed(between(upper), between(lower), down).to_le_bytes()
            }));
        }
        Self { side, pixels }
    }

    /// Empty past the ends, so that edges between two pixels are smooth.
    fn row(&self, row: isize) -> &[Pixel] {
        match usize::try_from(row) {
            Ok(row) if row < self.side => &self.pixels[row * self.side..][..self.side],
            _ => &[],
        }
    }
}

/// Where to draw: a buffer with lines of `width` pixels.
#[derive(Debug)]
pub struct Target<'a> {
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub order: Order,
}

/// A square in pixels of the buffer, of which parts may lie outside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub side: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    rest: Level,
    /// From the smallest to the largest.
    grown: Vec<Level>,
}

impl Picture {
    /// `paint` returns the picture with this many pixels on each side,
    /// premultiplied; it is asked for the two sizes given here.
    pub fn new(rest: usize, largest: usize, paint: impl Fn(usize) -> Vec<Pixel>) -> Self {
        let rest = rest.max(1);
        let large = if largest > rest {
            paint(largest)
        } else {
            Vec::new()
        };
        Self::from_pixels((rest, paint(rest)), (largest, large))
    }

    /// The same from pixels that are there already, each with its size.
    pub fn from_pixels(rest: (usize, Vec<Pixel>), largest: (usize, Vec<Pixel>)) -> Self {
        let level = |(side, mut pixels): (usize, Vec<Pixel>)| {
            pixels.resize(side * side, [0; 4]);
            Level { side, pixels }
        };
        let rest = level(rest);
        let mut grown = Vec::new();
        if largest.0 > rest.side {
            grown.push(level(largest));
            // Nothing is drawn smaller than at rest.
            while let Some(last) = grown.last()
                && last.side / 2 > rest.side
            {
                grown.push(last.halved());
            }
            grown.reverse();
        }
        Self { rest, grown }
    }

    /// What stands for an icon that is not there (yet).
    pub fn neutral(rest: usize, largest: usize) -> Self {
        Self::new(rest, largest, neutral_box)
    }

    /// Colored stripes with a soft edge, as expensive to draw as an icon can
    /// be: to measure before there are icons.
    pub fn trial(rest: usize, largest: usize) -> Self {
        Self::new(rest, largest, |side| {
            let mut pixels = neutral_box(side);
            for (index, pixel) in pixels.iter_mut().enumerate() {
                let (x, y) = (index % side, index / side);
                let edge = x.min(y).min(side - 1 - x.max(y));
                let cover = (edge as f32 / side as f32 * 8.0).min(1.0);
                let stripe = (x + y) * 12 / side % 2 == 0;
                let color = if stripe { [230, 60, 20] } else { [20, 90, 240] };
                let part = |part: u8| (f32::from(part) * cover * f32::from(pixel[3]) / 255.0) as u8;
                *pixel = [part(color[0]), part(color[1]), part(color[2]), part(255)];
            }
            pixels
        })
    }

    /// A copy for a smaller place.
    pub fn small(&self, side: usize) -> Self {
        Self {
            rest: self.level_for(side as f32).clone().scaled(side.max(1)),
            grown: Vec::new(),
        }
    }

    /// The smallest one that need not be enlarged, or else the largest.
    fn level_for(&self, side: f32) -> &Level {
        let enough = |level: &&Level| level.side as f32 >= side - 1e-3;
        Some(&self.rest)
            .filter(enough)
            .or_else(|| self.grown.iter().find(enough))
            .or(self.grown.last())
            .unwrap_or(&self.rest)
    }

    /// The side of what this would be drawn from in this size.
    pub fn side_for(&self, side: usize) -> usize {
        self.level_for(side as f32).side
    }

    /// Whether it was made for these two sizes.
    pub fn is_for(&self, rest: usize, largest: usize) -> bool {
        let grown = self.grown.last().map_or(self.rest.side, |level| level.side);
        self.rest.side == rest.max(1) && grown == largest.max(self.rest.side)
    }

    pub fn draw(&self, target: &mut Target<'_>, place: Place) {
        match target.order {
            Order::Rgba => self.draw_in::<false>(target, place),
            Order::Bgra => self.draw_in::<true>(target, place),
        }
    }

    fn draw_in<const SWAP: bool>(&self, target: &mut Target<'_>, place: Place) {
        let Place { x, y, side } = place;
        if side <= 0.0 || target.width == 0 {
            return;
        }
        let level = self.level_for(side);
        let columns = Steps::new(level, x, side, target.width);
        let rows = Steps::new(level, y, side, target.pixels.len() / 4 / target.width);
        let lines = target.pixels.as_chunks_mut::<4>().0;
        let across: Vec<(isize, u32)> = columns.places().collect();
        for (line, (row, part)) in lines
            .chunks_exact_mut(target.width)
            .skip(rows.first)
            .zip(rows.places())
        {
            let line = &mut line[columns.first..][..across.len()];
            let (upper, lower) = (level.row(row), level.row(row + 1));
            let exact = part == 0 && across.first().is_some_and(|first| first.1 == 0);
            if exact && level.side as f32 == side {
                // Whole pixels at their own size.
                let (before, from) = (-across[0].0, across[0].0);
                let line = line.iter_mut().skip(before.max(0) as usize);
                for (pixel, &color) in line.zip(upper.iter().skip(from.max(0) as usize)) {
                    put::<SWAP>(pixel, u32::from_le_bytes(color));
                }
                continue;
            }
            for (pixel, &(column, along)) in line.iter_mut().zip(&across) {
                let top = mixed(at(upper, column), at(upper, column + 1), along);
                let bottom = mixed(at(lower, column), at(lower, column + 1), along);
                put::<SWAP>(pixel, mixed(top, bottom, part));
            }
        }
    }
}

/// A gray box with round corners, seen on light and on dark plates.
fn neutral_box(side: usize) -> Vec<Pixel> {
    const COLOR: Pixel = [0x8E, 0x8E, 0x93, 0xFF];
    let size = (side as f32, side as f32);
    let pixel = |index: usize| {
        let (x, y) = (index % side, index / side);
        let point = (x as f32 + 0.5, y as f32 + 0.5);
        let cover = covered(distance(point, size, size.0 * 0.225));
        COLOR.map(|part| (f32::from(part) * cover + 0.5) as u8)
    };
    (0..side * side).map(pixel).collect()
}

/// What the pixels of the buffer show of a level, in one direction.
struct Steps {
    /// The first pixel of the buffer that shows any of it, and after the last.
    first: usize,
    end: usize,
    /// In 65536ths of a pixel of the level: where the first pixel is, counted
    /// between centers, and how far the next one is.
    start: i64,
    step: i64,
}

impl Steps {
    fn new(level: &Level, start: f32, side: f32, room: usize) -> Self {
        const ONE: f64 = 65536.0;
        let step = level.side as f64 / f64::from(side);
        // Half a pixel of the level reaches over each edge.
        let over = 0.5 / step;
        let (from, to) = (f64::from(start) - over, f64::from(start + side) + over);
        let first = ((from - 0.5).ceil().max(0.0) as usize).min(room);
        let end = ((to - 0.5).ceil().max(0.0) as usize).clamp(first, room);
        let at = (first as f64 + 0.5 - f64::from(start)) * step - 0.5;
        Self {
            first,
            end,
            start: (at * ONE).round() as i64,
            step: (step * ONE).round() as i64,
        }
    }

    /// For each pixel the one of the level before it, and how far it is from
    /// there to the next, in 256ths.
    fn places(&self) -> impl Iterator<Item = (isize, u32)> {
        (0..(self.end - self.first) as i64).map(|index| {
            let at = self.start + index * self.step + 128;
            ((at >> 16) as isize, (at >> 8 & 0xFF) as u32)
        })
    }
}

fn at(row: &[Pixel], column: isize) -> u32 {
    let pixel = usize::try_from(column).ok().and_then(|at| row.get(at));
    pixel.map_or(0, |&pixel| u32::from_le_bytes(pixel))
}

/// Every other byte of a pixel, so that two parts are computed at once.
const PAIR: u32 = 0x00FF_00FF;

/// `part` 256ths of the way from one color to the other.
fn mixed(from: u32, to: u32, part: u32) -> u32 {
    let mix = |from: u32, to: u32| (from & PAIR) * (256 - part) + (to & PAIR) * part + 0x0080_0080;
    (mix(from, to) >> 8 & PAIR) | (mix(from >> 8, to >> 8) & !PAIR)
}

/// Lays a color over a pixel of the buffer.
fn put<const SWAP: bool>(pixel: &mut Pixel, color: u32) {
    let color = if SWAP {
        color & !PAIR | (color & 0xFF) << 16 | (color >> 16 & 0xFF)
    } else {
        color
    };
    *pixel = match color >> 24 {
        0 => return,
        255 => color,
        alpha => {
            let below = u32::from_le_bytes(*pixel);
            // Divided by 255 and rounded.
            let dim = |pair: u32| {
                let pair = (pair & PAIR) * (255 - alpha) + 0x0080_0080;
                (pair + (pair >> 8 & PAIR)) >> 8 & PAIR
            };
            color + (dim(below) | dim(below >> 8) << 8)
        }
    }
    .to_le_bytes();
}

#[cfg(test)]
mod tests;
