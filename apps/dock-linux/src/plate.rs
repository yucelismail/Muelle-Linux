//! Draws the dock's plate into a buffer: the shadow, the glass with its rim,
//! dividers and the dots of open apps. Knows nothing of Wayland.
//!
//! Every shape is a rounded box or a circle, so how much of a pixel it covers
//! follows from the distance to its outline. What is expensive, the covered
//! parts at the corners and the blurred shadow, is kept per size and scale
//! (`Masks`). Colors are not: the rim's depend on both sides of the plate.

use muelle_core::{frame::DockEdge, layout::Rect};

use crate::palette::{Color, Palette, Stops, white};

/// Of the plate's thickness (`scene.rs`, `Scene::build`).
const CORNER: f32 = 0.36;

/// What the glass is for, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Form {
    /// Of the corners; `None` for that of the bar, which follows its thickness.
    pub corner: Option<f32>,
    /// Of the shadow: its standard deviation, and how far down it falls on
    /// every edge of the screen.
    pub deviation: f32,
    pub drop: f32,
}

impl Form {
    /// The shadow of `Scene::build`: blur radius 22, taken as two standard
    /// deviations.
    pub const BAR: Self = Self {
        corner: None,
        deviation: 11.0,
        drop: 8.0,
    };

    fn radius(self, length: usize, thickness: usize, scale: f32) -> f32 {
        // Follows the thickness also where the bar is shorter than that.
        let wanted = self
            .corner
            .map_or_else(|| thickness as f32 * CORNER, |corner| corner * scale);
        wanted.min(length.min(thickness) as f32 / 2.0)
    }

    /// How far the shadow reaches without its drop, in pixels.
    fn reach(self, scale: f32) -> usize {
        (3.0 * self.deviation * scale).ceil() as usize
    }
}
/// Where the rim has its four values (`GlassSurface::build`).
const RIM_PLACES: [f32; 4] = [0.0, 0.35, 0.65, 1.0];
/// Shapes whose masks are kept, of those with a middle and as many of the short
/// ones. One per screen is in use; more are only there while a short bar changes
/// its length, which must not push out those of the other screens.
const KEPT: usize = 6;

/// The radius of the plate's corners, in the same pixels as its size.
pub fn corner(plate: Area, edge: DockEdge) -> f32 {
    let (length, thickness) = turned(edge, plate.width, plate.height);
    Form::BAR.radius(length, thickness, 1.0)
}

/// The bytes of a pixel in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgba,
    Bgra,
}

/// A box in pixels of the buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// On whole pixels at rest, between them while magnification moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    /// Filled as it is.
    Separator(Rect),
    /// The place of a running app's icon: gets so many dots in a row at the
    /// screen's edge.
    Running(Rect, u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    /// Of the buffer.
    pub size: (usize, usize),
    pub plate: Area,
    pub items: &'a [Item],
    /// The side of an icon at rest.
    pub icon: usize,
    pub edge: DockEdge,
    pub scale: f32,
    pub order: Order,
    pub form: Form,
}

/// Premultiplied, each part from 0 to 255.
pub type Light = [f32; 4];

pub fn light(Color([red, green, blue, alpha]): Color) -> Light {
    let part = |value| f32::from(value) * f32::from(alpha) / 255.0;
    [part(red), part(green), part(blue), f32::from(alpha)]
}

pub fn dimmed(color: Light, by: f32) -> Light {
    color.map(|part| part * by)
}

pub fn over(top: Light, below: Light) -> Light {
    let rest = 1.0 - top[3] / 255.0;
    std::array::from_fn(|part| top[part] + below[part] * rest)
}

fn mixed(from: Light, to: Light, at: f32) -> Light {
    std::array::from_fn(|part| from[part] + (to[part] - from[part]) * at)
}

pub fn bytes(color: Light, order: Order) -> [u8; 4] {
    let [red, green, blue, alpha] = color.map(|part| (part.min(color[3]) + 0.5) as u8);
    match order {
        Order::Rgba => [red, green, blue, alpha],
        Order::Bgra => [blue, green, red, alpha],
    }
}

/// The color at a place of a gradient whose stops are read with `read`.
pub fn gradient(stops: &Stops, at: f32, read: fn(Color) -> Light) -> Light {
    let after = stops.iter().position(|&(place, _)| place >= at);
    match after {
        Some(0) => read(stops[0].1),
        Some(index) => {
            let ((from, first), (to, second)) = (stops[index - 1], stops[index]);
            mixed(read(first), read(second), (at - from) / (to - from))
        }
        None => stops.last().map_or([0.0; 4], |&(_, color)| read(color)),
    }
}

/// Premultiplied, with colors proportional to the light they give.
fn linear(Color([red, green, blue, alpha]): Color) -> Light {
    let part = |value| {
        let value = f32::from(value) / 255.0;
        let value = if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        };
        value * f32::from(alpha)
    };
    [part(red), part(green), part(blue), f32::from(alpha)]
}

/// Back from `linear`.
fn encoded(color: Light) -> Light {
    let alpha = color[3];
    if alpha <= 0.0 {
        return [0.0; 4];
    }
    let part = |value: f32| {
        let value = (value / alpha).clamp(0.0, 1.0);
        let value = if value <= 0.003_130_8 {
            value * 12.92
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        };
        value * alpha
    };
    [part(color[0]), part(color[1]), part(color[2]), alpha]
}

/// How much a shape covers of a pixel whose center has this distance to its
/// outline; negative inside.
pub fn covered(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

/// Distance of a point to the outline of a rounded box from the origin to
/// `size`.
pub fn distance(point: (f32, f32), size: (f32, f32), radius: f32) -> f32 {
    let from_core = |at: f32, length: f32| (at - length / 2.0).abs() - length / 2.0 + radius;
    let (x, y) = (from_core(point.0, size.0), from_core(point.1, size.1));
    x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius
}

/// What of a pixel belongs to the plate and to the two rings at its edge. The
/// rings are not cut at the plate's outline: that is done once, at the end.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cover {
    plate: f32,
    rim: f32,
    bevel: f32,
}

impl Cover {
    const INSIDE: Self = Self {
        plate: 1.0,
        rim: 0.0,
        bevel: 0.0,
    };
}

/// The widths of the rim and of the bevel inside it (`GlassSurface::build`).
fn strokes(scale: f32) -> (f32, f32) {
    let rim = scale.max(1.0);
    (rim, (rim * 1.75).max(1.5))
}

/// What the masks are for, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    form: Form,
    thickness: usize,
    scale: f32,
    /// Only for a bar too short to have a middle that is the same all along.
    length: Option<usize>,
}

/// One quarter of each shape; the others mirror it. The first index runs
/// across the bar, the second along it, both from the outside. The last
/// column stands for the whole middle.
#[derive(Clone, Debug)]
struct Masks {
    shape: Shape,
    covers: Grid<Cover>,
    /// Begins `reach` outside the plate. Where the plate throws it, without
    /// the drop.
    shadow: Grid<f32>,
    reach: usize,
}

#[derive(Clone, Debug)]
struct Grid<T> {
    columns: usize,
    cells: Vec<T>,
}

impl<T: Copy> Grid<T> {
    fn new(rows: usize, columns: usize, cell: impl Fn(usize, usize) -> T) -> Self {
        let cells = (0..rows)
            .flat_map(|row| (0..columns).map(move |column| (row, column)))
            .map(|(row, column)| cell(row, column))
            .collect();
        Self { columns, cells }
    }

    fn row(&self, row: usize) -> &[T] {
        &self.cells[row * self.columns..][..self.columns]
    }
}

/// The nearer end: 0 for the first and the last of `length` pixels.
fn folded(at: usize, length: usize) -> usize {
    at.min(length - 1 - at)
}

fn center(at: usize) -> f32 {
    at as f32 + 0.5
}

impl Masks {
    /// Pixels from the end after which neither the corner nor the end itself
    /// shows, in the plate or in its shadow.
    fn end(form: Form, thickness: usize, scale: f32) -> usize {
        let (rim, bevel) = strokes(scale);
        let corner = form.radius(usize::MAX, thickness, scale);
        corner.max(rim + bevel + 1.0).ceil() as usize + form.reach(scale) + 1
    }

    fn shape(form: Form, length: usize, thickness: usize, scale: f32) -> Shape {
        let short = length < 2 * Self::end(form, thickness, scale);
        Shape {
            form,
            thickness,
            scale,
            length: short.then_some(length),
        }
    }

    fn new(shape: Shape) -> Self {
        let Shape {
            form,
            thickness,
            scale,
            ..
        } = shape;
        let end = Self::end(form, thickness, scale);
        // Any length with a middle gives the same quarter.
        let length = shape.length.unwrap_or(2 * end);
        let size = (length as f32, thickness as f32);
        let radius = form.radius(length, thickness, scale);
        let (rim, bevel) = strokes(scale);
        let (rows, columns) = (thickness.div_ceil(2), length.div_ceil(2));
        let covers = Grid::new(rows, columns, |across, along| {
            let distance = distance((center(along), center(across)), size, radius);
            let inside_rim = covered(distance + rim);
            Cover {
                plate: covered(distance),
                rim: 1.0 - inside_rim,
                bevel: inside_rim - covered(distance + rim + bevel),
            }
        });
        let reach = form.reach(scale);
        let weights = weights(form.deviation * scale, reach);
        // Blurred along the bar, then across it. `at` counts from `reach`
        // outside the plate, and so does the first weight.
        let seen = |at: usize, length: usize| at.saturating_sub(2 * reach)..(at + 1).min(length);
        let along = Grid::new(rows, columns + reach, |across, at| {
            let row = covers.row(across);
            seen(at, length)
                .map(|from| row[folded(from, length)].plate * weights[at - from])
                .sum::<f32>()
        });
        // Row by row, which is much faster than each sum by itself.
        let mut shadow = Grid::new(rows + reach, columns + reach, |_, _| 0.0);
        for (at, line) in shadow.cells.chunks_exact_mut(shadow.columns).enumerate() {
            for from in seen(at, thickness) {
                let weight = weights[at - from];
                for (sum, value) in line.iter_mut().zip(along.row(folded(from, thickness))) {
                    *sum += value * weight;
                }
            }
        }
        Self {
            shape,
            covers,
            shadow,
            reach,
        }
    }
}

/// Of a bell curve, for the pixels up to `reach` to either side.
fn weights(deviation: f32, reach: usize) -> Vec<f32> {
    let mut weights: Vec<f32> = (0..=2 * reach)
        .map(|at| {
            let away = (at as f32 - reach as f32) / deviation;
            (-0.5 * away * away).exp()
        })
        .collect();
    let sum: f32 = weights.iter().sum();
    for weight in &mut weights {
        *weight /= sum;
    }
    weights
}

/// Draws plates and remembers what they have in common.
#[derive(Debug, Default)]
pub struct Painter {
    /// The one used last is at the end.
    masks: Vec<Masks>,
}

impl Painter {
    /// Fills the whole buffer.
    pub fn draw(&mut self, pixels: &mut [u8], scene: &Scene, palette: &Palette) {
        let Area { width, height, .. } = scene.plate;
        if width == 0 || height == 0 {
            pixels.fill(0);
            return;
        }
        let (length, thickness) = turned(scene.edge, width, height);
        let masks = self.masks(Masks::shape(scene.form, length, thickness, scene.scale));
        Plate::new(masks, scene, palette).draw(pixels);
    }

    fn masks(&mut self, shape: Shape) -> &Masks {
        let index = match self.masks.iter().position(|masks| masks.shape == shape) {
            Some(index) => index,
            None => {
                let short = shape.length.is_some();
                let like = |masks: &Masks| masks.shape.length.is_some() == short;
                if self.masks.iter().filter(|masks| like(masks)).count() == KEPT
                    && let Some(oldest) = self.masks.iter().position(like)
                {
                    self.masks.remove(oldest);
                }
                self.masks.push(Masks::new(shape));
                self.masks.len() - 1
            }
        };
        self.masks[index..].rotate_left(1);
        &self.masks[self.masks.len() - 1]
    }
}

/// The pixels that a length has a part in, of `room`.
fn pixels_of(start: f32, length: f32, room: usize) -> std::ops::Range<usize> {
    let end = ((start + length).ceil() as usize).min(room);
    (start as usize).min(end)..end
}

/// How much of a pixel lies in a length.
fn overlap(at: usize, start: f32, length: f32) -> f32 {
    let at = at as f32;
    ((start + length).min(at + 1.0) - start.max(at)).clamp(0.0, 1.0)
}

/// Along and across the bar from x and y, and back.
fn turned<T>(edge: DockEdge, x: T, y: T) -> (T, T) {
    if edge.is_vertical() { (y, x) } else { (x, y) }
}

/// The glass without its rings, which changes in one direction only.
enum Base {
    /// One color for each row of the plate.
    Rows(Vec<Light>),
    Columns(Vec<Light>),
}

struct Plate<'a> {
    masks: &'a Masks,
    scene: &'a Scene<'a>,
    base: Base,
    /// By depth; empty without a lens.
    bevel: Vec<Light>,
    /// Alpha of the rim at `RIM_PLACES`.
    rim: [f32; 4],
    shadow: Light,
    separator: Light,
    dot: Light,
    ring: Light,
    drop: usize,
}

impl<'a> Plate<'a> {
    fn new(masks: &'a Masks, scene: &'a Scene<'a>, palette: &'a Palette) -> Self {
        let Area { width, height, .. } = scene.plate;
        let (_, thickness) = turned(scene.edge, width, height);
        // From the side that faces the screen to its edge, as
        // `reflection_axis`. In pixels from the plate's left or top.
        let depth = |at: usize| match scene.edge {
            DockEdge::Bottom | DockEdge::Right => center(at),
            DockEdge::Left => thickness as f32 - center(at),
        };
        let tint = light(palette.tint);
        let sheen = |at: f32, end: f32| {
            let stops = [(0.0, white(palette.sheen)), (end, white(0))];
            gradient(&stops, at, light)
        };
        let (base, bevel) = match palette.lens {
            Some(lens) => {
                let colors = (0..thickness)
                    .map(|at| {
                        let at = depth(at) / thickness as f32;
                        let coated = over(gradient(lens.coating, at, light), tint);
                        over(sheen(at, 0.12), coated)
                    })
                    .collect();
                let base = if scene.edge.is_vertical() {
                    Base::Columns(colors)
                } else {
                    Base::Rows(colors)
                };
                // This gradient spans the middle line of its own ring.
                let (rim, stroke) = strokes(scene.scale);
                let inset = rim + stroke / 2.0;
                let span = (thickness as f32 - 2.0 * inset).max(1.0);
                let bevel = (0..thickness)
                    .map(|at| {
                        let at = ((depth(at) - inset) / span).clamp(0.0, 1.0);
                        encoded(gradient(lens.bevel, at, linear))
                    })
                    .collect();
                (base, bevel)
            }
            None => {
                let colors = (0..height)
                    .map(|y| over(sheen(center(y) / height as f32, 0.55), tint))
                    .collect();
                (Base::Rows(colors), Vec::new())
            }
        };
        Self {
            masks,
            scene,
            base,
            bevel,
            rim: palette.rim.map(f32::from),
            shadow: light(palette.shadow),
            separator: light(palette.separator),
            dot: light(palette.indicator),
            ring: light(palette.ring),
            drop: (scene.form.drop * scene.scale).round() as usize,
        }
    }

    fn draw(&self, pixels: &mut [u8]) {
        let (columns, rows) = self.scene.size;
        let plate = self.scene.plate;
        for y in 0..rows {
            let (before, rest) = pixels.split_at_mut(y * columns * 4);
            let line = rest[..columns * 4].as_chunks_mut::<4>().0;
            if !(plate.y..plate.y + plate.height).contains(&y) {
                self.shadow_row(line, y, 0, columns);
            } else if self.repeats(y) {
                let last = &before[(y - 1) * columns * 4..];
                line.copy_from_slice(last.as_chunks::<4>().0);
                self.change_row(line, y);
            } else {
                self.shadow_row(line, y, 0, plate.x);
                self.plate_row(line, y);
                self.shadow_row(line, y, plate.x + plate.width, columns);
            }
        }
        for &item in self.scene.items {
            let area = self.drawn_area(item);
            // The ring is around that. In a crowded dock it is cut where the
            // plate ends.
            let more = match item {
                Item::Running(..) if self.ring[3] > 0.0 && area.width > 0.0 => self.ring_width(),
                _ => 0.0,
            };
            let down = pixels_of(area.y - more, area.height + 2.0 * more, rows);
            let across = pixels_of(area.x - more, area.width + 2.0 * more, columns);
            for y in down.start.max(plate.y)..down.end.min(plate.y + plate.height) {
                for x in across.start.max(plate.x)..across.end.min(plate.x + plate.width) {
                    let color = self.color(x, y, Some((item, area)));
                    pixels[(y * columns + x) * 4..][..4]
                        .copy_from_slice(&bytes(color, self.scene.order));
                }
            }
        }
    }

    /// Whether a side dock's row differs from the one before only as
    /// `change_row` says: both are far from the ends, also from those of the
    /// shadow.
    fn repeats(&self, y: usize) -> bool {
        let Area { y: top, height, .. } = self.scene.plate;
        let end = self.masks.covers.columns;
        self.scene.edge.is_vertical() && y >= top + self.drop + end && y + end <= top + height
    }

    /// Along a side dock only the rim changes, and the glass where it is not
    /// a lens.
    fn change_row(&self, line: &mut [[u8; 4]], y: usize) {
        let Area {
            x, y: top, width, ..
        } = self.scene.plate;
        let rim = (0..width.div_ceil(2))
            .take_while(|&at| self.cover(at, y - top).rim > 0.0)
            .count();
        // On a very thin bar the rim is all there is.
        if let Base::Rows(colors) = &self.base
            && 2 * rim < width
        {
            let color = bytes(colors[y - top], self.scene.order);
            line[x + rim..x + width - rim].fill(color);
        }
        for at in (0..rim).chain((width - rim).max(rim)..width) {
            line[x + at] = bytes(self.color(x + at, y, None), self.scene.order);
        }
    }

    /// The part of the row from `from` to `to`, where there is no plate; from
    /// left to right.
    fn shadow_row(&self, line: &mut [[u8; 4]], y: usize, from: usize, to: usize) {
        let Area { x, width, .. } = self.scene.plate;
        let reach = self.masks.reach;
        let first = x.saturating_sub(reach).clamp(from, to);
        let last = (x + width + reach).clamp(first, to);
        line[from..first].fill([0; 4]);
        line[last..to].fill([0; 4]);
        // Between the ends every pixel is the same.
        let end = self.masks.covers.columns;
        let same = if self.scene.edge.is_vertical() {
            last..last
        } else {
            let start = (x + end - 1).clamp(first, last);
            start..(x + width + 1 - end).clamp(start, last)
        };
        let color = |x| bytes(self.shadow(x, y), self.scene.order);
        for at in (first..same.start).chain(same.end..last) {
            // The right end mirrors the left one, which is there by now.
            line[at] = match (2 * x + width - 1).checked_sub(at) {
                Some(mirrored) if mirrored < at => line[mirrored],
                _ => color(at),
            };
        }
        if !same.is_empty() {
            line[same.clone()].fill(color(same.start));
        }
    }

    fn plate_row(&self, line: &mut [[u8; 4]], y: usize) {
        let Area {
            x, y: top, width, ..
        } = self.scene.plate;
        let middle = width.div_ceil(2);
        let color = |at| bytes(self.color(x + at, y, None), self.scene.order);
        // Up to where the rings and the corner reach.
        let plain = (0..self.masks.covers.columns.min(middle))
            .find(|&at| self.cover(at, y - top) == Cover::INSIDE);
        // Failing that, up to where the ends no longer show: the bevel is the
        // same from there on, the rim is not.
        let end = self.masks.covers.columns - 1;
        let even =
            !self.scene.edge.is_vertical() && end < middle && self.cover(end, y - top).rim <= 0.0;
        let ends = plain.or(even.then_some(end)).unwrap_or(middle);
        for at in (0..ends).chain((width - ends).max(ends)..width) {
            line[x + at] = color(at);
        }
        if ends == middle {
            return;
        }
        let inside = &mut line[x + ends..x + width - ends];
        match &self.base {
            Base::Columns(colors) => {
                for (pixel, &color) in inside.iter_mut().zip(&colors[ends..]) {
                    *pixel = bytes(color, self.scene.order);
                }
            }
            Base::Rows(_) => inside.fill(color(ends)),
        }
    }

    /// At a pixel of the plate, counted from its corner.
    fn cover(&self, x: usize, y: usize) -> Cover {
        let Area { width, height, .. } = self.scene.plate;
        let (along, across) = turned(self.scene.edge, folded(x, width), folded(y, height));
        let row = self.masks.covers.row(across);
        row[along.min(row.len() - 1)]
    }

    fn shadow(&self, x: usize, y: usize) -> Light {
        let Area {
            x: left,
            y: top,
            width,
            height,
        } = self.scene.plate;
        let reach = self.masks.reach;
        // Counted from `reach` outside the plate; `None` past the shadow.
        let place = |at: usize, start: usize, length: usize| {
            let at = (at + reach).checked_sub(start)?;
            let length = length + 2 * reach;
            (at < length).then(|| folded(at, length))
        };
        let (Some(x), Some(y)) = (place(x, left, width), place(y, top + self.drop, height)) else {
            return [0.0; 4];
        };
        let (along, across) = turned(self.scene.edge, x, y);
        let row = self.masks.shadow.row(across);
        dimmed(self.shadow, row[along.min(row.len() - 1)])
    }

    /// Any pixel of the plate. All layers come first, uncut, and then the
    /// outline cuts them once: cut one by one, the shadow would shine through
    /// at the edge as a pale line.
    fn color(&self, x: usize, y: usize, item: Option<(Item, Rect)>) -> Light {
        let plate = self.scene.plate;
        let (column, row) = (x - plate.x, y - plate.y);
        let cover = self.cover(column, row);
        let mut color = match &self.base {
            Base::Rows(colors) => colors[row],
            Base::Columns(colors) => colors[column],
        };
        if cover.bevel > 0.0 {
            let (_, depth) = turned(self.scene.edge, column, row);
            if let Some(&bevel) = self.bevel.get(depth) {
                color = over(dimmed(bevel, cover.bevel), color);
            }
        }
        if cover.rim > 0.0 {
            let along = center(column) / plate.width as f32 + center(row) / plate.height as f32;
            color = over(dimmed(self.rim(along / 2.0), cover.rim), color);
        }
        match item {
            Some((Item::Separator(_), line)) => {
                let cover = overlap(x, line.x, line.width) * overlap(y, line.y, line.height);
                color = over(dimmed(self.separator, cover), color);
            }
            Some((Item::Running(..), row)) => {
                let radius = row.width.min(row.height) / 2.0;
                // From the middle of the dot that is the nearest.
                let from = |at: usize, start: f32, length: f32| {
                    let from = at as f32 - start + 0.5 - radius;
                    let step = radius.mul_add(2.0, self.dot_gap());
                    let last = ((length - 2.0 * radius) / step).round().max(0.0);
                    (from / step).round().clamp(0.0, last).mul_add(-step, from)
                };
                let (x, y) = (from(x, row.x, row.width), from(y, row.y, row.height));
                let distance = x.hypot(y) - radius;
                let ring = covered(distance - self.ring_width());
                color = over(dimmed(self.ring, ring), color);
                color = over(dimmed(self.dot, covered(distance)), color);
            }
            None => {}
        }
        if cover.plate < 1.0 {
            mixed(self.shadow(x, y), color, cover.plate)
        } else {
            color
        }
    }

    /// White, so that it is the same in every color space.
    fn rim(&self, at: f32) -> Light {
        let after = RIM_PLACES.iter().position(|&place| place >= at);
        let index = after.unwrap_or(RIM_PLACES.len() - 1).max(1);
        let (from, to) = (RIM_PLACES[index - 1], RIM_PLACES[index]);
        let (first, second) = (self.rim[index - 1], self.rim[index]);
        [first + (second - first) * (at - from) / (to - from); 4]
    }

    /// Around a dot: less than there is between it and the end of the plate.
    fn ring_width(&self) -> f32 {
        self.scene.scale.round().max(1.0)
    }

    /// Between two dots of an icon.
    fn dot_gap(&self) -> f32 {
        (3.0 * self.scene.scale).round()
    }

    /// What is drawn of an item, all of it on the plate.
    fn drawn_area(&self, item: Item) -> Rect {
        let plate = self.scene.plate;
        let area = match item {
            Item::Separator(area) => area,
            Item::Running(icon, dots) => {
                // `indicator_size` and `indicator_edge_margin` of `scene.rs`.
                let size = (4.0 * self.scene.scale).round().max(1.0);
                let margin = (2.0 * self.scene.scale).round();
                // On whole pixels at rest, as everything else, and in motion
                // as far from the middle as there, or it would jump.
                // Never wider than the icon, or in a crowded dock they would
                // be on those of the next one.
                let room = icon.width.max(icon.height) + self.dot_gap();
                let room = (room / (size + self.dot_gap())).floor();
                let dots = f32::from(dots).min(room).max(1.0);
                let row = dots.mul_add(size, (dots - 1.0) * self.dot_gap());
                let aside = (self.scene.icon % 2) as f32 / 2.0 + (row / 2.0).floor();
                let centered = |start: f32, length: f32| start + length / 2.0 - aside;
                let far = |start: usize, length: usize| (start + length) as f32 - margin - size;
                let (x, y) = match self.scene.edge {
                    DockEdge::Bottom => (centered(icon.x, icon.width), far(plate.y, plate.height)),
                    DockEdge::Left => (plate.x as f32 + margin, centered(icon.y, icon.height)),
                    DockEdge::Right => (far(plate.x, plate.width), centered(icon.y, icon.height)),
                };
                let (width, height) = if self.scene.edge.is_vertical() {
                    (size, row)
                } else {
                    (row, size)
                };
                Rect {
                    x,
                    y,
                    width,
                    height,
                }
            }
        };
        let inside = |start: f32, length: f32, from: usize, room: usize| {
            start >= from as f32 && start + length <= (from + room) as f32
        };
        if inside(area.x, area.width, plate.x, plate.width)
            && inside(area.y, area.height, plate.y, plate.height)
        {
            area
        } else {
            // A bar this small has no use for it.
            Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            }
        }
    }
}

#[cfg(test)]
mod tests;
