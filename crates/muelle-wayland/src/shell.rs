//! The connection to the compositor and the dock's surface on each output.

use std::time::{Duration, Instant};

use calloop::{
    EventLoop, LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use muelle_core::frame::DockEdge;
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
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, DispatchError, Proxy, QueueHandle, Weak,
    backend::{ObjectId, WaylandError},
    globals::{BindError, GlobalList, registry_queue_init},
    protocol::{
        wl_callback::{self, WlCallback},
        wl_output::{self, WlOutput},
        wl_surface::WlSurface,
    },
};

use crate::{
    blur::{Blur, Effect, rounded},
    canvas::{Area, Canvas, Draw, Placed, placed},
    geometry::{Geometry, Placement, oriented},
    hover::Pose,
    pixels::PixelFormat,
    retry::Retry,
    scale::{Fractional, Scale},
};

/// The name compositors show for the surface, for example in layer rules.
const NAMESPACE: &str = "muelle-dock";
/// The same for the surface that measures the edge and is never seen.
const PROBE_NAMESPACE: &str = "muelle-probe";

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
/// `None` when the compositor chooses the output or does not name it.
pub type PlacementFor = Box<dyn Fn(Option<&str>) -> Placement>;

pub struct Options {
    /// A dock on every output. Otherwise there is one, and the compositor
    /// chooses its output.
    pub every_output: bool,
    pub placement: PlacementFor,
    pub draw: Draw,
    /// The first drawing waits until [`Shell::release`], but no longer than
    /// this; everything else goes on meanwhile.
    pub hold: Option<Duration>,
    /// Receives one line of text per event worth keeping.
    pub log: fn(&str),
}

/// The protocols for fractional scales, when the compositor has both.
struct FractionalScales {
    viewporter: WpViewporter,
    manager: WpFractionalScaleManagerV1,
}

/// What the dock uses of what this compositor offers.
struct Capabilities {
    fractional: Option<FractionalScales>,
    blur: Blur,
    pixels: PixelFormat,
}

impl Capabilities {
    fn bind(globals: &GlobalList, registry: &RegistryState, qh: &QueueHandle<Shell>) -> Self {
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
        }
    }

    fn line(&self) -> String {
        let scales = match self.fractional {
            Some(_) => "fractional",
            None => "whole",
        };
        let blur = self.blur.protocol().unwrap_or("none");
        format!(
            "compositor: {scales} scales, {}, blur: {blur}",
            self.pixels.name()
        )
    }
}

/// The tests' way to the paths that their compositor would not take. Not in
/// release builds.
fn forced(variable: &str) -> bool {
    cfg!(debug_assertions) && std::env::var_os(variable).is_some()
}

/// How far a dock is. Only the compositor knows how long the edge is without
/// what other panels take, so it is asked first.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// The new surface spans the edge, to learn its length.
    Probing,
    /// A size is requested. Until the compositor has come to this
    /// `wl_display.sync`, sent just before the request, it answers older ones.
    Requested(ObjectId),
    /// The next answer is the one to the request.
    Sizing,
    Ready,
}

/// What a dock has to fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Room {
    /// Length of the edge, once known.
    span: Option<u32>,
    scale: Scale,
}

/// What a buffer was drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drawn {
    size: (u32, u32),
    bar: Area,
    scale: Scale,
    /// Counts the calls of `Shell::redraw`.
    version: u64,
    /// Whether it could be blurred.
    blur: bool,
}

struct Dock {
    /// These two go before the surface they belong to.
    effect: Option<Effect>,
    fractional: Option<Fractional>,
    layer: LayerSurface,
    /// `None` when the compositor chose the output.
    output: Option<WlOutput>,
    /// Where the surface is.
    shown_on: Option<WlOutput>,
    /// The output, with its logical size, whose edge was last measured.
    measured: Option<(WlOutput, (i32, i32))>,
    /// Measures the edge again while the dock stays as it is.
    probe: Option<LayerSurface>,
    placement: Placement,
    phase: Phase,
    room: Room,
    geometry: Geometry,
    /// What `geometry` is for.
    fitted: Room,
    /// The surface's size as last configured.
    size: (u32, u32),
    /// To be drawn, or at least committed, by `settle`.
    due: bool,
    /// What is on the surface; nothing before the first drawing.
    buffer: Option<(Buffer, Drawn)>,
    created: Instant,
    shown: bool,
}

impl Dock {
    fn wanted(&self) -> Geometry {
        Geometry::new(&self.placement, self.room.span, self.room.scale)
    }

    /// Takes the geometry for the room there is.
    fn fit(&mut self) {
        self.geometry = self.wanted();
        self.fitted = self.room;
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

/// Makes a surface without a buffer span the edge, as thin as possible. It
/// reserves nothing: the compositor then gives it what all panels leave, also
/// those on lower layers. The answer tells the length.
fn span_edge(layer: &LayerSurface, edge: DockEdge) {
    let (width, height) = oriented(edge, 0, 1);
    layer.set_anchor(if edge.is_vertical() {
        anchor(edge) | Anchor::TOP | Anchor::BOTTOM
    } else {
        anchor(edge) | Anchor::LEFT | Anchor::RIGHT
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

const fn anchor(edge: DockEdge) -> Anchor {
    match edge {
        DockEdge::Bottom => Anchor::BOTTOM,
        DockEdge::Left => Anchor::LEFT,
        DockEdge::Right => Anchor::RIGHT,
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
    options: Options,
    connection: Connection,
    qh: QueueHandle<Self>,
    handle: LoopHandle<'static, Self>,
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    capabilities: Capabilities,
    /// Set once it is known what the compositor can do; no dock before that.
    started: bool,
    docks: Vec<Dock>,
    retry: Retry,
    retry_timer: Option<RegistrationToken>,
    version: u64,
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
            version: 0,
            hold: options.hold.map_or(Hold::Released, Hold::Held),
            options,
            capabilities: Capabilities::bind(&globals, &registry_state, &qh),
            started: false,
            connection: connection.clone(),
            registry_state,
            output_state: OutputState::new(&globals, &qh),
            qh,
            handle: handle.clone(),
            compositor,
            layer_shell,
            shm,
            pool,
            docks: Vec::new(),
            retry: Retry::default(),
            retry_timer: None,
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
        shell.started = true;
        shell.add_missing(None);
        WaylandSource::new(connection, queue)
            .insert(handle.clone())
            .map_err(|error| Error::Loop(error.error))?;
        Ok(shell)
    }

    /// Runs until [`stop`](Self::stop) or until the compositor is gone, which
    /// is how a session ends and no error. Sleeps while nothing happens.
    pub fn run(mut self, event_loop: &mut EventLoop<'static, Self>) -> Result<(), Error> {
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
        }
        self.docks.clear();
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

    fn log(&self, text: &str) {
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
        let outputs: Vec<WlOutput> = self
            .output_state
            .outputs()
            .filter(|output| Some(output) != gone)
            .collect();
        if self.options.every_output {
            for output in outputs {
                // Without its information an output is still to be announced
                // through `new_output`.
                let known = self.output_state.info(&output).is_some();
                let has_dock = |dock: &Dock| dock.output.as_ref() == Some(&output);
                if known && !self.docks.iter().any(has_dock) {
                    self.add(Some(output));
                }
            }
        } else if self.docks.is_empty() && !outputs.is_empty() {
            self.add(None);
        }
    }

    fn add(&mut self, output: Option<WlOutput>) {
        let placement = (self.options.placement)(self.output_name(output.as_ref()).as_deref());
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
            Some(NAMESPACE),
            output.as_ref(),
        );
        // Without a buffer: the first one may only follow a `configure`.
        span_edge(&layer, placement.edge);
        let room = Room { span: None, scale };
        let geometry = Geometry::new(&placement, None, scale);
        self.docks.push(Dock {
            effect: None,
            fractional,
            layer,
            measured: self.with_size(output.as_ref()),
            shown_on: output.clone(),
            output,
            probe: None,
            placement,
            phase: Phase::Probing,
            room,
            geometry,
            fitted: room,
            size: (0, 0),
            due: false,
            buffer: None,
            created: Instant::now(),
            shown: false,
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
            dock.shown_on.as_ref(),
        );
        span_edge(&layer, dock.placement.edge);
        // An older one goes, and with it its answer.
        dock.probe = Some(layer);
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

    fn index_of(&self, surface: &WlSurface) -> Option<usize> {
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
        for index in 0..self.docks.len() {
            if self.stopping {
                return;
            }
            let on = self.with_size(self.docks[index].shown_on.as_ref());
            if on.is_some() && self.docks[index].measured != on {
                // Not known before the surface was on an output that the
                // compositor chose; the first answer was for that one.
                let changed = self.docks[index].measured.is_some();
                self.docks[index].measured = on;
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
            if dock.room != dock.fitted {
                if dock.wanted().size != dock.geometry.size {
                    dock.request(&self.connection, &self.qh);
                    continue;
                }
                // The same size again would get no answer.
                dock.fit();
                dock.due = true;
            }
            if dock.due && dock.phase == Phase::Ready && !self.held() {
                self.docks[index].due = false;
                self.draw_or_fail(index);
            }
        }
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
        let dock = &mut self.docks[index];
        match dock.phase {
            Phase::Probing => {
                dock.room.span = spanned(dock.placement.edge, size);
                dock.request(&self.connection, &self.qh);
            }
            // The answer to an older request. The next commit confirms it.
            Phase::Requested(_) => {}
            Phase::Sizing | Phase::Ready => {
                let pick = |configured, requested| {
                    if configured == 0 {
                        requested
                    } else {
                        configured
                    }
                };
                let requested = dock.geometry.size;
                dock.size = (pick(size.0, requested.0), pick(size.1, requested.1));
                dock.phase = Phase::Ready;
                dock.due = true;
            }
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
            dock.phase = Phase::Sizing;
        }
    }

    fn draw_or_fail(&mut self, index: usize) {
        match self.draw(index) {
            Ok(redrawn) => {
                if redrawn && self.docks[index].shown {
                    self.log_dock("dock redrawn", index);
                }
            }
            Err(error) => self.fail(error),
        }
    }

    /// Puts a buffer for the dock's size and scale on its surface, or only
    /// commits when such a one is already there. Returns whether it drew.
    fn draw(&mut self, index: usize) -> Result<bool, Error> {
        let Self {
            docks,
            pool,
            qh,
            options,
            compositor,
            capabilities,
            version,
            ..
        } = self;
        let dock = &mut docks[index];
        let drawn = Drawn {
            size: dock.size,
            bar: input_area(&dock.geometry, dock.size),
            // Not a newer one: `settle` first finds the size for that.
            scale: dock.fitted.scale,
            version: *version,
            blur: capabilities.blur.protocol().is_some(),
        };
        if matches!(&dock.buffer, Some((_, last)) if *last == drawn) {
            dock.layer.commit();
            return Ok(false);
        }
        let failed = |error: &dyn std::fmt::Display| Error::Draw(error.to_string());
        let (columns, rows) = drawn
            .scale
            .buffer(drawn.size)
            .ok_or_else(|| Error::Draw(format!("size {drawn:?}")))?;
        // Within the limits of `Scale::buffer`.
        let (width, height) = (columns.cast_signed(), rows.cast_signed());
        let (buffer, canvas) = pool
            .create_buffer(width, height, width * 4, capabilities.pixels.shm())
            .map_err(|error| failed(&error))?;
        let Placed { bar, items } = placed(&dock.geometry, drawn.size, drawn.scale, Pose::REST);
        let sides = dock.geometry.icon_sides();
        let factor = drawn.scale.factor() as f32;
        let radius = (options.draw)(Canvas {
            pixels: canvas,
            width: columns,
            height: rows,
            bar,
            items: &items,
            icon_sides: (
                (sides.0 * factor).round().max(1.0) as u32,
                (sides.1 * factor).ceil() as u32,
            ),
            edge: dock.placement.edge,
            scale: drawn.scale.factor(),
            order: capabilities.pixels.order(),
            blur: drawn.blur,
        });
        let blurred = radius.map_or_else(Vec::new, |radius| rounded(bar, radius, drawn.scale));
        let surface = dock.layer.wl_surface();
        match &dock.fractional {
            Some(fractional) => fractional
                .viewport
                .set_destination(drawn.size.0.cast_signed(), drawn.size.1.cast_signed()),
            None => surface.set_buffer_scale(drawn.scale.whole()),
        }
        let input = Region::new(compositor).map_err(|error| failed(&error))?;
        input.add(
            drawn.bar.x.cast_signed(),
            drawn.bar.y.cast_signed(),
            drawn.bar.width.cast_signed(),
            drawn.bar.height.cast_signed(),
        );
        surface.set_input_region(Some(input.wl_region()));
        // Only gone once the commit below has replaced it.
        let _replaced = capabilities
            .blur
            .apply(&mut dock.effect, surface, &blurred, compositor, qh)
            .map_err(|error| failed(&error))?;
        buffer.attach_to(surface).map_err(|error| failed(&error))?;
        surface.damage_buffer(0, 0, width, height);
        if dock.buffer.is_none() {
            surface.frame(qh, FrameCallbackData(surface.clone()));
        }
        dock.layer.commit();
        dock.buffer = Some((buffer, drawn));
        Ok(true)
    }

    /// `scripts/linux` reads these lines: measure.sh takes the start-up time
    /// from the first, test-geometry.sh the sizes.
    fn log_dock(&self, what: &str, index: usize) {
        let dock = &self.docks[index];
        let Some((buffer, drawn)) = &dock.buffer else {
            return;
        };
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
            buffer.stride() / 4,
            buffer.height(),
            self.capabilities.pixels.name(),
        ));
    }
}

/// Where the dock takes the pointer; everywhere else it goes to what is
/// below. The bar at rest, until magnification makes it larger.
fn input_area(geometry: &Geometry, size: (u32, u32)) -> Area {
    geometry.bar(size)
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
            let dock = self.docks.swap_remove(index);
            self.log("the compositor closed the dock");
            self.put_back_later(&dock);
        } else if let Some(dock) = self.probing(layer) {
            // The edge keeps the length it had.
            dock.probe = None;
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
            dock.room.span = spanned(dock.placement.edge, configure.new_size);
            dock.probe = None;
        }
    }
}

impl CompositorHandler for Shell {
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(index) = self.index_of(surface)
            && !self.docks[index].shown
        {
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
            self.docks[index].shown_on = Some(output.clone());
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
            && self.docks[index].shown_on.as_ref() == Some(output)
        {
            self.docks[index].shown_on = None;
        }
    }
}

impl OutputHandler for Shell {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.outputs_changed(None);
    }

    // `settle` looks at what the docks need of it.
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.docks
            .retain(|dock| dock.output.as_ref() != Some(&output));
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
    registry_handlers![OutputState, BlurGlobals];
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
