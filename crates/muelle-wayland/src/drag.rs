//! An icon that is dragged along the dock. What it would do where it is, and
//! what follows once it is let go, knows somebody else (`Drags`); here an item
//! is only its key.
//!
//! Until then nothing changes but the picture: the item's own place is empty,
//! and the others move aside. The icon under the pointer is a surface of its
//! own, a part of the dock's, or in Hyprland of the one in `beside`: it goes
//! beyond the dock and is not cut there. It costs no drawing of the dock.

use muelle_core::layout::Rect;
use smithay_client_toolkit::{
    compositor::{CompositorState, Region, Surface},
    globals::GlobalData,
    reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport,
    shell::WaylandSurface,
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface},
};

use crate::{
    beside::Beside,
    canvas::{PixelOrder, placed},
    geometry::Geometry,
    label::Change,
    pixels::PixelFormat,
    press::{Button, Key},
    scale::Scale,
    shell::{Capabilities, Dock, Error, Options, Shell, commit_beside},
    windows::Windows,
};

/// How long the others take to move aside, and the icon to go back, in seconds.
const SLIDE: f32 = 0.14;
/// How far from the largest bar it can be let go and is wholly seen, and where
/// nothing of it is seen any more. In icons.
const NEAR: f32 = 0.8;
const GONE: f32 = 2.5;
/// As with labels: one on the screen, one on its way there, one to draw into.
const MOST_BUFFERS: usize = 3;

/// What letting an item go would do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aim {
    /// The place among all items that it would have.
    pub to: usize,
    /// It would belong to another part of the dock than now, which its place
    /// alone may not tell.
    pub crosses: bool,
    /// The item that it would be put together with instead. Meanwhile it keeps
    /// the place it had last.
    pub onto: Option<usize>,
}

impl Aim {
    /// Nothing: this is the item's own place.
    pub const fn home(item: usize) -> Self {
        Self {
            to: item,
            crosses: false,
            onto: None,
        }
    }

    /// Right behind the group that an app is dragged out of: where it comes
    /// when it is let go anywhere else.
    pub const fn behind(group: usize) -> Self {
        Self {
            to: group + 1,
            ..Self::home(group)
        }
    }
}

/// Where an item is held.
#[derive(Debug)]
pub struct DragOver<'a> {
    /// As in `Canvas`.
    pub output: Option<&'a str>,
    pub key: &'a str,
    /// The group that it is dragged out of. It has no place of its own then, and
    /// `Aim::to` is before which item it would come, or the number of all.
    pub out_of: Option<&'a str>,
    /// All items in the order in which they are shown now, the dragged one where
    /// it would be let go: the index in `Placement::items`, and where it is on
    /// the bar once nothing moves.
    pub items: &'a [(usize, Rect)],
    /// Between two icons at rest.
    pub gap: f32,
    /// Where the pointer is along the bar and across it.
    pub at: (f32, f32),
    /// What it was last.
    pub aim: Aim,
}

/// An item was let go.
#[derive(Clone, Copy, Debug)]
pub struct Dropped<'a> {
    pub output: Option<&'a str>,
    pub key: &'a str,
    /// As in `DragOver`.
    pub out_of: Option<&'a str>,
    /// As `Drags::over` has said.
    pub aim: Aim,
}

/// A buffer to draw the icon into. Everywhere else it is transparent.
#[derive(Debug)]
pub struct DragCanvas<'a> {
    pub output: Option<&'a str>,
    pub pixels: &'a mut [u8],
    pub width: u32,
    /// Index in `Placement::items`, unless it is dragged out of a group.
    pub item: Option<usize>,
    pub key: &'a str,
    /// How far the icon is from the left and from the top, in pixels as all here.
    pub inset: u32,
    /// As in `Canvas`. It is drawn at the larger one.
    pub icon_sides: (u32, u32),
    pub order: PixelOrder,
}

/// Whoever knows what the items are.
pub trait Drags {
    /// Whether this item can be dragged now.
    fn takes(&self, key: &str) -> bool;

    /// What would follow if it were let go here.
    fn over(&self, over: &DragOver<'_>) -> Aim;

    fn draw(&mut self, canvas: DragCanvas<'_>);

    /// It is where it was aimed. Returns whether the docks have other items, as
    /// `Shell::rearrange`.
    fn dropped(&mut self, windows: &Windows, dropped: Dropped<'_>) -> bool;
}

/// Where the items are on the resting bar while they move aside.
#[derive(Clone, Debug, PartialEq)]
struct Slides {
    from: Vec<f32>,
    to: Vec<f32>,
    /// How much of the way they have gone, from 0 to 1.
    gone: f32,
    /// Counts the ways.
    turn: u32,
}

impl Slides {
    const fn at(places: Vec<f32>) -> Self {
        Self {
            from: Vec::new(),
            to: places,
            gone: 1.0,
            turn: 0,
        }
    }

    /// From wherever they are.
    fn go(&mut self, to: Vec<f32>) {
        if to != self.to {
            self.from = self.now();
            self.to = to;
            self.gone = 0.0;
            self.turn += 1;
        }
    }

    fn now(&self) -> Vec<f32> {
        if self.gone >= 1.0 {
            return self.to.clone();
        }
        let part = eased(self.gone);
        let both = self.from.iter().zip(&self.to);
        both.map(|(from, to)| from + (to - from) * part).collect()
    }
}

/// Fast at first.
fn eased(gone: f32) -> f32 {
    1.0 - (1.0 - gone.clamp(0.0, 1.0)).powi(3)
}

/// `count` items, of which `item` has the place `to`.
fn order(count: usize, item: usize, to: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).filter(|&other| other != item).collect();
    order.insert(to.min(order.len()), item);
    order
}

/// How much of it is seen at this distance, in icons.
fn opacity(away: f32) -> f32 {
    ((GONE - away) / (GONE - NEAR)).clamp(0.0, 1.0)
}

/// An icon on the dock's surface, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    x: f32,
    y: f32,
    side: f32,
    opacity: f32,
}

impl Spot {
    fn towards(self, other: Self, part: f32) -> Self {
        let mix = |from: f32, to: f32| from + (to - from) * part;
        Self {
            x: mix(self.x, other.x),
            y: mix(self.y, other.y),
            side: mix(self.side, other.side),
            opacity: mix(self.opacity, other.opacity),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Held,
    /// For `settle`.
    Dropped,
    /// On its way to its own place, and how much of that it has gone.
    Back(Spot, f32),
}

/// What a dock is drawn for. While this stays the same, so does its picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Aside {
    /// Whose place is empty.
    pub item: Option<usize>,
    /// Which one has the frame.
    pub onto: Option<usize>,
    /// Before which one there is a line.
    pub line: Option<usize>,
    turn: u32,
    gone: f32,
}

pub(crate) struct Drag {
    /// Goes before the surface it is a part of.
    ghost: Option<Ghost>,
    pointer: u32,
    key: Key,
    /// The group that it is dragged out of. `item` is that then.
    out_of: Option<Key>,
    /// Its index, and all keys: with other ones it ends.
    item: usize,
    keys: Vec<Option<Key>>,
    /// Where the pointer has taken it, in parts of the icon's side.
    grip: (f32, f32),
    /// Where the pointer is on the dock's surface, or beyond it.
    at: (f64, f64),
    phase: Phase,
    /// What follows if it is let go now.
    aim: Aim,
    slides: Slides,
    /// The ghost is still to follow.
    moved: bool,
}

impl Drag {
    pub fn is_held(&self) -> bool {
        self.phase == Phase::Held
    }

    pub fn is_held_by(&self, pointer: u32) -> bool {
        self.pointer == pointer && self.is_held()
    }

    pub fn aside(&self) -> Aside {
        let is_member = self.out_of.is_some();
        let aim = (!is_member || self.is_held()).then_some(self.aim);
        let to = aim.filter(|aim| aim.onto.is_none()).map(|aim| aim.to);
        Aside {
            item: (!is_member).then_some(self.item),
            onto: aim.and_then(|aim| aim.onto),
            line: to.filter(|_| is_member),
            turn: self.slides.turn,
            gone: self.slides.gone,
        }
    }

    /// The dock with its items where they are now.
    pub fn arranged(&self, geometry: &Geometry) -> Geometry {
        geometry.at_places(&self.slides.now())
    }

    /// Whether time alone changes what is seen.
    pub const fn is_moving(&self) -> bool {
        self.slides.gone < 1.0 || matches!(self.phase, Phase::Back(..))
    }

    /// Whether there is anything to draw.
    pub const fn wants_frame(&self) -> bool {
        self.moved || self.is_moving()
    }

    pub fn step(&mut self, seconds: f32) {
        let by = seconds / SLIDE;
        self.slides.gone = (self.slides.gone + by).min(1.0);
        if let Phase::Back(_, gone) = &mut self.phase {
            *gone = (*gone + by).min(1.0);
        }
    }

    /// It is back in its place, and the others in theirs.
    pub const fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Back(_, gone) if gone >= 1.0) && self.slides.gone >= 1.0
    }

    /// Whether nothing follows if it is let go.
    fn stays(&self) -> bool {
        if self.out_of.is_some() {
            self.aim.onto == Some(self.item)
        } else {
            self.aim == Aim::home(self.item)
        }
    }

    fn turn_to(&mut self, aim: Aim, geometry: &Geometry) {
        self.aim = aim;
        if self.out_of.is_some() {
            // The dock only changes once it is let go.
            return;
        }
        let order = order(self.keys.len(), self.item, aim.to);
        self.slides.go(geometry.places_in(&order));
    }
}

/// One that the dock is to take away.
pub(crate) struct Leaving {
    ghost: Ghost,
    /// The dock is drawn without it, and it goes with the next frame. Only for
    /// one that is not on the dock's own surface: that shows the drawing at
    /// some other time.
    drawn: bool,
}

/// The picture under the pointer.
struct Ghost {
    /// With fractional scales.
    viewport: Option<WpViewport>,
    subsurface: WlSubsurface,
    surface: Surface,
    pool: SlotPool,
    buffers: Vec<Buffer>,
    /// It is a part of the surface in `beside`.
    apart: bool,
    /// Of the surface, and of its buffer.
    size: u32,
    pixels: u32,
    scale: Scale,
    /// The icon with nothing taken away, and for which `Shell::version`.
    whole: Vec<u8>,
    version: Option<u64>,
    shown: Option<Look>,
}

/// What is there of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Look {
    at: (i32, i32),
    side: i32,
    opacity: u8,
}

impl Drop for Ghost {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        // `surface` follows by itself.
    }
}

/// The side of the largest icon in pixels, no more than the `width` of its
/// buffer: that is rounded to the nearest one, and an `f32` may be just above
/// a whole number.
fn largest_side(side: f32, factor: f32, width: u32) -> u32 {
    ((side * factor).ceil() as u32).min(width)
}

/// What a ghost is made and drawn with.
pub(crate) struct Tools<'a> {
    pub shm: &'a Shm,
    pub capabilities: &'a Capabilities,
    pub compositor: &'a CompositorState,
    pub options: &'a mut Options,
    pub qh: &'a QueueHandle<Shell>,
    /// `Shell::version`.
    pub version: u64,
}

impl Ghost {
    /// For an icon that is this large at most, in logical pixels.
    fn new(
        parent: &WlSurface,
        apart: bool,
        side: f32,
        scale: Scale,
        tools: &Tools<'_>,
    ) -> Result<Option<Self>, String> {
        let Some(subcompositor) = &tools.capabilities.subcompositor else {
            return Ok(None);
        };
        // Whole pixels, so that the compositor need not resample it.
        let size = (side.ceil() as u32).max(1).next_multiple_of(scale.step());
        let (pixels, _) = scale
            .buffer((size, size))
            .ok_or_else(|| format!("an icon of {side}"))?;
        let pool = SlotPool::new((pixels * pixels * 4) as usize, tools.shm);
        let pool = pool.map_err(|error| error.to_string())?;
        let nowhere = Region::new(tools.compositor).map_err(|error| error.to_string())?;
        let (subsurface, surface) = subcompositor.create_subsurface(parent.clone(), tools.qh);
        surface.set_input_region(Some(nowhere.wl_region()));
        let fractional = tools.capabilities.fractional.as_ref();
        let viewport = fractional.map(|protocols| {
            let viewporter = &protocols.viewporter;
            viewporter.get_viewport(&surface, tools.qh, GlobalData)
        });
        Ok(Some(Self {
            viewport,
            subsurface,
            surface: surface.into(),
            pool,
            buffers: Vec::new(),
            apart,
            size,
            pixels,
            scale,
            whole: Vec::new(),
            version: None,
            shown: None,
        }))
    }

    /// Where the surface is to be for an icon at `spot`, which is `side` large
    /// at most, when the dock's corner is at `corner`.
    fn look(&self, spot: Spot, side: f32, corner: (i32, i32)) -> Look {
        let part = if self.viewport.is_some() {
            spot.side / side
        } else {
            1.0
        };
        // Around the middle of the icon.
        let whole = self.size as f32 * part;
        let from = |at: f32| (at + (spot.side - whole) / 2.0).round() as i32;
        Look {
            at: (from(spot.x) + corner.0, from(spot.y) + corner.1),
            side: (whole.round() as i32).max(1),
            opacity: (spot.opacity * 255.0).round() as u8,
        }
    }

    fn show(
        &mut self,
        look: Look,
        format: PixelFormat,
        version: u64,
        draw: impl FnOnce(&mut [u8]),
    ) -> Result<Change, String> {
        if look.opacity == 0 {
            return Ok(if self.hide() {
                Change::Ready
            } else {
                Change::None
            });
        }
        let is_new = self.version != Some(version);
        if self.shown == Some(look) && !is_new {
            return Ok(Change::None);
        }
        let last = self.shown;
        let draws = is_new || last.is_none_or(|last| last.opacity != look.opacity);
        let buffer = if draws {
            self.buffers
                .retain(|buffer| buffer.slot().has_active_buffers());
            if self.buffers.len() >= MOST_BUFFERS {
                return Ok(Change::Wait);
            }
            if is_new {
                self.whole.clear();
                self.whole
                    .resize((self.pixels * self.pixels * 4) as usize, 0);
                draw(&mut self.whole);
                self.version = Some(version);
            }
            let side = self.pixels.cast_signed();
            let (buffer, pixels) = self
                .pool
                .create_buffer(side, side, side * 4, format.shm())
                .map_err(|error| error.to_string())?;
            // A slot is larger than what it was made for.
            fade(&mut pixels[..self.whole.len()], &self.whole, look.opacity);
            Some(buffer)
        } else {
            None
        };
        let surface = self.surface.wl_surface();
        let resized = last.is_none_or(|last| last.side != look.side);
        match &self.viewport {
            Some(viewport) if resized => viewport.set_destination(look.side, look.side),
            Some(_) => {}
            None => surface.set_buffer_scale(self.scale.whole()),
        }
        if let Some(buffer) = buffer {
            buffer
                .attach_to(surface)
                .map_err(|error| error.to_string())?;
            let side = self.pixels.cast_signed();
            surface.damage_buffer(0, 0, side, side);
            self.buffers.push(buffer);
        }
        if draws || resized {
            surface.commit();
        }
        if last.is_none_or(|last| last.at != look.at) {
            self.subsurface.set_position(look.at.0, look.at.1);
        }
        self.shown = Some(look);
        Ok(Change::Ready)
    }

    /// With the next commit of the surface it is a part of. It has to stay until
    /// then: it holds what is on the screen. Returns whether there was anything.
    fn hide(&mut self) -> bool {
        let was_there = self.shown.take().is_some();
        if was_there {
            let surface = self.surface.wl_surface();
            surface.attach(None, 0, 0);
            surface.commit();
        }
        was_there
    }
}

/// Colors are premultiplied, so all parts of a pixel go down together.
fn fade(pixels: &mut [u8], whole: &[u8], opacity: u8) {
    if opacity == u8::MAX {
        return pixels.copy_from_slice(whole);
    }
    for (pixel, &whole) in pixels.iter_mut().zip(whole) {
        *pixel = ((u32::from(whole) * u32::from(opacity) + 127) / 255) as u8;
    }
}

impl Dock {
    /// Where the dragged icon is to be, without the surface it is on.
    fn drag_spot(&self) -> Option<(Spot, f32)> {
        let drag = self.drag.as_ref()?;
        let (rest, side) = self.geometry.icon_sides();
        let held = || {
            let along = self.geometry.on_bar(self.size, drag.at);
            Spot {
                x: drag.at.0 as f32 - drag.grip.0 * side,
                y: drag.at.1 as f32 - drag.grip.1 * side,
                side,
                opacity: if drag.out_of.is_some() {
                    // It was away from the dock from the start.
                    1.0
                } else {
                    opacity(self.geometry.beyond(along) / rest)
                },
            }
        };
        let spot = match drag.phase {
            Phase::Held | Phase::Dropped => held(),
            Phase::Back(from, gone) => {
                let pose = self.hover.pose();
                let items = placed(&self.geometry, self.size, Scale::ONE, pose).items;
                let (_, home) = *items.get(drag.item)?;
                let Rect { x, y, width, .. } = home;
                let home = if drag.out_of.is_some() {
                    // Into its group.
                    Spot {
                        x: x + width / 4.0,
                        y: y + width / 4.0,
                        side: width / 2.0,
                        opacity: 0.0,
                    }
                } else {
                    Spot {
                        x,
                        y,
                        side: width,
                        opacity: 1.0,
                    }
                };
                from.towards(home, eased(gone))
            }
        };
        Some((spot, side))
    }

    /// Whether the pointer that drags is where the dock takes the item.
    pub fn drag_is_near(&self, on_bar: (f32, f32)) -> bool {
        self.geometry.beyond(on_bar) <= NEAR * self.geometry.icon_sides().0
    }

    /// Finds what would become of the item now.
    pub fn steer(&mut self, drags: &dyn Drags) {
        let Some(drag) = &self.drag else {
            return;
        };
        if !drag.is_held() || !drag.moved {
            return;
        }
        let at = self.geometry.on_bar(self.size, drag.at);
        let aim = if self.drag_is_near(at) {
            // Where they are going to be, or the place would change with each
            // frame of their way.
            let settled = self.geometry.at_places(&drag.slides.to);
            let mut pose = self.hover.goal();
            pose.cursor = at.0;
            let rects = settled.magnified(pose).rects;
            let place = |index: usize| Some((index, *rects.get(index)?));
            let to = if drag.out_of.is_some() {
                drag.item
            } else {
                drag.aim.to
            };
            let items = order(drag.keys.len(), drag.item, to);
            let items: Vec<_> = items.into_iter().filter_map(place).collect();
            drags.over(&DragOver {
                output: self.name.as_deref(),
                key: &drag.key,
                out_of: drag.out_of.as_deref(),
                items: &items,
                gap: self.geometry.gap(),
                at,
                aim: drag.aim,
            })
        } else if drag.out_of.is_some() {
            Aim::behind(drag.item)
        } else {
            Aim::home(drag.item)
        };
        if let Some(drag) = &mut self.drag
            && drag.aim != aim
        {
            drag.turn_to(aim, &self.geometry);
        }
    }

    /// Has the icon follow the pointer. A commit of the dock's surface has to
    /// follow.
    pub fn carry(&mut self, tools: Tools<'_>) -> Result<Change, Error> {
        let Some((spot, side)) = self.drag_spot() else {
            return Ok(Change::None);
        };
        let corner = if self.drags_apart {
            // Not there yet: it is seen as soon as it is.
            match self.beside.as_ref().and_then(Beside::offset) {
                Some(corner) => corner,
                None => return Ok(Change::None),
            }
        } else {
            (0, 0)
        };
        let beside = self.beside.as_ref().and_then(Beside::surface);
        let parent = beside.filter(|_| self.drags_apart);
        let parent = parent.unwrap_or_else(|| self.layer.wl_surface());
        let output = self.name.as_deref();
        let Some(drag) = &mut self.drag else {
            return Ok(Change::None);
        };
        if drag.ghost.is_none() {
            let scale = self.fitted.scale;
            let ghost = Ghost::new(parent, self.drags_apart, side, scale, &tools);
            drag.ghost = ghost.map_err(Error::Draw)?;
        }
        let Some(ghost) = &mut drag.ghost else {
            return Ok(Change::None);
        };
        let look = ghost.look(spot, side, corner);
        let factor = ghost.scale.factor() as f32;
        let (rest, _) = self.geometry.icon_sides();
        let (width, item, key) = (ghost.pixels, drag.item, &*drag.key);
        let item = drag.out_of.is_none().then_some(item);
        let sides = (
            (rest * factor).round().max(1.0) as u32,
            largest_side(side, factor, width),
        );
        let format = tools.capabilities.pixels;
        let drags = &mut tools.options.drags;
        let change = ghost.show(look, format, tools.version, |pixels| {
            drags.draw(DragCanvas {
                output,
                pixels,
                width,
                item,
                key,
                inset: width.saturating_sub(sides.1) / 2,
                icon_sides: sides,
                order: format.order(),
            });
        });
        let change = change.map_err(Error::Draw)?;
        drag.moved = change == Change::Wait;
        if change == Change::Ready && ghost.apart {
            commit_beside(self);
        }
        Ok(change)
    }

    /// Ends it at once. The icon stays until the dock is drawn with it.
    pub fn end_drag(&mut self) {
        if let Some(drag) = self.drag.take() {
            self.leaving = drag.ghost.map(|ghost| Leaving {
                ghost,
                drawn: false,
            });
        }
    }

    /// The dock is drawn without it and about to be committed. What this returns
    /// must not go before.
    pub fn take_away(&mut self) -> Option<impl Sized + use<>> {
        let leaving = self.leaving.as_mut()?;
        if leaving.ghost.apart {
            leaving.drawn = true;
            return None;
        }
        leaving.ghost.hide();
        self.leaving.take()
    }

    /// Whether a drawing without it is still to come.
    pub fn is_to_lose(&self) -> bool {
        self.leaving.as_ref().is_some_and(|leaving| !leaving.drawn)
    }

    /// The compositor has shown that drawing.
    pub fn take_away_apart(&mut self) {
        if let Some(mut leaving) = self.leaving.take_if(|leaving| leaving.drawn)
            && leaving.ghost.hide()
        {
            commit_beside(self);
        }
    }

    /// The surface that it is on goes.
    pub fn drop_ghost(&mut self) {
        self.leaving = None;
        if let Some(drag) = &mut self.drag {
            drag.ghost = None;
            drag.moved = true;
        }
    }

    /// One of an app that the menu of this group had.
    pub fn member_drag(
        &self,
        pointer: u32,
        key: Key,
        group: &Key,
        grip: (f32, f32),
        at: (f64, f64),
    ) -> Option<Drag> {
        let keys = self.placement.keys.clone();
        let is_group = |other: &Option<Key>| other.as_ref() == Some(group);
        let item = keys.iter().position(is_group)?;
        let places = self.geometry.places_in(&order(keys.len(), item, item));
        Some(Drag {
            ghost: None,
            pointer,
            key,
            out_of: Some(Key::clone(group)),
            item,
            keys,
            grip,
            at,
            phase: Phase::Held,
            aim: Aim::behind(item),
            slides: Slides::at(places),
            moved: true,
        })
    }

    /// Has the icon go back to its place.
    fn send_back(&mut self) {
        let spot = self.drag_spot();
        let Some(drag) = &mut self.drag else {
            return;
        };
        let (Some((spot, _)), true) = (spot, drag.ghost.is_some()) else {
            return self.end_drag();
        };
        drag.phase = Phase::Back(spot, 0.0);
        drag.turn_to(Aim::home(drag.item), &self.geometry);
    }
}

impl Shell {
    fn dragging(&self, pointer: u32) -> Option<usize> {
        let held = |dock: &Dock| {
            let drag = dock.drag.as_ref();
            drag.is_some_and(|drag| drag.is_held_by(pointer))
        };
        self.docks.iter().position(held)
    }

    /// Whether this pointer has taken an item.
    pub(crate) fn drags(&self, pointer: u32) -> bool {
        self.dragging(pointer).is_some()
    }

    /// What a press at this place of a surface would drag: where that is on the
    /// icon, in parts of its side.
    pub(crate) fn grip_at(
        &self,
        surface: &WlSurface,
        key: &Key,
        at: (f64, f64),
    ) -> Option<(f32, f32)> {
        let dock = &self.docks[self.index_of(surface)?];
        let ((x, y), icon) = (dock.unslid(at)?, dock.icon_of(key)?);
        let part = |at: f64, from: u32, length: u32| {
            ((at - f64::from(from)) / f64::from(length.max(1))) as f32
        };
        Some((part(x, icon.x, icon.width), part(y, icon.y, icon.height)))
    }

    pub(crate) fn size_of(&self, surface: &WlSurface) -> (u32, u32) {
        let index = self.index_of(surface);
        index.map_or((0, 0), |index| self.docks[index].size)
    }

    /// A pointer that holds an item, or the button on one, is now there.
    pub(crate) fn drag_to(&mut self, pointer: u32, at: (f64, f64)) {
        if let Some(index) = self.dragging(pointer) {
            if let Some(drag) = &mut self.docks[index].drag {
                drag.at = at;
                drag.moved = true;
            }
            return;
        }
        if self.pointers.pulls(pointer, at) {
            self.start_drag(pointer, at);
        }
    }

    fn start_drag(&mut self, pointer: u32, at: (f64, f64)) {
        let Some(pressed) = self.pointers.on_left(pointer) else {
            return;
        };
        let (key, size) = (Key::clone(&pressed.key), pressed.size);
        let (Some(grip), Some(index)) = (pressed.grip, self.index_of(&pressed.surface)) else {
            return;
        };
        let is_held = |dock: &Dock| dock.drag.as_ref().is_some_and(Drag::is_held);
        let dock = &self.docks[index];
        if self.menu.is_some()
            || self.capabilities.subcompositor.is_none()
            || self.docks.iter().any(is_held)
            || dock.arrangement != self.arrangement
            || !dock.hide.is_out()
            || !dock.is_current()
            // It has moved away under the pointer, which may stand still.
            || dock.size != size
            || !self.options.drags.takes(&key)
        {
            return;
        }
        let keys = dock.placement.keys.clone();
        let mut same = (0..)
            .zip(&keys)
            .filter(|(_, other)| other.as_ref() == Some(&key));
        // One that is there twice cannot be told from the other.
        let (Some((item, _)), None) = (same.next(), same.next()) else {
            return;
        };
        // From now on it is no click.
        self.press(pointer, Button::Left, None);
        let dock = &mut self.docks[index];
        // One that is on its way back is there at once.
        dock.end_drag();
        let order = order(keys.len(), item, item);
        let slides = Slides::at(dock.geometry.places_in(&order));
        dock.drag = Some(Drag {
            ghost: None,
            pointer,
            key,
            out_of: None,
            item,
            keys,
            grip,
            at,
            phase: Phase::Held,
            aim: Aim::home(item),
            slides,
            moved: true,
        });
        self.log("drag started");
    }

    /// The button is up again. `lost`: only because the compositor has let go of
    /// it. Returns whether that was the end of a drag.
    pub(crate) fn drag_released(&mut self, pointer: u32, at: (f64, f64), lost: bool) -> bool {
        let Some(index) = self.dragging(pointer) else {
            return false;
        };
        if lost {
            self.cancel_drag(index, "the compositor has let go");
            return true;
        }
        self.drag_to(pointer, at);
        let dock = &mut self.docks[index];
        // Before the dock hears that nothing is dragged any more.
        dock.steer(&*self.options.drags);
        let near = dock.drag_is_near(dock.geometry.on_bar(dock.size, at));
        let counts = |drag: &&mut Drag| near || drag.out_of.is_some();
        if let Some(drag) = dock.drag.as_mut().filter(counts) {
            drag.phase = Phase::Dropped;
        } else {
            self.cancel_drag(index, "let go away from the dock");
        }
        true
    }

    /// This pointer has nothing any more, for whatever reason. Nothing is
    /// changed.
    pub(crate) fn drag_lost(&mut self, pointer: u32, why: &str) {
        if let Some(index) = self.dragging(pointer) {
            self.cancel_drag(index, why);
        }
    }

    /// The pointer that drags an app out of a menu is at this place of that.
    pub(crate) fn member_to(&mut self, pointer: u32, at: (f64, f64)) {
        let Some((dock, at)) = self.lent_at(at) else {
            return;
        };
        self.drag_to(pointer, at);
        if let Some(index) = self.index_of(&dock) {
            self.point(index, pointer, false, at);
        }
    }

    /// And has let go of it there. `check_menu` then closes the menu.
    pub(crate) fn member_released(&mut self, pointer: u32, at: (f64, f64), lost: bool) {
        let Some((dock, at)) = self.lent_at(at) else {
            return;
        };
        self.drag_released(pointer, at, lost);
        // If it is on the dock that hears of it once the popup is gone.
        if let Some(index) = self.index_of(&dock) {
            self.docks[index].left(pointer);
        }
    }

    /// The menu that an app is dragged out of goes. If that is not because the
    /// app was let go, it stays in its group.
    pub(crate) fn end_member_drag(&mut self, dock: &WlSurface, why: &str) {
        let Some(index) = self.index_of(dock) else {
            return;
        };
        let drag = self.docks[index].drag.as_ref();
        if let Some(pointer) = drag.filter(|drag| drag.is_held()).map(|drag| drag.pointer) {
            self.cancel_drag(index, why);
            self.docks[index].left(pointer);
        }
        // Popups that ask for its place are above the menu.
        let asks = |beside: &&mut Beside| beside.offset().is_none();
        if let Some(beside) = self.docks[index].beside.as_mut().filter(asks) {
            beside.forget();
        }
    }

    fn cancel_drag(&mut self, index: usize, why: &str) {
        self.docks[index].send_back();
        self.log(&format!("drag ended: {why}"));
    }

    /// The menu is to be alone.
    pub(crate) fn end_drags(&mut self, why: &str) {
        for index in 0..self.docks.len() {
            if self.docks[index].drag.is_some() {
                self.docks[index].end_drag();
                self.log(&format!("drag ended: {why}"));
            }
        }
    }

    /// Once the windows are known: ends what no longer fits its dock, and does
    /// what follows for an item that was let go.
    pub(crate) fn settle_drags(&mut self) {
        for index in 0..self.docks.len() {
            let dock = &self.docks[index];
            let Some(drag) = &dock.drag else {
                continue;
            };
            let next = (dock.arrangement != self.arrangement)
                .then(|| self.placement(dock.name.as_deref()));
            let next = next.as_ref().unwrap_or(&dock.placement);
            if !dock.is_current() || next.keys != drag.keys || !dock.fits(next) {
                self.docks[index].end_drag();
                self.log("drag ended: the dock has changed");
                continue;
            }
            // It may be there as before, but only as one that was open last.
            let takes = drag.out_of.is_some() || self.options.drags.takes(&drag.key);
            if !takes && !matches!(drag.phase, Phase::Back(..)) {
                self.cancel_drag(index, "nothing can become of it any more");
                continue;
            }
            if drag.phase != Phase::Dropped {
                continue;
            }
            if drag.stays() {
                self.cancel_drag(index, "let go in its own place");
                continue;
            }
            let dropped = Dropped {
                output: dock.name.as_deref(),
                key: &drag.key,
                out_of: drag.out_of.as_deref(),
                aim: drag.aim,
            };
            let what = match drag.aim {
                Aim { onto: Some(_), .. } => "put together",
                _ if drag.out_of.is_some() => "out of its group",
                Aim { crosses: true, .. } => "moved to another part",
                _ => "moved",
            };
            if self.options.drags.dropped(&self.windows, dropped) {
                self.docks[index].end_drag();
                self.log(&format!("drag ended: {what}"));
                self.rearrange();
            } else {
                self.cancel_drag(index, "the docks stay as they are");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_takes_its_place_among_the_others() {
        assert_eq!(order(4, 1, 1), [0, 1, 2, 3]);
        assert_eq!(order(4, 1, 0), [1, 0, 2, 3]);
        assert_eq!(order(4, 1, 3), [0, 2, 3, 1]);
        assert_eq!(order(4, 1, 9), [0, 2, 3, 1]);
        assert_eq!(order(1, 0, 0), [0]);
    }

    #[test]
    fn the_icon_is_never_larger_than_its_buffer() {
        // An f32 just above a whole number, and a scale without a step.
        for (scale, side, width) in [(144, 45.0_f32, 54), (288, 45.0, 108), (121, 48.0, 48)] {
            let scale = Scale::from_120ths(scale).unwrap_or(Scale::ONE);
            let factor = scale.factor() as f32;
            let size = (side as u32).next_multiple_of(scale.step());
            assert_eq!(scale.pixels(size), width);
            assert_eq!((side * factor).ceil() as u32, width + 1);
            assert_eq!(largest_side(side, factor, width), width);
        }
        assert_eq!(largest_side(77.0, 1.25, 100), 97);
    }

    #[test]
    fn it_fades_only_far_away() {
        assert_eq!(opacity(0.0), 1.0);
        assert_eq!(opacity(NEAR), 1.0);
        assert!(opacity(NEAR + 0.1) < 1.0);
        assert!(opacity(GONE - 0.1) > 0.0);
        assert_eq!(opacity(GONE), 0.0);
        assert_eq!(opacity(100.0), 0.0);
    }

    #[test]
    fn the_others_turn_around_from_where_they_are() {
        let mut slides = Slides::at(vec![0.0, 60.0]);
        assert_eq!(slides.now(), [0.0, 60.0]);
        slides.go(vec![0.0, 60.0]);
        assert_eq!((slides.gone, slides.turn), (1.0, 0));
        slides.go(vec![60.0, 0.0]);
        assert_eq!(slides.now(), [0.0, 60.0]);
        slides.gone = 0.5;
        let half = slides.now();
        assert!(half[0] > 30.0 && half[0] < 60.0);
        slides.go(vec![0.0, 60.0]);
        assert_eq!(slides.now(), half);
        slides.gone = 1.0;
        assert_eq!(slides.now(), [0.0, 60.0]);
    }

    #[test]
    fn colors_go_down_with_their_opacity() {
        let whole = [255, 100, 0, 255];
        let mut pixels = [9; 4];
        fade(&mut pixels, &whole, 255);
        assert_eq!(pixels, whole);
        fade(&mut pixels, &whole, 128);
        assert_eq!(pixels, [128, 50, 0, 128]);
        fade(&mut pixels, &whole, 0);
        assert_eq!(pixels, [0; 4]);
    }
}
