//! The connection to the compositor and the dock's surface on each output.

use std::time::Instant;

use calloop::{
    EventLoop, LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use muelle_core::frame::DockEdge;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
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
    Connection, QueueHandle,
    backend::WaylandError,
    globals::{BindError, registry_queue_init},
    protocol::{
        wl_output::{self, WlOutput},
        wl_shm,
        wl_surface::WlSurface,
    },
};

use crate::retry::Retry;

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
    #[error("the compositor ended the connection: {0}")]
    Protocol(WaylandError),
    #[error("cannot draw the dock: {0}")]
    Draw(String),
    #[error("the event loop failed: {0}")]
    Loop(#[from] calloop::Error),
}

/// Where one dock goes and how large it is, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub edge: DockEdge,
    /// Size along the edge.
    pub length: u32,
    /// Size across the edge.
    pub thickness: u32,
    /// Space between the dock and the edge.
    pub edge_gap: u32,
    /// Space kept free between the dock and maximized windows.
    pub window_gap: u32,
}

impl Placement {
    fn size(&self) -> (u32, u32) {
        if self.edge.is_vertical() {
            (self.thickness, self.length)
        } else {
            (self.length, self.thickness)
        }
    }

    const fn anchor(&self) -> Anchor {
        match self.edge {
            DockEdge::Bottom => Anchor::BOTTOM,
            DockEdge::Left => Anchor::LEFT,
            DockEdge::Right => Anchor::RIGHT,
        }
    }

    /// Top, right, bottom, left.
    fn margin(&self) -> (i32, i32, i32, i32) {
        let gap = self.edge_gap.cast_signed();
        match self.edge {
            DockEdge::Bottom => (0, 0, gap, 0),
            DockEdge::Left => (0, 0, 0, gap),
            DockEdge::Right => (0, gap, 0, 0),
        }
    }

    /// Without the edge gap: compositors add the margin themselves.
    fn exclusive_zone(&self) -> i32 {
        (self.thickness + self.window_gap).cast_signed()
    }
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

struct Dock {
    /// `None` when the compositor chose the output.
    output: Option<WlOutput>,
    layer: LayerSurface,
    requested: (u32, u32),
    /// What is on the surface; nothing before the first `configure`.
    buffer: Option<Buffer>,
    created: Instant,
    shown: bool,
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
        let (globals, queue) = registry_queue_init::<Self>(&connection)?;
        let qh = queue.handle();
        let layer_shell = LayerShell::bind(&globals, &qh).map_err(Error::NoLayerShell)?;
        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|error| Error::Missing("wl_compositor", error))?;
        let shm = Shm::bind(&globals, &qh).map_err(|error| Error::Missing("wl_shm", error))?;
        // One dock at its usual size; the pool grows when there are more.
        let (width, height) = (options.placement)(None).size();
        let pool = SlotPool::new(width as usize * height as usize * 4, &shm)
            .map_err(|error| Error::Draw(error.to_string()))?;
        let shell = Self {
            options,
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
        if self.stopping {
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
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            Layer::Top,
            Some(NAMESPACE),
            output.as_ref(),
        );
        let requested = placement.size();
        let (top, right, bottom, left) = placement.margin();
        layer.set_anchor(placement.anchor());
        layer.set_size(requested.0, requested.1);
        layer.set_margin(top, right, bottom, left);
        layer.set_exclusive_zone(placement.exclusive_zone());
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // Without a buffer: the first one may only follow the `configure`.
        layer.commit();
        self.docks.push(Dock {
            output,
            layer,
            requested,
            buffer: None,
            created: Instant::now(),
            shown: false,
        });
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

    /// Answers a `configure`: a buffer of the wanted size, or only the commit
    /// that the acknowledgement needs when that size is already there.
    fn draw(&mut self, index: usize, configured: (u32, u32)) -> Result<(), Error> {
        let Self {
            docks,
            pool,
            qh,
            options,
            ..
        } = self;
        let dock = &mut docks[index];
        let (width, height) = buffer_size(configured, dock.requested)
            .ok_or_else(|| Error::Draw(format!("size {configured:?}")))?;
        if dock
            .buffer
            .as_ref()
            .is_some_and(|buffer| (buffer.stride() / 4, buffer.height()) == (width, height))
        {
            dock.layer.commit();
            return Ok(());
        }
        let (buffer, canvas) = pool
            .create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)
            .map_err(|error| Error::Draw(error.to_string()))?;
        for pixel in canvas.as_chunks_mut::<4>().0 {
            *pixel = options.color.to_le_bytes();
        }
        let surface = dock.layer.wl_surface();
        buffer
            .attach_to(surface)
            .map_err(|error| Error::Draw(error.to_string()))?;
        surface.damage_buffer(0, 0, width, height);
        if dock.buffer.is_none() {
            surface.frame(qh, FrameCallbackData(surface.clone()));
        }
        dock.layer.commit();
        dock.buffer = Some(buffer);
        Ok(())
    }
}

/// Far above any real dock. A wrong size must end in an error, not in filling
/// the memory.
const MAX_SIDE: i32 = 16_384;
const MAX_BYTES: i32 = 64 * 1024 * 1024;

/// The configured size, where 0 leaves the choice to the client. `None` when
/// it is past the limits.
fn buffer_size(configured: (u32, u32), requested: (u32, u32)) -> Option<(i32, i32)> {
    let pick = |configured, requested| {
        if configured == 0 {
            requested
        } else {
            configured
        }
    };
    let width = i32::try_from(pick(configured.0, requested.0)).ok()?;
    let height = i32::try_from(pick(configured.1, requested.1)).ok()?;
    let bytes = width.checked_mul(4)?.checked_mul(height)?;
    (width.max(height) <= MAX_SIDE && bytes <= MAX_BYTES).then_some((width, height))
}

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
            && let Err(error) = self.draw(index, configure.new_size)
        {
            self.fail(error);
        }
    }
}

impl CompositorHandler for Shell {
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        let Some(dock) = self
            .docks
            .iter_mut()
            .find(|dock| dock.layer.wl_surface() == surface && !dock.shown)
        else {
            return;
        };
        dock.shown = true;
        let size = dock.buffer.as_ref().map_or_else(String::new, |buffer| {
            format!("{}x{}", buffer.stride() / 4, buffer.height())
        });
        let output = dock.output.clone();
        let name = match &output {
            Some(_) => self.output_name(output.as_ref()),
            None => Some("chosen by the compositor".to_owned()),
        };
        // `scripts/linux/measure.sh` takes the start-up time from this line.
        self.log(&format!(
            "dock shown; output {}; {size} ARGB8888",
            name.as_deref().unwrap_or("without a name")
        ));
    }

    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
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
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for Shell {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.outputs_changed(None);
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(edge: DockEdge) -> Placement {
        Placement {
            edge,
            length: 300,
            thickness: 66,
            edge_gap: 8,
            window_gap: 10,
        }
    }

    #[test]
    fn a_side_dock_is_tall_and_keeps_its_gap_from_its_own_edge() {
        let bottom = placement(DockEdge::Bottom);
        assert_eq!(bottom.size(), (300, 66));
        assert_eq!(bottom.anchor(), Anchor::BOTTOM);
        assert_eq!(bottom.margin(), (0, 0, 8, 0));
        let left = placement(DockEdge::Left);
        assert_eq!(left.size(), (66, 300));
        assert_eq!(left.anchor(), Anchor::LEFT);
        assert_eq!(left.margin(), (0, 0, 0, 8));
        let right = placement(DockEdge::Right);
        assert_eq!(right.size(), (66, 300));
        assert_eq!(right.anchor(), Anchor::RIGHT);
        assert_eq!(right.margin(), (0, 8, 0, 0));
    }

    #[test]
    fn the_reserved_space_leaves_the_edge_gap_to_the_compositor() {
        assert_eq!(placement(DockEdge::Bottom).exclusive_zone(), 76);
    }

    #[test]
    fn a_zero_in_the_configured_size_means_the_requested_one() {
        assert_eq!(buffer_size((0, 0), (300, 66)), Some((300, 66)));
        assert_eq!(buffer_size((200, 0), (300, 66)), Some((200, 66)));
        assert_eq!(buffer_size((0, 50), (300, 66)), Some((300, 50)));
    }

    #[test]
    fn a_size_past_the_limits_is_refused() {
        assert_eq!(
            buffer_size((MAX_SIDE as u32, 1), (1, 1)),
            Some((MAX_SIDE, 1))
        );
        assert_eq!(buffer_size((MAX_SIDE as u32 + 1, 1), (1, 1)), None);
        // Fits the protocol, but takes 2 GiB.
        assert_eq!(buffer_size((23_170, 23_170), (1, 1)), None);
        assert_eq!(buffer_size((4096, 4096), (1, 1)), Some((4096, 4096)));
        assert_eq!(buffer_size((4096, 4097), (1, 1)), None);
        assert_eq!(buffer_size((u32::MAX, 1), (1, 1)), None);
        assert_eq!(buffer_size((40_000, 40_000), (1, 1)), None);
    }
}
