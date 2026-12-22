//! Phase 2 spike (h): can the name above an icon be a subsurface that
//! reaches out of the dock's own surface, so that the dock needs no empty
//! space for it (plan-linux.md §11)? Result paragraph: plan-linux.md §20.
//!
//! Usage:
//! - `h-label [--label X,Y] [--input empty|full]` shows a dock of 400x100 at
//!   the bottom edge, with a label of 120x32 at that place relative to the
//!   dock's corner. Without `--label` there is only the dock. The label's
//!   upper half has columns and its lower half rows of one buffer pixel,
//!   black and white in turn: a compositor that resamples them makes grays.
//! - `h-label --below` fills the output on the bottom layer, in place of the
//!   window under the label.
//!
//! Both print the pointer events they get.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    label::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("h-label runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod label {
    use anyhow::{Context, Result, bail};
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState, Region},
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
        shm::{
            Shm, ShmHandler,
            slot::{Buffer, SlotPool},
        },
        subcompositor::SubcompositorState,
    };
    use wayland_client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{
            wl_output::{self, WlOutput},
            wl_pointer::WlPointer,
            wl_seat::WlSeat,
            wl_shm,
            wl_subsurface::WlSubsurface,
            wl_surface::WlSurface,
        },
    };
    use wayland_protocols::wp::{
        fractional_scale::v1::client::{
            wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
            wp_fractional_scale_v1::{self, WpFractionalScaleV1},
        },
        viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    };

    const DOCK: (u32, u32) = (400, 100);
    const LABEL: (u32, u32) = (120, 32);
    const DOCK_COLOR: u32 = 0xFF1C_1C22;
    const BELOW_COLOR: u32 = 0xFF30_5080;
    const BLACK: u32 = 0xFF00_0000;
    const WHITE: u32 = 0xFFFF_FFFF;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct Options {
        pub below: bool,
        pub label: Option<(i32, i32)>,
        pub full_input: bool,
    }

    pub(crate) fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options> {
        let mut options = Options::default();
        while let Some(flag) = args.next() {
            if flag == "--below" {
                options.below = true;
                continue;
            }
            let value = args
                .next()
                .with_context(|| format!("{flag} needs a value"))?;
            match (flag.as_str(), value.as_str()) {
                ("--label", place) => {
                    let (x, y) = place.split_once(',').context("--label X,Y")?;
                    options.label = Some((x.parse()?, y.parse()?));
                }
                ("--input", "empty") => options.full_input = false,
                ("--input", "full") => options.full_input = true,
                _ => bail!("unknown argument {flag} {value}"),
            }
        }
        Ok(options)
    }

    /// The buffer's size for a logical one at `scale` 120ths.
    pub(crate) const fn scaled(logical: u32, scale: u32) -> u32 {
        (logical * scale + 60) / 120
    }

    struct Label {
        surface: WlSurface,
        subsurface: WlSubsurface,
        viewport: WpViewport,
    }

    struct Spike {
        options: Options,
        registry_state: RegistryState,
        output_state: OutputState,
        seat_state: SeatState,
        compositor: CompositorState,
        subcompositor: SubcompositorState,
        viewporter: WpViewporter,
        shm: Shm,
        pool: SlotPool,
        layer: LayerSurface,
        viewport: WpViewport,
        label: Option<Label>,
        pointer: Option<WlPointer>,
        size: Option<(u32, u32)>,
        /// In 120ths, as the protocol sends it.
        scale: u32,
        /// Kept until the next drawing: a slot that is dropped may be reused.
        buffers: Vec<Buffer>,
        closed: bool,
    }

    pub fn run() -> Result<()> {
        let options = parse_args(std::env::args().skip(1))?;
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<Spike>(&conn)?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
        let subcompositor =
            SubcompositorState::bind(compositor.wl_compositor().clone(), &globals, &qh)
                .context("wl_subcompositor")?;
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, NoEvents)
            .context("wp_viewporter")?;
        let fractional: WpFractionalScaleManagerV1 = globals
            .bind(&qh, 1..=1, NoEvents)
            .context("wp_fractional_scale_manager_v1")?;
        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let pool = SlotPool::new((DOCK.0 * DOCK.1 * 4) as usize, &shm)?;
        let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1")?;
        let layer = layer_shell.create_layer_surface(
            &qh,
            compositor.create_surface(&qh),
            if options.below {
                Layer::Bottom
            } else {
                Layer::Top
            },
            Some("muelle-label-spike"),
            None,
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        if options.below {
            layer.set_anchor(Anchor::all());
            layer.set_exclusive_zone(-1);
        } else {
            layer.set_anchor(Anchor::BOTTOM);
            layer.set_size(DOCK.0, DOCK.1);
        }
        let viewport = viewporter.get_viewport(layer.wl_surface(), &qh, NoEvents);
        let _scale = fractional.get_fractional_scale(layer.wl_surface(), &qh, ScaleEvents);
        layer.commit();
        let mut spike = Spike {
            options,
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            compositor,
            subcompositor,
            viewporter,
            shm,
            pool,
            layer,
            viewport,
            label: None,
            pointer: None,
            size: None,
            scale: 120,
            buffers: Vec::new(),
            closed: false,
        };
        println!("event=start {options:?}");
        while !spike.closed {
            queue.blocking_dispatch(&mut spike)?;
        }
        Ok(())
    }

    impl Spike {
        fn name_of(&self, surface: &WlSurface) -> &'static str {
            match &self.label {
                Some(label) if &label.surface == surface => "label",
                _ if self.layer.wl_surface() != surface => "gone",
                _ if self.options.below => "below",
                _ => "dock",
            }
        }

        /// A buffer for `logical` at the scale, committed with its viewport.
        fn draw(
            &mut self,
            surface: &WlSurface,
            viewport: &WpViewport,
            logical: (u32, u32),
            color: impl Fn(usize, usize, usize) -> u32,
        ) -> Result<()> {
            let width = i32::try_from(scaled(logical.0, self.scale))?;
            let height = i32::try_from(scaled(logical.1, self.scale))?;
            let (buffer, canvas) =
                self.pool
                    .create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)?;
            let (columns, rows) = (usize::try_from(width)?, usize::try_from(height)?);
            for (index, pixel) in canvas.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *pixel = color(index % columns, index / columns, rows).to_le_bytes();
            }
            viewport.set_destination(i32::try_from(logical.0)?, i32::try_from(logical.1)?);
            buffer.attach_to(surface)?;
            surface.damage_buffer(0, 0, width, height);
            surface.commit();
            self.buffers.push(buffer);
            Ok(())
        }

        fn show(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
            let Some(size) = self.size else {
                return Ok(());
            };
            self.buffers.clear();
            let dock = self.layer.wl_surface().clone();
            if let Some((x, y)) = self.options.label {
                let label = if let Some(label) = self.label.take() {
                    label
                } else {
                    let (subsurface, surface) =
                        self.subcompositor.create_subsurface(dock.clone(), qh);
                    if !self.options.full_input {
                        let nothing = Region::new(&self.compositor)?;
                        surface.set_input_region(Some(nothing.wl_region()));
                    }
                    let viewport = self.viewporter.get_viewport(&surface, qh, NoEvents);
                    Label {
                        surface,
                        subsurface,
                        viewport,
                    }
                };
                label.subsurface.set_position(x, y);
                // Shown by the dock's own commit, which follows.
                self.draw(&label.surface, &label.viewport, LABEL, |x, y, rows| {
                    let line = if y < rows / 2 { x } else { y };
                    if line % 2 == 0 { BLACK } else { WHITE }
                })?;
                self.label = Some(label);
            }
            let color = if self.options.below {
                BELOW_COLOR
            } else {
                DOCK_COLOR
            };
            let viewport = self.viewport.clone();
            self.draw(&dock, &viewport, size, |_, _, _| color)?;
            println!(
                "event=ready surface={} size={}x{} scale={}",
                self.name_of(&dock),
                size.0,
                size.1,
                f64::from(self.scale) / 120.0
            );
            Ok(())
        }

        fn show_or_end(&mut self, qh: &QueueHandle<Self>) {
            if let Err(error) = self.show(qh) {
                eprintln!("draw failed: {error:#}");
                self.closed = true;
            }
        }
    }

    impl PointerHandler for Spike {
        fn pointer_frame(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &WlPointer,
            events: &[PointerEvent],
        ) {
            for event in events {
                let name = self.name_of(&event.surface);
                match event.kind {
                    PointerEventKind::Enter { .. } => println!("event=enter surface={name}"),
                    PointerEventKind::Press { .. } => println!("event=press surface={name}"),
                    _ => {}
                }
            }
        }
    }

    impl LayerShellHandler for Spike {
        fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
            self.closed = true;
        }

        fn configure(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            layer: &LayerSurface,
            configure: LayerSurfaceConfigure,
            _: u32,
        ) {
            if self.size == Some(configure.new_size) {
                layer.commit();
                return;
            }
            self.size = Some(configure.new_size);
            self.show_or_end(qh);
        }
    }

    /// For the fractional scale of the dock's surface.
    struct ScaleEvents;

    impl Dispatch2<WpFractionalScaleV1, Spike> for ScaleEvents {
        fn event(
            &self,
            spike: &mut Spike,
            _: &WpFractionalScaleV1,
            event: wp_fractional_scale_v1::Event,
            _: &Connection,
            qh: &QueueHandle<Spike>,
        ) {
            if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
                && scale != spike.scale
            {
                spike.scale = scale;
                spike.show_or_end(qh);
            }
        }
    }

    impl CompositorHandler for Spike {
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

        fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}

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

    impl OutputHandler for Spike {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.output_state
        }

        fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}

        fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    }

    impl SeatHandler for Spike {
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
            }
        }

        fn remove_capability(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: WlSeat,
            capability: Capability,
        ) {
            // On Sway with every virtual pointer that goes.
            if capability == Capability::Pointer {
                self.pointer = None;
            }
        }

        fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    }

    impl ShmHandler for Spike {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for Spike {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry_state
        }
        registry_handlers![OutputState, SeatState];
    }

    /// User data for objects without events.
    struct NoEvents;

    macro_rules! no_events {
        ($($interface:ty),+) => {$(
            impl Dispatch2<$interface, Spike> for NoEvents {
                fn event(
                    &self,
                    _: &mut Spike,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &Connection,
                    _: &QueueHandle<Spike>,
                ) {
                }
            }
        )+};
    }
    no_events!(WpViewporter, WpViewport, WpFractionalScaleManagerV1);

    delegate_registry!(Spike);
    delegate_dispatch2!(Spike);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::label::{Options, parse_args, scaled};

    fn args(line: &str) -> impl Iterator<Item = String> {
        line.split_whitespace().map(str::to_owned)
    }

    #[test]
    fn a_label_may_lie_outside_the_dock() -> anyhow::Result<()> {
        assert_eq!(parse_args(args(""))?, Options::default());
        let options = parse_args(args("--label 10,-44 --input full"))?;
        assert_eq!(options.label, Some((10, -44)));
        assert!(options.full_input);
        assert!(parse_args(args("--label 10")).is_err());
        assert!(parse_args(args("--input some")).is_err());
        Ok(())
    }

    #[test]
    fn a_buffer_is_rounded_to_whole_pixels() {
        assert_eq!(scaled(120, 150), 150);
        assert_eq!(scaled(33, 150), 41);
        assert_eq!(scaled(1, 180), 2);
    }
}
