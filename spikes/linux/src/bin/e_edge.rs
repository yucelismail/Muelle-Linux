//! Phase 0 spike (e): a thin layer surface at the screen edge wakes a hidden
//! dock on pointer enter, with no polling (plan-linux.md §11). Result
//! paragraph: plan-linux.md §20.
//!
//! Usage:
//! - `e-edge [--mode trigger|kde] [--layer top|overlay] [--thickness PX]
//!   [--width PX] [--zone N] [--dwell MS] [--hide-delay MS] [--seconds N]`
//!   runs the dock: one trigger per output at the bottom edge and a dock
//!   surface that exists only while it is shown. `--width 0` spans the
//!   output; the default is as wide as the dock. `--zone` is the exclusive
//!   zone of both surfaces (-1, the default, ignores other panels' zones).
//!   `--mode kde` uses KWin's own `kde_screen_edge_manager_v1` on the dock
//!   surface instead of a trigger.
//! - `e-edge --panel PX` is a stand-in for another panel: a full-width bar on
//!   the top layer that reserves PX at the bottom and reports pointer events.
//! - `e-edge --drive` moves a virtual pointer by commands on stdin (`abs X Y
//!   W H`, `rel DX DY`, `sweep DX DY STEPS MS`, `down`, `up`, `wait MS`). It
//!   uses `zwlr_virtual_pointer_v1`, or `org_kde_kwin_fake_input` on KWin.
//!
//! Every line starts with `t=` (wall clock, µs), so the delay from a
//! pointer command to the dock's answer can be read across the processes.
//! The dock sleeps in `poll` with no timeout unless a dwell or hide timer is
//! pending; `loops=` counts how often it woke up.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).as_deref() == Some("--drive") {
        drive::run()
    } else {
        dock::run()
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("e-edge runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn now_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros())
}

#[cfg(target_os = "linux")]
mod dock {
    use std::{env, time::Duration};

    use anyhow::{Context, Result, anyhow, bail};
    use calloop::{
        EventLoop, LoopHandle, RegistrationToken,
        timer::{TimeoutAction, Timer},
    };
    use calloop_wayland_source::WaylandSource;
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState, FrameCallbackData},
        delegate_dispatch2, delegate_registry,
        dispatch2::Dispatch2,
        output::{OutputHandler, OutputState},
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
        seat::{
            Capability, SeatHandler, SeatState,
            pointer::{PointerEvent, PointerEventKind, PointerHandler},
        },
        shell::{
            WaylandSurface,
            wlr_layer::{
                Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
                LayerSurfaceConfigure,
            },
        },
        shm::{Shm, ShmHandler, slot::SlotPool},
    };
    use wayland_client::{
        Connection, Proxy, QueueHandle,
        globals::registry_queue_init,
        protocol::{
            wl_output::{self, WlOutput},
            wl_pointer::WlPointer,
            wl_seat::WlSeat,
            wl_shm,
            wl_surface::WlSurface,
        },
    };
    use wayland_protocols_plasma::screen_edge::v1::client::{
        kde_auto_hide_screen_edge_v1::KdeAutoHideScreenEdgeV1,
        kde_screen_edge_manager_v1::{Border, KdeScreenEdgeManagerV1},
    };

    use super::now_us;

    const DOCK_WIDTH: u32 = 560;
    /// Reaches down to the screen edge, so the pointer does not cross a gap
    /// between the trigger and the dock.
    const DOCK_HEIGHT: u32 = 88;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) enum Mode {
        Trigger,
        Kde,
        Panel,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) struct Options {
        pub mode: Mode,
        pub overlay: bool,
        pub thickness: u32,
        pub width: u32,
        pub zone: i32,
        pub dwell: u64,
        pub hide_delay: u64,
        pub seconds: u64,
    }

    pub(crate) fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Options> {
        let mut options = Options {
            mode: Mode::Trigger,
            overlay: false,
            thickness: 1,
            width: DOCK_WIDTH,
            zone: -1,
            dwell: 0,
            hide_delay: 300,
            seconds: 0,
        };
        while let Some(flag) = it.next() {
            let value = it.next().with_context(|| format!("{flag} needs a value"))?;
            let bad = || format!("{flag} {value}");
            match flag.as_str() {
                "--mode" => {
                    options.mode = match value.as_str() {
                        "trigger" => Mode::Trigger,
                        "kde" => Mode::Kde,
                        _ => bail!("unknown --mode {value}"),
                    }
                }
                "--layer" => {
                    options.overlay = match value.as_str() {
                        "top" => false,
                        "overlay" => true,
                        _ => bail!("unknown --layer {value}"),
                    }
                }
                "--thickness" => options.thickness = value.parse().with_context(bad)?,
                "--width" => options.width = value.parse().with_context(bad)?,
                "--zone" => options.zone = value.parse().with_context(bad)?,
                "--dwell" => options.dwell = value.parse().with_context(bad)?,
                "--hide-delay" => options.hide_delay = value.parse().with_context(bad)?,
                "--seconds" => options.seconds = value.parse().with_context(bad)?,
                "--panel" => {
                    options.mode = Mode::Panel;
                    options.thickness = value.parse().with_context(bad)?;
                    options.width = 0;
                    options.zone = i32::try_from(options.thickness).with_context(bad)?;
                }
                _ => bail!("unknown argument {flag}"),
            }
        }
        if options.thickness == 0 {
            bail!("the surface needs at least 1 px");
        }
        Ok(options)
    }

    struct Trigger {
        output: WlOutput,
        layer: LayerSurface,
        size: (u32, u32),
    }

    struct Shown {
        output: Option<WlOutput>,
        layer: LayerSurface,
        drawn: bool,
        on_screen: bool,
    }

    struct Edge {
        options: Options,
        registry_state: RegistryState,
        output_state: OutputState,
        seat_state: SeatState,
        compositor: CompositorState,
        layer_shell: LayerShell,
        shm: Shm,
        pool: SlotPool,
        handle: LoopHandle<'static, Edge>,
        pointer: Option<WlPointer>,
        triggers: Vec<Trigger>,
        dock: Option<Shown>,
        kde_edge: Option<KdeAutoHideScreenEdgeV1>,
        /// The surface under the pointer, if it is one of ours.
        over: Option<WlSurface>,
        dwell: Option<RegistrationToken>,
        hide: Option<RegistrationToken>,
        loops: u64,
        exit: bool,
    }

    macro_rules! log {
        ($($arg:tt)*) => { println!("t={} {}", now_us(), format_args!($($arg)*)) };
    }

    pub fn run() -> Result<()> {
        let options = parse_args(env::args().skip(1))?;
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, event_queue) = registry_queue_init::<Edge>(&conn)?;
        let qh = event_queue.handle();
        let mut event_loop: EventLoop<'static, Edge> = EventLoop::try_new()?;

        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let pool = SlotPool::new((DOCK_WIDTH * DOCK_HEIGHT * 4) as usize, &shm)?;
        let kde_manager: Option<KdeScreenEdgeManagerV1> = globals.bind(&qh, 1..=1, NoEvents).ok();
        let mut edge = Edge {
            options,
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            compositor: CompositorState::bind(&globals, &qh).context("wl_compositor")?,
            layer_shell: LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1")?,
            shm,
            pool,
            handle: event_loop.handle(),
            pointer: None,
            triggers: Vec::new(),
            dock: None,
            kde_edge: None,
            over: None,
            dwell: None,
            hide: None,
            loops: 0,
            exit: false,
        };
        log!(
            "event=start kde_screen_edge={} {:?}",
            kde_manager.is_some(),
            edge.options
        );
        if edge.options.mode == Mode::Kde {
            let manager = kde_manager.context("kde_screen_edge_manager_v1 is missing")?;
            edge.show(&qh, None);
            let dock = edge.dock.as_ref().context("dock surface")?;
            edge.kde_edge = Some(manager.get_auto_hide_screen_edge(
                Border::Bottom,
                dock.layer.wl_surface(),
                &qh,
                NoEvents,
            ));
        }

        WaylandSource::new(conn, event_queue)
            .insert(event_loop.handle())
            .map_err(|e| anyhow!("cannot watch the Wayland socket: {e}"))?;
        if options.seconds > 0 {
            edge.timer(options.seconds * 1000, |edge| edge.exit = true);
        }
        while !edge.exit {
            event_loop.dispatch(None, &mut edge)?;
            edge.loops += 1;
        }
        log!("event=exit loops={}", edge.loops);
        Ok(())
    }

    impl Edge {
        fn layer_kind(&self) -> Layer {
            if self.options.overlay {
                Layer::Overlay
            } else {
                Layer::Top
            }
        }

        /// Runs `action` once after `ms`; there is no repeating timer.
        fn timer(&mut self, ms: u64, action: fn(&mut Self)) -> Option<RegistrationToken> {
            let timer = Timer::from_duration(Duration::from_millis(ms));
            let token = self.handle.insert_source(timer, move |_, _, edge| {
                action(edge);
                TimeoutAction::Drop
            });
            token
                .inspect_err(|e| eprintln!("cannot start a timer: {e}"))
                .ok()
        }

        fn add_trigger(&mut self, qh: &QueueHandle<Self>, output: WlOutput) {
            let surface = self.compositor.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                self.layer_kind(),
                Some("muelle-edge-spike"),
                Some(&output),
            );
            layer.set_anchor(if self.options.width == 0 {
                Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT
            } else {
                Anchor::BOTTOM
            });
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_exclusive_zone(self.options.zone);
            layer.set_size(self.options.width, self.options.thickness);
            layer.commit();
            self.triggers.push(Trigger {
                output,
                layer,
                size: (0, 0),
            });
        }

        fn output_name(&self, output: Option<&WlOutput>) -> String {
            output
                .and_then(|o| self.output_state.info(o))
                .and_then(|info| info.name)
                .unwrap_or_else(|| "?".into())
        }

        fn show(&mut self, qh: &QueueHandle<Self>, output: Option<WlOutput>) {
            // A layer surface keeps its output for life, so a dock on another
            // output is a new surface.
            if let Some(dock) = &self.dock {
                if dock.output == output {
                    return;
                }
                self.dock = None;
            }
            let surface = self.compositor.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                self.layer_kind(),
                Some("muelle-edge-spike-dock"),
                output.as_ref(),
            );
            layer.set_anchor(Anchor::BOTTOM);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_exclusive_zone(self.options.zone);
            layer.set_size(DOCK_WIDTH, DOCK_HEIGHT);
            layer.commit();
            log!("event=show output={}", self.output_name(output.as_ref()));
            self.dock = Some(Shown {
                output,
                layer,
                drawn: false,
                on_screen: false,
            });
        }

        fn hide_now(&mut self) {
            self.hide = None;
            if let Some(kde_edge) = &self.kde_edge {
                kde_edge.activate();
            } else {
                self.dock = None;
            }
            log!("event=hide loops={}", self.loops);
        }

        fn cancel(&mut self, which: fn(&mut Self) -> &mut Option<RegistrationToken>) {
            if let Some(token) = which(self).take() {
                self.handle.remove(token);
            }
        }

        fn wake(&mut self, qh: &QueueHandle<Self>, output: WlOutput) {
            if self.options.dwell == 0 || self.dock.is_some() {
                self.show(qh, Some(output));
                return;
            }
            self.cancel(|edge| &mut edge.dwell);
            let timer = Timer::from_duration(Duration::from_millis(self.options.dwell));
            let qh = qh.clone();
            self.dwell = self
                .handle
                .insert_source(timer, move |_, _, edge| {
                    edge.dwell = None;
                    edge.show(&qh, Some(output.clone()));
                    TimeoutAction::Drop
                })
                .ok();
        }

        fn fill(&mut self, surface: &WlSurface, (w, h): (u32, u32), pixel: u32) -> Result<()> {
            let (w, h) = (i32::try_from(w)?, i32::try_from(h)?);
            let (buffer, canvas) =
                self.pool
                    .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)?;
            for px in canvas.as_chunks_mut::<4>().0 {
                *px = pixel.to_le_bytes();
            }
            buffer.attach_to(surface)?;
            surface.damage_buffer(0, 0, w, h);
            Ok(())
        }

        fn name_of(&self, surface: &WlSurface) -> String {
            if self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.layer.wl_surface() == surface)
            {
                return "dock".into();
            }
            match self
                .triggers
                .iter()
                .find(|t| t.layer.wl_surface() == surface)
            {
                Some(t) if self.options.mode == Mode::Panel => {
                    format!("panel output={}", self.output_name(Some(&t.output)))
                }
                Some(t) => format!("trigger output={}", self.output_name(Some(&t.output))),
                None => "gone".into(),
            }
        }
    }

    impl PointerHandler for Edge {
        fn pointer_frame(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            _: &WlPointer,
            events: &[PointerEvent],
        ) {
            for event in events {
                let name = self.name_of(&event.surface);
                let (x, y) = event.position;
                match event.kind {
                    PointerEventKind::Enter { .. } => {
                        log!("event=enter surface={name} x={x:.2} y={y:.2}");
                        self.over = Some(event.surface.clone());
                        let output = self
                            .triggers
                            .iter()
                            .find(|t| t.layer.wl_surface() == &event.surface)
                            .map(|t| t.output.clone());
                        if let Some(output) = output
                            && self.options.mode == Mode::Trigger
                        {
                            self.wake(qh, output);
                        }
                    }
                    PointerEventKind::Leave { .. } => {
                        log!("event=leave surface={name}");
                        if self.over.as_ref() == Some(&event.surface) {
                            self.over = None;
                        }
                    }
                    PointerEventKind::Press { .. } => log!("event=press surface={name}"),
                    _ => {}
                }
            }
            // Decided after the whole frame: moving between the trigger and
            // the dock is a leave and an enter, in one frame or in two.
            if self.over.is_some() {
                self.cancel(|edge| &mut edge.hide);
            } else {
                self.cancel(|edge| &mut edge.dwell);
                if self.dock.is_some() && self.hide.is_none() {
                    self.hide = self.timer(self.options.hide_delay, Self::hide_now);
                }
            }
        }
    }

    impl LayerShellHandler for Edge {
        fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
            log!("event=closed surface={}", self.name_of(layer.wl_surface()));
            self.triggers.retain(|t| &t.layer != layer);
            if self.dock.as_ref().is_some_and(|dock| &dock.layer == layer) {
                self.dock = None;
            }
        }

        fn configure(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            layer: &LayerSurface,
            configure: LayerSurfaceConfigure,
            _: u32,
        ) {
            let surface = layer.wl_surface().clone();
            let is_dock = self.dock.as_ref().is_some_and(|dock| &dock.layer == layer);
            // Sway configures every layer surface again when one of them maps
            // or unmaps; the acknowledgement needs a commit, not a new buffer.
            if let Some(trigger) = self.triggers.iter_mut().find(|t| &t.layer == layer) {
                if trigger.size == configure.new_size {
                    layer.commit();
                    return;
                }
                trigger.size = configure.new_size;
            }
            let pixel = match (is_dock, self.options.mode) {
                (true, _) => 0xF51C_1C22,
                (false, Mode::Panel) => 0xFF30_5080,
                // Fully transparent: input goes by the region, not the pixels.
                (false, _) => 0,
            };
            if let Err(error) = self.fill(&surface, configure.new_size, pixel) {
                eprintln!("draw failed: {error:#}");
                self.exit = true;
                return;
            }
            if is_dock {
                if let Some(dock) = self.dock.as_mut().filter(|dock| !dock.drawn) {
                    dock.drawn = true;
                    surface.frame(qh, FrameCallbackData(surface.clone()));
                }
            } else {
                log!(
                    "event=ready surface={} size={}x{}",
                    self.name_of(&surface),
                    configure.new_size.0,
                    configure.new_size.1
                );
            }
            layer.commit();
        }
    }

    impl CompositorHandler for Edge {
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

        fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
            let Some(dock) = self.dock.as_mut() else {
                return;
            };
            if dock.layer.wl_surface() != surface || dock.on_screen {
                return;
            }
            dock.on_screen = true;
            log!("event=first_frame");
            // KWin hides the surface from here on; the first time there is no
            // pointer on it that could leave.
            if let Some(kde_edge) = &self.kde_edge {
                kde_edge.activate();
                log!("event=kde_activate");
            }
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

    impl OutputHandler for Edge {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.output_state
        }

        fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: WlOutput) {
            if self.options.mode != Mode::Kde {
                self.add_trigger(qh, output);
            }
        }

        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

        fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
            log!(
                "event=output_gone output={}",
                self.output_name(Some(&output))
            );
            self.triggers.retain(|t| t.output != output);
            if self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.output.as_ref() == Some(&output))
            {
                self.dock = None;
            }
        }
    }

    impl SeatHandler for Edge {
        fn seat_state(&mut self) -> &mut SeatState {
            &mut self.seat_state
        }

        fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

        fn new_capability(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            seat: WlSeat,
            capability: Capability,
        ) {
            if capability == Capability::Pointer && self.pointer.is_none() {
                self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
                log!("event=pointer");
            }
        }

        fn remove_capability(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: WlSeat,
            capability: Capability,
        ) {
            if capability == Capability::Pointer
                && let Some(pointer) = self.pointer.take()
                && pointer.version() >= 3
            {
                pointer.release();
            }
        }

        fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    }

    impl ShmHandler for Edge {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for Edge {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry_state
        }
        registry_handlers![OutputState, SeatState];
    }

    /// User data for KWin's screen edge objects, which have no events.
    struct NoEvents;

    macro_rules! no_events {
        ($($interface:ty),+) => {$(
            impl Dispatch2<$interface, Edge> for NoEvents {
                fn event(
                    &self,
                    _: &mut Edge,
                    _: &$interface,
                    _: <$interface as Proxy>::Event,
                    _: &Connection,
                    _: &QueueHandle<Edge>,
                ) {
                }
            }
        )+};
    }
    no_events!(KdeScreenEdgeManagerV1, KdeAutoHideScreenEdgeV1);

    delegate_registry!(Edge);
    delegate_dispatch2!(Edge);
}

#[cfg(target_os = "linux")]
mod drive {
    use std::{io::BufRead, thread, time::Duration};

    use anyhow::{Context, Result, bail};
    use wayland_client::{
        Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_pointer::ButtonState, wl_registry, wl_seat::WlSeat},
    };
    use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };

    use super::now_us;

    const BTN_LEFT: u32 = 0x110;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum Step {
        /// Position in an area of the given size (the whole layout).
        Abs([u32; 4]),
        Rel(f64, f64),
        Sweep(f64, f64, u32, u64),
        Button(bool),
        Wait(u64),
    }

    pub(crate) fn parse_step(line: &str) -> Result<Step> {
        let words: Vec<&str> = line.split_whitespace().collect();
        Ok(match words.as_slice() {
            ["abs", x, y, w, h] => Step::Abs([x.parse()?, y.parse()?, w.parse()?, h.parse()?]),
            ["rel", dx, dy] => Step::Rel(dx.parse()?, dy.parse()?),
            ["sweep", dx, dy, steps, ms] => {
                Step::Sweep(dx.parse()?, dy.parse()?, steps.parse()?, ms.parse()?)
            }
            ["down"] => Step::Button(true),
            ["up"] => Step::Button(false),
            ["wait", ms] => Step::Wait(ms.parse()?),
            _ => bail!("unknown command {line:?}"),
        })
    }

    enum Device {
        Wlr(ZwlrVirtualPointerV1),
        Kde(OrgKdeKwinFakeInput),
    }

    impl Device {
        fn send(&self, step: Step) {
            match (self, step) {
                (Self::Wlr(p), Step::Abs([x, y, w, h])) => p.motion_absolute(0, x, y, w, h),
                (Self::Wlr(p), Step::Rel(dx, dy)) => p.motion(0, dx, dy),
                (Self::Wlr(p), Step::Button(down)) => p.button(
                    0,
                    BTN_LEFT,
                    if down {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                ),
                (Self::Kde(p), Step::Abs([x, y, ..])) => {
                    p.pointer_motion_absolute(f64::from(x), f64::from(y));
                }
                (Self::Kde(p), Step::Rel(dx, dy)) => p.pointer_motion(dx, dy),
                (Self::Kde(p), Step::Button(down)) => p.button(BTN_LEFT, u32::from(down)),
                (_, Step::Sweep(..) | Step::Wait(_)) => {}
            }
            if let Self::Wlr(p) = self {
                p.frame();
            }
        }
    }

    struct Driver;

    pub fn run() -> Result<()> {
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<Driver>(&conn)?;
        let qh = queue.handle();
        let device = if let Ok(manager) =
            globals.bind::<ZwlrVirtualPointerManagerV1, _, _>(&qh, 1..=1, ())
        {
            let seat: WlSeat = globals.bind(&qh, 1..=1, ()).context("wl_seat")?;
            Device::Wlr(manager.create_virtual_pointer(Some(&seat), &qh, ()))
        } else {
            let input: OrgKdeKwinFakeInput = globals
                .bind(&qh, 3..=4, ())
                .context("no virtual pointer protocol is offered to this client")?;
            input.authenticate("muelle spike".into(), "test".into());
            Device::Kde(input)
        };
        queue.roundtrip(&mut Driver)?;
        println!("t={} drive=ready", now_us());
        for line in std::io::stdin().lock().lines() {
            let line = line?;
            let step = parse_step(&line)?;
            let start = now_us();
            match step {
                Step::Wait(ms) => thread::sleep(Duration::from_millis(ms)),
                Step::Sweep(dx, dy, steps, ms) => {
                    for _ in 0..steps {
                        send(&device, &mut queue, Step::Rel(dx, dy))?;
                        thread::sleep(Duration::from_millis(ms));
                    }
                }
                _ => send(&device, &mut queue, step)?,
            }
            println!("t={start} drive={line}");
        }
        Ok(())
    }

    fn send(device: &Device, queue: &mut EventQueue<Driver>, step: Step) -> Result<()> {
        device.send(step);
        queue.roundtrip(&mut Driver)?;
        Ok(())
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Driver {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Driver: ignore WlSeat);
    delegate_noop!(Driver: ZwlrVirtualPointerManagerV1);
    delegate_noop!(Driver: ZwlrVirtualPointerV1);
    delegate_noop!(Driver: OrgKdeKwinFakeInput);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{
        dock::{Mode, parse_args},
        drive::{Step, parse_step},
    };

    fn args(line: &str) -> impl Iterator<Item = String> {
        line.split_whitespace().map(str::to_owned)
    }

    #[test]
    fn the_default_is_a_one_pixel_trigger_that_ignores_other_panels() -> anyhow::Result<()> {
        let options = parse_args(args(""))?;
        assert_eq!(options.mode, Mode::Trigger);
        assert_eq!((options.thickness, options.zone), (1, -1));
        Ok(())
    }

    #[test]
    fn a_panel_reserves_its_own_height_over_the_full_width() -> anyhow::Result<()> {
        let options = parse_args(args("--panel 30"))?;
        assert_eq!(options.mode, Mode::Panel);
        assert_eq!(
            (options.thickness, options.zone, options.width),
            (30, 30, 0)
        );
        Ok(())
    }

    #[test]
    fn bad_arguments_and_commands_are_errors() -> anyhow::Result<()> {
        assert!(parse_args(args("--thickness 0")).is_err());
        assert!(parse_args(args("--layer middle")).is_err());
        assert!(parse_step("rel 1").is_err());
        assert_eq!(parse_step("rel 0 5")?, Step::Rel(0.0, 5.0));
        Ok(())
    }
}
