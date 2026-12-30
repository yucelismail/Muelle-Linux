//! The connection to the compositor and the dock's surface on each output.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use calloop::{
    EventLoop, LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use muelle_core::{frame::DockEdge, layout::Rect};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    globals::GlobalData,
    output::{OutputHandler, OutputState},
    reexports::protocols::wp::{
        fractional_scale::v1::client::{
            wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
            wp_fractional_scale_v1::{self, WpFractionalScaleV1},
        },
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    },
    registry::{ProvidesRegistryState, RegistryHandler, RegistryState},
    registry_handlers,
    seat::SeatState,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor as Edges, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler,
            LayerSurface, LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
    subcompositor::SubcompositorState,
};
use wayland_client::{
    Connection, DispatchError, Proxy, QueueHandle, Weak,
    backend::{ObjectId, WaylandError},
    globals::{BindError, GlobalList, registry_queue_init},
    protocol::{
        wl_callback::{self, WlCallback},
        wl_output::{self, WlOutput},
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};

use crate::{
    activation::{Activation, WithToken},
    anchor::Anchor,
    beside::{self, Beside},
    blur::{Blur, Effect, rounded},
    canvas::{AROUND, Area, Canvas, Draw, DrawAway, Lifts, Placed, placed, raised},
    drag::{self, Aside, Drag, Drags, Leaving},
    fold::Fold,
    frames::{Frames, Motion},
    geometry::{Geometry, Hiding, Placement, SHADOW_ROOM, oriented},
    hide::{Hide, Rest, further, slid, slide_pixels, unslid},
    hover::{Hover, Pose},
    icons::{Teller, Told as IconsTold},
    label::{self, Change, Label, Labels, Shown, Tools},
    menu::{Dismissed, Menu, Menus, Popups, Spot as MenuSpot},
    order::OutputOrder,
    pixels::PixelFormat,
    pointer::Pointers,
    press::{Button, Click, Key, Targets},
    preview::Resting,
    retry::Retry,
    ring::Ring,
    scale::{Fractional, Scale},
    trigger::{self, Trigger},
    windows::{News, Spot, WindowId, Windows},
};

/// How deep a hidden dock takes the pointer at its edge (`EDGE_DEPTH` of
/// `apps/dock/src/edge_watch.rs`).
const EDGE_DEPTH: u32 = 2;
/// The same where a panel is between the dock and the edge of the screen:
/// there nothing stops the pointer.
const PANEL_DEPTH: u32 = 6;
/// The name compositors show for the surface, for example in layer rules.
const NAMESPACE: &str = "muelle-dock";
/// KWin takes a surface for a panel only by this name. Magic Lamp looks for the
/// panel to know to which side a window flows; without one it is always down.
const KWIN_NAMESPACE: &str = "dock";
/// The same for the surface that measures the edge and is never seen.
const PROBE_NAMESPACE: &str = "muelle-probe";
/// And for the one that is only a place, see `anchor`.
const ANCHOR_NAMESPACE: &str = "muelle-anchor";
/// And for the one at the edge of the screen, see `trigger`.
const TRIGGER_NAMESPACE: &str = "muelle-edge";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot connect to a Wayland compositor: {0}")]
    Connect(#[from] wayland_client::ConnectError),
    #[error("the compositor did not list what it offers: {0}")]
    Globals(#[from] wayland_client::globals::GlobalError),
    #[error("this desktop cannot show the dock: it does not offer wlr-layer-shell ({0})")]
    NoLayerShell(#[source] BindError),
    #[error("the compositor does not offer {0}: {1}")]
    Missing(&'static str, #[source] BindError),
    #[error("the compositor's answer makes no sense: {0}")]
    Answer(DispatchError),
    #[error("the compositor ended the connection: {0}")]
    Protocol(WaylandError),
    #[error("cannot draw the dock: {0}")]
    Draw(String),
    #[error("the event loop failed: {0}")]
    Loop(#[from] calloop::Error),
}

/// The placement on the output with this connector name, such as `DP-1`;
/// `None` while it is not known where the compositor puts the dock, or if it
/// does not name its outputs.
pub type PlacementFor = Box<dyn Fn(Option<&str>) -> Placement>;

/// Told what is new about the open windows, after each round of events.
/// Returns whether the docks now have other items, as `Shell::rearrange`.
pub type FollowWindows = Box<dyn FnMut(&Windows, &News) -> bool>;

/// Something for which a hidden dock comes out for a while.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peek {
    /// The docks that do, by the names of their outputs; none for all.
    pub outputs: Vec<String>,
    /// If none is on one of those, all do.
    pub or_all: bool,
    pub lasts: Duration,
}

impl Peek {
    /// Which of the docks on these outputs do. One whose output is not known
    /// may be the right one.
    fn comes(&self, docks: &[Option<String>]) -> Vec<bool> {
        let is_meant = |name: &Option<String>| {
            let is_named = |name| self.outputs.contains(name);
            self.outputs.is_empty() || name.as_ref().is_none_or(is_named)
        };
        let all = self.or_all && !docks.iter().any(is_meant);
        docks.iter().map(|name| all || is_meant(name)).collect()
    }
}

/// Takes what is new since the last time. Asked after each round of events.
pub type Peeks = Box<dyn FnMut() -> Vec<Peek>>;

pub struct Options {
    /// A dock on every output. Otherwise there is one: on `output`, else on
    /// the main one, and where that is not known the compositor chooses.
    pub every_output: bool,
    /// The name of the output for the one dock. While that is not there it is
    /// as if none were named.
    pub output: Option<String>,
    /// Asked again after each `Shell::rearrange`, for the items; the edge
    /// stays as it was. Whatever `draw` and `labels` know of the items must
    /// always be what this returns: between the two no dock is drawn.
    pub placement: PlacementFor,
    /// The items are not the same on every output. The docks are then arranged
    /// anew when one of them turns out to be on another output.
    pub items_by_output: bool,
    pub draw: Draw,
    pub draw_away: DrawAway,
    pub labels: Box<dyn Labels>,
    pub windows: FollowWindows,
    pub click: OnClick,
    pub menus: Box<dyn Menus>,
    pub drags: Box<dyn Drags>,
    pub windows_in: WindowsIn,
    pub lifts: Lifts,
    pub peeks: Peeks,
    /// The first drawing waits until [`Shell::release`], but no longer than
    /// this; everything else goes on meanwhile.
    pub hold: Option<Duration>,
    /// Receives one line of text per event worth keeping.
    pub log: fn(&str),
}

/// Told of a click once everything else that came with it is known: the list
/// of windows is the newest one. What it returns is called once, with a token
/// that lets the window of a started app come to the front.
pub type OnClick = Box<dyn FnMut(&Windows, &Click) -> Option<WithToken>>;

/// Names each window that has an item in the dock on this output, with the key
/// of that item. Asked again after news of windows, and when a dock is drawn
/// anew; `Shell::windows_moved` is for anything else.
pub type WindowsIn = Box<dyn Fn(&Windows, Option<&str>, &mut dyn FnMut(&str, WindowId))>;

/// The protocols for fractional scales, when the compositor has both.
pub(crate) struct FractionalScales {
    pub viewporter: WpViewporter,
    manager: WpFractionalScaleManagerV1,
}

/// What the dock uses of what this compositor offers.
pub(crate) struct Capabilities {
    pub fractional: Option<FractionalScales>,
    pub blur: Blur,
    pub pixels: PixelFormat,
    /// For the labels; there are none without it.
    pub subcompositor: Option<SubcompositorState>,
    /// Where labels and what is dragged need a surface that is not the dock's.
    beside: Option<beside::Needed>,
}

impl Capabilities {
    fn bind(
        globals: &GlobalList,
        registry: &RegistryState,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Self {
        let fractional = || {
            let viewporter: WpViewporter = globals.bind(qh, 1..=1, GlobalData).ok()?;
            let Ok(manager) = globals.bind(qh, 1..=1, GlobalData) else {
                viewporter.destroy();
                return None;
            };
            Some(FractionalScales {
                viewporter,
                manager,
            })
        };
        Self {
            fractional: if forced("MUELLE_WHOLE_SCALES") {
                None
            } else {
                fractional()
            },
            blur: Blur::bind(registry, qh),
            // Until the compositor has told what it takes.
            pixels: PixelFormat::Argb8888,
            beside: beside::Needed::bind(globals, qh),
            subcompositor: SubcompositorState::bind(
                compositor.wl_compositor().clone(),
                globals,
                qh,
            )
            .ok(),
        }
    }

    /// Whether the compositor lets go of buttons by itself.
    pub fn lets_go(&self) -> bool {
        self.beside.as_ref().is_some_and(beside::Needed::lets_go)
    }

    fn line(&self) -> String {
        let scales = match self.fractional {
            Some(_) => "fractional",
            None => "whole",
        };
        let blur = self.blur.protocol().unwrap_or("none");
        let labels = match self.subcompositor {
            Some(_) => "",
            None => ", no labels",
        };
        format!(
            "compositor: {scales} scales, {}, blur: {blur}{labels}",
            self.pixels.name()
        )
    }
}

/// The tests' way to the paths that their compositor would not take. Not in
/// release builds, except to measure them.
pub(crate) fn forced(variable: &str) -> bool {
    cfg!(any(debug_assertions, feature = "frame-times")) && std::env::var_os(variable).is_some()
}

/// How long a dock waits for its size at most. It then takes the last one.
const SIZING: Duration = Duration::from_secs(1);

/// How far a dock is. Only the compositor knows how long the edge is without
/// what other panels take, so it is asked first.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// The new surface spans the edge, to learn its length.
    Probing,
    /// A size is requested. Until the compositor has come to this
    /// `wl_display.sync`, sent just before the request, it answers older ones.
    Requested(ObjectId),
    /// The next answer is the one to the request. Until then: a compositor
    /// that gives the dock another size than it wants, and had given it that
    /// before, may see nothing to tell.
    Sizing(Instant),
    Ready,
}

/// What a dock has to fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Room {
    /// Length of the edge, once known.
    span: Option<u32>,
    pub scale: Scale,
}

/// What a buffer was drawn for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Drawn {
    pub size: (u32, u32),
    /// At rest.
    bar: Area,
    pub pose: Pose,
    pub scale: Scale,
    /// Counts the calls of `Shell::redraw`.
    version: u64,
    /// And those of `Shell::rearrange`.
    arrangement: u64,
    /// Whether it could be blurred.
    blur: bool,
    /// How far it has slid away, in pixels of the buffer.
    shift: u32,
    /// Nothing of it is there.
    away: bool,
    /// An item is dragged, and the others are moving aside.
    aside: Option<Aside>,
}

impl Drawn {
    /// Whether the other differs only by magnification, the slide and a drag.
    fn is_like(&self, other: &Self) -> bool {
        let still = |drawn: &Self| Self {
            pose: Pose::REST,
            shift: 0,
            away: false,
            aside: None,
            ..*drawn
        };
        still(self) == still(other)
    }
}

/// What the compositor knows of a surface besides its buffer. Sent again only
/// when it changes: not with each frame of magnification.
#[derive(Default)]
struct Told {
    input: Option<Area>,
    /// The boxes behind which it blurs, and for which `Shell::version`:
    /// another protocol counts as one, and has to be told.
    blur: Option<(Vec<Area>, u64)>,
}

/// The outputs that a surface is on, in the order in which it came there. It
/// may reach over the end of its own into the next, and leave that again.
pub(crate) struct Outputs<T>(Vec<T>);

impl<T: Clone + PartialEq> Outputs<T> {
    /// The one that counts.
    pub fn first(&self) -> Option<&T> {
        self.0.first()
    }

    fn enter(&mut self, output: &T) {
        if !self.0.contains(output) {
            self.0.push(output.clone());
        }
    }

    fn leave(&mut self, output: &T) {
        self.0.retain(|other| other != output);
    }
}

#[derive(Clone, Copy)]
struct Missed {
    pointer: u32,
    entered: bool,
    at: (f64, f64),
    /// The surface had this size there.
    size: (u32, u32),
}

pub(crate) struct Dock {
    /// These go before the surface they belong to, and the first three before
    /// the one beside.
    label: Option<Label>,
    pub drag: Option<Drag>,
    pub leaving: Option<Leaving>,
    pub beside: Option<Beside>,
    /// The label is on that, and nowhere while there is none.
    apart: bool,
    /// The same for what is dragged.
    pub drags_apart: bool,
    effect: Option<Effect>,
    fractional: Option<Fractional>,
    pub layer: LayerSurface,
    /// `None` when the compositor chose the output.
    output: Option<WlOutput>,
    /// Where the surface is.
    pub outputs: Outputs<WlOutput>,
    /// The connector name of that output, or else of the last one.
    pub name: Option<String>,
    /// The output, with its logical size, whose edge was last measured.
    measured: Option<(WlOutput, (i32, i32))>,
    /// That output is gone, and what is known of its edge says nothing about
    /// the next one.
    gone: bool,
    /// Measures the edge again while the dock stays as it is.
    probe: Option<LayerSurface>,
    /// Where the compositor needs it to find the icons.
    anchor: Option<Anchor>,
    /// While it is away behind a panel.
    trigger: Option<Trigger>,
    /// The pointer that was last on such a surface, and where. A new one comes
    /// under a pointer that has not moved: that did not ask for the dock again.
    behind: Option<(u32, (f64, f64))>,
    pub placement: Placement,
    /// For which `Shell::arrangement` that is.
    pub arrangement: u64,
    phase: Phase,
    room: Room,
    pub geometry: Geometry,
    /// What `geometry` is for.
    pub fitted: Room,
    /// The surface's size as last configured.
    pub size: (u32, u32),
    /// To be drawn, or at least committed, by `settle`.
    due: bool,
    /// What is on the surface; nothing before the first drawing.
    pub drawn: Option<Drawn>,
    /// The items of that drawing.
    targets: Option<Targets>,
    /// The part of the buffer that this one filled.
    painted: Area,
    /// The buffer of the dock at rest.
    buffer: Option<Buffer>,
    /// Those of the dock in motion.
    ring: Option<Ring>,
    told: Told,
    pub hover: Hover,
    pub hide: Hide,
    /// The menu of one of its icons is open. It stands still for that long:
    /// `Menu::pointers` has what it is not told.
    pub menu: bool,
    /// The windows of an app are shown beside it, see `preview.rs`.
    pub preview: bool,
    /// Such a menu has gone and still folds up.
    pub folds: bool,
    /// How deep the screen is where the dock hides, without what panels take;
    /// once known.
    depth: Option<u32>,
    /// That was asked since the dock went away.
    asked: bool,
    /// The pointer that came or moved between two sizes, and where: it may rest
    /// there, and nothing more be heard of it.
    missed: Option<Missed>,
    /// The pointer has moved since the last drawing.
    moved: bool,
    /// The same for `Frames`, which measures how long that is.
    motion: Motion,
    /// When magnification was last drawn, while time changes it.
    clock: Option<Instant>,
    /// The compositor will say when the next frame may come.
    waiting: bool,
    /// How high the items were when it was last drawn, if any was bouncing. One
    /// more frame then shows them where they belong.
    lifts: Option<Vec<f32>>,
    /// There was no buffer to draw into; the next frame tries again.
    postponed: bool,
    created: Instant,
    shown: bool,
    /// What `changes` was when `settle` last ended.
    changed: bool,
}

impl Dock {
    fn wanted(&self) -> Geometry {
        Geometry::new(&self.placement, self.room.span, self.room.scale)
    }

    /// Takes the geometry for the room and the items there are.
    fn fit(&mut self) {
        let geometry = self.wanted();
        if geometry != self.geometry {
            let (from, to) = (self.geometry.size, geometry.size);
            self.hide.refit(further(geometry.edge(), from, to));
            // The pointer rests while the bar changes around its middle.
            let earlier = geometry.middle() - self.geometry.middle();
            let thicker = geometry.thickness() - self.geometry.thickness();
            // During a drag only the dots have changed, and more room counts.
            if self.drag.is_none() {
                self.hover.refit((earlier, thicker), &geometry.reach());
            }
        }
        self.geometry = geometry;
        self.fitted = self.room;
    }

    /// Where the item is on the surface as it is.
    pub fn spot_of(&self, key: &Key) -> Option<MenuSpot> {
        self.next_spot(&self.placement, key)
    }

    /// And where it will be with this placement, in the room there is.
    pub fn next_spot(&self, placement: &Placement, key: &Key) -> Option<MenuSpot> {
        let mut keys = placement.keys.iter();
        let index = keys.position(|other| other.as_ref() == Some(key))?;
        let geometry = Geometry::new(placement, self.room.span, self.room.scale);
        let (_, place) = geometry.slots().nth(index)?;
        Some(MenuSpot {
            edge: geometry.edge(),
            size: geometry.size,
            configured: self.size,
            index,
            bar: geometry.bar(self.size),
            place,
            scale: self.room.scale,
        })
    }

    /// Whether the items of this placement would be where they are now.
    pub fn fits(&self, placement: &Placement) -> bool {
        let geometry = Geometry::new(placement, self.room.span, self.room.scale);
        geometry.is_like(&self.geometry)
    }

    /// Where the icon of this item is on the surface now, in logical pixels, but
    /// for the slide.
    pub fn icon_of(&self, key: &Key) -> Option<Area> {
        let pose = self.drawn.as_ref()?.pose;
        let icons = self.targets.as_ref()?.icons(pose);
        let mut icons = icons.into_iter();
        icons.find_map(|(own, area)| (own == key).then_some(area))
    }

    /// Where a place of the surface is on the dock once that is wholly there: on
    /// its way it is seen elsewhere.
    pub fn unslid(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let drawn = self.drawn.as_ref()?;
        let shift = f64::from(drawn.shift) / drawn.scale.factor();
        unslid(at, self.geometry.edge(), shift, drawn.size)
    }

    /// The logical size of the output it is on, once known.
    pub fn screen(&self) -> Option<(i32, i32)> {
        self.measured.as_ref().map(|&(_, size)| size)
    }

    /// How much of the edge panels leave, once known.
    pub const fn span(&self) -> Option<u32> {
        self.room.span
    }

    /// Whether it is not to go because of a pointer.
    fn is_kept(&self) -> bool {
        let has_popup = self.menu || self.preview || self.folds;
        self.hover.is_inside() || has_popup || self.drag.is_some()
    }

    /// A pointer has left it.
    pub fn left(&mut self, pointer: u32) {
        let before = self.hover.along();
        self.hover.left(pointer);
        self.hide.left(pointer);
        if self.missed.is_some_and(|missed| missed.pointer == pointer) {
            self.missed = None;
        }
        if self.hover.along() != before {
            self.motion.came();
        }
    }

    fn drop_trigger(&mut self) {
        if self.trigger.take().is_some() {
            // Nobody may tell when the pointer leaves it.
            self.hide.nothing_behind();
        }
    }

    /// Whether it is drawn at its size, and no other was requested.
    pub fn is_whole(&self) -> bool {
        let fits = |drawn: &Drawn| drawn.size == self.size;
        self.phase == Phase::Ready && self.drawn.as_ref().is_some_and(fits)
    }

    /// The size that a place told now is for. Between two sizes the compositor
    /// has the new one from the request on, as wlroots does.
    pub fn told_size(&self) -> (u32, u32) {
        match self.phase {
            Phase::Requested(_) => self.size,
            _ => self.geometry.size,
        }
    }

    /// Whether what is on the surface is all there is to be, but for what only
    /// time changes.
    pub fn is_current(&self) -> bool {
        self.is_settled() && self.room == self.fitted
    }

    /// Whether it goes from one size or output to another: what is on the
    /// surface may no longer fit its items.
    fn changes(&self) -> bool {
        self.probe.is_some() || self.phase != Phase::Ready
    }

    /// Whether what is on the surface is what the compositor has room for.
    pub fn is_settled(&self) -> bool {
        let fits = |drawn: &Drawn| drawn.size == self.size;
        !self.changes() && self.drawn.as_ref().is_some_and(fits)
    }

    /// Whether magnification or a bounce has something to draw, and may.
    fn animates(&self, lifts: &Lifts) -> bool {
        let bounces =
            || self.lifts.is_some() || lifts(self.name.as_deref(), Instant::now()).is_some();
        let wants = self.moved
            || self.hover.is_moving()
            || self.hide.is_moving()
            || self.postponed
            || self.drag.as_ref().is_some_and(Drag::wants_frame)
            || self.is_to_lose()
            || self.has_gap()
            || bounces();
        // Without a buffer the dock is not there yet.
        !self.hide.is_away() && wants && !self.waiting && self.drawn.is_some()
    }

    /// Whether it is still drawn for a drag that has ended, also if there was
    /// no icon to take away.
    fn has_gap(&self) -> bool {
        self.drag.is_none() && self.drawn.is_some_and(|drawn| drawn.aside.is_some())
    }

    /// Whether the pointer makes the dock larger than at rest.
    fn grows(&self) -> bool {
        self.hover.is_inside() && self.geometry.magnifies()
    }

    /// Where the surface takes the pointer.
    fn input(&self) -> Area {
        let (edge, size) = (self.geometry.edge(), self.size);
        // So that the compositor has less reason to let go of it.
        if self.drags_apart && self.drag.as_ref().is_some_and(Drag::is_held) {
            let (width, height) = size;
            return Area {
                x: 0,
                y: 0,
                width,
                height,
            };
        }
        if !self.hide.goes() {
            // Also while it comes: it must not lose the one it comes for.
            return self.geometry.input_area(size, self.grows());
        }
        let strip = self.geometry.edge_strip(size, self.edge_depth());
        if self.hide.is_away() {
            return strip;
        }
        let shift = self.hide.shift(self.geometry.slide_distance());
        let left = slid(self.geometry.input_area(size, false), edge, shift, size);
        joined(left, strip)
    }

    fn edge_depth(&self) -> u32 {
        let whole = self.measured.as_ref().map(|&(_, size)| {
            let across = if self.geometry.edge().is_vertical() {
                size.0
            } else {
                size.1
            };
            across.max(0).cast_unsigned()
        });
        match (self.depth, whole) {
            // It cannot be known on which side the panel is.
            (Some(free), Some(whole)) if free < whole => PANEL_DEPTH,
            _ => EDGE_DEPTH,
        }
    }

    /// Takes the answer to `span_edge`.
    fn measure(&mut self, size: (u32, u32)) {
        let edge = self.placement.edge;
        self.room.span = spanned(edge, size);
        if self.placement.hide.is_some() {
            let (_, across) = oriented(edge, size.0, size.1);
            self.depth = (across > 0).then_some(across);
        }
    }

    /// The label for what is on the surface.
    fn label(&self, version: u64, labels: &mut dyn Labels) -> Option<Shown> {
        let has_popup = self.menu || self.preview || self.folds;
        if !self.hide.is_out() || has_popup || self.drag.is_some() {
            return None;
        }
        let corner = if self.apart {
            self.beside.as_ref()?.offset()?
        } else {
            (0, 0)
        };
        let drawn = self.drawn.as_ref()?;
        let item = self.geometry.icon_at(drawn.pose, self.hover.along()?)?;
        let plate = labels.plate(self.name.as_deref(), item, drawn.scale.in_120ths());
        // There is no surface without a size.
        let plate = plate.filter(|&(width, height)| width > 0 && height > 0)?;
        let placed = placed(&self.geometry, drawn.size, drawn.scale, drawn.pose);
        let height = self.geometry.bounce() * drawn.scale.factor() as f32;
        let lifts = self.lifts.as_deref().unwrap_or_default();
        // It goes up with an icon that bounces, which would be under it.
        let edge = self.geometry.edge();
        let icon = *raised(edge, &placed.items, lifts, height).get(item)?;
        let room = label::Room {
            edge: self.geometry.edge(),
            surface: drawn.size,
            span: self.fitted.span,
            scale: drawn.scale,
        };
        Some(Shown::new(item, version, icon, plate, room).on(corner))
    }

    /// With all that is a part of it.
    pub fn drop_beside(&mut self) {
        if self.beside.is_some() {
            self.drop_parts_beside();
            self.beside = None;
        }
    }

    fn drop_parts_beside(&mut self) {
        if self.apart {
            self.label = None;
        }
        if self.drags_apart {
            self.drop_ghost();
        }
    }

    /// Where it is, as far as it knows.
    fn place_on_screen(&self) -> beside::Place {
        beside::Place {
            edge: self.geometry.edge(),
            size: self.size,
            zone: self.geometry.exclusive_zone(),
        }
    }

    /// Whether another label is to be shown, or none. Not more often than
    /// there are frames.
    fn relabels(&self, version: u64, labels: &mut dyn Labels) -> bool {
        let shown = self.label.as_ref().and_then(Label::shown);
        self.drawn.is_some() && !self.waiting && shown != self.label(version, labels)
    }

    /// Has the compositor say when the next frame may come. It takes a commit
    /// after this.
    fn wait(&mut self, qh: &QueueHandle<Shell>) {
        if !std::mem::replace(&mut self.waiting, true) {
            let surface = self.layer.wl_surface();
            surface.frame(qh, FrameCallbackData(surface.clone()));
        }
    }

    /// Requests the size that fits the room.
    fn request(&mut self, connection: &Connection, qh: &QueueHandle<Shell>) {
        self.fit();
        let fence = connection.display().sync(qh, GlobalData);
        let (width, height) = self.geometry.size;
        self.layer.set_anchor(anchor(self.placement.edge));
        self.layer.set_size(width, height);
        self.layer
            .set_exclusive_zone(self.geometry.exclusive_zone());
        self.layer.commit();
        self.phase = Phase::Requested(fence.id());
    }
}

/// Makes a surface without a buffer span the edge, as thin as possible, or for
/// a dock that `hides` the whole screen, to learn of panels on that edge. It
/// reserves nothing: the compositor then gives it what all panels leave, also
/// those on lower layers. The answer tells the length.
fn span_edge(layer: &LayerSurface, edge: DockEdge, hides: bool) {
    let (width, height) = if hides { (0, 0) } else { oriented(edge, 0, 1) };
    layer.set_anchor(if hides {
        Edges::all()
    } else if edge.is_vertical() {
        anchor(edge) | Edges::TOP | Edges::BOTTOM
    } else {
        anchor(edge) | Edges::LEFT | Edges::RIGHT
    });
    layer.set_size(width, height);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();
}

/// The length that the answer to `span_edge` tells; 0 would leave it to the
/// dock.
fn spanned(edge: DockEdge, size: (u32, u32)) -> Option<u32> {
    let (along, _) = oriented(edge, size.0, size.1);
    (along > 0).then_some(along)
}

const fn anchor(edge: DockEdge) -> Edges {
    match edge {
        DockEdge::Bottom => Edges::BOTTOM,
        DockEdge::Left => Edges::LEFT,
        DockEdge::Right => Edges::RIGHT,
    }
}

/// Whether the first drawing may come.
#[derive(Debug)]
enum Hold {
    /// Not before `Shell::release`.
    Held(Duration),
    /// A dock is waiting, and this ends it.
    Timed(RegistrationToken),
    Released,
}

/// The state behind the event loop.
pub struct Shell {
    /// Before the docks, on whose surface it is.
    pub(crate) menu: Option<Menu>,
    /// One that has gone and folds up, on the surface of its dock.
    pub(crate) fold: Option<Fold>,
    pub(crate) resting: Resting,
    /// The row that was clicked, for `settle`.
    pub(crate) chosen: Option<(usize, Click)>,
    /// The last one, if the compositor closed it.
    pub(crate) dismissed: Option<Dismissed>,
    /// For menus. `None` where they would not work.
    pub(crate) xdg: Option<Popups>,
    pub(crate) options: Options,
    pub(crate) connection: Connection,
    pub(crate) qh: QueueHandle<Self>,
    pub(crate) handle: LoopHandle<'static, Self>,
    registry_state: RegistryState,
    output_state: OutputState,
    pub(crate) order: OutputOrder,
    pub(crate) compositor: CompositorState,
    pub(crate) layer_shell: LayerShell,
    pub(crate) shm: Shm,
    pool: SlotPool,
    pub(crate) capabilities: Capabilities,
    pub(crate) pointers: Pointers,
    pub(crate) windows: Windows,
    pub(crate) activation: Activation,
    frames: Frames,
    /// Set once it is known what the compositor can do; no dock before that.
    started: bool,
    pub(crate) docks: Vec<Dock>,
    retry: Retry,
    retry_timer: Option<RegistrationToken>,
    /// For `Hide::next`, and when that is.
    wake: Option<(Instant, RegistrationToken)>,
    pub(crate) version: u64,
    /// Counts the calls of `rearrange`.
    pub(crate) arrangement: u64,
    /// Counts the calls of `relabel`.
    pub(crate) label_version: u64,
    /// For `settle`.
    clicks: Vec<Click>,
    /// The places of the icons that the compositor knows.
    icons_told: IconsTold<WindowId, ObjectId>,
    /// They may be other ones by now.
    icons_due: bool,
    hold: Hold,
    stopping: bool,
    failure: Option<Error>,
}

impl Shell {
    /// Connects to the compositor named by the environment. The docks appear
    /// once the loop runs and the outputs are known.
    pub fn connect(handle: &LoopHandle<'static, Self>, options: Options) -> Result<Self, Error> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Self>(&connection)?;
        let qh = queue.handle();
        let layer_shell = LayerShell::bind(&globals, &qh).map_err(Error::NoLayerShell)?;
        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|error| Error::Missing("wl_compositor", error))?;
        let shm = Shm::bind(&globals, &qh).map_err(|error| Error::Missing("wl_shm", error))?;
        // One dock at its usual size; the pool grows when there are more.
        let size = Geometry::new(&(options.placement)(None), None, Scale::ONE).size;
        // Past the limits drawing fails, with a better message.
        let (width, height) = Scale::ONE.buffer(size).unwrap_or((1, 1));
        let pool = SlotPool::new(width as usize * height as usize * 4, &shm)
            .map_err(|error| Error::Draw(error.to_string()))?;
        let registry_state = RegistryState::new(&globals);
        let mut shell = Self {
            menu: None,
            fold: None,
            resting: Resting::default(),
            chosen: None,
            dismissed: None,
            xdg: Popups::bind(&globals, &qh),
            version: 0,
            arrangement: 0,
            label_version: 0,
            clicks: Vec::new(),
            icons_told: IconsTold::default(),
            icons_due: false,
            hold: options.hold.map_or(Hold::Released, Hold::Held),
            options,
            capabilities: Capabilities::bind(&globals, &registry_state, &compositor, &qh),
            pointers: Pointers::new(SeatState::new(&globals, &qh)),
            frames: Frames::bind(&globals, &qh),
            started: false,
            connection: connection.clone(),
            registry_state,
            output_state: OutputState::new(&globals, &qh),
            order: OutputOrder::bind(&globals, &qh),
            // After the outputs, which it names for each window.
            windows: Windows::bind(&globals, &connection, &qh),
            activation: Activation::bind(&globals, &qh),
            qh,
            handle: handle.clone(),
            compositor,
            layer_shell,
            shm,
            pool,
            docks: Vec::new(),
            retry: Retry::default(),
            retry_timer: None,
            wake: None,
            stopping: false,
            failure: None,
        };
        // The pixel formats arrive only now that wl_shm is bound.
        queue.roundtrip(&mut shell).map_err(|error| match error {
            DispatchError::Backend(error) => Error::Protocol(error),
            error => Error::Answer(error),
        })?;
        if !forced("MUELLE_ARGB8888") {
            shell.capabilities.pixels = PixelFormat::choose(shell.shm.formats());
        }
        shell.log(&shell.capabilities.line());
        shell.log(&format!("windows: {}", shell.windows.protocol()));
        if !shell.activation.is_there() {
            shell.log("no activation tokens: new windows may open behind others");
        }
        let subsurfaces = shell.capabilities.subcompositor.is_some();
        if shell.xdg.as_ref().is_some_and(Popups::catches) && !subsurfaces {
            shell.xdg = None;
        }
        if shell.xdg.is_none() {
            shell.log("no menus: the compositor lacks a protocol for them");
        }
        shell.started = true;
        shell.add_missing(None);
        // Before that source, so that reading from the socket counts.
        shell.frames.watch(handle)?;
        WaylandSource::new(connection, queue)
            .insert(handle.clone())
            .map_err(|error| Error::Loop(error.error))?;
        Ok(shell)
    }

    /// Runs until [`stop`](Self::stop) or until the compositor is gone, which
    /// is how a session ends and no error. Sleeps while nothing happens.
    pub fn run(mut self, event_loop: &mut EventLoop<'static, Self>) -> Result<(), Error> {
        // What came while connecting: without an output nothing may follow.
        self.settle();
        while !self.stopping {
            if let Err(error) = event_loop.dispatch(None, &mut self) {
                return match self.connection.backend().last_error() {
                    Some(WaylandError::Io(_)) => {
                        self.log("the compositor is gone");
                        Ok(())
                    }
                    Some(error) => Err(Error::Protocol(error)),
                    None => Err(error.into()),
                };
            }
            self.settle();
            self.frames.end();
            if !self.stopping {
                self.frames.slept();
            }
        }
        self.close_menu("the dock ends");
        self.end_fold();
        self.docks.clear();
        let reports = [
            self.frames.report(),
            self.frames.delays(),
            self.frames.rounds(),
        ];
        for report in reports.iter().flatten() {
            self.log(report);
        }
        // The compositor also cleans up when the socket closes.
        let _ = self.connection.flush();
        self.failure.map_or(Ok(()), Err)
    }

    pub fn stop(&mut self) {
        self.stopping = true;
    }

    /// Draws every dock anew, also those that are not shown yet: whoever
    /// draws would now draw something else.
    pub fn redraw(&mut self) {
        self.version += 1;
        self.touch();
        self.relabel();
    }

    /// Asks for the placement of every dock again: other items are in it, or
    /// something about them is new.
    pub const fn rearrange(&mut self) {
        self.arrangement += 1;
        // Another item may now be where the one with the label was.
        self.relabel();
    }

    /// The names, or what they are drawn with, are new. The docks stay as
    /// they are.
    pub const fn relabel(&mut self) {
        self.label_version += 1;
    }

    /// `Options::windows_in` may now have another answer.
    pub const fn windows_moved(&mut self) {
        self.icons_due = true;
    }

    pub const fn windows(&self) -> &Windows {
        &self.windows
    }

    /// Any seat, for what is done to windows without a click.
    pub fn seat(&self) -> Option<WlSeat> {
        self.pointers.seats.seats().next()
    }

    /// For what `Frames` measures.
    #[cfg(feature = "frame-times")]
    pub(crate) const fn frames(&mut self) -> &mut Frames {
        &mut self.frames
    }

    pub(crate) fn add_pointer(&mut self, seat: WlSeat) {
        let surface = self.compositor.create_surface(&self.qh);
        if let Err(error) = self.pointers.add(&self.qh, &self.shm, seat, surface) {
            self.log(&format!("a pointer cannot be used: {error}"));
        }
    }

    /// A pointer is at this place of a surface.
    pub(crate) fn pointer_at(
        &mut self,
        surface: &WlSurface,
        pointer: u32,
        entered: bool,
        at: (f64, f64),
    ) {
        let Some(index) = self.index_of(surface) else {
            return;
        };
        let menu = self.menu.as_mut().filter(|menu| !menu.hover);
        if let Some(menu) = menu.filter(|menu| menu.is_on(surface)) {
            menu.keep(pointer, Some((entered, at)));
            return;
        }
        let size = self.docks[index].told_size();
        self.told(index, pointer, entered, at, size);
    }

    /// The same for a place on the surface while that has this size.
    pub(crate) fn told(
        &mut self,
        index: usize,
        pointer: u32,
        entered: bool,
        at: (f64, f64),
        size: (u32, u32),
    ) {
        let dock = &mut self.docks[index];
        if !dock.is_whole() {
            let before = dock.missed.filter(|missed| missed.pointer == pointer);
            dock.missed = Some(Missed {
                pointer,
                entered: entered || before.is_some_and(|missed| missed.entered),
                at,
                size,
            });
            return;
        }
        dock.missed = None;
        self.point(index, pointer, entered, at);
    }

    /// Once the new size is there: a pointer that rests on the dock keeps its
    /// place, but one that came or moved meanwhile would be lost. Returns
    /// whether there is one.
    fn catch_up(&mut self, index: usize) -> bool {
        let dock = &mut self.docks[index];
        if !dock.is_whole() {
            return false;
        }
        let Some(missed) = dock.missed.take() else {
            return false;
        };
        let (right, down) = further(dock.geometry.edge(), missed.size, dock.size);
        let at = (missed.at.0 + right, missed.at.1 + down);
        self.point(index, missed.pointer, missed.entered, at);
        self.docks[index].hover.is_inside()
    }

    pub(crate) fn point(&mut self, index: usize, pointer: u32, entered: bool, (x, y): (f64, f64)) {
        let filled = self.is_filled(index);
        let dock = &mut self.docks[index];
        // It has moved from there.
        dock.behind = dock.behind.filter(|&(other, _)| other != pointer);
        if dock.hide.is_away() {
            // While a button is down, places anywhere are told.
            let strip = dock.input();
            let on = |at: f64, from: u32, length: u32| {
                (f64::from(from)..f64::from(from + length)).contains(&at)
            };
            if on(x, strip.x, strip.width) && on(y, strip.y, strip.height) {
                dock.hide.at_edge(pointer, (x, y), Instant::now());
            } else {
                dock.hide.off_edge(pointer);
            }
            return;
        }
        let (at, reach) = (
            dock.geometry.on_bar(dock.size, (x, y)),
            dock.geometry.reach(),
        );
        // It is leaving, and cannot be caught.
        if dock.hide.goes() && (dock.hide.is_pressed() || filled) {
            return;
        }
        let before = dock.hover.along();
        if dock
            .drag
            .as_ref()
            .is_some_and(|drag| drag.is_held_by(pointer))
        {
            let near = dock.drag_is_near(at);
            dock.hover.dragged(pointer, near, at, reach);
        } else {
            dock.hover.moved(pointer, entered, at, reach);
        }
        if dock.hide.goes() && dock.hover.is_inside() {
            // Caught on its way.
            dock.hide.show();
        }
        dock.moved |= dock.grows();
        if dock.hover.along() != before {
            dock.motion.came();
        }
        if !dock.waiting {
            self.frames.begin();
        }
    }

    /// A pointer has left the surface it was on, or is gone.
    pub(crate) fn pointer_left(&mut self, pointer: u32) {
        self.frames.begin();
        self.drag_lost(pointer, "the pointer has left");
        self.menu_has(pointer, false);
        if let Some(menu) = self.menu.as_mut().filter(|menu| !menu.hover) {
            menu.keep(pointer, None);
        }
        for dock in self.docks.iter_mut().filter(|dock| !dock.menu) {
            dock.left(pointer);
        }
    }

    /// Any button of a pointer went down on this surface.
    pub(crate) fn button_down(&mut self, surface: &WlSurface, pointer: u32, button: u32) {
        if let Some(index) = self.index_of(surface) {
            self.docks[index].hide.pressed(pointer, button);
        }
    }

    pub(crate) fn button_up(&mut self, pointer: u32, button: u32) {
        for dock in &mut self.docks {
            dock.hide.released(pointer, button);
        }
    }

    /// Whatever this pointer has pressed no longer counts.
    pub(crate) fn buttons_forgotten(&mut self, pointer: u32) {
        for dock in &mut self.docks {
            dock.hide.left(pointer);
        }
    }

    /// Lets the docks that hide themselves come and go.
    fn hide_docks(&mut self) {
        for index in 0..self.docks.len() {
            self.hide_dock(index);
        }
    }

    fn hide_dock(&mut self, index: usize) {
        let now = Instant::now();
        let filled = self.is_filled(index);
        let smart = self.docks[index].hide.is_smart();
        let covered = smart.then(|| self.is_covered(index)).flatten();
        let dock = &mut self.docks[index];
        match covered {
            Some(covered) => dock.hide.cover(now, covered),
            // Some compositors choose the output only for one that is there.
            None if dock.drawn.is_some() => dock.hide.doubt(now),
            None => {}
        }
        let kept = dock.is_kept();
        let rest = dock.hide.decide(now, kept, filled);
        if dock.drawn.is_none() {
            dock.hide.skip();
        }
        if let Some(rest) = rest {
            self.meet(index, rest);
        }
    }

    /// Tells the dock of the pointer to which it comes. That rests: nothing
    /// more may be heard of it.
    fn meet(&mut self, index: usize, rest: Rest) {
        let size = self.docks[index].geometry.size;
        self.told(index, rest.pointer, true, rest.at, size);
    }

    fn peek(&mut self, peek: &Peek) {
        let now = Instant::now();
        let names: Vec<_> = self.docks.iter().map(|dock| dock.name.clone()).collect();
        for (index, comes) in peek.comes(&names).into_iter().enumerate() {
            if !comes {
                continue;
            }
            let filled = self.is_filled(index);
            let dock = &mut self.docks[index];
            let rest = dock.hide.peek(now, peek.lasts, filled);
            if dock.drawn.is_none() {
                dock.hide.skip();
            }
            if let Some(rest) = rest {
                self.meet(index, rest);
            }
        }
    }

    /// Whether the window in front fills the screen that the dock is on. Most
    /// compositors have the dock under it anyway.
    fn is_filled(&self, index: usize) -> bool {
        let Some(name) = &self.docks[index].name else {
            return false;
        };
        self.windows.iter().any(|(_, window)| {
            let state = window.state;
            state.active && !state.minimized && state.fullscreen && window.outputs.contains(name)
        })
    }

    /// Whether windows are where the dock is at rest, if that can be said.
    fn is_covered(&self, index: usize) -> Option<bool> {
        self.windows.cover(self.place(&self.docks[index]))
    }

    /// Where the output of the dock is, and the bar at rest. `None` until the
    /// room there is measured: panels are not known before.
    fn place(&self, dock: &Dock) -> Option<(Spot, Spot)> {
        let (output, size) = dock.measured.as_ref()?;
        let info = self.output_state.info(output)?;
        let elsewhere = dock.outputs.first().is_some_and(|on| on != output);
        if dock.probe.is_some()
            || dock.phase == Phase::Probing
            || elsewhere
            || info.logical_size != Some(*size)
        {
            return None;
        }
        let ((x, y), &(width, height)) = (info.logical_position?, size);
        let output = Spot {
            x,
            y,
            width,
            height,
        };
        let (along, across) = if dock.geometry.edge().is_vertical() {
            (height, width)
        } else {
            (width, height)
        };
        // What panels take.
        let taken = |whole: i32, free: Option<u32>| {
            let whole = whole.max(0).cast_unsigned();
            free.map_or(0, |free| whole.saturating_sub(free))
        };
        let taken = (taken(along, dock.room.span), taken(across, dock.depth));
        Some((output, dock.geometry.spot(output, taken)))
    }

    /// Whether menus work in this compositor.
    pub const fn has_menus(&self) -> bool {
        self.xdg.is_some()
    }

    /// What the settings say, as far as the compositor lets that be done.
    pub(crate) fn placement(&self, output: Option<&str>) -> Placement {
        let placement = (self.options.placement)(output);
        // A dock that knows of no windows would lie on them.
        let hides = |how: &Hiding| !how.smart || self.windows.are_told();
        Placement {
            hide: placement.hide.filter(hides),
            ..placement
        }
    }

    /// Wakes up for the next dock that comes or goes or gets no size, for a menu
    /// that folds up without being asked for frames, and for a pointer that
    /// rests on an icon.
    fn wake_for_docks(&mut self) {
        let docks = self.docks.iter().flat_map(|dock| {
            let size = match dock.phase {
                Phase::Sizing(until) => Some(until),
                _ => None,
            };
            [dock.hide.next(), size].into_iter().flatten()
        });
        let fold = self.fold.as_ref().and_then(Fold::ends);
        let next = docks.chain(fold).chain(self.rest_ends()).min();
        if next == self.wake.as_ref().map(|&(at, _)| at) {
            return;
        }
        if let Some((_, timer)) = self.wake.take() {
            self.handle.remove(timer);
        }
        let Some(at) = next else {
            return;
        };
        let timer = Timer::from_deadline(at);
        let source = self.handle.insert_source(timer, |_, (), shell| {
            // `settle` does the rest.
            shell.wake = None;
            TimeoutAction::Drop
        });
        match source {
            Ok(timer) => self.wake = Some((at, timer)),
            Err(error) => self.fail(Error::Loop(error.error)),
        }
    }

    /// The item under a pointer at this place of a surface.
    pub(crate) fn key_at(&self, surface: &WlSurface, at: (f64, f64)) -> Option<Key> {
        let dock = &self.docks[self.index_of(surface)?];
        if dock.hide.goes() {
            return None;
        }
        let pose = dock.drawn.as_ref()?.pose;
        let at = dock.unslid(at)?;
        dock.targets.as_ref()?.at(pose, at).cloned()
    }

    /// Takes a click whose output is not named yet.
    pub(crate) fn clicked(&mut self, mut click: Click) {
        if let Some(index) = self.index_of(&click.surface) {
            click.output.clone_from(&self.docks[index].name);
            self.clicks.push(click);
        }
    }

    /// How long a frame takes on the output of this dock, in seconds.
    fn period(&self, index: usize) -> f32 {
        let output = self.docks[index].outputs.first();
        let info = output.and_then(|output| self.output_state.info(output));
        let modes = info.map(|info| info.modes).unwrap_or_default();
        let mode = modes.iter().find(|mode| mode.current);
        // In thousandths; headless outputs have none.
        let rate = mode.map_or(0, |mode| mode.refresh_rate);
        1000.0 / if rate > 0 { rate as f32 } else { 60_000.0 }
    }

    /// Lets the first drawing come, if it is still held.
    pub fn release(&mut self) {
        if let Hold::Timed(timer) = std::mem::replace(&mut self.hold, Hold::Released) {
            self.handle.remove(timer);
        }
    }

    /// Whether the first drawing has to wait. Its time starts with the first
    /// dock that could be drawn.
    fn held(&mut self) -> bool {
        if let Hold::Held(longest) = self.hold {
            let source = self.handle.insert_source(
                Timer::from_duration(longest),
                |_, (), shell: &mut Self| {
                    // The timer removes itself.
                    shell.hold = Hold::Released;
                    TimeoutAction::Drop
                },
            );
            match source {
                Ok(timer) => self.hold = Hold::Timed(timer),
                Err(error) => self.fail(Error::Loop(error.error)),
            }
        }
        !matches!(self.hold, Hold::Released)
    }

    fn touch(&mut self) {
        for dock in &mut self.docks {
            dock.due = true;
        }
    }

    /// Takes a change in what the compositor offers for the blur.
    pub(crate) fn change_blur(
        &mut self,
        change: impl FnOnce(&mut Blur, &RegistryState, &QueueHandle<Self>),
    ) {
        let before = self.capabilities.blur.global();
        change(&mut self.capabilities.blur, &self.registry_state, &self.qh);
        // While it starts, the line about the compositor says it.
        if before != self.capabilities.blur.global() && self.started {
            let protocol = self.capabilities.blur.protocol();
            self.log(&format!("blur: {}", protocol.unwrap_or("none")));
            // Another global draws the same, but has to be told.
            self.redraw();
        }
    }

    pub(crate) fn log(&self, text: &str) {
        (self.options.log)(text);
    }

    fn fail(&mut self, error: Error) {
        self.failure.get_or_insert(error);
        self.stopping = true;
    }

    fn output_name(&self, output: Option<&WlOutput>) -> Option<String> {
        self.output_state.info(output?)?.name
    }

    /// An output came or went (`gone`). Whatever closed a dock before may no
    /// longer hold, so this is no failed attempt and there is nothing to wait
    /// for.
    fn outputs_changed(&mut self, gone: Option<&WlOutput>) {
        if let Some(timer) = self.retry_timer.take() {
            self.handle.remove(timer);
        }
        self.retry.reset();
        self.add_missing(gone);
    }

    /// Creates the docks that should exist and do not. The list of outputs
    /// may still hold the one that is just going away.
    fn add_missing(&mut self, gone: Option<&WlOutput>) {
        if self.stopping || !self.started {
            return;
        }
        // Without its information an output is still to be announced through
        // `new_output`.
        let is_there =
            |output: &WlOutput| Some(output) != gone && self.output_state.info(output).is_some();
        let outputs = self.output_state.outputs().filter(is_there);
        let outputs: Vec<WlOutput> = outputs.collect();
        if self.options.every_output {
            for output in outputs {
                let has_dock = |dock: &Dock| dock.output.as_ref() == Some(&output);
                if !self.docks.iter().any(has_dock) {
                    self.add(Some(output.clone()), Some(&output));
                }
            }
        } else if let Some(output) = self.chosen(&outputs) {
            if let Some(dock) = self.docks.first() {
                // Also where the compositor has put it itself.
                let on = dock.output.as_ref().or_else(|| dock.outputs.first());
                if on == Some(output) {
                    return;
                }
                // A layer surface stays on the output it was made for.
                self.take_down(0);
                self.log("the dock goes to another output");
            }
            self.add(Some(output.clone()), Some(output));
        } else if self.docks.is_empty() && !outputs.is_empty() {
            // With several the compositor tells its choice only once there is
            // something on the surface.
            let on = match &outputs[..] {
                [only] => Some(only),
                _ => None,
            };
            self.add(None, on);
        }
    }

    /// The output that the one dock is for, if it is not the compositor's
    /// choice.
    fn chosen<'a>(&self, outputs: &'a [WlOutput]) -> Option<&'a WlOutput> {
        let names = outputs.iter().map(|output| self.output_name(Some(output)));
        let names: Vec<_> = names.collect();
        let index = self.order.choose(self.options.output.as_deref(), &names)?;
        outputs.get(index)
    }

    /// Another output may be the main one now.
    pub(crate) fn order_changed(&mut self) {
        // A dock that the compositor has closed is put back in its time.
        if !self.options.every_output && self.retry_timer.is_none() {
            self.add_missing(None);
        }
    }

    /// Takes a dock away, with what is open on it.
    fn take_down(&mut self, index: usize) -> Dock {
        // Popups have to go before what they are on.
        let surface = self.docks[index].layer.wl_surface().clone();
        // Also while an app is dragged out of it.
        if self.menu.as_ref().is_some_and(|menu| menu.is_on(&surface)) {
            self.close_menu("its dock is gone");
        }
        if self.fold.as_ref().is_some_and(|fold| fold.dock == surface) {
            self.end_fold();
        }
        self.close_catching_menu();
        // Another one may have to tell for it.
        self.icons_due = true;
        self.docks.swap_remove(index)
    }

    /// `output` is the one it is for, `on` the one that it will be on, if known.
    fn add(&mut self, output: Option<WlOutput>, on: Option<&WlOutput>) {
        let (name, measured) = (self.output_name(on), self.with_size(on));
        let placement = self.placement(name.as_deref());
        // With fractional scales the compositor tells it before the first
        // drawing; the others only once the surface is on an output.
        let scale = match self.capabilities.fractional {
            Some(_) => Scale::ONE,
            None => self.whole_scale(output.as_ref()),
        };
        let surface = self
            .compositor
            .create_surface_with_data(&self.qh, None, scale.whole(), ());
        let fractional = self
            .capabilities
            .fractional
            .as_ref()
            .map(|protocols| Fractional {
                viewport: protocols
                    .viewporter
                    .get_viewport(&surface, &self.qh, GlobalData),
                scale: protocols.manager.get_fractional_scale(
                    &surface,
                    &self.qh,
                    ScaleOf(surface.downgrade()),
                ),
            });
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Top,
            Some(if self.windows.takes_icons() {
                KWIN_NAMESPACE
            } else {
                NAMESPACE
            }),
            output.as_ref(),
        );
        // Without a buffer: the first one may only follow a `configure`.
        span_edge(&layer, placement.edge, placement.hide.is_some());
        let room = Room { span: None, scale };
        let geometry = Geometry::new(&placement, None, scale);
        self.docks.push(Dock {
            label: None,
            drag: None,
            leaving: None,
            beside: None,
            apart: false,
            drags_apart: false,
            effect: None,
            fractional,
            layer,
            measured,
            gone: false,
            outputs: Outputs(output.iter().cloned().collect()),
            output,
            name,
            probe: None,
            anchor: None,
            trigger: None,
            behind: None,
            hide: Hide::new(placement.hide),
            menu: false,
            preview: false,
            folds: false,
            depth: None,
            asked: true,
            placement,
            arrangement: self.arrangement,
            phase: Phase::Probing,
            room,
            geometry,
            fitted: room,
            size: (0, 0),
            due: false,
            drawn: None,
            targets: None,
            painted: Area::default(),
            buffer: None,
            ring: None,
            told: Told::default(),
            hover: Hover::default(),
            missed: None,
            moved: false,
            motion: Motion::new(),
            clock: None,
            waiting: false,
            lifts: None,
            postponed: false,
            created: Instant::now(),
            shown: false,
            changed: true,
        });
    }

    fn with_size(&self, output: Option<&WlOutput>) -> Option<(WlOutput, (i32, i32))> {
        let output = output?;
        let size = self.output_state.info(output)?.logical_size?;
        Some((output.clone(), size))
    }

    /// Measures the edge of the output that the dock is on, with a surface of
    /// its own: the dock reserves space, for which it may be placed before
    /// other panels, and would have to change its size to ask.
    fn probe(&mut self, index: usize) {
        let dock = &mut self.docks[index];
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Top,
            Some(PROBE_NAMESPACE),
            dock.outputs.first(),
        );
        span_edge(&layer, dock.placement.edge, dock.placement.hide.is_some());
        // An older one goes, and with it its answer.
        dock.probe = Some(layer);
    }

    /// Gives a dock that is there its anchor, and keeps that in shape. Not
    /// before: the compositor places it by its age.
    fn drop_anchor(&mut self, index: usize) {
        let dock = &mut self.docks[index];
        let edge = dock.placement.edge;
        if !self.windows.takes_icons() || !Anchor::helps(edge) || dock.drawn.is_none() {
            return;
        }
        let Some((output, size)) = &dock.measured else {
            return;
        };
        let zone = dock.geometry.exclusive_zone();
        if let Some(anchor) = &mut dock.anchor {
            anchor.fit(edge, *size, dock.size, zone);
            return;
        }
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Top,
            Some(ANCHOR_NAMESPACE),
            Some(output),
        );
        dock.anchor = Some(Anchor::new(
            layer,
            output.clone(),
            edge,
            *size,
            dock.size,
            zone,
        ));
    }

    /// Whether a dock is away behind a panel, and may come.
    fn wants_trigger(&self, index: usize) -> bool {
        let dock = &self.docks[index];
        dock.drawn.is_some()
            && dock.hide.is_away()
            && dock.edge_depth() == PANEL_DEPTH
            && !self.is_filled(index)
    }

    /// Takes the trigger away as soon as it is no longer wanted, also while the
    /// dock waits for an answer.
    fn check_trigger(&mut self, index: usize) {
        let wanted = self.wants_trigger(index);
        let dock = &mut self.docks[index];
        let on = dock.measured.as_ref().map(|(output, _)| output);
        let stays = |trigger: &Trigger| wanted && on.is_some_and(|on| trigger.is_at(on));
        if dock.trigger.as_ref().is_some_and(|trigger| !stays(trigger)) {
            dock.drop_trigger();
        }
    }

    /// Has the edge of the screen take the pointer for a dock that is away
    /// behind a panel, and only as long as it is.
    fn set_trigger(&mut self, index: usize) {
        // The answer to a probe tells whether there still is a panel.
        if self.docks[index].probe.is_some() || !self.wants_trigger(index) {
            return;
        }
        let dock = &mut self.docks[index];
        let edge = dock.placement.edge;
        let wanted = dock.measured.as_ref().map(|(output, size)| {
            let whole = |length: i32| length.max(0).cast_unsigned();
            let (whole, _) = oriented(edge, whole(size.0), whole(size.1));
            let bar = dock.geometry.bar(dock.size);
            let (bar, _) = oriented(edge, bar.width, bar.height);
            let size = trigger::size(edge, bar, whole, dock.room.span);
            (output.clone(), size)
        });
        let fits = |trigger: &Trigger| {
            let wanted = wanted.as_ref();
            wanted.is_some_and(|(output, size)| trigger.fits(output, *size))
        };
        if dock.trigger.as_ref().is_some_and(fits) {
            return;
        }
        dock.drop_trigger();
        let Some((output, size)) = wanted else {
            return;
        };
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Top,
            Some(if self.windows.takes_icons() {
                KWIN_NAMESPACE
            } else {
                TRIGGER_NAMESPACE
            }),
            Some(&output),
        );
        layer.set_anchor(anchor(edge));
        self.docks[index].trigger = Some(Trigger::new(layer, output, size));
    }

    /// The dock with a trigger for which this holds.
    fn triggered(&mut self, is: impl Fn(&Trigger) -> bool) -> Option<&mut Dock> {
        self.docks
            .iter_mut()
            .find(|dock| dock.trigger.as_ref().is_some_and(&is))
    }

    /// Whether this surface is at the edge of the screen, and no dock.
    pub(crate) fn is_trigger(&self, surface: &WlSurface) -> bool {
        let mut triggers = self.docks.iter().filter_map(|dock| dock.trigger.as_ref());
        triggers.any(|trigger| trigger.is_on(surface))
    }

    /// A pointer is at the edge of the screen, behind the panel.
    pub(crate) fn behind_panel(
        &mut self,
        surface: &WlSurface,
        pointer: u32,
        entered: bool,
        at: (f64, f64),
    ) {
        if let Some(dock) = self.triggered(|trigger| trigger.is_on(surface)) {
            let Some(trigger) = &dock.trigger else {
                return;
            };
            let (at, new) = (trigger.off_middle(at), trigger.is_new());
            let still = dock.behind.replace((pointer, at)) == Some((pointer, at));
            if !(entered && still && new) {
                dock.hide.behind_panel(pointer, Instant::now());
            }
        }
    }

    /// It has left that, or pressed a button there.
    pub(crate) fn not_behind_panel(&mut self, surface: &WlSurface, pointer: u32, pressed: bool) {
        if let Some(dock) = self.triggered(|trigger| trigger.is_on(surface)) {
            if pressed {
                dock.hide.pressed_behind(pointer);
            } else {
                dock.behind = None;
            }
        }
    }

    /// Whether this dock needs the surface beside it: from when a pointer comes
    /// until the last label has gone, and from when a button goes down on an
    /// icon until what was dragged has gone.
    fn wants_beside(&self, index: usize) -> bool {
        let dock = &self.docks[index];
        let label = dock.label.as_ref();
        let labels =
            || dock.hover.is_inside() || label.is_some_and(|label| label.shown().is_some());
        let drags = || {
            let surface = dock.layer.wl_surface();
            dock.drag.is_some() || dock.leaving.is_some() || self.pointers.may_drag(surface)
        };
        // There are no labels while there is a menu.
        (dock.apart && self.menu.is_none() && labels()) || (dock.drags_apart && drags())
    }

    fn screen_of(&self, index: usize) -> beside::Screen {
        let dock = &self.docks[index];
        (dock.outputs.first().cloned(), dock.screen())
    }

    /// Before the dock is drawn: takes away what is no longer in its place.
    fn check_beside(&mut self, index: usize) {
        let needed = self.capabilities.beside.as_ref();
        let works = self.capabilities.subcompositor.is_some() && self.xdg.is_some();
        let needed = needed.filter(|_| works);
        let dock = &mut self.docks[index];
        let edge = dock.geometry.edge();
        dock.apart = needed.is_some_and(|needed| needed.is_for(edge));
        dock.drags_apart = needed.is_some();
        let (wanted, screen) = (self.wants_beside(index), self.screen_of(index));
        let dock = &mut self.docks[index];
        let place = dock.place_on_screen();
        if let Some(beside) = &mut dock.beside {
            if !wanted || !beside.is_on(&screen) {
                dock.drop_beside();
            } else if !beside.knows(place) {
                beside.forget();
            }
        }
    }

    /// After it is drawn, which may have let a pointer in: only then the
    /// compositor has the dock in its size.
    fn place_beside(&mut self, index: usize) {
        if !self.docks[index].is_settled() || !self.wants_beside(index) {
            return;
        }
        let (Some(needed), Some(xdg)) = (&self.capabilities.beside, &self.xdg) else {
            return;
        };
        let compositor = &self.compositor;
        let makers = beside::Makers {
            needed,
            layers: &self.layer_shell,
            compositor,
            shm: &self.shm,
        };
        let screen = self.screen_of(index);
        let dock = &mut self.docks[index];
        let place = dock.place_on_screen();
        if dock.beside.is_none() {
            match Beside::new(screen, &makers, &self.qh) {
                Ok(beside) => dock.beside = Some(beside),
                Err(error) => return self.fail(Error::Draw(error)),
            }
        }
        // A menu has to be the last popup, unless nobody sees it any more.
        if let Some(beside) = &mut dock.beside
            && !beside.knows(place)
            && self.menu.as_ref().is_none_or(Menu::is_lent)
            && let Err(error) = beside.ask(place, &dock.layer, xdg, compositor, &self.qh)
        {
            // What is on it goes first.
            dock.drop_beside();
            self.fail(Error::Draw(error));
        }
    }

    /// The one that this is true of.
    pub(crate) fn beside(&mut self, is_it: impl Fn(&Beside) -> bool) -> Option<&mut Beside> {
        let docks = self.docks.iter_mut();
        let mut all = docks.filter_map(|dock| dock.beside.as_mut());
        all.find(|beside| is_it(beside))
    }

    /// The dock with this anchor.
    fn anchored(&mut self, layer: &LayerSurface) -> Option<&mut Anchor> {
        let mut anchors = self
            .docks
            .iter_mut()
            .filter_map(|dock| dock.anchor.as_mut());
        anchors.find(|anchor| anchor.layer() == Some(layer))
    }

    /// The scale of the output, or of all outputs when the compositor is
    /// going to choose and they agree.
    fn whole_scale(&self, output: Option<&WlOutput>) -> Scale {
        let scale_of = |output: &WlOutput| {
            let info = self.output_state.info(output)?;
            Scale::from_whole(info.scale_factor)
        };
        let known = match output {
            Some(output) => scale_of(output),
            None => {
                let mut scales = self.output_state.outputs().map(|output| scale_of(&output));
                let first = scales.next().flatten();
                first.filter(|first| scales.all(|scale| scale == Some(*first)))
            }
        };
        known.unwrap_or(Scale::ONE)
    }

    pub(crate) fn outputs(&self) -> impl Iterator<Item = WlOutput> {
        self.output_state.outputs()
    }

    pub(crate) fn index_of(&self, surface: &WlSurface) -> Option<usize> {
        self.docks
            .iter()
            .position(|dock| dock.layer.wl_surface() == surface)
    }

    /// The dock whose edge this surface measures.
    fn probing(&mut self, layer: &LayerSurface) -> Option<&mut Dock> {
        self.docks
            .iter_mut()
            .find(|dock| dock.probe.as_ref() == Some(layer))
    }

    fn rescale(&mut self, surface: &WlSurface, scale: Option<Scale>) {
        if let (Some(scale), Some(index)) = (scale, self.index_of(surface)) {
            self.docks[index].room.scale = scale;
        }
    }

    /// Acts on what is new: scales, output sizes, edge lengths and answers.
    /// Called once all events at hand have been read: a change of the output's
    /// scale changes all of them, and is to be drawn once.
    fn settle(&mut self) {
        if self.stopping {
            return;
        }
        if let Some(news) = self.windows.take_news(&self.output_state) {
            // Not for each new title.
            let shown = [&news.opened, &news.closed, &news.changed];
            self.icons_due |= news.desktop || shown.iter().any(|ids| !ids.is_empty());
            if (self.options.windows)(&self.windows, &news) {
                self.rearrange();
            }
        }
        if self.icons_due && !self.clicks.is_empty() {
            // One may minimize a window that has just gone to another output.
            self.name_docks();
            self.tell_icons();
        }
        self.choose();
        self.settle_drags();
        for click in std::mem::take(&mut self.clicks) {
            // It may have come for another pointer since the press.
            self.rest_is_over(&click.surface, Some(&click.key));
            if self.menu.is_some()
                && !self.menu_lets(&click.surface, Some(&click.key), Some(click.button))
            {
                continue;
            }
            let at_once =
                click.button == Button::Left && self.options.menus.opens_at_once(&click.key);
            if click.button == Button::Right || at_once {
                self.open_menu(&click);
                continue;
            }
            if let Some(then) = (self.options.click)(&self.windows, &click) {
                self.with_token(&click, then);
            }
        }
        self.name_docks();
        self.size_docks();
        self.hide_docks();
        // After that: a dock that comes or goes anyway is no longer as it was.
        for peek in (self.options.peeks)() {
            self.peek(&peek);
        }
        // Before the docks are drawn: the one it was on may have to follow.
        self.check_menu();
        self.follow_rest();
        self.draw_menu();
        self.draw_fold();
        for index in 0..self.docks.len() {
            if self.stopping {
                return;
            }
            self.check_trigger(index);
            // Whether the bar may now be in another place.
            let mut placed = false;
            let on = self.with_size(self.docks[index].outputs.first());
            if on.is_some() && self.docks[index].measured != on {
                // Not known before the surface was on an output that the
                // compositor chose; the first answer was for that one.
                let dock = &mut self.docks[index];
                let changed = std::mem::take(&mut dock.gone) || dock.measured.is_some();
                if let (Some(anchor), Some((output, _))) = (&dock.anchor, &on)
                    && !anchor.is_on(output)
                {
                    dock.anchor = None;
                }
                dock.measured = on;
                placed = true;
                if changed {
                    self.probe(index);
                }
            }
            let dock = &mut self.docks[index];
            // The answer to a probe may change the size once more. KWin also
            // sends sizes from before the change until then.
            if dock.probe.is_some() || dock.phase == Phase::Probing {
                continue;
            }
            let rearranged = self.arrange(index);
            let dock = &mut self.docks[index];
            if rearranged || dock.room != dock.fitted {
                let wanted = dock.wanted();
                if wanted.size != dock.geometry.size
                    || wanted.exclusive_zone() != dock.geometry.exclusive_zone()
                {
                    dock.request(&self.connection, &self.qh);
                    continue;
                }
                // The same size again would get no answer.
                dock.fit();
                dock.due = true;
                placed = true;
            }
            if dock.phase != Phase::Ready {
                continue;
            }
            if placed {
                self.hide_dock(index);
            }
            let dock = &mut self.docks[index];
            if !dock.waiting {
                // Before the surface that it is on is asked for.
                dock.take_away_apart();
            }
            self.check_beside(index);
            let dock = &mut self.docks[index];
            // The strip of a hidden dock may now be another one.
            let told = dock.told.input;
            dock.due |= dock.hide.is_away() && told.is_some_and(|told| told != dock.input());
            if !dock.waiting || dock.due {
                // Each drawing takes the icon along.
                dock.steer(&*self.options.drags);
            }
            let draws = (dock.due || dock.animates(&self.options.lifts)) && !self.held();
            // Not held: this takes a dock that has been drawn.
            let relabels = self.capabilities.subcompositor.is_some()
                && self.docks[index].relabels(self.label_version, &mut *self.options.labels);
            if draws || relabels {
                self.draw_or_fail(index);
                if self.catch_up(index) && self.docks[index].animates(&self.options.lifts) {
                    self.draw_or_fail(index);
                }
            } else if !self.docks[index].waiting {
                self.docks[index].motion.forget();
            }
            self.place_beside(index);
            self.drop_anchor(index);
            let dock = &mut self.docks[index];
            // A panel may have come or gone, which nobody tells.
            let away = dock.hide.is_away();
            if !std::mem::replace(&mut dock.asked, away) && away {
                self.probe(index);
            }
            self.set_trigger(index);
        }
        // A pointer may be on another place of a dock that has just changed.
        let now = Instant::now();
        for dock in &mut self.docks {
            if dock.drawn.is_some() {
                // Also one that has just been drawn: nothing more may happen.
                dock.hide.doubt(now);
            }
            dock.hide.watch(now, dock.is_kept());
        }
        self.wake_for_docks();
        for dock in &mut self.docks {
            // Once at the end of a change, however long that takes.
            let changes = dock.changes();
            self.icons_due |= std::mem::replace(&mut dock.changed, changes) && !changes;
        }
        if std::mem::take(&mut self.icons_due) {
            self.tell_icons();
        }
    }

    /// Tells the compositor where the icons of the windows are, as far as it
    /// does not know. They are those on the surfaces: a dock that is still to
    /// be drawn tells after that.
    fn tell_icons(&mut self) {
        if !self.windows.takes_icons() {
            return;
        }
        for dock in &mut self.docks {
            if dock.is_settled()
                && let Some(anchor) = &mut dock.anchor
            {
                let zone = dock.geometry.exclusive_zone();
                anchor.follow(dock.placement.edge, dock.size, zone);
            }
        }
        let docks = self.docks.iter().map(|dock| Teller {
            surface: dock.layer.wl_surface().id(),
            output: dock.name.clone(),
            icons: match (&dock.targets, &dock.drawn) {
                (Some(targets), Some(drawn)) if dock.is_settled() => {
                    Some(targets.icons(drawn.pose))
                }
                _ => None,
            },
        });
        let docks: Vec<_> = docks.collect();
        let mut places = self.icons_told.places(
            &docks,
            |output, tell| (self.options.windows_in)(&self.windows, output, tell),
            |id, output| {
                let window = self.windows.get(id);
                window.is_some_and(|window| window.outputs.iter().any(|on| on == output))
            },
        );
        // The dock itself still tells too: the nearest of the two counts, and
        // both name the same place.
        let anchors: HashMap<_, _> = self
            .docks
            .iter()
            .filter_map(|dock| {
                let anchor = dock.anchor.as_ref()?;
                let surface = anchor.layer()?.wl_surface().id();
                Some((dock.layer.wl_surface().id(), (anchor, surface)))
            })
            .collect();
        let more: Vec<_> = places
            .iter()
            .filter_map(|((id, dock), area)| {
                let (anchor, surface) = anchors.get(dock)?;
                // It keeps what it has told until it knows better.
                let area = anchor.area(*area);
                let area = area.or_else(|| self.icons_told.get(*id, surface))?;
                Some(((*id, surface.clone()), area))
            })
            .collect();
        places.extend(more);
        for (id, surface, area) in self.icons_told.update(places) {
            // What was told of a surface that is gone went with it.
            let mut surfaces = self.docks.iter().flat_map(|dock| {
                let anchor = dock.anchor.as_ref().and_then(Anchor::layer);
                [Some(&dock.layer), anchor]
                    .into_iter()
                    .flatten()
                    .map(WaylandSurface::wl_surface)
            });
            if let Some(surface) = surfaces.find(|other| other.id() == surface) {
                self.windows.set_icon(id, surface, area);
            }
        }
    }

    /// Takes the names of the outputs that the docks are on now. While a dock
    /// is on none, or on one without a name, it keeps the last.
    fn name_docks(&mut self) {
        let mut renamed = false;
        for index in 0..self.docks.len() {
            let name = self.output_name(self.docks[index].outputs.first());
            let dock = &mut self.docks[index];
            if name.is_some() && name != dock.name {
                dock.name = name;
                renamed = true;
            }
        }
        self.icons_due |= renamed;
        if renamed && self.options.items_by_output {
            self.rearrange();
        }
    }

    /// Asks for the placement of this dock again if it is no longer the one of
    /// `rearrange`. Returns whether it did.
    fn arrange(&mut self, index: usize) -> bool {
        if self.docks[index].arrangement == self.arrangement {
            return false;
        }
        let placement = self.placement(self.docks[index].name.as_deref());
        let dock = &mut self.docks[index];
        if dock.placement.hide != placement.hide {
            dock.hide.change(placement.hide);
        }
        dock.placement = Placement {
            edge: dock.placement.edge,
            ..placement
        };
        dock.arrangement = self.arrangement;
        true
    }

    fn put_back_later(&mut self, closed: &Dock) {
        if self.stopping || self.retry_timer.is_some() {
            return;
        }
        let Some(delay) = self.retry.after(closed.created.elapsed()) else {
            self.log("the compositor keeps closing the dock; waiting for another output");
            return;
        };
        let timer = Timer::from_duration(delay);
        let source = self.handle.insert_source(timer, |_, (), shell| {
            shell.retry_timer = None;
            shell.add_missing(None);
            TimeoutAction::Drop
        });
        match source {
            Ok(timer) => self.retry_timer = Some(timer),
            Err(error) => self.fail(Error::Loop(error.error)),
        }
    }

    /// The compositor's answer to a requested size, or a size of its own.
    fn configured(&mut self, index: usize, size: (u32, u32)) {
        if self.docks[index].phase == Phase::Probing {
            // Windows may have come before the answer.
            self.arrange(index);
            let dock = &mut self.docks[index];
            dock.measure(size);
            dock.request(&self.connection, &self.qh);
            return;
        }
        let dock = &mut self.docks[index];
        let pick = |configured, requested| {
            if configured == 0 {
                requested
            } else {
                configured
            }
        };
        let requested = dock.geometry.size;
        dock.size = (pick(size.0, requested.0), pick(size.1, requested.1));
        // The answer to an older request is not drawn: the next commit confirms
        // it. But it counts: a newer request for that size gets no other.
        if !matches!(dock.phase, Phase::Requested(_)) {
            dock.phase = Phase::Ready;
            dock.due = true;
        }
    }

    /// The compositor has come to the last request of the dock that waits for
    /// this.
    fn fence_passed(&mut self, fence: &ObjectId) {
        let waits = |dock: &Dock| matches!(&dock.phase, Phase::Requested(id) if id == fence);
        let Some(index) = self.docks.iter().position(waits) else {
            return; // a newer request has its own
        };
        let dock = &mut self.docks[index];
        if dock.size == dock.geometry.size {
            // Back to the size it has, for which there may be no answer.
            dock.phase = Phase::Ready;
            dock.due = true;
        } else {
            dock.phase = Phase::Sizing(Instant::now() + SIZING);
        }
    }

    /// Docks that got no answer take the size they have.
    fn size_docks(&mut self) {
        let now = Instant::now();
        for dock in &mut self.docks {
            if matches!(dock.phase, Phase::Sizing(until) if now >= until) {
                if dock.size.0 == 0 || dock.size.1 == 0 {
                    dock.size = dock.geometry.size;
                }
                dock.phase = Phase::Ready;
                dock.due = true;
            }
        }
    }

    fn draw_or_fail(&mut self, index: usize) {
        self.frames.drawing();
        // Not a line for each frame of magnification.
        let due = std::mem::take(&mut self.docks[index].due);
        match self.draw(index, due) {
            Ok(redrawn) => {
                if redrawn && due && self.docks[index].shown {
                    self.log_dock("dock redrawn", index);
                }
            }
            Err(error) => self.fail(error),
        }
        self.frames.drew();
    }

    /// Puts a buffer for the dock's size, scale and magnification on its
    /// surface. When such a one is already there it only commits, if that is
    /// `due` or there is another label. Returns whether it drew.
    fn draw(&mut self, index: usize, due: bool) -> Result<bool, Error> {
        let period = self.period(index);
        let Self {
            docks,
            pool,
            shm,
            qh,
            options,
            compositor,
            capabilities,
            frames,
            version,
            label_version,
            icons_due,
            ..
        } = self;
        let dock = &mut docks[index];
        dock.moved = false;
        let drags = |dock: &Dock| dock.drag.as_ref().is_some_and(Drag::is_moving);
        if dock.hover.is_moving() || dock.hide.is_moving() || drags(dock) {
            let now = Instant::now();
            // The first frame already shows a step, or it would be for
            // nothing.
            let since = |last: Instant| now.duration_since(last).as_secs_f32();
            let seconds = dock.clock.map_or(period, since);
            dock.hover.step(seconds);
            dock.hide.step(seconds);
            if let Some(drag) = &mut dock.drag {
                drag.step(seconds);
            }
            if dock.drag.as_ref().is_some_and(Drag::is_over) {
                dock.end_drag();
            }
            let moves = dock.hover.is_moving() || dock.hide.is_moving() || drags(dock);
            dock.clock = (moves && !dock.hide.is_away()).then_some(now);
        } else {
            // A drag can end between two frames. What moves next must not count
            // from then.
            dock.clock = None;
        }
        let edge = dock.geometry.edge();
        let distance = dock.fitted.scale.pixels(dock.geometry.slide_distance());
        let away = dock.hide.is_away();
        let drawn = Drawn {
            size: dock.size,
            bar: dock.geometry.bar(dock.size),
            // Magnification stands still while the dock is away. Its icons are
            // told of at rest then, where a window finds them.
            pose: if away { Pose::REST } else { dock.hover.pose() },
            // Not a newer one: `settle` first finds the size for that.
            scale: dock.fitted.scale,
            version: *version,
            arrangement: dock.arrangement,
            blur: capabilities.blur.protocol().is_some(),
            shift: dock.hide.shift(distance),
            away,
            aside: dock.drag.as_ref().map(Drag::aside),
        };
        let input = dock.input();
        let lifts = (options.lifts)(dock.name.as_deref(), Instant::now()).filter(|_| !away);
        let is_still = lifts.is_none() && dock.lifts.is_none();
        let slides = dock.hide.is_moving() || drags(dock);
        let at_rest =
            away || (drawn.pose == Pose::REST && !dock.grows() && lifts.is_none() && !slides);
        // The last steps of a slide are less than a pixel: what is there then
        // stays, but not in the buffers of the motion.
        let swaps = at_rest && dock.ring.is_some();
        let is_same = dock.drawn == Some(drawn) && !dock.is_to_lose();
        if is_still && !swaps && is_same && dock.told.input == Some(input) {
            dock.postponed = false;
            // While a frame is on its way, the label waits for it.
            let (label, _hidden) = if dock.waiting {
                (Change::None, None)
            } else {
                relabel(
                    dock,
                    *label_version,
                    capabilities,
                    compositor,
                    shm,
                    options,
                    qh,
                )?
            };
            let carried = if dock.waiting {
                Change::None
            } else {
                dock.carry(tools(shm, capabilities, compositor, options, qh, *version))?
            };
            let moves = slides || label != Change::None || carried != Change::None;
            if moves {
                dock.wait(qh);
            }
            if due || moves {
                dock.layer.commit();
            }
            if label == Change::Ready {
                frames.answered(&mut dock.motion);
            } else if !dock.waiting {
                dock.motion.forget();
            }
            return Ok(false);
        }
        let failed = |error: &dyn std::fmt::Display| Error::Draw(error.to_string());
        let (columns, rows) = drawn
            .scale
            .buffer(drawn.size)
            .ok_or_else(|| Error::Draw(format!("size {drawn:?}")))?;
        // Within the limits of `Scale::buffer`.
        let (width, height) = (columns.cast_signed(), rows.cast_signed());
        let surface = &dock.layer.wl_surface().clone();
        let mut resting = None;
        let (buffer, pixels) = if at_rest {
            let (buffer, pixels) = pool
                .create_buffer(width, height, width * 4, capabilities.pixels.shm())
                .map_err(|error| failed(&error))?;
            (&*resting.insert(buffer), pixels)
        } else {
            let size = (width, height);
            if !matches!(&dock.ring, Some(ring) if ring.is_for(size, capabilities.pixels)) {
                dock.ring = None;
            }
            let ring = match &mut dock.ring {
                Some(ring) => ring,
                none => {
                    none.insert(Ring::new(shm, size, capabilities.pixels).map_err(Error::Draw)?)
                }
            };
            let Some(free) = ring.free().map_err(Error::Draw)? else {
                // The compositor holds all of them. It says when the frame
                // is over, and has then let go of one.
                dock.postponed = true;
                dock.wait(qh);
                dock.layer.commit();
                return Ok(false);
            };
            free
        };
        dock.postponed = false;
        dock.lifts = lifts;
        let aside = dock.drag.as_ref().map(|drag| drag.arranged(&dock.geometry));
        let arranged = aside.as_ref().unwrap_or(&dock.geometry);
        let Placed { bar, items } = placed(arranged, drawn.size, drawn.scale, drawn.pose);
        let sides = dock.geometry.icon_sides();
        let factor = drawn.scale.factor() as f32;
        let raised = raised(
            dock.placement.edge,
            &items,
            dock.lifts.as_deref().unwrap_or_default(),
            dock.geometry.bounce() * factor,
        );
        let icon_sides = (
            (sides.0 * factor).round().max(1.0) as u32,
            (sides.1 * factor).ceil() as u32,
        );
        let onto = drawn.aside.and_then(|aside| aside.onto);
        let radius = if away {
            pixels.fill(0);
            (options.draw_away)(icon_sides, drawn.scale.factor());
            None
        } else {
            (options.draw)(Canvas {
                output: dock.name.as_deref(),
                pixels: &mut *pixels,
                width: columns,
                height: rows,
                bar,
                items: &items,
                raised: &raised,
                absent: drawn.aside.and_then(|aside| aside.item),
                onto,
                line: drawn.aside.and_then(|aside| aside.line),
                icon_sides,
                edge: dock.placement.edge,
                scale: drawn.scale.factor(),
                order: capabilities.pixels.order(),
                blur: drawn.blur,
            })
        };
        if !away {
            slide_pixels(pixels, edge, drawn.shift, (columns, rows));
        }
        match &dock.fractional {
            Some(fractional) => fractional
                .viewport
                .set_destination(drawn.size.0.cast_signed(), drawn.size.1.cast_signed()),
            None => surface.set_buffer_scale(drawn.scale.whole()),
        }
        if dock.told.input != Some(input) {
            let region = Region::new(compositor).map_err(|error| failed(&error))?;
            region.add(
                input.x.cast_signed(),
                input.y.cast_signed(),
                input.width.cast_signed(),
                input.height.cast_signed(),
            );
            surface.set_input_region(Some(region.wl_region()));
            dock.told.input = Some(input);
        }
        let mut blurred = radius.map_or_else(Vec::new, |radius| rounded(bar, radius, drawn.scale));
        if drawn.shift > 0 {
            let shift = (f64::from(drawn.shift) / drawn.scale.factor()).round() as u32;
            for part in &mut blurred {
                *part = slid(*part, edge, shift, drawn.size);
            }
            blurred.retain(|part| part.width > 0 && part.height > 0);
        }
        let blurred = Some((blurred, *version));
        // Only gone once the commit below has replaced it.
        let _replaced = if dock.told.blur == blurred {
            None
        } else {
            let boxes = blurred.as_ref().map_or(&[][..], |(boxes, _)| boxes);
            let replaced = capabilities
                .blur
                .apply(&mut dock.effect, surface, boxes, compositor, qh)
                .map_err(|error| failed(&error))?;
            dock.told.blur = blurred;
            replaced
        };
        buffer.attach_to(surface).map_err(|error| failed(&error))?;
        let whole = Area {
            x: 0,
            y: 0,
            width: columns,
            height: rows,
        };
        let mut seen = raised;
        seen.extend(onto.and_then(|index| seen.get(index).copied().map(framed)));
        let painted = painted(bar, &seen, drawn.scale, whole);
        let damage = match &dock.drawn {
            Some(last) if last.is_like(&drawn) && (last.shift, drawn.shift) == (0, 0) => {
                joined(painted, dock.painted)
            }
            _ => whole,
        };
        surface.damage_buffer(
            damage.x.cast_signed(),
            damage.y.cast_signed(),
            damage.width.cast_signed(),
            damage.height.cast_signed(),
        );
        let first = dock.drawn.is_none();
        if !matches!(&dock.drawn, Some(last) if last.is_like(&drawn)) {
            let keys = &dock.placement.keys;
            dock.targets = Some(Targets::new(&dock.geometry, keys, drawn.size));
            *icons_due = true;
        }
        // KWin looks anew with each frame of its animation: the window goes to
        // the icon that is seen, also while that grows or shrinks.
        *icons_due |= matches!(&dock.drawn, Some(last) if last.pose != drawn.pose);
        dock.drawn = Some(drawn);
        dock.painted = painted;
        // With the dock as it now is, and in the same frame.
        let (label, _hidden) = relabel(
            dock,
            *label_version,
            capabilities,
            compositor,
            shm,
            options,
            qh,
        )?;
        let carried = dock.carry(tools(shm, capabilities, compositor, options, qh, *version))?;
        // Those that were let go: the dock has them now.
        let _taken = dock.take_away();
        let waits = label != Change::None || carried != Change::None || dock.leaving.is_some();
        // Also after the last frame of a motion: the pointer may go on.
        if first || !at_rest || waits {
            dock.wait(qh);
        }
        if !at_rest {
            frames.committing(surface, qh);
        }
        dock.layer.commit();
        if !at_rest {
            frames.committed();
        }
        frames.answered(&mut dock.motion);
        // The ones that were there go now that they are replaced.
        dock.buffer = resting;
        if at_rest {
            dock.ring = None;
        }
        Ok(true)
    }

    /// `scripts/linux` reads these lines: measure.sh takes the start-up time
    /// from the first, test-geometry.sh the sizes.
    fn log_dock(&self, what: &str, index: usize) {
        let dock = &self.docks[index];
        let Some(drawn) = &dock.drawn else {
            return;
        };
        let (columns, rows) = drawn.scale.buffer(drawn.size).unwrap_or_default();
        let name = match &dock.output {
            Some(output) => self.output_name(Some(output)),
            None => Some("chosen by the compositor".to_owned()),
        };
        self.log(&format!(
            "{what}; output {}; {}x{} at {}, buffer {}x{} {}",
            name.as_deref().unwrap_or("without a name"),
            drawn.size.0,
            drawn.size.1,
            drawn.scale.factor(),
            columns,
            rows,
            self.capabilities.pixels.name(),
        ));
    }
}

const fn tools<'a>(
    shm: &'a Shm,
    capabilities: &'a Capabilities,
    compositor: &'a CompositorState,
    options: &'a mut Options,
    qh: &'a QueueHandle<Shell>,
    version: u64,
) -> drag::Tools<'a> {
    drag::Tools {
        shm,
        capabilities,
        compositor,
        options,
        qh,
        version,
    }
}

/// Puts the label for what is on the surface there, or takes it away. A commit
/// of the dock's surface has to follow; what is returned must not go before.
fn relabel(
    dock: &mut Dock,
    version: u64,
    capabilities: &Capabilities,
    compositor: &CompositorState,
    shm: &Shm,
    options: &mut Options,
    qh: &QueueHandle<Shell>,
) -> Result<(Change, Option<impl Sized + use<>>), Error> {
    let Some(shown) = dock.label(version, &mut *options.labels) else {
        let had = dock
            .label
            .as_ref()
            .is_some_and(|label| label.shown().is_some());
        let hidden = dock.label.as_mut().and_then(Label::hide);
        if had {
            commit_beside(dock);
        }
        return Ok((if had { Change::Ready } else { Change::None }, hidden));
    };
    let Some(subcompositor) = &capabilities.subcompositor else {
        return Ok((Change::None, None));
    };
    let label = match &mut dock.label {
        Some(label) => label,
        none => {
            let fractional = capabilities.fractional.as_ref();
            let viewporter = fractional.map(|protocols| &protocols.viewporter);
            let beside = dock.beside.as_ref().and_then(Beside::surface);
            let surface = beside
                .filter(|_| dock.apart)
                .unwrap_or_else(|| dock.layer.wl_surface());
            let label = Label::new(subcompositor, viewporter, compositor, surface, qh);
            none.insert(label.map_err(Error::Draw)?)
        }
    };
    let tools = Tools {
        output: dock.name.as_deref(),
        shm,
        format: capabilities.pixels,
        labels: &mut *options.labels,
        edge: dock.placement.edge,
    };
    let change = label.show(shown, tools).map_err(Error::Draw)?;
    if change == Change::Ready {
        commit_beside(dock);
    }
    Ok((change, None))
}

/// For what is no part of the dock's surface. That is committed next, so the
/// compositor reads both at once.
pub(crate) fn commit_beside(dock: &Dock) {
    if let Some(surface) = dock.beside.as_ref().and_then(Beside::surface) {
        surface.commit();
    }
}

/// The part of a buffer that a dock fills: the bar with its shadow, and the
/// icons that rise above it.
fn painted(bar: Area, items: &[Rect], scale: Scale, whole: Area) -> Area {
    let room = scale.pixels(SHADOW_ROOM);
    let (mut left, mut top) = (bar.x.saturating_sub(room), bar.y.saturating_sub(room));
    let (mut right, mut bottom) = (bar.x + bar.width + room, bar.y + bar.height + room);
    for rect in items {
        left = left.min(rect.x.max(0.0) as u32);
        top = top.min(rect.y.max(0.0) as u32);
        // One more: the edge of a picture may be spread over two pixels.
        right = right.max((rect.x + rect.width).max(0.0).ceil() as u32 + 1);
        bottom = bottom.max((rect.y + rect.height).max(0.0).ceil() as u32 + 1);
    }
    let (left, top) = (left.min(whole.width), top.min(whole.height));
    Area {
        x: left,
        y: top,
        width: right.min(whole.width) - left,
        height: bottom.min(whole.height) - top,
    }
}

/// An item with the frame around it.
fn framed(item: Rect) -> Rect {
    // The frame is on whole pixels.
    let by = item.width * AROUND + 1.0;
    Rect {
        x: item.x - by,
        y: item.y - by,
        width: item.width + 2.0 * by,
        height: item.height + 2.0 * by,
    }
}

/// The smallest area that holds both.
fn joined(one: Area, other: Area) -> Area {
    let (x, y) = (one.x.min(other.x), one.y.min(other.y));
    Area {
        x,
        y,
        width: (one.x + one.width).max(other.x + other.width) - x,
        height: (one.y + one.height).max(other.y + other.height) - y,
    }
}

/// The surface that a fractional scale belongs to.
struct ScaleOf(Weak<WlSurface>);

impl Dispatch2<WpFractionalScaleV1, Shell> for ScaleOf {
    fn event(
        &self,
        shell: &mut Shell,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Ok(surface) = self.0.upgrade()
        {
            shell.rescale(&surface, Scale::from_120ths(scale));
        }
    }
}

/// The only callbacks with this data are the ones `Dock::request` sends.
impl Dispatch2<WlCallback, Shell> for GlobalData {
    fn event(
        &self,
        shell: &mut Shell,
        callback: &WlCallback,
        _: wl_callback::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if !shell.stopping {
            shell.fence_passed(&callback.id());
        }
    }
}

/// These have no events.
macro_rules! no_events {
    ($($interface:ty),+) => {$(
        impl Dispatch2<$interface, Shell> for GlobalData {
            fn event(
                &self,
                _: &mut Shell,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<Shell>,
            ) {
            }
        }
    )+};
}
no_events!(WpViewporter, WpViewport, WpFractionalScaleManagerV1);

impl LayerShellHandler for Shell {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // Not put back at once: an output that goes away closes its surface
        // first, and `output_destroyed` then settles it.
        if let Some(index) = self.docks.iter().position(|dock| &dock.layer == layer) {
            let dock = self.take_down(index);
            self.log("the compositor closed the dock");
            self.put_back_later(&dock);
        } else if let Some(dock) = self.probing(layer) {
            // The edge keeps the length it had.
            dock.probe = None;
        } else if let Some(anchor) = self.anchored(layer) {
            anchor.closed();
            self.icons_due = true;
        } else if let Some(dock) = self.triggered(|trigger| trigger.is(layer)) {
            dock.hide.nothing_behind();
            if let Some(trigger) = &mut dock.trigger {
                trigger.closed();
            }
        } else if let Some(dock) = self.docks.iter_mut().find(|dock| {
            let beside = dock.beside.as_ref();
            beside.is_some_and(|beside| beside.is(layer))
        }) {
            dock.drop_parts_beside();
            if let Some(beside) = &mut dock.beside {
                beside.closed();
            }
        } else {
            self.catch_closed(layer);
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.stopping {
            return;
        }
        if let Some(index) = self.docks.iter().position(|dock| &dock.layer == layer) {
            self.configured(index, configure.new_size);
        } else if let Some(dock) = self.probing(layer) {
            // `settle` acts on it.
            dock.measure(configure.new_size);
            dock.probe = None;
        } else if let Some(anchor) = self.anchored(layer) {
            let news = anchor.configured(configure.new_size);
            self.icons_due |= news;
            if news {
                self.close_catching_menu();
            }
        } else if let Some(trigger) = (self.docks.iter_mut())
            .filter_map(|dock| dock.trigger.as_mut())
            .find(|trigger| trigger.is(layer))
        {
            if let Err(error) = trigger.configured(&self.shm) {
                self.fail(Error::Draw(error));
            }
        } else if let Some(beside) = self.beside(|beside| beside.is(layer)) {
            // `settle` then puts the label on it.
            if let Err(error) = beside.configured(configure.new_size) {
                self.fail(Error::Draw(error));
            }
        } else {
            self.catch_configured(layer, configure.new_size);
        }
    }
}

impl CompositorHandler for Shell {
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if self.is_menu(surface) {
            return self.menu_framed();
        }
        if self.is_fold(surface) {
            return self.fold_framed();
        }
        let Some(index) = self.index_of(surface) else {
            return;
        };
        // `settle` draws the next frame, if there is anything new.
        self.docks[index].waiting = false;
        self.frames.begin();
        if !self.docks[index].shown {
            self.docks[index].shown = true;
            self.log_dock("dock shown", index);
        }
    }

    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        factor: i32,
    ) {
        if self.capabilities.fractional.is_none() {
            self.rescale(surface, Scale::from_whole(factor));
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        // A dock for one output may reach over its end into the next.
        if let Some(index) = self.index_of(surface)
            && self.docks[index].output.is_none()
        {
            self.docks[index].outputs.enter(output);
        }
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        if let Some(index) = self.index_of(surface)
            && self.docks[index].output.is_none()
        {
            self.docks[index].outputs.leave(output);
        }
    }
}

impl OutputHandler for Shell {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.windows.outputs_changed();
        self.close_catching_menu();
        self.outputs_changed(None);
    }

    // `settle` looks at what the docks need of it.
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.windows.outputs_changed();
        self.close_catching_menu();
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.windows.output_gone(&output);
        self.close_menu("a screen is gone");
        // Before the dock it is on.
        self.end_fold();
        self.docks
            .retain(|dock| dock.output.as_ref() != Some(&output));
        for dock in &mut self.docks {
            dock.outputs.leave(&output);
            // Nothing may be asked for on it any more.
            if dock.measured.take_if(|(on, _)| *on == output).is_some() {
                dock.gone = true;
            }
        }
        self.icons_due = true;
        self.outputs_changed(Some(&output));
    }
}

impl ShmHandler for Shell {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Shell {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState, BlurGlobals];
}

/// Follows the globals for the blur, which may come and go.
struct BlurGlobals;

impl RegistryHandler<Shell> for BlurGlobals {
    fn new_global(
        shell: &mut Shell,
        _: &Connection,
        _: &QueueHandle<Shell>,
        name: u32,
        interface: &str,
        _: u32,
    ) {
        shell.change_blur(|blur, registry, qh| blur.added(registry, qh, name, interface));
    }

    fn remove_global(
        shell: &mut Shell,
        _: &Connection,
        _: &QueueHandle<Shell>,
        name: u32,
        _: &str,
    ) {
        shell.change_blur(|blur, registry, qh| blur.removed(registry, qh, name));
    }
}

delegate_registry!(Shell);
delegate_dispatch2!(Shell);

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Area = Area {
        x: 0,
        y: 0,
        width: 924,
        height: 127,
    };

    #[test]
    fn a_surface_that_leaves_the_next_output_is_still_on_its_own() {
        let mut outputs = Outputs(Vec::new());
        assert_eq!(outputs.first(), None);
        outputs.enter(&1);
        outputs.enter(&2);
        outputs.enter(&1);
        assert_eq!(outputs.first(), Some(&1));
        outputs.leave(&2);
        assert_eq!(outputs.first(), Some(&1));
        // Now it goes there altogether.
        outputs.enter(&2);
        outputs.leave(&1);
        assert_eq!(outputs.first(), Some(&2));
        outputs.leave(&2);
        assert_eq!(outputs.first(), None);
    }

    #[test]
    fn a_dock_comes_out_for_its_output_or_for_all_that_have_none() {
        let on = |name: &str| Some(name.to_owned());
        let comes = |outputs: &[&str], or_all, docks: &[Option<String>]| {
            let peek = Peek {
                outputs: outputs.iter().map(|&name| name.into()).collect(),
                or_all,
                lasts: Duration::ZERO,
            };
            peek.comes(docks)
        };
        let both = [on("A"), on("B")];
        assert_eq!(comes(&["B"], true, &both), [false, true]);
        assert_eq!(comes(&[], false, &both), [true, true]);
        // The only dock is on the other output.
        assert_eq!(comes(&["B"], true, &both[..1]), [true]);
        assert_eq!(comes(&["B"], false, &both[..1]), [false]);
        assert_eq!(comes(&["B"], false, &[None]), [true]);
    }

    #[test]
    fn what_is_painted_holds_the_shadow_and_the_risen_icons() {
        let bar = Area {
            x: 99,
            y: 53,
            width: 726,
            height: 66,
        };
        let rest = painted(bar, &[], Scale::ONE, WHOLE);
        let expected = Area {
            x: 55,
            y: 9,
            width: 814,
            height: 118,
        };
        assert_eq!(rest, expected);
        let icon = Rect {
            x: -3.5,
            y: 4.5,
            width: 77.0,
            height: 77.0,
        };
        let risen = painted(bar, &[icon], Scale::ONE, WHOLE);
        assert_eq!(
            (risen.x, risen.y, risen.width, risen.height),
            (0, 4, 869, 123)
        );
        assert_eq!(joined(rest, risen), risen);
        // An icon past the end of the buffer.
        let past = Rect { x: 2000.0, ..icon };
        let items = [past];
        assert_eq!(painted(bar, &items, Scale::ONE, WHOLE).width, 924 - 55);
        let tiny = Area {
            width: 1,
            height: 1,
            ..WHOLE
        };
        assert_eq!(painted(bar, &items, Scale::ONE, tiny).width, 0);
    }
}
