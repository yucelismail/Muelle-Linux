//! The apps of a group, unfolded beside its icon (`group_view.rs` in
//! `apps/dock/src`): a fan of icons with their names going up from it or, where
//! that has no room and beside a dock on a side, a grid on a piece of glass.

use std::{
    borrow::Cow,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use muelle_core::frame::DockEdge;
use muelle_wayland::{Kept, MenuLayout, MenuPlace, Taken};

use crate::{
    label::{
        Text,
        pill::{self, Pill},
    },
    menu::MenuAction,
    palette::{Color, Palette, rgba, white},
    picture::{Picture, Pixel, Place, Target},
    plate::{Area, Form, Order, Painter, Scene, covered, distance},
};

/// From the icon of the group, or from the bar, to the surface. The lowest
/// highlight has room on that.
const LIFT: u32 = 8;
const MARGIN: f32 = 12.0;
/// Room between two apps of a fan, the widest label, and what is between that
/// and its icon.
const FAN_SPACING: f32 = 14.0;
const FAN_LABEL_MAX: f32 = 220.0;
const FAN_LABEL_GAP: f32 = 10.0;
/// How far the top of the fan bends to the right, in icons.
const FAN_CURVE: f32 = 0.6;
/// More apps than this make a grid.
const FAN_MAX: usize = 10;
const GRID_PADDING: f32 = 16.0;
const GRID_CELL_MIN: f32 = 92.0;
const GRID_ICON_TOP: f32 = 8.0;
const GRID_TEXT: f32 = 20.0;
/// Beside an icon, for the dot of an open app.
const DOT_ROOM: f32 = 10.0;
const DOT_SIZE: f32 = 5.0;
/// How far the highlight goes around an icon, and its color.
const GLOW: f32 = 6.0;
const GLOW_COLOR: Color = rgba(80, 150, 255, 80);
const OPEN_SECONDS: f32 = 0.22;
/// Each app begins a little after the one before it, but the last one of many
/// no later than this.
const STAGGER_SECONDS: f32 = 0.025;
const LAST_BEGINS: f32 = 0.25;
/// How far a grid comes out of the dock.
const RISE: f32 = 24.0;
/// Where a name that is too long fades out.
const FADE: f32 = 14.0;
/// Of the grid's glass; its shadow is that of a menu.
const FORM: Form = Form {
    corner: Some(18.0),
    deviation: 6.0,
    drop: 5.0,
};
const SHADOW: (u32, u32, u32) = (18, 13, 23);

/// An app of the group, as it was when that was opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub app: Arc<str>,
    pub name: Arc<str>,
    pub icon: Option<Arc<str>>,
    pub running: bool,
}

/// Where an app is, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    /// The corner of its icon.
    icon: (f32, f32),
    /// All that belongs to it: corner and size.
    all: (f32, f32, f32, f32),
}

pub struct View {
    members: Vec<Member>,
    edge: DockEdge,
    fan: bool,
    /// The side of an icon.
    icon: f32,
    /// How wide the label of each app is. Without its text there is none.
    labels: Vec<Option<f32>>,
    size: (f32, f32),
    spots: Vec<Spot>,
    /// Those of a grid that has all the height it was to have.
    whole: Vec<Spot>,
    opened: Option<Instant>,
    /// Since when it folds up again, and how far it had come before.
    folds: Option<(Instant, Duration)>,
    /// The app that has been dragged out of it.
    taken: Option<usize>,
}

/// What the drawing takes its colors from.
pub struct Colors {
    pub glass: Palette,
    pub light: bool,
    pub label: (Color, Color),
    pub ink: Color,
}

pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub size: (usize, usize),
    pub plate: Area,
    pub highlighted: Option<usize>,
    pub scale: f32,
    pub order: Order,
}

impl View {
    /// `text` has the names that are known already.
    pub fn new<'a>(
        members: Vec<Member>,
        place: &MenuPlace,
        text: impl Fn(&str) -> Option<&'a Text>,
    ) -> Self {
        let mut view = Self {
            edge: place.edge,
            fan: false,
            icon: place.icon as f32,
            labels: Vec::new(),
            size: (0.0, 0.0),
            spots: Vec::new(),
            whole: Vec::new(),
            opened: None,
            folds: None,
            taken: None,
            members,
        };
        view.measure(place.scale as f32 / 120.0, text);
        let (width, height) = (place.room.0 as f32, place.room.1 as f32);
        let lift = LIFT as f32;
        if place.edge.is_vertical() {
            view.grid((width - lift - MARGIN, 2.0f32.mul_add(-MARGIN, height)));
            return view;
        }
        let height = height - lift - MARGIN;
        let count = view.members.len();
        let pitch = view.icon + FAN_SPACING;
        let fits = ((height - GLOW - view.icon) / pitch).floor().max(-1.0) + 1.0;
        if count <= FAN_MAX.min(fits as usize) && view.fan_width() <= width {
            view.fan = true;
            let rows = count.saturating_sub(1) as f32;
            view.unfold(rows.mul_add(pitch, view.icon + MARGIN + GLOW));
        } else {
            view.grid((2.0f32.mul_add(-MARGIN, width), height));
        }
        view
    }

    /// Takes the apps as they are now. They stay in their places, so there must
    /// be the same ones; what they look like may be new.
    pub fn follow(&mut self, members: Vec<Member>) -> Kept {
        let same = |(old, new): (&Member, &Member)| old.app == new.app && old.name == new.name;
        if members == self.members {
            Kept::Same
        } else if members.len() == self.members.len() && self.members.iter().zip(&members).all(same)
        {
            self.members = members;
            Kept::Redrawn
        } else {
            Kept::Gone
        }
    }

    /// Takes how wide the names are.
    fn measure<'a>(&mut self, scale: f32, text: impl Fn(&str) -> Option<&'a Text>) {
        let label = |member: &Member| {
            let wide = text(&member.name)?.width as f32 / scale;
            Some(2.0f32.mul_add(pill::PAD.0, wide).min(FAN_LABEL_MAX))
        };
        self.labels = self.members.iter().map(label).collect();
    }

    /// Where the middle of a fan's lowest icon is.
    fn center(&self) -> f32 {
        self.icon / 2.0 + FAN_LABEL_GAP + FAN_LABEL_MAX + MARGIN
    }

    fn fan_width(&self) -> f32 {
        FAN_CURVE.mul_add(self.icon, self.center()) + self.icon / 2.0 + DOT_ROOM + MARGIN
    }

    /// The first app is right above the group; the others go up, and bend to
    /// the right, with their names on the left.
    fn unfold(&mut self, height: f32) {
        let (icon, center) = (self.icon, self.center());
        let last = self.members.len().saturating_sub(1).max(1) as f32;
        let curve = FAN_CURVE * icon;
        // Closer together where the compositor leaves less room.
        let pitch = ((height - icon - MARGIN - GLOW) / last).clamp(1.0, icon + FAN_SPACING);
        let spot = |index: usize| {
            let along = index as f32 / last;
            let left = (curve * along).mul_add(along, center - icon / 2.0);
            let top = (index as f32).mul_add(-pitch, height - GLOW - icon);
            let start = left - FAN_LABEL_GAP - FAN_LABEL_MAX;
            Spot {
                icon: (left, top),
                all: (
                    start,
                    top - GLOW,
                    left + icon + DOT_ROOM - start,
                    2.0f32.mul_add(GLOW, icon),
                ),
            }
        };
        self.spots = (0..self.members.len()).map(spot).collect();
        self.size = (self.fan_width(), height);
    }

    /// Rows of cells. Apps that would not fit on the screen are left out.
    fn grid(&mut self, (width, height): (f32, f32)) {
        let (icon, count) = (self.icon, self.members.len());
        let cell = (
            (icon * 1.8).max(GRID_CELL_MIN).round(),
            (2.0f32.mul_add(GRID_ICON_TOP, icon) + GRID_TEXT).round(),
        );
        let most = |room: f32, cell: f32| {
            (2.0f32.mul_add(-GRID_PADDING, room) / cell)
                .floor()
                .max(1.0) as usize
        };
        let (columns, rows) = (most(width, cell.0), most(height, cell.1));
        let columns = ((count as f32).sqrt().ceil() as usize)
            .max(count.div_ceil(rows))
            .clamp(1, columns);
        let shown = count.min(columns.saturating_mul(rows));
        let around = |cells: usize, cell: f32| (cells as f32).mul_add(cell, 2.0 * GRID_PADDING);
        self.size = (
            around(columns, cell.0),
            around(shown.div_ceil(columns).max(1), cell.1),
        );
        let spot = |index: usize| {
            let left = ((index % columns) as f32).mul_add(cell.0, GRID_PADDING);
            let top = ((index / columns) as f32).mul_add(cell.1, GRID_PADDING);
            Spot {
                icon: (left + (cell.0 - icon) / 2.0, top + GRID_ICON_TOP),
                all: (left, top, cell.0, cell.1),
            }
        };
        self.spots = (0..shown).map(spot).collect();
        self.whole.clone_from(&self.spots);
    }

    pub fn layout(&self) -> MenuLayout {
        let range = |from: f32, length: f32| -> Range<u32> {
            from.round().max(0.0) as u32..(from + length).round().max(0.0) as u32
        };
        let spots = self.spots.iter();
        // Beside a label there is nothing to click on, nor where one is still
        // to come.
        let columns = spots.clone().zip(&self.labels).map(|(spot, label)| {
            let (left, _, width, _) = spot.all;
            let label = label.map_or(0.0, |label| label + FAN_LABEL_GAP);
            let beside = if self.fan {
                FAN_LABEL_MAX + FAN_LABEL_GAP - label
            } else {
                0.0
            };
            range(left + beside, width - beside)
        });
        MenuLayout {
            size: (self.size.0.ceil() as u32, self.size.1.ceil() as u32),
            columns: Some(columns.collect()),
            // A grid is on a plate.
            loose: self.fan,
            rows: spots.map(|spot| range(spot.all.1, spot.all.3)).collect(),
            shadow: if self.fan { (0, 0, 0) } else { SHADOW },
            gap: LIFT,
            center: self.fan.then(|| self.center().round() as u32),
        }
    }

    /// It can only be this high, or again as high as it was to be.
    pub fn fit(&mut self, height: u32) -> MenuLayout {
        if self.fan {
            self.unfold(height as f32);
        } else {
            self.size.1 = height as f32;
            let fits = |spot: &&Spot| spot.all.1 + spot.all.3 <= self.size.1;
            self.spots = self.whole.iter().take_while(fits).copied().collect();
        }
        self.layout()
    }

    pub fn action(&self, index: usize) -> Option<MenuAction> {
        let member = self.members.get(index)?;
        Some(MenuAction::Member {
            app: Arc::clone(&member.app),
            name: Arc::clone(&member.name),
            icon: member.icon.clone(),
        })
    }

    /// What a drag takes along by this app.
    pub fn takes(&self, index: usize) -> Option<Taken> {
        let (member, spot) = (self.members.get(index)?, self.spots.get(index)?);
        Some(Taken {
            key: Arc::clone(&member.app),
            icon: spot.icon,
            side: self.icon,
        })
    }

    /// From now on it is drawn as it was while it unfolded, backwards. Returns
    /// whether there is anything of it.
    pub fn fold(&mut self, taken: Option<usize>) -> bool {
        let Some(opened) = self.opened else {
            return false;
        };
        let come = opened.elapsed().min(self.takes_in_all());
        self.folds = Some((Instant::now(), come));
        self.taken = taken;
        true
    }

    /// When this app begins, in seconds.
    fn begins(&self, index: usize) -> f32 {
        let last = self.spots.len().saturating_sub(1).max(1) as f32;
        index as f32 * STAGGER_SECONDS.min(LAST_BEGINS / last)
    }

    /// Until the last app is in its place.
    fn takes_in_all(&self) -> Duration {
        let last = self.begins(self.spots.len().saturating_sub(1));
        Duration::from_secs_f32(last + OPEN_SECONDS)
    }

    /// The side of its icons in pixels.
    pub fn icon_side(&self, scale: f32) -> usize {
        (self.icon * scale).round() as usize
    }

    /// The radius of its corners in pixels, if there is glass.
    pub fn corner(&self, scale: f32) -> Option<f32> {
        FORM.corner
            .filter(|_| !self.fan)
            .map(|corner| corner * scale)
    }

    /// Fills every pixel. Returns whether it still unfolds, or folds. `layout` then has
    /// the places of the names as they were drawn.
    pub fn draw<'a>(
        &mut self,
        painter: &mut Painter,
        canvas: Canvas<'_>,
        colors: &Colors,
        text: impl Fn(&str) -> Option<&'a Text>,
        icon: impl Fn(&str) -> Option<&'a Picture>,
    ) -> bool {
        let opened = self.opened.get_or_insert_with(Instant::now).elapsed();
        self.measure(canvas.scale, &text);
        if let Some((since, come)) = self.folds {
            let left = come.saturating_sub(since.elapsed());
            self.draw_at(left, painter, canvas, colors, text, icon);
            return !left.is_zero();
        }
        self.draw_at(opened, painter, canvas, colors, text, icon)
    }

    fn draw_at<'a>(
        &self,
        elapsed: Duration,
        painter: &mut Painter,
        canvas: Canvas<'_>,
        colors: &Colors,
        text: impl Fn(&str) -> Option<&'a Text>,
        icon: impl Fn(&str) -> Option<&'a Picture>,
    ) -> bool {
        let (scale, elapsed) = (canvas.scale, elapsed.as_secs_f32());
        let eased = |index: usize| {
            let since = elapsed - self.begins(index);
            1.0 - (1.0 - (since / OPEN_SECONDS).clamp(0.0, 1.0)).powi(3)
        };
        canvas.pixels.fill(0);
        if !self.fan {
            let scene = Scene {
                size: canvas.size,
                plate: canvas.plate,
                items: &[],
                icon: 0,
                edge: DockEdge::Bottom,
                scale,
                order: Order::Rgba,
                form: FORM,
            };
            painter.draw(canvas.pixels, &scene, &colors.glass);
            let shown = part(eased(0));
            if shown < 255 {
                for pixel in canvas.pixels.as_chunks_mut::<4>().0 {
                    *pixel = pill::scaled(*pixel, shown);
                }
            }
        }
        // Each layer takes the memory of the one before. It is so much that the
        // allocator would get it from the system every time.
        let mut memory = Vec::new();
        for (index, (member, spot)) in self.members.iter().zip(&self.spots).enumerate() {
            if self.taken == Some(index) {
                continue;
            }
            let shown = eased(index);
            let lit = canvas.highlighted == Some(index);
            let name = text(&member.name);
            let picture = member.icon.as_deref().and_then(&icon);
            let seen = (lit, name, picture);
            let layer = self.layer(memory, member, spot, seen, colors, scale);
            // A fan comes out of the group's icon, a grid a little way.
            let (x, y) = spot.icon;
            let from = match (self.fan, self.edge) {
                (true, _) => (
                    self.center() - self.icon / 2.0,
                    self.size.1 + LIFT as f32 - self.icon,
                ),
                (_, DockEdge::Bottom) => (x, y + RISE),
                (_, DockEdge::Left) => (x - RISE, y),
                (_, DockEdge::Right) => (x + RISE, y),
            };
            let away = ((from.0 - x) * (1.0 - shown), (from.1 - y) * (1.0 - shown));
            let pixels = |at: f32, plate: usize| (at * scale).round() as isize + plate as isize;
            let at = (
                pixels(spot.all.0 + away.0, canvas.plate.x),
                pixels(spot.all.1 + away.1, canvas.plate.y),
            );
            // What is around the plate is the shadow's.
            layer.lay_on(canvas.pixels, canvas.size.0, canvas.plate, at, part(shown));
            memory = layer.pixels;
        }
        if canvas.order == Order::Bgra {
            for pixel in canvas.pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        elapsed < self.takes_in_all().as_secs_f32()
    }

    /// All that belongs to an app.
    fn layer(
        &self,
        memory: Vec<Pixel>,
        member: &Member,
        spot: &Spot,
        (lit, name, picture): (bool, Option<&Text>, Option<&Picture>),
        colors: &Colors,
        scale: f32,
    ) -> Layer {
        let (left, top, width, height) = spot.all;
        let mut layer = Layer::within(
            memory,
            (width * scale).ceil() as usize,
            (height * scale).ceil() as usize,
        );
        let side = (self.icon * scale).round();
        let (x, y) = (
            ((spot.icon.0 - left) * scale).round(),
            ((spot.icon.1 - top) * scale).round(),
        );
        if lit {
            let glow = GLOW * scale;
            let around = 2.0f32.mul_add(glow, side);
            layer.shape((x - glow, y - glow, around), around * 0.24, GLOW_COLOR);
        }
        let mut target = Target {
            pixels: layer.pixels.as_flattened_mut(),
            width: layer.width,
            order: Order::Rgba,
        };
        let place = Place { x, y, side };
        match picture {
            Some(picture) => picture.draw(&mut target, place),
            None => layer.shape((x, y, side), side * 0.2, rgba(128, 128, 128, 120)),
        }
        if member.running {
            let dot = (DOT_SIZE * scale).round();
            let at = (
                3.0f32.mul_add(scale, x + side),
                y + ((side - dot) / 2.0).round(),
            );
            let color = if colors.light {
                rgba(0, 0, 0, 170)
            } else {
                white(215)
            };
            layer.shape((at.0, at.1, dot), dot / 2.0, color);
        }
        let whole = Area {
            x: 0,
            y: 0,
            width: layer.width,
            height: layer.pixels.len() / layer.width,
        };
        let Some(name) = name else {
            return layer;
        };
        if self.fan {
            let most = 2.0f32.mul_add(-pill::PAD.0, FAN_LABEL_MAX) * scale;
            let name = shortened(name, most as usize, scale);
            let (width, height) = pill::plate(&name, scale);
            let pill = Pill {
                width,
                plate: Area {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
                // Without an arrow.
                tip: (-1e4, -1e4),
                arrow: 0.0,
                edge: DockEdge::Bottom,
                scale,
                order: Order::Rgba,
            };
            let mut label = Layer::new(width, height);
            pill.draw(label.pixels.as_flattened_mut(), &name, colors.label);
            let left = FAN_LABEL_GAP.mul_add(-scale, x).round() - width as f32;
            let top = ((side - height as f32) / 2.0).round() + y;
            label.lay_on(
                layer.pixels.as_flattened_mut(),
                layer.width,
                whole,
                (left as isize, top as isize),
                255,
            );
        } else {
            let most = 8.0f32.mul_add(-scale, layer.width as f32).max(1.0);
            let name = shortened(name, most as usize, scale);
            let left = layer.width.saturating_sub(name.width) / 2;
            let room = (GRID_TEXT + GRID_ICON_TOP) * scale;
            let top = (room - name.height as f32) / 2.0 + y + side;
            let mut label = Layer::new(name.width, name.height);
            label.write(&name, colors.ink);
            label.lay_on(
                layer.pixels.as_flattened_mut(),
                layer.width,
                whole,
                (left as isize, top.round() as isize),
                255,
            );
        }
        layer
    }
}

fn part(of: f32) -> u8 {
    of.mul_add(255.0, 0.5) as u8
}

/// The name in no more than this width: a longer one fades out.
pub fn shortened(text: &Text, most: usize, scale: f32) -> Cow<'_, Text> {
    if text.width <= most {
        return Cow::Borrowed(text);
    }
    let fade = (FADE * scale).max(1.0);
    let left = |x: usize| (most.saturating_sub(x) as f32 / fade).min(1.0);
    let mut mask = Vec::with_capacity(most * text.height);
    for line in text.mask.chunks_exact(text.width) {
        let letters = line[..most].iter().enumerate();
        mask.extend(letters.map(|(x, &letter)| pill::part(letter, part(left(x)))));
    }
    let color = text.color.as_ref().and_then(|patch| {
        let mut patch = patch.clone();
        let width = patch.width.min(most.saturating_sub(patch.x));
        let lines = patch.pixels.chunks_exact(patch.width.max(1));
        patch.pixels = lines
            .flat_map(|line| line[..width].iter().enumerate())
            .map(|(x, &pixel)| pill::scaled(pixel, part(left(patch.x + x))))
            .collect();
        patch.width = width;
        (width > 0).then_some(patch)
    });
    Cow::Owned(Text {
        width: most,
        height: text.height,
        mask,
        color,
    })
}

/// `pill::over` of `pill::scaled` for a row. The compiler makes much less of
/// that pixel by pixel, and most of a layer is either empty or opaque.
fn lay(line: &mut [Pixel], own: &[Pixel], shown: u8) {
    let length = line.len().min(own.len());
    let (groups, rest) = line[..length].as_chunks_mut::<4>();
    let (owns, last) = own[..length].as_chunks::<4>();
    for (group, own) in groups.iter_mut().zip(owns) {
        if own.iter().all(|color| color[3] == 0) {
            continue;
        }
        if shown == 255 && own.iter().all(|color| color[3] == 255) {
            *group = *own;
            continue;
        }
        let divided = |product: u16| (product + 127) / 255;
        let mut colors = [0; 16];
        for (color, &own) in colors.iter_mut().zip(own.as_flattened()) {
            *color = divided(u16::from(own) * u16::from(shown));
        }
        let rests: [u16; 16] = std::array::from_fn(|index| 255 - colors[index | 3]);
        let below = group.as_flattened_mut().iter_mut();
        for ((below, color), rest) in below.zip(colors).zip(rests) {
            *below = (color + divided(u16::from(*below) * rest)).min(255) as u8;
        }
    }
    for (pixel, &color) in rest.iter_mut().zip(last) {
        *pixel = pill::over(pill::scaled(color, shown), *pixel);
    }
}

/// A picture that is laid on another one.
struct Layer {
    pixels: Vec<Pixel>,
    width: usize,
}

impl Layer {
    fn new(width: usize, height: usize) -> Self {
        Self::within(Vec::new(), width, height)
    }

    /// An empty one in this memory, if that is enough.
    fn within(mut memory: Vec<Pixel>, width: usize, height: usize) -> Self {
        memory.clear();
        memory.resize(width * height, [0; 4]);
        Self {
            pixels: memory,
            width: width.max(1),
        }
    }

    /// A square with round corners: its corner and its side.
    fn shape(&mut self, (x, y, side): (f32, f32, f32), radius: f32, color: Color) {
        let color = pill::premultiplied(color);
        // Its edge is smooth for less than a pixel around it.
        let reached = |from: f32| {
            let end = (from + side).ceil() + 1.0;
            (from.floor() - 1.0).max(0.0) as usize..end.max(0.0) as usize
        };
        let (across, down) = (reached(x), reached(y));
        let lines = self.pixels.chunks_exact_mut(self.width).enumerate();
        for (row, line) in lines.take(down.end).skip(down.start) {
            let line = line.iter_mut().enumerate();
            for (column, pixel) in line.take(across.end).skip(across.start) {
                let at = (column as f32 + 0.5 - x, row as f32 + 0.5 - y);
                let cover = part(covered(distance(at, (side, side), radius)));
                if cover > 0 {
                    *pixel = pill::over(pill::scaled(color, cover), *pixel);
                }
            }
        }
    }

    /// A name that is as large as this.
    fn write(&mut self, text: &Text, ink: Color) {
        let ink = pill::premultiplied(ink);
        for (pixel, &letter) in self.pixels.iter_mut().zip(&text.mask) {
            *pixel = pill::scaled(ink, letter);
        }
        if let Some(patch) = &text.color {
            let lines = self.pixels.chunks_exact_mut(self.width).skip(patch.y);
            for (line, colors) in lines.zip(patch.pixels.chunks_exact(patch.width.max(1))) {
                for (pixel, &color) in line.iter_mut().skip(patch.x).zip(colors) {
                    *pixel = pill::over(color, *pixel);
                }
            }
        }
    }

    /// `shown` is how much of it is to be seen. What is not
    /// `within` is left out.
    fn lay_on(&self, on: &mut [u8], width: usize, within: Area, (x, y): (isize, isize), shown: u8) {
        let hidden = |at: isize, from: usize| (from.cast_signed() - at).max(0).unsigned_abs();
        let start = |at: isize, from: usize| at.max(from.cast_signed()).unsigned_abs();
        let (left, top) = (start(x, within.x), start(y, within.y));
        let lines = on.as_chunks_mut::<4>().0.chunks_exact_mut(width.max(1));
        let own = self
            .pixels
            .chunks_exact(self.width)
            .skip(hidden(y, within.y));
        for (line, own) in lines.take(within.y + within.height).skip(top).zip(own) {
            let end = line.len().min(within.x + within.width);
            let line = line.get_mut(left..end).unwrap_or_default();
            lay(
                line,
                own.get(hidden(x, within.x)..).unwrap_or_default(),
                shown,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use muelle_config::{Glass, Look, Material};

    use super::*;
    use crate::palette;

    const BLUE: Pixel = [0, 0, 255, 255];

    fn view(count: usize, edge: DockEdge, room: (u32, u32)) -> View {
        let member = |index: usize| Member {
            app: format!("{index}.desktop").into(),
            name: format!("App {index}").into(),
            icon: Some("blue".into()),
            running: index == 0,
        };
        let place = MenuPlace {
            edge,
            room,
            icon: 48,
            scale: 120,
        };
        View::new((0..count).map(member).collect(), &place, |_| None)
    }

    #[test]
    fn an_open_group_follows_its_apps_as_long_as_they_are_the_same() {
        let mut view = view(3, DockEdge::Bottom, (1280, 700));
        let mut members = view.members.clone();
        assert_eq!(view.follow(members.clone()), Kept::Same);
        members[1].running = true;
        members[2].icon = None;
        assert_eq!(view.follow(members.clone()), Kept::Redrawn);
        assert_eq!(view.members, members);
        members.swap(0, 1);
        assert_eq!(view.follow(members.clone()), Kept::Gone);
        members.pop();
        assert_eq!(view.follow(members), Kept::Gone);
    }

    fn drawn(view: &View, elapsed: f32, highlighted: Option<usize>) -> (Vec<Pixel>, usize, bool) {
        let elapsed = Duration::from_secs_f32(elapsed);
        painted(&view.layout(), highlighted, |canvas, colors, name, icon| {
            let mut painter = Painter::default();
            let (name, icon) = (|_: &str| Some(name), |_: &str| Some(icon));
            view.draw_at(elapsed, &mut painter, canvas, colors, name, icon)
        })
    }

    /// As it is so long after it was closed.
    fn folding(view: &mut View, since: Duration) -> (Vec<Pixel>, usize, bool) {
        let come = view.folds.unwrap_or_else(|| panic!("it does not fold")).1;
        let began = Instant::now().checked_sub(since);
        view.folds = began.map(|began| (began, come));
        painted(&view.layout(), None, |canvas, colors, name, icon| {
            let mut painter = Painter::default();
            let (name, icon) = (|_: &str| Some(name), |_: &str| Some(icon));
            view.draw(&mut painter, canvas, colors, name, icon)
        })
    }

    fn painted(
        layout: &MenuLayout,
        highlighted: Option<usize>,
        draw: impl FnOnce(Canvas<'_>, &Colors, &Text, &Picture) -> bool,
    ) -> (Vec<Pixel>, usize, bool) {
        let (sides, above, below) = layout.shadow;
        let plate = Area {
            x: sides as usize,
            y: above as usize,
            width: layout.size.0 as usize,
            height: layout.size.1 as usize,
        };
        let width = plate.width + 2 * plate.x;
        let height = plate.height + (above + below) as usize;
        let mut pixels = vec![0xA5; width * height * 4];
        let look = Look {
            material: Material::Standard,
            light: false,
            glass: Glass::Solid,
        };
        let colors = Colors {
            glass: Palette::new(look),
            light: false,
            label: palette::label(false),
            ink: white(255),
        };
        let name = Text {
            width: 40,
            height: 18,
            mask: vec![255; 40 * 18],
            color: None,
        };
        let blue = Picture::new(48, 77, |side| vec![BLUE; side * side]);
        let moves = draw(
            Canvas {
                pixels: &mut pixels,
                size: (width, height),
                plate,
                highlighted,
                scale: 1.0,
                order: Order::Rgba,
            },
            &colors,
            &name,
            &blue,
        );
        (pixels.as_chunks::<4>().0.to_vec(), width, moves)
    }

    #[test]
    fn a_row_is_laid_as_its_pixels_are() {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        for round in 0..4000 {
            let length = usize::from(next() % 14);
            let own: Vec<Pixel> = (0..length)
                .map(|_| {
                    let alpha = [0, 255, next()][round / 4 % 3];
                    pill::scaled([next(), next(), next(), 255], alpha)
                })
                .collect();
            let line: Vec<Pixel> = (0..length)
                .map(|_| pill::scaled([next(), next(), next(), 255], next()))
                .collect();
            let shown = if round % 2 == 0 { 255 } else { next() };
            let each = own.iter().zip(&line);
            let expected: Vec<_> = each
                .map(|(&color, &pixel)| pill::over(pill::scaled(color, shown), pixel))
                .collect();
            let mut laid = line;
            lay(&mut laid, &own, shown);
            assert_eq!(laid, expected, "{shown}");
        }
    }

    #[test]
    fn a_shape_is_whole_wherever_it_lies() {
        for (x, y, side) in [(3.0, 2.0, 9.0), (-4.5, 6.3, 12.4), (15.6, 11.7, 9.0)] {
            let mut layer = Layer::new(21, 17);
            layer.shape((x, y, side), side * 0.24, white(255));
            for (index, pixel) in layer.pixels.iter().enumerate() {
                let (column, row) = ((index % 21) as f32, (index / 21) as f32);
                let at = (column + 0.5 - x, row + 0.5 - y);
                let cover = part(covered(distance(at, (side, side), side * 0.24)));
                assert_eq!(pixel[3], cover, "{index} of {x} {y} {side}");
            }
        }
    }

    #[test]
    fn a_fan_goes_up_and_bends_to_the_right() {
        let view = view(4, DockEdge::Bottom, (1280, 640));
        assert!(view.fan);
        let layout = view.layout();
        assert_eq!(layout.size.1, 3 * 62 + 48 + 12 + 6);
        assert_eq!(layout.center, Some(24 + 10 + 220 + 12));
        assert!(layout.loose);
        let icons: Vec<_> = view.spots.iter().map(|spot| spot.icon).collect();
        assert_eq!(icons[0], (242.0, layout.size.1 as f32 - 54.0));
        for (lower, upper) in icons.iter().zip(&icons[1..]) {
            assert!(upper.0 > lower.0 && upper.1 == lower.1 - 62.0);
        }
        assert!((icons[3].0 - icons[0].0 - 0.6 * 48.0).abs() < 0.01);
        // All of it is on the surface, and no two apps share a place.
        let columns = layout.columns.unwrap_or_default();
        assert!(columns.iter().all(|at| at.end <= layout.size.0));
        for (lower, upper) in layout.rows.iter().zip(&layout.rows[1..]) {
            assert!(upper.end <= lower.start);
        }
    }

    #[test]
    fn many_apps_and_docks_on_a_side_have_a_grid() {
        assert!(view(10, DockEdge::Bottom, (1280, 700)).fan);
        assert!(!view(11, DockEdge::Bottom, (1280, 700)).fan);
        // No room for all of them above each other.
        assert!(!view(6, DockEdge::Bottom, (1280, 300)).fan);
        let beside = view(3, DockEdge::Left, (1200, 720));
        let layout = beside.layout();
        assert!(!beside.fan && layout.center.is_none());
        // Its padding and the empty cell are a part of it.
        assert!(!layout.loose);
        // Two columns and two rows.
        assert_eq!(layout.size, (2 * 92 + 32, 2 * 84 + 32));
        assert_eq!(layout.rows, [16..100, 16..100, 100..184]);
        assert_eq!(layout.columns, Some(vec![16..108, 108..200, 16..108]));
        // A narrow screen has no room for the names beside the icons.
        assert!(view(4, DockEdge::Bottom, (342, 700)).fan);
        let narrow = view(4, DockEdge::Bottom, (340, 700));
        assert!(!narrow.fan && narrow.layout().size.0 <= 340);
        // A hundred and more do not fit.
        assert!(view(500, DockEdge::Bottom, (1280, 640)).spots.len() < 100);
    }

    #[test]
    fn a_fan_that_is_cut_moves_together() {
        let mut view = view(5, DockEdge::Bottom, (1280, 640));
        let whole = view.layout();
        let cut = view.fit(200);
        assert_eq!((cut.size.1, cut.rows.len()), (200, 5));
        assert!(cut.rows.iter().all(|row| row.end <= 200));
        assert_eq!(view.fit(whole.size.1), whole);
    }

    #[test]
    fn a_grid_that_is_cut_leaves_out_rows() {
        let mut view = view(6, DockEdge::Left, (1200, 720));
        let whole = view.layout();
        assert_eq!(whole.rows.len(), 6);
        let cut = view.fit(whole.size.1 - 20);
        assert_eq!((cut.size.1, cut.rows.len()), (whole.size.1 - 20, 3));
        assert_eq!(view.fit(whole.size.1), whole);
    }

    #[test]
    fn nothing_is_drawn_around_the_plate() {
        let mut layer = Layer::new(4, 4);
        layer.pixels.fill(BLUE);
        let within = Area {
            x: 2,
            y: 3,
            width: 5,
            height: 4,
        };
        // Beyond each corner, and inside.
        for (at, seen) in [
            ((0, 0), 2),
            ((5, 5), 4),
            ((0, 6), 2),
            ((-9, 4), 0),
            ((3, 3), 16),
        ] {
            let mut on = vec![0; 10 * 10 * 4];
            layer.lay_on(&mut on, 10, within, at, 255);
            let drawn = on.as_chunks::<4>().0.iter().enumerate();
            let places = drawn.filter(|(_, pixel)| **pixel == BLUE);
            let places: Vec<_> = places.map(|(index, _)| (index % 10, index / 10)).collect();
            assert_eq!(places.len(), seen, "{at:?}");
            let is_in = |&(x, y): &(usize, usize)| (2..7).contains(&x) && (3..7).contains(&y);
            assert!(places.iter().all(is_in), "{at:?}");
        }
    }

    #[test]
    fn a_click_finds_the_label_as_it_was_drawn() {
        let mut view = view(1, DockEdge::Bottom, (1280, 640));
        let name = Text {
            width: 150,
            height: 18,
            mask: vec![255; 150 * 18],
            color: None,
        };
        let start = |view: &View| view.layout().columns.map(|columns| columns[0].start);
        // Without a label there is only the icon.
        assert_eq!(start(&view), Some(242));
        view.measure(1.0, |_| Some(&name));
        assert_eq!(start(&view), Some(242 - 10 - 172));
    }

    #[test]
    fn it_unfolds_and_comes_to_rest() {
        let view = view(3, DockEdge::Bottom, (1280, 640));
        let (pixels, _, moves) = drawn(&view, 0.0, None);
        assert!(moves && pixels.iter().all(|&pixel| pixel == [0; 4]));
        assert!(drawn(&view, 0.26, None).2);
        let (pixels, width, moves) = drawn(&view, 0.28, None);
        assert!(!moves);
        for spot in &view.spots {
            let (x, y) = (spot.icon.0 as usize + 24, spot.icon.1 as usize + 24);
            assert_eq!(pixels[y * width + x], BLUE);
            // Its label, and nothing between that and the icon.
            assert!(pixels[y * width + x - 24 - 30][3] > 230);
            assert_eq!(pixels[y * width + x - 24 - 5], [0; 4]);
        }
        // Only the first one is open.
        let dot = |index: usize| {
            let (x, y) = view.spots[index].icon;
            pixels[(y as usize + 24) * width + x as usize + 48 + 5][3]
        };
        assert!(dot(0) > 200 && dot(1) == 0);
    }

    #[test]
    fn many_apps_do_not_take_longer() {
        let seconds = |count| {
            let view = view(count, DockEdge::Left, (1200, 1200));
            assert_eq!(view.spots.len(), count);
            view.takes_in_all().as_secs_f32()
        };
        assert!((seconds(3) - 0.27).abs() < 1e-3);
        assert!((seconds(60) - 0.47).abs() < 1e-3);
    }

    #[test]
    fn it_folds_up_from_the_last_app_to_the_first() {
        let mut view = view(3, DockEdge::Bottom, (1280, 640));
        // It was never seen.
        assert!(!view.fold(None));
        view.opened = Instant::now().checked_sub(Duration::from_secs(5));
        assert!(view.fold(Some(1)));
        // As it was at its end, and not later.
        let come = view.takes_in_all();
        assert_eq!(view.folds.map(|(_, come)| come), Some(come));
        // When the last one has gone the first is still on its way.
        let (pixels, width, moves) = folding(&mut view, come - Duration::from_millis(50));
        assert!(moves);
        let row = |y: f32| &pixels[y as usize * width..][..width];
        let is_empty = |y: f32| row(y).iter().all(|pixel| *pixel == [0; 4]);
        assert!(is_empty(view.spots[2].icon.1 + 2.0));
        assert!(pixels.iter().any(|pixel| pixel[3] > 0));
        // The one that was taken out is not there.
        let (pixels, width, moves) = folding(&mut view, Duration::ZERO);
        let middle = |index: usize| {
            let (x, y) = view.spots[index].icon;
            pixels[(y as usize + 24) * width + x as usize + 24]
        };
        assert!(moves);
        assert_eq!((middle(0), middle(1)), (BLUE, [0; 4]));
        // Nothing is left at the end.
        let (pixels, _, moves) = folding(&mut view, come);
        assert!(!moves && pixels.iter().all(|pixel| *pixel == [0; 4]));
        // Halfway open it begins from there.
        view.opened = Instant::now().checked_sub(Duration::from_millis(100));
        assert!(view.fold(None));
        assert!(view.folds.is_some_and(|(_, less)| less < come));
    }

    #[test]
    fn the_app_under_the_pointer_glows() {
        for edge in [DockEdge::Bottom, DockEdge::Right] {
            let view = view(3, edge, (1200, 640));
            let (rest, width, _) = drawn(&view, 1.0, None);
            let (lit, ..) = drawn(&view, 1.0, Some(1));
            let (sides, above, _) = view.layout().shadow;
            let beside = |index: usize| {
                let (x, y) = view.spots[index].icon;
                (y as usize + above as usize + 10) * width + x as usize + sides as usize - 3
            };
            assert_ne!(rest[beside(1)], lit[beside(1)]);
            assert_eq!(rest[beside(0)], lit[beside(0)]);
        }
    }

    #[test]
    fn a_long_name_fades_out() {
        let text = Text {
            width: 100,
            height: 2,
            mask: vec![255; 200],
            color: None,
        };
        let short = shortened(&text, 50, 1.0);
        assert_eq!((short.width, short.mask.len()), (50, 100));
        assert_eq!(short.mask[30], 255);
        assert!(short.mask[49] < 30 && short.mask[99] == short.mask[49]);
        assert_eq!(*shortened(&text, 100, 1.0), text);
    }
}
