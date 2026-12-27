//! The name of the icon under the pointer, on a surface of its own above the
//! dock: it may reach beyond the dock's surface, and coming and going it
//! costs no drawing of the dock.
//!
//! What is new on it appears with the next commit of the dock's surface, so
//! both always show the same moment. In Hyprland it may be a part of another
//! surface, see `beside`, which is committed right before the dock's.

use muelle_core::{frame::DockEdge, layout::Rect};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::{
    compositor::{CompositorState, Region, Surface},
    globals::GlobalData,
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
    subcompositor::SubcompositorState,
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface},
};

use crate::{
    Shell,
    canvas::{Area, PixelOrder},
    geometry::oriented,
    pixels::PixelFormat,
    scale::Scale,
};

/// Space between an icon and the arrow (`label_gap` of
/// `apps/dock/src/scene.rs`), in logical pixels as the others here.
const GAP: f32 = 8.0;
/// Height of the arrow, and half its width.
const ARROW: u32 = 6;
/// The arrow stays this far from the ends of the plate, whose corners are
/// round.
const CORNER: u32 = 7;
/// One on the screen, one on its way there, one to draw into.
const MOST_BUFFERS: usize = 3;

/// A buffer to fill, every pixel of it. All in pixels.
#[derive(Debug)]
pub struct LabelCanvas<'a> {
    /// As in `Canvas`.
    pub output: Option<&'a str>,
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    /// Index in `Placement::items`.
    pub item: usize,
    /// As large as `Labels::plate` said, without the arrow.
    pub plate: Area,
    /// Where the arrow ends, and how far that is from the plate.
    pub tip: (f32, f32),
    pub arrow: u32,
    pub edge: DockEdge,
    /// In 120ths.
    pub scale: u32,
    pub order: PixelOrder,
}

/// Whoever knows the names and draws them.
pub trait Labels {
    /// How large the plate is, in pixels, at a scale in 120ths, for an item of
    /// the dock on this output (as in `Canvas`). `None` while there is nothing
    /// to show; `Shell::relabel` tells when that changes.
    fn plate(&mut self, output: Option<&str>, item: usize, scale: u32) -> Option<(u32, u32)>;

    fn draw(&mut self, canvas: LabelCanvas<'_>);
}

/// What is in a label's buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Picture {
    item: usize,
    /// Of the surface.
    size: (u32, u32),
    plate: Area,
    tip: (f32, f32),
    scale: Scale,
    /// Counts the calls of `Shell::relabel`.
    version: u64,
}

/// What a label shows, and where on the surface it is a part of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shown {
    picture: Picture,
    at: (i32, i32),
}

/// Where a dock's labels may be.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    pub edge: DockEdge,
    /// The dock's surface, which is in the middle of `span`.
    pub surface: (u32, u32),
    /// Length of the screen's edge, if known.
    pub span: Option<u32>,
    pub scale: Scale,
}

impl Shown {
    /// The label for the icon at `icon`, in pixels of the dock's surface.
    pub fn new(item: usize, version: u64, icon: Rect, plate: (u32, u32), room: Room) -> Self {
        let Room {
            edge,
            surface,
            span,
            scale,
        } = room;
        let factor = scale.factor() as f32;
        let arrow = scale.pixels(ARROW);
        let (plate_along, plate_across) = oriented(edge, plate.0, plate.1);
        // Whole pixels, so that the compositor need not resample it.
        let whole = |pixels: u32| {
            let length = (pixels as f32 / factor - 1e-3).ceil() as u32;
            length.next_multiple_of(scale.step())
        };
        let (along, across) = (whole(plate_along), whole(plate_across + arrow));
        let (columns, rows) = (scale.pixels(along), scale.pixels(across));

        let (surface_along, _) = oriented(edge, surface.0, surface.1);
        let (start, length) = if edge.is_vertical() {
            (icon.y, icon.height)
        } else {
            (icon.x, icon.width)
        };
        let center = (start + length / 2.0) / factor;
        let wanted = (center - along as f32 / 2.0).round() as i32;
        let span = span.unwrap_or(0).max(surface_along);
        let first = -((span - surface_along) / 2).cast_signed();
        let last = first.saturating_add_unsigned(span.saturating_sub(along));
        let from = wanted.clamp(first, last);
        // In the middle the arrow keeps its place while the label moves, and
        // nothing has to be drawn again.
        let middle = columns as f32 / 2.0;
        let tip = if from == wanted {
            middle
        } else {
            let most = (plate_along as f32 / 2.0 - scale.pixels(CORNER + ARROW) as f32).max(0.0);
            let tip = ((center - from as f32) * factor).round();
            tip.clamp(middle - most, middle + most)
        };

        let before = (columns - plate_along) / 2;
        let beyond = rows - arrow - plate_across;
        let near = |place: f32| (place / factor).round() as i32;
        let gap = GAP * factor;
        let (at, plate_at, tip) = match edge {
            DockEdge::Bottom => (
                (from, near(icon.y - gap) - across.cast_signed()),
                (before, beyond),
                (tip, rows as f32),
            ),
            DockEdge::Left => (
                (near(icon.x + icon.width + gap), from),
                (arrow, before),
                (0.0, tip),
            ),
            DockEdge::Right => (
                (near(icon.x - gap) - across.cast_signed(), from),
                (beyond, before),
                (rows as f32, tip),
            ),
        };
        Self {
            picture: Picture {
                item,
                size: oriented(edge, along, across),
                plate: Area {
                    x: plate_at.0,
                    y: plate_at.1,
                    width: plate.0,
                    height: plate.1,
                },
                tip,
                scale,
                version,
            },
            at,
        }
    }

    /// The same on another surface, on which the dock's corner is there.
    pub const fn on(self, (x, y): (i32, i32)) -> Self {
        Self {
            at: (self.at.0 + x, self.at.1 + y),
            ..self
        }
    }
}

/// What a label is drawn with.
pub(crate) struct Tools<'a> {
    pub output: Option<&'a str>,
    pub shm: &'a Shm,
    pub format: PixelFormat,
    pub labels: &'a mut dyn Labels,
    pub edge: DockEdge,
}

/// The surface of one dock's labels. Must go before the one it is a part of.
pub(crate) struct Label {
    /// With fractional scales.
    viewport: Option<WpViewport>,
    subsurface: WlSubsurface,
    surface: Surface,
    /// Only there while a label is.
    memory: Option<Memory>,
    shown: Option<Shown>,
}

struct Memory {
    pool: SlotPool,
    buffers: Vec<Buffer>,
}

impl Drop for Label {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        // `surface` follows by itself.
    }
}

/// What has become of a label.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Change {
    None,
    /// To be committed with the surface it is a part of.
    Ready,
    /// The compositor holds all buffers.
    Wait,
}

impl Label {
    pub fn new(
        subcompositor: &SubcompositorState,
        viewporter: Option<&WpViewporter>,
        compositor: &CompositorState,
        parent: &WlSurface,
        qh: &QueueHandle<Shell>,
    ) -> Result<Self, String> {
        let (subsurface, surface) = subcompositor.create_subsurface(parent.clone(), qh);
        let label = Self {
            viewport: viewporter
                .map(|viewporter| viewporter.get_viewport(&surface, qh, GlobalData)),
            subsurface,
            surface: surface.into(),
            memory: None,
            shown: None,
        };
        // Nothing of it takes the pointer.
        let nowhere = Region::new(compositor).map_err(|error| error.to_string())?;
        let surface = label.surface.wl_surface();
        surface.set_input_region(Some(nowhere.wl_region()));
        Ok(label)
    }

    pub const fn shown(&self) -> Option<Shown> {
        self.shown
    }

    pub fn show(&mut self, shown: Shown, tools: Tools<'_>) -> Result<Change, String> {
        if self.shown == Some(shown) {
            return Ok(Change::None);
        }
        if self.shown.is_none_or(|last| last.picture != shown.picture)
            && !self.draw(shown.picture, tools)?
        {
            return Ok(Change::Wait);
        }
        if self.shown.is_none_or(|last| last.at != shown.at) {
            self.subsurface.set_position(shown.at.0, shown.at.1);
        }
        self.shown = Some(shown);
        Ok(Change::Ready)
    }

    /// Returns whether there was a buffer.
    fn draw(&mut self, picture: Picture, tools: Tools<'_>) -> Result<bool, String> {
        let Picture { size, scale, .. } = picture;
        let (width, height) = scale
            .buffer(size)
            .ok_or_else(|| format!("a label of {size:?}"))?;
        let memory = match &mut self.memory {
            Some(memory) => memory,
            none => {
                let bytes = width as usize * height as usize * 4;
                let pool = SlotPool::new(bytes, tools.shm).map_err(|error| error.to_string())?;
                none.insert(Memory {
                    pool,
                    buffers: Vec::new(),
                })
            }
        };
        memory
            .buffers
            .retain(|buffer| buffer.slot().has_active_buffers());
        if memory.buffers.len() >= MOST_BUFFERS {
            return Ok(false);
        }
        let (columns, rows) = (width.cast_signed(), height.cast_signed());
        let (buffer, pixels) = memory
            .pool
            .create_buffer(columns, rows, columns * 4, tools.format.shm())
            .map_err(|error| error.to_string())?;
        tools.labels.draw(LabelCanvas {
            output: tools.output,
            pixels,
            width,
            height,
            item: picture.item,
            plate: picture.plate,
            tip: picture.tip,
            arrow: scale.pixels(ARROW),
            edge: tools.edge,
            scale: scale.in_120ths(),
            order: tools.format.order(),
        });
        let surface = self.surface.wl_surface();
        match &self.viewport {
            Some(viewport) => viewport.set_destination(size.0.cast_signed(), size.1.cast_signed()),
            None => surface.set_buffer_scale(scale.whole()),
        }
        buffer
            .attach_to(surface)
            .map_err(|error| error.to_string())?;
        surface.damage_buffer(0, 0, columns, rows);
        surface.commit();
        memory.buffers.push(buffer);
        Ok(true)
    }

    /// What it returns has to stay until that surface is committed: it
    /// holds what is on the screen.
    pub fn hide(&mut self) -> Option<impl Sized + use<>> {
        self.shown.take()?;
        let surface = self.surface.wl_surface();
        surface.attach(None, 0, 0);
        surface.commit();
        self.memory.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(edge: DockEdge, scale: u32, span: Option<u32>) -> Room {
        Room {
            edge,
            surface: oriented(edge, 800, 127),
            span,
            scale: Scale::from_120ths(scale).unwrap_or(Scale::ONE),
        }
    }

    fn icon(x: f32, y: f32) -> Rect {
        Rect {
            x,
            y,
            width: 48.0,
            height: 48.0,
        }
    }

    fn place(icon: Rect, plate: (u32, u32), room: Room) -> ((i32, i32), Picture) {
        let shown = Shown::new(0, 0, icon, plate, room);
        (shown.at, shown.picture)
    }

    #[test]
    fn it_is_beside_the_icon_with_the_arrow_in_the_middle() {
        let plate = (60, 28);
        let bottom = room(DockEdge::Bottom, 120, Some(1920));
        let (at, picture) = place(icon(300.0, 60.0), plate, bottom);
        assert_eq!((at, picture.size), ((294, 60 - 8 - 34), (60, 34)));
        assert_eq!((picture.plate.x, picture.plate.y), (0, 0));
        assert_eq!(picture.tip, (30.0, 34.0));

        let left = room(DockEdge::Left, 120, Some(1080));
        let (at, picture) = place(icon(17.0, 300.0), plate, left);
        assert_eq!((at, picture.size), ((17 + 48 + 8, 310), (66, 28)));
        assert_eq!((picture.plate.x, picture.tip), (6, (0.0, 14.0)));

        let right = room(DockEdge::Right, 120, Some(1080));
        let (at, picture) = place(icon(60.0, 300.0), plate, right);
        assert_eq!((at, picture.size), ((60 - 8 - 66, 310), (66, 28)));
        assert_eq!((picture.plate.x, picture.tip), (0, (66.0, 14.0)));
    }

    #[test]
    fn it_stays_on_the_screen_and_still_points_at_the_icon() {
        // The surface begins 10 from the end of the screen.
        let room = room(DockEdge::Bottom, 120, Some(820));
        let (at, picture) = place(icon(20.0, 60.0), (200, 28), room);
        assert_eq!((at.0, picture.tip.0), (-10, 44.0 + 10.0));
        let (at, picture) = place(icon(740.0, 60.0), (200, 28), room);
        assert_eq!((at.0, picture.tip.0), (610, 764.0 - 610.0));
        // Not at the round corner.
        let (_, picture) = place(icon(-34.0, 60.0), (200, 28), room);
        assert_eq!(picture.tip.0, 13.0);
        // Wider than the screen.
        let (at, _) = place(icon(20.0, 60.0), (900, 28), room);
        assert_eq!(at.0, -10);
        // Nothing is known of the screen but what the dock takes.
        let unknown = Room { span: None, ..room };
        assert_eq!(place(icon(20.0, 60.0), (200, 28), unknown).0.0, 0);
    }

    #[test]
    fn its_buffer_has_whole_pixels_at_every_scale() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for scale in [120, 126, 150, 180, 210, 240, 121, 160] {
                let room = room(edge, scale, Some(3000));
                for width in 30..120 {
                    let (_, picture) = place(icon(300.0, 60.0), (width, 36), room);
                    let (columns, rows) = (
                        room.scale.pixels(picture.size.0),
                        room.scale.pixels(picture.size.1),
                    );
                    let plate = picture.plate;
                    let step = room.scale.step();
                    assert_eq!((picture.size.0 % step, picture.size.1 % step), (0, 0));
                    assert!(plate.x + plate.width <= columns && plate.y + plate.height <= rows);
                    assert!(picture.tip.0 <= columns as f32 && picture.tip.1 <= rows as f32);
                }
            }
        }
    }

    /// Only its place changes, for which nothing is drawn.
    #[test]
    fn it_moves_with_the_icon_without_a_new_picture() {
        let room = room(DockEdge::Bottom, 240, Some(1920));
        let (first, picture) = place(icon(600.0, 120.0), (101, 56), room);
        for step in 1..40 {
            let by = step as f32 * 0.37;
            let (at, moved) = place(icon(600.0 + by, 120.0 - by), (101, 56), room);
            assert_eq!(moved, picture);
            assert!((at.0 - first.0) as f32 - by / 2.0 < 1.0);
        }
    }
}
