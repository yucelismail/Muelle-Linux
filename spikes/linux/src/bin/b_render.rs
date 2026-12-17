//! Phase 0 spike (b): render benchmark (plan-linux.md §11, §5.3, §10).
//! Result paragraph: plan-linux.md §20.
//!
//! Usage: `b-render [--design a|b] [--icons N] [--seconds N] [--warmup N]
//! [--sweep-ms N] [--format auto|argb] [--peer-pid PID]`
//!
//! A layer-shell dock of N icons magnifies continuously under a synthetic
//! cursor that sweeps across it (no input device needed), using the dock's
//! own magnification model (`muelle_core::magnify`, 48 px icons growing to
//! 77 px over a 144 px range, the Windows defaults).
//!
//! - Design `a`: tiny-skia draws the dock into two `wl_shm` buffers. Only the
//!   columns the dock covers (this frame and the frame the buffer last held)
//!   are cleared and redrawn, and only the union of this frame's and the last
//!   committed frame's columns is damaged. Icons come from a three-level
//!   pre-scaled cache and are drawn with a bilinear scaled blit.
//!   `--format auto` draws straight into the buffer when the compositor
//!   offers `ABGR8888` (RGBA in memory); `argb` forces a scratch pixmap and a
//!   swizzle into `ARGB8888`.
//! - Design `b`: every icon is a `wl_subsurface` holding one buffer rendered
//!   once at the magnified size; the glass plate is three subsurfaces (two
//!   caps and a one-pixel middle column stretched by `wp_viewporter`). Each
//!   frame only moves subsurfaces and changes viewport destinations
//!   (synchronized, applied by one parent commit). Positions and destination
//!   sizes are whole logical pixels, a limit of the protocols.
//!
//! The program measures after `--warmup` seconds for `--seconds` seconds and
//! prints one JSON line: client work per frame (frame callback to flushed
//! commit), frame intervals, CPU time of this process and, with
//! `--peer-pid`, of the compositor, and memory (PSS, Private_Dirty).

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    imp::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("b-render runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{
        env, fs,
        time::{Duration, Instant},
    };

    use anyhow::{Context, Result, anyhow, bail};
    use calloop::{
        EventLoop,
        timer::{TimeoutAction, Timer},
    };
    use calloop_wayland_source::WaylandSource;
    use muelle_core::{
        layout::{ItemKind, Layout, Metrics, Rect, layout},
        magnify::{Magnified, Magnifier, magnify},
    };
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState, FrameCallbackData},
        delegate_dispatch2, delegate_registry,
        dispatch2::Dispatch2,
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
        subcompositor::SubcompositorState,
    };
    use tiny_skia::{
        Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap,
        PixmapMut, PixmapPaint, Point, SpreadMode, Stroke, Transform,
    };
    use wayland_client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{wl_output, wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface},
    };
    use wayland_protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    };

    const NAMESPACE: &str = "muelle-render-spike";
    const MARGIN: i32 = 8;
    /// Spare logical pixels left and right of the fully grown dock.
    const SIDE: u32 = 4;
    const PLATE_RADIUS: f32 = 20.0;
    /// The Windows defaults: 48 px icons magnified to 77 px over 144 px.
    const MAGNIFIER: Magnifier = Magnifier {
        range: 144.0,
        max_scale: 77.0 / 48.0,
    };
    const PALETTE: [(u8, u8, u8); 6] = [
        (66, 133, 244),
        (219, 68, 55),
        (244, 180, 0),
        (15, 157, 88),
        (171, 71, 188),
        (0, 172, 193),
    ];

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Design {
        Raster,
        Subsurfaces,
    }

    struct Options {
        design: Design,
        icons: usize,
        seconds: f32,
        warmup: f32,
        sweep_ms: f32,
        force_argb: bool,
        peer_pid: Option<u32>,
    }

    fn parse_args() -> Result<Options> {
        let mut o = Options {
            design: Design::Raster,
            icons: 12,
            seconds: 10.0,
            warmup: 2.0,
            sweep_ms: 1500.0,
            force_argb: false,
            peer_pid: None,
        };
        let mut args = env::args().skip(1);
        while let Some(flag) = args.next() {
            let value = args
                .next()
                .with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--design" => {
                    o.design = match value.as_str() {
                        "a" => Design::Raster,
                        "b" => Design::Subsurfaces,
                        other => bail!("unknown --design {other}"),
                    }
                }
                "--format" => {
                    o.force_argb = match value.as_str() {
                        "auto" => false,
                        "argb" => true,
                        other => bail!("unknown --format {other}"),
                    }
                }
                "--icons" => o.icons = value.parse().context("--icons")?,
                "--seconds" => o.seconds = value.parse().context("--seconds")?,
                "--warmup" => o.warmup = value.parse().context("--warmup")?,
                "--sweep-ms" => o.sweep_ms = value.parse().context("--sweep-ms")?,
                "--peer-pid" => o.peer_pid = Some(value.parse().context("--peer-pid")?),
                other => bail!("unknown flag {other}"),
            }
        }
        if o.icons == 0 || o.seconds <= 0.0 || o.sweep_ms <= 0.0 {
            bail!("--icons, --seconds and --sweep-ms must be positive");
        }
        Ok(o)
    }

    /// The resting dock and the fixed surface that holds it fully grown.
    pub(crate) struct Geometry {
        rest: Layout,
        width: u32,
        height: u32,
        x_off: f32,
        y_off: f32,
    }

    pub(crate) fn geometry(icons: usize) -> Geometry {
        let rest = layout(&vec![ItemKind::Icon; icons], &Metrics::DEFAULT);
        let lift = Metrics::DEFAULT.icon * (MAGNIFIER.max_scale - 1.0);
        let width = (rest.width + MAGNIFIER.max_growth()).ceil() as u32 + 2 * SIDE;
        let height = (rest.height + lift).ceil() as u32;
        Geometry {
            x_off: (width as f32 - rest.width) / 2.0,
            y_off: height as f32 - rest.height,
            rest,
            width,
            height,
        }
    }

    /// Cursor position for time `t`: a triangle wave across the resting dock.
    pub(crate) fn cursor_at(t: f32, sweep: f32, width: f32) -> f32 {
        let phase = (t / sweep).rem_euclid(2.0);
        let u = if phase < 1.0 { phase } else { 2.0 - phase };
        u * width
    }

    /// Device-pixel columns [x0, x1) covered by a magnified dock.
    pub(crate) fn columns(geom: &Geometry, mag: &Magnified, s: f32, limit: i32) -> (i32, i32) {
        let mut lo = mag.left;
        let mut hi = mag.right;
        for r in &mag.rects {
            lo = lo.min(r.x);
            hi = hi.max(r.x + r.width);
        }
        let x0 = ((lo + geom.x_off) * s).floor() as i32 - 2;
        let x1 = ((hi + geom.x_off) * s).ceil() as i32 + 2;
        (x0.clamp(0, limit), x1.clamp(0, limit))
    }

    fn union(a: Option<(i32, i32)>, b: (i32, i32)) -> (i32, i32) {
        a.map_or(b, |a| (a.0.min(b.0), a.1.max(b.1)))
    }

    struct Raster {
        pool: SlotPool,
        /// Each buffer with the columns it last held.
        buffers: Vec<(Buffer, Option<(i32, i32)>)>,
        /// Drawing target when the compositor lacks ABGR8888.
        scratch: Option<(Pixmap, Option<(i32, i32)>)>,
        /// Per icon: pre-scaled copies, smallest first.
        mips: Vec<Vec<Pixmap>>,
        committed: Option<(i32, i32)>,
        pw: u32,
        ph: u32,
    }

    struct Part {
        surface: WlSurface,
        sub: WlSubsurface,
        viewport: WpViewport,
        _buffer: Buffer,
        last: Option<[i32; 4]>,
    }

    struct Scene {
        _pool: SlotPool,
        /// Attached on the first frame: a layer surface takes no buffer
        /// before its first configure.
        base: (Buffer, WpViewport),
        base_attached: bool,
        /// Left cap, middle column, right cap, then the icons.
        parts: Vec<Part>,
    }

    struct Stats {
        begin: Instant,
        measure_from: Instant,
        measuring: bool,
        work_ns: Vec<u32>,
        interval_ns: Vec<u32>,
        last_callback: Option<Instant>,
        skipped: u32,
        child_commits: u64,
        self_cpu0: u64,
        self_ticks0: u64,
        peer_ticks0: Option<u64>,
        measure_start: Option<Instant>,
    }

    struct Bench {
        registry_state: RegistryState,
        output_state: OutputState,
        compositor: CompositorState,
        shm: Shm,
        layer: LayerSurface,
        geom: Geometry,
        scale: i32,
        direct: bool,
        design: Design,
        sweep: f32,
        peer_pid: Option<u32>,
        raster: Option<Raster>,
        scene: Option<Scene>,
        stats: Stats,
        configured: bool,
        exit: bool,
        surfaces: usize,
        mode: String,
    }

    pub fn run() -> Result<()> {
        let o = parse_args()?;
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut event_queue) = registry_queue_init::<Bench>(&conn)?;
        let qh = event_queue.handle();

        let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
        let layer_shell = LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1")?;
        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let geom = geometry(o.icons);

        let surface = compositor.create_surface(&qh);
        let layer =
            layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some(NAMESPACE), None);
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_margin(0, 0, MARGIN, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(geom.width, geom.height);

        let now = Instant::now();
        let mut bench = Bench {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            compositor,
            shm,
            layer,
            geom,
            scale: 1,
            direct: false,
            design: o.design,
            sweep: o.sweep_ms / 1000.0,
            peer_pid: o.peer_pid,
            raster: None,
            scene: None,
            stats: Stats {
                begin: now,
                measure_from: now + Duration::from_secs_f32(o.warmup),
                measuring: false,
                work_ns: Vec::new(),
                interval_ns: Vec::new(),
                last_callback: None,
                skipped: 0,
                child_commits: 0,
                self_cpu0: 0,
                self_ticks0: 0,
                peer_ticks0: None,
                measure_start: None,
            },
            configured: false,
            exit: false,
            surfaces: 1,
            mode: String::from("unknown"),
        };
        // Outputs and shm formats arrive after the binds.
        event_queue.roundtrip(&mut bench)?;
        event_queue.roundtrip(&mut bench)?;

        let mut scale = 1;
        for output in bench.output_state.outputs() {
            if let Some(info) = bench.output_state.info(&output) {
                scale = scale.max(info.scale_factor);
                if let Some(mode) = info.modes.iter().find(|m| m.current) {
                    bench.mode = format!(
                        "{}x{}@{:.1}",
                        mode.dimensions.0,
                        mode.dimensions.1,
                        f64::from(mode.refresh_rate) / 1000.0
                    );
                }
            }
        }
        bench.scale = scale;
        bench.direct = !o.force_argb && bench.shm.formats().contains(&wl_shm::Format::Abgr8888);

        match o.design {
            Design::Raster => {
                bench.raster = Some(Raster::new(&bench.geom, scale, &bench.shm, bench.direct)?)
            }
            Design::Subsurfaces => {
                let subcompositor = SubcompositorState::bind(
                    bench.compositor.wl_compositor().clone(),
                    &globals,
                    &qh,
                )
                .context("wl_subcompositor")?;
                let viewporter: WpViewporter = globals
                    .bind(&qh, 1..=1, NoEvents)
                    .context("wp_viewporter")?;
                let scene = Scene::new(&bench, &subcompositor, &viewporter, &qh)?;
                bench.surfaces += scene.parts.len();
                bench.scene = Some(scene);
            }
        }
        bench.layer.commit();

        let mut event_loop: EventLoop<Bench> = EventLoop::try_new()?;
        WaylandSource::new(conn, event_queue)
            .insert(event_loop.handle())
            .map_err(|e| anyhow!("cannot watch the Wayland socket: {e}"))?;
        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_secs_f32(o.warmup + o.seconds)),
                |_, _, bench| {
                    bench.report();
                    bench.exit = true;
                    TimeoutAction::Drop
                },
            )
            .map_err(|e| anyhow!("cannot start the timer: {e}"))?;
        while !bench.exit {
            event_loop.dispatch(None, &mut bench)?;
        }
        Ok(())
    }

    // ---- drawing shared by both designs ----

    fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
        let r = r.min(w / 2.0).min(h / 2.0);
        let k = r * 0.552_284_8;
        let mut pb = PathBuilder::new();
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        pb.close();
        pb.finish()
    }

    /// The glass plate (tint and hairline) in device pixels.
    fn draw_plate(pm: &mut PixmapMut, x: f32, y: f32, w: f32, h: f32, s: f32) {
        let inset = 0.5 * s;
        let Some(path) = rounded_rect(
            x + inset,
            y + inset,
            w - 2.0 * inset,
            h - 2.0 * inset,
            PLATE_RADIUS * s,
        ) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(Color::from_rgba8(28, 28, 34, 200));
        pm.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        paint.set_color(Color::from_rgba8(255, 255, 255, 64));
        let stroke = Stroke {
            width: s,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    /// A stand-in icon: a gradient squircle with a light disc.
    fn icon_pixmap(index: usize, px: u32) -> Result<Pixmap> {
        let mut pixmap = Pixmap::new(px, px).context("icon size")?;
        let size = px as f32;
        let (r, g, b) = PALETTE[index % PALETTE.len()];
        let light = |c: u8| c + (255 - c) / 3;
        let shader = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, size),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(light(r), light(g), light(b), 255)),
                GradientStop::new(1.0, Color::from_rgba8(r, g, b, 255)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        .context("gradient")?;
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        let path = rounded_rect(0.0, 0.0, size, size, size * 0.225).context("icon path")?;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let disc =
            PathBuilder::from_circle(size / 2.0, size / 2.0, size * 0.22).context("disc path")?;
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(Color::from_rgba8(255, 255, 255, 230));
        pixmap.fill_path(
            &disc,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        Ok(pixmap)
    }

    /// Copies columns [x0, x0 + w) of `src` into a `w`-wide shm canvas,
    /// swizzling RGBA to BGRA unless the buffer is ABGR8888.
    fn upload(canvas: &mut [u8], src: &Pixmap, x0: u32, w: u32, direct: bool) {
        let (sw, h) = (src.width() as usize, src.height() as usize);
        let (x0, w) = (x0 as usize, w as usize);
        for row in 0..h {
            let from = &src.data()[(row * sw + x0) * 4..(row * sw + x0 + w) * 4];
            let to = &mut canvas[row * w * 4..(row + 1) * w * 4];
            copy_pixels(to, from, direct);
        }
    }

    fn copy_pixels(to: &mut [u8], from: &[u8], direct: bool) {
        if direct {
            to.copy_from_slice(from);
        } else {
            let (to, _) = to.as_chunks_mut::<4>();
            let (from, _) = from.as_chunks::<4>();
            for (d, [r, g, b, a]) in to.iter_mut().zip(from) {
                *d = [*b, *g, *r, *a];
            }
        }
    }

    fn format(direct: bool) -> wl_shm::Format {
        if direct {
            wl_shm::Format::Abgr8888
        } else {
            wl_shm::Format::Argb8888
        }
    }

    fn clear_columns(bytes: &mut [u8], pw: u32, ph: u32, (x0, x1): (i32, i32)) {
        let stride = pw as usize * 4;
        for row in 0..ph as usize {
            bytes[row * stride + x0 as usize * 4..row * stride + x1 as usize * 4].fill(0);
        }
    }

    // ---- design A: CPU raster into shm ----

    impl Raster {
        fn new(geom: &Geometry, scale: i32, shm: &Shm, direct: bool) -> Result<Self> {
            let s = scale as f32;
            let (pw, ph) = (geom.width * scale as u32, geom.height * scale as u32);
            let bytes = (pw * ph * 4) as usize;
            let mut pool = SlotPool::new(2 * bytes, shm)?;
            let base = (Metrics::DEFAULT.icon * s).round() as u32;
            let top = (Metrics::DEFAULT.icon * MAGNIFIER.max_scale * s).ceil() as u32;
            let sizes = [base, u32::midpoint(base, top), top];
            let mips = (0..geom.rest.slots.len())
                .map(|i| sizes.iter().map(|&px| icon_pixmap(i, px)).collect())
                .collect::<Result<Vec<_>>>()?;
            let mut buffers = Vec::new();
            for _ in 0..2 {
                let (buffer, canvas) =
                    pool.create_buffer(pw as i32, ph as i32, pw as i32 * 4, format(direct))?;
                canvas.fill(0);
                buffers.push((buffer, None));
            }
            Ok(Self {
                pool,
                buffers,
                scratch: None,
                mips,
                committed: None,
                pw,
                ph,
            })
        }
    }

    fn draw_dock(
        pm: &mut PixmapMut,
        geom: &Geometry,
        mag: &Magnified,
        s: f32,
        mips: &[Vec<Pixmap>],
    ) {
        draw_plate(
            pm,
            (mag.left + geom.x_off) * s,
            geom.y_off * s,
            (mag.right - mag.left) * s,
            geom.rest.height * s,
            s,
        );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        for (rect, levels) in mag.rects.iter().zip(mips) {
            let target = rect.width * s;
            let Some(mip) = levels
                .iter()
                .find(|m| m.width() as f32 >= target - 0.01)
                .or(levels.last())
            else {
                continue;
            };
            let k = target / mip.width() as f32;
            let t = Transform::from_row(
                k,
                0.0,
                0.0,
                k,
                (rect.x + geom.x_off) * s,
                (rect.y + geom.y_off) * s,
            );
            pm.draw_pixmap(0, 0, mip.as_ref(), &paint, t, None);
        }
    }

    // ---- design B: subsurfaces and viewports ----

    impl Scene {
        fn new(
            bench: &Bench,
            subcompositor: &SubcompositorState,
            viewporter: &WpViewporter,
            qh: &QueueHandle<Bench>,
        ) -> Result<Self> {
            let s = bench.scale as f32;
            let direct = bench.direct;
            let fmt = format(direct);
            let parent = bench.layer.wl_surface();
            let mut pool = SlotPool::new(1 << 20, &bench.shm)?;

            // The base surface: one transparent pixel stretched to the
            // surface size, so the layer surface has a buffer.
            let (base, canvas) = pool.create_buffer(1, 1, 4, fmt)?;
            canvas.fill(0);
            let base_viewport = viewporter.get_viewport(parent, qh, NoEvents);
            base_viewport.set_destination(bench.geom.width as i32, bench.geom.height as i32);

            let mut parts = Vec::new();
            let mut add = |pixmap: &Pixmap, x0: u32, w: u32, dest: (i32, i32)| -> Result<()> {
                let h = pixmap.height();
                let (buffer, canvas) = pool.create_buffer(w as i32, h as i32, w as i32 * 4, fmt)?;
                upload(canvas, pixmap, x0, w, direct);
                let (sub, surface) = subcompositor.create_subsurface(parent.clone(), qh);
                let viewport = viewporter.get_viewport(&surface, qh, NoEvents);
                viewport.set_destination(dest.0, dest.1);
                buffer.attach_to(&surface)?;
                surface.damage_buffer(0, 0, w as i32, h as i32);
                surface.commit();
                parts.push(Part {
                    surface,
                    sub,
                    viewport,
                    _buffer: buffer,
                    last: None,
                });
                Ok(())
            };

            // The plate, drawn (2r + 1) logical pixels wide and cut into a
            // left cap, a one-device-pixel middle column and a right cap.
            let r = PLATE_RADIUS as u32;
            let plate_h = bench.geom.rest.height.round() as i32;
            let mut plate = Pixmap::new(
                (2 * r + 1) * bench.scale as u32,
                plate_h as u32 * bench.scale as u32,
            )
            .context("plate size")?;
            let (pw, ph) = (plate.width() as f32, plate.height() as f32);
            draw_plate(&mut plate.as_mut(), 0.0, 0.0, pw, ph, s);
            let cap = r * bench.scale as u32;
            add(&plate, 0, cap, (r as i32, plate_h))?;
            add(&plate, cap, 1, (1, plate_h))?;
            add(&plate, plate.width() - cap, cap, (r as i32, plate_h))?;

            let top = (Metrics::DEFAULT.icon * MAGNIFIER.max_scale * s).ceil() as u32;
            let base_icon = Metrics::DEFAULT.icon.round() as i32;
            for i in 0..bench.geom.rest.slots.len() {
                let icon = icon_pixmap(i, top)?;
                add(&icon, 0, top, (base_icon, base_icon))?;
            }
            Ok(Self {
                _pool: pool,
                base: (base, base_viewport),
                base_attached: false,
                parts,
            })
        }
    }

    fn round_rect(x: f32, y: f32, w: f32, h: f32) -> [i32; 4] {
        [
            x.round() as i32,
            y.round() as i32,
            w.round().max(1.0) as i32,
            h.round().max(1.0) as i32,
        ]
    }

    // ---- frame loop and measurement ----

    impl Bench {
        fn magnified(&self) -> Magnified {
            let t = self.stats.begin.elapsed().as_secs_f32();
            let cursor = cursor_at(t, self.sweep, self.geom.rest.width);
            magnify(&self.geom.rest, cursor, 1.0, &MAGNIFIER)
        }

        fn step(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
            let mag = self.magnified();
            match self.design {
                Design::Raster => self.step_raster(&mag, qh),
                Design::Subsurfaces => {
                    self.step_scene(&mag, qh);
                    Ok(())
                }
            }
        }

        fn step_raster(&mut self, mag: &Magnified, qh: &QueueHandle<Self>) -> Result<()> {
            let s = self.scale as f32;
            let surface = self.layer.wl_surface().clone();
            let geom = &self.geom;
            let direct = self.direct;
            let raster = self.raster.as_mut().context("no raster state")?;
            let (pw, ph) = (raster.pw, raster.ph);
            let cur = columns(geom, mag, s, pw as i32);

            let Some(index) = raster
                .buffers
                .iter()
                .position(|(b, _)| raster.pool.canvas(b).is_some())
            else {
                // Both buffers are still held by the compositor.
                self.stats.skipped += 1;
                surface.frame(qh, FrameCallbackData(surface.clone()));
                surface.commit();
                return Ok(());
            };
            let clear = union(raster.buffers[index].1, cur);
            if direct {
                let canvas = raster
                    .pool
                    .canvas(&raster.buffers[index].0)
                    .context("buffer busy")?;
                clear_columns(canvas, pw, ph, clear);
                let mut pm = PixmapMut::from_bytes(canvas, pw, ph).context("pixmap view")?;
                draw_dock(&mut pm, geom, mag, s, &raster.mips);
            } else {
                if raster.scratch.is_none() {
                    raster.scratch = Some((Pixmap::new(pw, ph).context("scratch")?, None));
                }
                let (scratch, last) = raster.scratch.as_mut().context("scratch")?;
                clear_columns(scratch.data_mut(), pw, ph, union(*last, cur));
                *last = Some(cur);
                draw_dock(&mut scratch.as_mut(), geom, mag, s, &raster.mips);
                let canvas = raster
                    .pool
                    .canvas(&raster.buffers[index].0)
                    .context("buffer busy")?;
                let stride = pw as usize * 4;
                for row in 0..ph as usize {
                    let span =
                        row * stride + clear.0 as usize * 4..row * stride + clear.1 as usize * 4;
                    copy_pixels(&mut canvas[span.clone()], &scratch.data()[span], false);
                }
            }
            raster.buffers[index].1 = Some(cur);
            let damage = union(raster.committed, cur);
            raster.committed = Some(cur);

            surface.set_buffer_scale(self.scale);
            surface.damage_buffer(damage.0, 0, damage.1 - damage.0, ph as i32);
            raster.buffers[index].0.attach_to(&surface)?;
            surface.frame(qh, FrameCallbackData(surface.clone()));
            surface.commit();
            Ok(())
        }

        fn step_scene(&mut self, mag: &Magnified, qh: &QueueHandle<Self>) {
            let Some(scene) = self.scene.as_mut() else {
                return;
            };
            let g = &self.geom;
            let r = PLATE_RADIUS;
            let (left, right) = ((mag.left + g.x_off).round(), (mag.right + g.x_off).round());
            let (y, h) = (g.y_off, g.rest.height);
            let mut targets = vec![
                round_rect(left, y, r, h),
                round_rect(left + r, y, right - left - 2.0 * r, h),
                round_rect(right - r, y, r, h),
            ];
            targets.extend(mag.rects.iter().map(
                |Rect {
                     x,
                     y,
                     width,
                     height,
                 }| { round_rect(x + g.x_off, y + g.y_off, *width, *height) },
            ));
            for (part, target) in scene.parts.iter_mut().zip(targets) {
                let last = part.last.unwrap_or([i32::MIN; 4]);
                if last[..2] != target[..2] {
                    part.sub.set_position(target[0], target[1]);
                }
                if last[2..] != target[2..] {
                    part.viewport.set_destination(target[2], target[3]);
                    part.surface.commit();
                    self.stats.child_commits += 1;
                }
                part.last = Some(target);
            }
            let parent = self.layer.wl_surface();
            if !scene.base_attached {
                if let Err(error) = scene.base.0.attach_to(parent) {
                    eprintln!("base buffer: {error}");
                }
                parent.damage_buffer(0, 0, 1, 1);
                scene.base_attached = true;
            }
            parent.frame(qh, FrameCallbackData(parent.clone()));
            parent.commit();
        }

        fn on_frame(&mut self, conn: &Connection, qh: &QueueHandle<Self>) {
            let start = Instant::now();
            if !self.stats.measuring && start >= self.stats.measure_from {
                self.stats.measuring = true;
                self.stats.measure_start = Some(start);
                self.stats.self_cpu0 = self_cpu_ns();
                self.stats.self_ticks0 = proc_ticks("self").unwrap_or(0);
                self.stats.peer_ticks0 = self.peer_pid.and_then(|p| proc_ticks(&p.to_string()));
                self.stats.last_callback = None;
            }
            if let Err(error) = self.step(qh) {
                eprintln!("frame failed: {error:#}");
                self.exit = true;
                return;
            }
            let _ = conn.flush();
            if self.stats.measuring {
                let st = &mut self.stats;
                st.work_ns.push(start.elapsed().as_nanos() as u32);
                if let Some(last) = st.last_callback {
                    st.interval_ns.push((start - last).as_nanos() as u32);
                }
                st.last_callback = Some(start);
            }
        }

        fn report(&mut self) {
            let st = &mut self.stats;
            let wall = st.measure_start.map_or(0.0, |t| t.elapsed().as_secs_f64());
            let self_cpu_ms = (self_cpu_ns().saturating_sub(st.self_cpu0)) as f64 / 1e6;
            let self_ticks = proc_ticks("self")
                .unwrap_or(0)
                .saturating_sub(st.self_ticks0);
            let peer = match (self.peer_pid, st.peer_ticks0) {
                (Some(pid), Some(t0)) => proc_ticks(&pid.to_string())
                    .map(|t1| format!("{:.1}", (t1 - t0) as f64 * 10.0 / wall / 10.0)),
                _ => None,
            };
            let (pss, dirty) = smaps_kb();
            st.work_ns.sort_unstable();
            let mut iv = st.interval_ns.clone();
            iv.sort_unstable();
            let median_iv = pct(&iv, 50.0);
            let missed = st
                .interval_ns
                .iter()
                .filter(|&&i| f64::from(i) > 1.5 * median_iv * 1e6)
                .count();
            let ms = |v: f64| format!("{v:.3}");
            println!(
                "{{\"design\":\"{}\",\"mode\":\"{}\",\"scale\":{},\"format\":\"{}\",\
                 \"icons\":{},\"surfaces\":{},\"frames\":{},\"seconds\":{:.2},\
                 \"fps\":{:.1},\"interval_ms_p50\":{},\"missed\":{},\"skipped\":{},\
                 \"work_ms_p50\":{},\"work_ms_p95\":{},\"work_ms_p99\":{},\"work_ms_max\":{},\
                 \"client_cpu_pct\":{:.2},\"client_cpu_ms\":{:.1},\"client_ticks\":{},\
                 \"compositor_cpu_pct\":{},\"child_commits\":{},\"pss_kb\":{},\
                 \"private_dirty_kb\":{},\"threads\":{},\"fds\":{}}}",
                match self.design {
                    Design::Raster => "A",
                    Design::Subsurfaces => "B",
                },
                self.mode,
                self.scale,
                if self.direct { "ABGR8888" } else { "ARGB8888" },
                self.geom.rest.slots.len(),
                self.surfaces,
                st.work_ns.len(),
                wall,
                st.work_ns.len() as f64 / wall.max(1e-9),
                ms(median_iv),
                missed,
                st.skipped,
                ms(pct(&st.work_ns, 50.0)),
                ms(pct(&st.work_ns, 95.0)),
                ms(pct(&st.work_ns, 99.0)),
                ms(pct(&st.work_ns, 100.0)),
                self_cpu_ms / (wall * 1000.0) * 100.0,
                self_cpu_ms,
                self_ticks,
                peer.unwrap_or_else(|| "null".into()),
                st.child_commits,
                pss,
                dirty,
                count_dir("/proc/self/task"),
                count_dir("/proc/self/fd"),
            );
        }
    }

    /// Percentile of sorted nanosecond samples, in milliseconds.
    pub(crate) fn pct(sorted: &[u32], p: f64) -> f64 {
        if sorted.is_empty() {
            return 0.0;
        }
        let i = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
        f64::from(sorted[i.min(sorted.len() - 1)]) / 1e6
    }

    /// CPU time of the main thread in ns (`/proc/self/schedstat`).
    fn self_cpu_ns() -> u64 {
        fs::read_to_string("/proc/self/schedstat")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse().ok())
            .unwrap_or(0)
    }

    /// utime + stime of a whole process, in clock ticks (100 per second).
    fn proc_ticks(pid: &str) -> Option<u64> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Fields after the command name, which may contain spaces.
        let rest = &stat[stat.rfind(')')? + 2..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Some(fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?)
    }

    fn smaps_kb() -> (u64, u64) {
        let text = fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
        let get = |key: &str| {
            text.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
                .unwrap_or(0)
        };
        (get("Pss:"), get("Private_Dirty:"))
    }

    fn count_dir(path: &str) -> usize {
        fs::read_dir(path).map_or(0, Iterator::count)
    }

    impl CompositorHandler for Bench {
        fn scale_factor_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &WlSurface,
            _: i32,
        ) {
            // The scale is read once before the first frame; the spike runs
            // on a single output with a fixed scale.
        }

        fn transform_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &WlSurface,
            _: wl_output::Transform,
        ) {
        }

        fn frame(
            &mut self,
            conn: &Connection,
            qh: &QueueHandle<Self>,
            surface: &WlSurface,
            _: u32,
        ) {
            if surface == self.layer.wl_surface() {
                self.on_frame(conn, qh);
            }
        }

        fn surface_enter(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }

        fn surface_leave(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }
    }

    impl OutputHandler for Bench {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.output_state
        }
        fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        }
        fn output_destroyed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: wl_output::WlOutput,
        ) {
        }
    }

    impl LayerShellHandler for Bench {
        fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
            self.exit = true;
        }

        fn configure(
            &mut self,
            conn: &Connection,
            qh: &QueueHandle<Self>,
            _: &LayerSurface,
            _: LayerSurfaceConfigure,
            _: u32,
        ) {
            // The surface size is fixed; the first configure starts the loop.
            if !self.configured {
                self.configured = true;
                self.on_frame(conn, qh);
            }
        }
    }

    impl ShmHandler for Bench {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for Bench {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry_state
        }
        registry_handlers![OutputState];
    }

    /// User data for the viewporter objects, which have no events.
    struct NoEvents;

    macro_rules! no_events {
        ($($interface:ty),+) => {$(
            impl Dispatch2<$interface, Bench> for NoEvents {
                fn event(
                    &self,
                    _: &mut Bench,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &Connection,
                    _: &QueueHandle<Bench>,
                ) {
                }
            }
        )+};
    }
    no_events!(WpViewporter, WpViewport);

    delegate_registry!(Bench);
    delegate_dispatch2!(Bench);

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn surface_holds_the_fully_grown_dock() {
            let geom = geometry(12);
            for i in 0..=100 {
                let cursor = geom.rest.width * i as f32 / 100.0;
                let mag = magnify(&geom.rest, cursor, 1.0, &MAGNIFIER);
                assert!(mag.left + geom.x_off >= 0.0);
                assert!(mag.right + geom.x_off <= geom.width as f32);
                for r in &mag.rects {
                    assert!(r.y + geom.y_off >= -0.01, "icon top {}", r.y + geom.y_off);
                    assert!(r.x + geom.x_off >= 0.0);
                    assert!(r.x + r.width + geom.x_off <= geom.width as f32);
                }
            }
        }

        #[test]
        fn cursor_sweeps_back_and_forth() {
            assert!((cursor_at(0.0, 1.0, 100.0)).abs() < 1e-4);
            assert!((cursor_at(0.5, 1.0, 100.0) - 50.0).abs() < 1e-3);
            assert!((cursor_at(1.0, 1.0, 100.0) - 100.0).abs() < 1e-3);
            assert!((cursor_at(1.5, 1.0, 100.0) - 50.0).abs() < 1e-3);
        }

        #[test]
        fn percentile_picks_ranked_samples() {
            let v = [1_000_000, 2_000_000, 3_000_000, 4_000_000, 5_000_000];
            assert!((pct(&v, 50.0) - 3.0).abs() < 1e-9);
            assert!((pct(&v, 100.0) - 5.0).abs() < 1e-9);
            assert!(pct(&[], 50.0).abs() < 1e-9);
        }
    }
}
