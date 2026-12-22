//! The connection to the compositor and the dock's surface on each output.

use std::time::Instant;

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
    registry::{ProvidesRegistryState, RegistryState},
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
    backend::WaylandError,
    globals::{BindError, GlobalList, registry_queue_init},
    protocol::{
        wl_output::{self, WlOutput},
        wl_surface::WlSurface,
    },
};

use crate::{
    geometry::{Area, Geometry, Placement, oriented},
    pixels::PixelFormat,
    retry::Retry,
    scale::{Fractional, Scale},
};

/// The name compositors show for the surface, for example in layer rules.
const NAMESPACE: &str = "muelle-dock";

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
    /// Color of the bar: `0xAARRGGBB`, premultiplied.
    pub color: u32,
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
    pixels: PixelFormat,
}

impl Capabilities {
    fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
        let fractional = || {
            Some(FractionalScales {
                viewporter: globals.bind(qh, 1..=1, GlobalData).ok()?,
                manager: globals.bind(qh, 1..=1, GlobalData).ok()?,
            })
        };
        Self {
            fractional: if forced("MUELLE_WHOLE_SCALES") {
                None
            } else {
                fractional()
            },
            // Until the compositor has told what it takes.
            pixels: PixelFormat::Argb8888,
        }
    }

    fn line(&self) -> String {
        let scales = match self.fractional {
            Some(_) => "fractional",
            None => "whole",
        };
        format!("compositor: {scales} scales, {}", self.pixels.name())
    }
}

/// The tests' way to the paths that their compositor would not take. Not in
/// release builds.
fn forced(variable: &str) -> bool {
    cfg!(debug_assertions) && std::env::var_os(variable).is_some()
}

/// How far a dock is. Only the compositor knows how long the edge is without
/// what other panels take, so it is asked first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The surface spans the edge, to learn its length. Holds the size asked
    /// for across the edge, which tells the answer from older ones.
    Probing(u32),
    /// The real size is requested. Holds the answer to the probe, which may
    /// be repeated before the one that counts.
    Sizing((u32, u32)),
    Ready,
}

/// What a buffer was drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drawn {
    size: (u32, u32),
    bar: Area,
    scale: Scale,
}

struct Dock {
    /// Goes before the surface it belongs to.
    fractional: Option<Fractional>,
    layer: LayerSurface,
    /// `None` when the compositor chose the output.
    output: Option<WlOutput>,
    /// Where the surface is, and that output's logical size when the length
    /// of its edge was last asked for.
    shown_on: Option<WlOutput>,
    output_size: Option<(i32, i32)>,
    placement: Placement,
    phase: Phase,
    /// Length of the edge, once known.
    span: Option<u32>,
    scale: Scale,
    geometry: Geometry,
    /// The scale that `geometry` is for.
    fitted: Scale,
    /// The surface's size as last configured.
    size: (u32, u32),
    /// What is on the surface; nothing before the first drawing.
    buffer: Option<(Buffer, Drawn)>,
    created: Instant,
    shown: bool,
}

impl Dock {
    /// Asks for the length of the edge. What is on the screen stays, with the
    /// space reserved for it.
    fn probe(&mut self) {
        let edge = self.placement.edge;
        // One more than what is there, so that an answer to an older request
        // is not taken for this one.
        let across = match &self.buffer {
            Some(_) => self.geometry.across() + 1,
            None => 1,
        };
        let (width, height) = oriented(edge, 0, across);
        self.layer.set_anchor(if edge.is_vertical() {
            anchor(edge) | Anchor::TOP | Anchor::BOTTOM
        } else {
            anchor(edge) | Anchor::LEFT | Anchor::RIGHT
        });
        self.layer.set_size(width, height);
        self.layer.commit();
        self.phase = Phase::Probing(across);
    }

    /// Requests the size that fits the edge and the scale.
    fn request(&mut self, probed: (u32, u32)) {
        self.geometry = Geometry::new(&self.placement, self.span, self.scale);
        self.fitted = self.scale;
        let (width, height) = self.geometry.size;
        self.layer.set_anchor(anchor(self.placement.edge));
        self.layer.set_size(width, height);
        self.layer
            .set_exclusive_zone(self.geometry.exclusive_zone());
        self.layer.commit();
        self.phase = Phase::Sizing(probed);
    }
}

const fn anchor(edge: DockEdge) -> Anchor {
    match edge {
        DockEdge::Bottom => Anchor::BOTTOM,
        DockEdge::Left => Anchor::LEFT,
        DockEdge::Right => Anchor::RIGHT,
    }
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
        let (width, height) = Geometry::new(&(options.placement)(None), None, Scale::ONE).size;
        let pool = SlotPool::new(width as usize * height as usize * 4, &shm)
            .map_err(|error| Error::Draw(error.to_string()))?;
        let mut shell = Self {
            options,
            capabilities: Capabilities::bind(&globals, &qh),
            started: false,
            connection: connection.clone(),
            registry_state: RegistryState::new(&globals),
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
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let mut dock = Dock {
            fractional,
            layer,
            output_size: self.logical_size(output.as_ref()),
            shown_on: output.clone(),
            output,
            placement,
            phase: Phase::Ready,
            span: None,
            scale,
            geometry: Geometry::new(&placement, None, scale),
            fitted: scale,
            size: (0, 0),
            buffer: None,
            created: Instant::now(),
            shown: false,
        };
        // Without a buffer: the first one may only follow a `configure`.
        dock.probe();
        self.docks.push(dock);
    }

    fn logical_size(&self, output: Option<&WlOutput>) -> Option<(i32, i32)> {
        self.output_state.info(output?)?.logical_size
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

    fn rescale(&mut self, surface: &WlSurface, scale: Option<Scale>) {
        if let (Some(scale), Some(index)) = (scale, self.index_of(surface)) {
            self.docks[index].scale = scale;
        }
    }

    /// Acts on new scales and output sizes. Called once all events at hand
    /// have been read: a change of the output's scale changes both, and is to
    /// be drawn once.
    fn settle(&mut self) {
        for index in 0..self.docks.len() {
            if self.stopping {
                return;
            }
            let output_size = self.logical_size(self.docks[index].shown_on.as_ref());
            let dock = &mut self.docks[index];
            if output_size.is_some() && dock.output_size != output_size {
                // Not known before the surface was on an output that the
                // compositor chose; the probe went to that one.
                let moved = dock.output_size.is_some();
                dock.output_size = output_size;
                if moved {
                    dock.probe();
                }
            }
            if dock.scale == dock.fitted {
                continue;
            }
            let fits =
                Geometry::new(&dock.placement, dock.span, dock.scale).size == dock.geometry.size;
            match dock.phase {
                // The answer to the probe will find the new scale.
                Phase::Probing(_) => {}
                Phase::Sizing(probed) if !fits => dock.request(probed),
                Phase::Ready if !fits => dock.request(dock.size),
                // The same size again would get no answer.
                Phase::Sizing(_) => dock.fitted = dock.scale,
                Phase::Ready => {
                    dock.fitted = dock.scale;
                    self.draw_or_fail(index);
                }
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
        let (along, across) = oriented(dock.placement.edge, size.0, size.1);
        match dock.phase {
            Phase::Probing(asked) if across == asked => {
                // 0 would leave the length to the dock.
                dock.span = (along > 0).then_some(along);
                dock.request(size);
            }
            Phase::Sizing(probed) if size != probed || size == dock.geometry.size => {
                dock.phase = Phase::Ready;
                self.draw_configured(index, size);
            }
            // An answer from before the last request: it only needs the
            // commit that its acknowledgement waits for.
            Phase::Probing(_) | Phase::Sizing(_) => dock.layer.commit(),
            Phase::Ready => self.draw_configured(index, size),
        }
    }

    fn draw_configured(&mut self, index: usize, size: (u32, u32)) {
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
        self.draw_or_fail(index);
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
            ..
        } = self;
        let dock = &mut docks[index];
        let drawn = Drawn {
            size: dock.size,
            bar: input_area(&dock.geometry, dock.size),
            // Not a newer one: `settle` first finds the size for that.
            scale: dock.fitted,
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
        let color = capabilities.pixels.bytes(options.color);
        let bar = dock.geometry.bar(drawn.size);
        let across =
            drawn.scale.pixels(bar.x) as usize..drawn.scale.pixels(bar.x + bar.width) as usize;
        let down = drawn.scale.pixels(bar.y)..drawn.scale.pixels(bar.y + bar.height);
        let lines = canvas.chunks_exact_mut(columns as usize * 4);
        for (y, line) in (0..rows).zip(lines) {
            for (x, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let inside = down.contains(&y) && across.contains(&x);
                *pixel = if inside { color } else { [0; 4] };
            }
        }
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
    /// from the first, test-headless.sh the sizes.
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
        if !self.stopping
            && let Some(index) = self.docks.iter().position(|dock| &dock.layer == layer)
        {
            self.configured(index, configure.new_size);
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
        if let Some(index) = self.index_of(surface) {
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
    registry_handlers![OutputState];
}

delegate_registry!(Shell);
delegate_dispatch2!(Shell);
