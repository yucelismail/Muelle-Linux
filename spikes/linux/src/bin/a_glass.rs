//! Phase 0 spike (a): a blurred, rounded layer-shell glass bar
//! (plan-linux.md §11). Result paragraph: plan-linux.md §20.
//!
//! Usage: `a-glass [--blur auto|ext|kde|config|off] [--region rounded|rect|none]
//! [--radius PX] [--seconds N]`
//!
//! - `--blur`: which protocol asks for the blur. `auto` prefers
//!   `ext-background-effect-v1` (needs the `blur` capability), then KWin's
//!   older `org_kde_kwin_blur`, then (under Hyprland) `config`. `config`
//!   draws the translucent glass and leaves the blur to the compositor's own
//!   config; `off` draws the flat (opaque) fallback.
//! - `--region`: the blur region. `rounded` builds it from one rectangle per
//!   corner row so the blur follows the rounded outline; `rect` is the
//!   bounding box (the blur leaks past the corners); `none` sends a null
//!   region, which both protocols read as "the whole surface".
//! - `--seconds`: exit after N seconds (0 keeps running).
//!
//! Hyprland has no blur protocol; it blurs layer surfaces from its own
//! config by namespace (`muelle-glass-spike`). Sway has no blur at all, so
//! the bar falls back to flat there.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    imp::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("a-glass runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{env, time::Duration};

    use anyhow::{Context, Result, anyhow, bail};
    use calloop::{
        EventLoop,
        timer::{TimeoutAction, Timer},
    };
    use calloop_wayland_source::WaylandSource;
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState, Region},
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
        shm::{Shm, ShmHandler, slot::SlotPool},
    };
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
    use wayland_client::{
        Connection, QueueHandle, WEnum,
        globals::registry_queue_init,
        protocol::{wl_output, wl_shm, wl_surface},
    };
    use wayland_protocols::ext::background_effect::v1::client::{
        ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
        ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    };
    use wayland_protocols_plasma::blur::client::{
        org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager,
    };

    const NAMESPACE: &str = "muelle-glass-spike";
    const WIDTH: u32 = 560;
    const HEIGHT: u32 = 76;
    const MARGIN: i32 = 12;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum BlurChoice {
        Auto,
        Ext,
        Kde,
        Config,
        Off,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum RegionShape {
        Rounded,
        Rect,
        None,
    }

    struct Options {
        blur: BlurChoice,
        region: RegionShape,
        radius: u32,
        seconds: u64,
    }

    fn parse_args() -> Result<Options> {
        let mut options = Options {
            blur: BlurChoice::Auto,
            region: RegionShape::Rounded,
            radius: 20,
            seconds: 0,
        };
        let mut args = env::args().skip(1);
        while let Some(flag) = args.next() {
            let value = args
                .next()
                .with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--blur" => {
                    options.blur = match value.as_str() {
                        "auto" => BlurChoice::Auto,
                        "ext" => BlurChoice::Ext,
                        "kde" => BlurChoice::Kde,
                        "config" => BlurChoice::Config,
                        "off" => BlurChoice::Off,
                        other => bail!("unknown --blur {other}"),
                    }
                }
                "--region" => {
                    options.region = match value.as_str() {
                        "rounded" => RegionShape::Rounded,
                        "rect" => RegionShape::Rect,
                        "none" => RegionShape::None,
                        other => bail!("unknown --region {other}"),
                    }
                }
                "--radius" => options.radius = value.parse().context("--radius")?,
                "--seconds" => options.seconds = value.parse().context("--seconds")?,
                other => bail!("unknown flag {other}"),
            }
        }
        if options.radius * 2 > HEIGHT {
            bail!("--radius must be at most {}", HEIGHT / 2);
        }
        Ok(options)
    }

    /// The blur object that ended up attached to the surface.
    enum ActiveBlur {
        Ext(ExtBackgroundEffectSurfaceV1),
        Kde(OrgKdeKwinBlur),
        /// No protocol: the compositor blurs from its own config.
        Config,
        Flat,
    }

    impl ActiveBlur {
        fn label(&self) -> &'static str {
            match self {
                Self::Ext(_) => "ext-background-effect-v1",
                Self::Kde(_) => "org_kde_kwin_blur",
                Self::Config => "compositor config (no protocol)",
                Self::Flat => "flat fallback",
            }
        }
    }

    struct Glass {
        registry_state: RegistryState,
        output_state: OutputState,
        compositor: CompositorState,
        shm: Shm,
        pool: SlotPool,
        layer: LayerSurface,
        blur: ActiveBlur,
        region: RegionShape,
        radius: u32,
        width: u32,
        height: u32,
        scale: i32,
        configured: bool,
        exit: bool,
        ext_blur_capable: bool,
    }

    pub fn run() -> Result<()> {
        let options = parse_args()?;
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut event_queue) = registry_queue_init::<Glass>(&conn)?;
        let qh = event_queue.handle();

        let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .context("zwlr_layer_shell_v1 is missing (GNOME has no layer-shell)")?;
        let shm = Shm::bind(&globals, &qh).context("wl_shm")?;
        let ext_manager: Option<ExtBackgroundEffectManagerV1> =
            globals.bind(&qh, 1..=1, BlurData).ok();
        let kde_manager: Option<OrgKdeKwinBlurManager> = globals.bind(&qh, 1..=1, BlurData).ok();

        let surface = compositor.create_surface(&qh);
        let layer =
            layer_shell.create_layer_surface(&qh, surface, Layer::Top, Some(NAMESPACE), None);
        layer.set_anchor(Anchor::BOTTOM);
        layer.set_margin(0, 0, MARGIN, 0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(WIDTH, HEIGHT);

        let pool = SlotPool::new((WIDTH * HEIGHT * 4) as usize, &shm)?;
        let mut glass = Glass {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            compositor,
            shm,
            pool,
            layer,
            blur: ActiveBlur::Flat,
            region: options.region,
            radius: options.radius,
            width: WIDTH,
            height: HEIGHT,
            scale: 1,
            configured: false,
            exit: false,
            ext_blur_capable: false,
        };
        // The ext manager sends its capabilities right after the bind.
        event_queue.roundtrip(&mut glass)?;

        let surface = glass.layer.wl_surface().clone();
        let use_ext = ext_manager.as_ref().filter(|_| {
            glass.ext_blur_capable && matches!(options.blur, BlurChoice::Auto | BlurChoice::Ext)
        });
        let use_kde = kde_manager
            .as_ref()
            .filter(|_| matches!(options.blur, BlurChoice::Auto | BlurChoice::Kde));
        glass.blur = if let Some(manager) = use_ext {
            ActiveBlur::Ext(manager.get_background_effect(&surface, &qh, BlurData))
        } else if let Some(manager) = use_kde {
            ActiveBlur::Kde(manager.create(&surface, &qh, BlurData))
        } else if options.blur == BlurChoice::Config
            || (options.blur == BlurChoice::Auto
                && env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some())
        {
            ActiveBlur::Config
        } else {
            ActiveBlur::Flat
        };
        println!(
            "globals: layer-shell=yes ext-background-effect={} (blur capability: {}) \
             org_kde_kwin_blur={} -> using {} (requested {:?}, region {:?}, radius {})",
            yes_no(ext_manager.is_some()),
            yes_no(glass.ext_blur_capable),
            yes_no(kde_manager.is_some()),
            glass.blur.label(),
            options.blur,
            options.region,
            options.radius,
        );
        glass.layer.commit();

        let mut event_loop: EventLoop<Glass> = EventLoop::try_new()?;
        WaylandSource::new(conn, event_queue)
            .insert(event_loop.handle())
            .map_err(|e| anyhow!("cannot watch the Wayland socket: {e}"))?;
        if options.seconds > 0 {
            event_loop
                .handle()
                .insert_source(
                    Timer::from_duration(Duration::from_secs(options.seconds)),
                    |_, _, glass| {
                        glass.exit = true;
                        TimeoutAction::Drop
                    },
                )
                .map_err(|e| anyhow!("cannot start the timer: {e}"))?;
        }
        while !glass.exit {
            event_loop.dispatch(None, &mut glass)?;
        }
        Ok(())
    }

    fn yes_no(value: bool) -> &'static str {
        if value { "yes" } else { "no" }
    }

    /// Rectangles (x, y, w, h) whose union is a rounded rectangle, one per
    /// corner row plus one for the straight middle. Wayland regions are unions
    /// of integer rectangles, so this is the closest a region gets to the
    /// rounded outline the glass is drawn with.
    pub(crate) fn rounded_region(width: u32, height: u32, radius: u32) -> Vec<[i32; 4]> {
        let (w, h, r) = (
            width as i32,
            height as i32,
            radius.min(width / 2).min(height / 2) as i32,
        );
        let mut rects = Vec::with_capacity(2 * r as usize + 1);
        for row in 0..r {
            // Distance from the corner circle's centre to this row's middle.
            let dy = f64::from(r) - (f64::from(row) + 0.5);
            let inset = (f64::from(r) - (f64::from(r * r) - dy * dy).sqrt()).round() as i32;
            rects.push([inset, row, w - 2 * inset, 1]);
            rects.push([inset, h - 1 - row, w - 2 * inset, 1]);
        }
        if h > 2 * r {
            rects.push([0, r, w, h - 2 * r]);
        }
        rects
    }

    impl Glass {
        fn apply_blur_region(&self) -> Result<usize> {
            let rects = match self.region {
                _ if matches!(self.blur, ActiveBlur::Config | ActiveBlur::Flat) => Vec::new(),
                RegionShape::Rounded => rounded_region(self.width, self.height, self.radius),
                RegionShape::Rect => vec![[0, 0, self.width as i32, self.height as i32]],
                RegionShape::None => Vec::new(),
            };
            let region = if rects.is_empty() {
                None
            } else {
                let region = Region::new(&self.compositor)?;
                for [x, y, w, h] in &rects {
                    region.add(*x, *y, *w, *h);
                }
                Some(region)
            };
            let wl_region = region.as_ref().map(Region::wl_region);
            match &self.blur {
                ActiveBlur::Ext(effect) => effect.set_blur_region(wl_region),
                ActiveBlur::Kde(blur) => {
                    blur.set_region(wl_region);
                    blur.commit();
                }
                ActiveBlur::Config | ActiveBlur::Flat => {}
            }
            Ok(rects.len())
        }

        fn draw(&mut self) -> Result<()> {
            let scale = self.scale.max(1) as u32;
            let (pw, ph) = (self.width * scale, self.height * scale);
            let mut pixmap = Pixmap::new(pw, ph).context("pixmap size")?;
            let s = scale as f32;
            let flat = matches!(self.blur, ActiveBlur::Flat);

            let inset = 0.5 * s;
            let outline = rounded_rect(
                inset,
                inset,
                pw as f32 - 2.0 * inset,
                ph as f32 - 2.0 * inset,
                self.radius as f32 * s,
            )
            .context("outline path")?;
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            // Dark tint over the blur; nearly opaque when there is no blur so
            // the bar stays readable on any wallpaper.
            paint.set_color(Color::from_rgba8(28, 28, 34, if flat { 245 } else { 96 }));
            pixmap.fill_path(
                &outline,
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
            pixmap.stroke_path(&outline, &paint, &stroke, Transform::identity(), None);

            // Placeholder tiles where the icons will go.
            let tiles = [
                (66, 133, 244),
                (219, 68, 55),
                (244, 180, 0),
                (15, 157, 88),
                (171, 71, 188),
                (0, 172, 193),
            ];
            let tile = 52.0 * s;
            let gap = 16.0 * s;
            let total = tiles.len() as f32 * tile + (tiles.len() - 1) as f32 * gap;
            let mut x = (pw as f32 - total) / 2.0;
            let y = (ph as f32 - tile) / 2.0;
            for (r, g, b) in tiles {
                let path = rounded_rect(x, y, tile, tile, 12.0 * s).context("tile path")?;
                paint.set_color(Color::from_rgba8(r, g, b, 255));
                pixmap.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                x += tile + gap;
            }

            let stride = pw as i32 * 4;
            let (buffer, canvas) =
                self.pool
                    .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)?;
            // tiny-skia gives premultiplied RGBA; ARGB8888 is premultiplied
            // BGRA in memory on little-endian machines.
            let (dst, _) = canvas.as_chunks_mut::<4>();
            let (src, _) = pixmap.data().as_chunks::<4>();
            for (dst, [r, g, b, a]) in dst.iter_mut().zip(src) {
                *dst = [*b, *g, *r, *a];
            }

            let rects = self.apply_blur_region()?;
            let surface = self.layer.wl_surface();
            surface.set_buffer_scale(self.scale.max(1));
            surface.damage_buffer(0, 0, pw as i32, ph as i32);
            buffer.attach_to(surface)?;
            self.layer.commit();
            println!(
                "drawn {}x{} logical at scale {} with {} ({} region rects)",
                self.width,
                self.height,
                self.scale,
                self.blur.label(),
                rects
            );
            Ok(())
        }

        fn redraw(&mut self) {
            if let Err(error) = self.draw() {
                eprintln!("draw failed: {error:#}");
                self.exit = true;
            }
        }
    }

    fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
        let r = r.min(w / 2.0).min(h / 2.0);
        // Cubic Bézier control distance that approximates a quarter circle.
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

    impl CompositorHandler for Glass {
        fn scale_factor_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            new_factor: i32,
        ) {
            if new_factor != self.scale {
                self.scale = new_factor;
                if self.configured {
                    self.redraw();
                }
            }
        }

        fn transform_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: wl_output::Transform,
        ) {
        }

        fn frame(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: u32,
        ) {
        }

        fn surface_enter(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }

        fn surface_leave(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }
    }

    impl OutputHandler for Glass {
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

    impl LayerShellHandler for Glass {
        fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
            self.exit = true;
        }

        fn configure(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &LayerSurface,
            configure: LayerSurfaceConfigure,
            _: u32,
        ) {
            if configure.new_size.0 > 0 {
                self.width = configure.new_size.0;
            }
            if configure.new_size.1 > 0 {
                self.height = configure.new_size.1;
            }
            self.configured = true;
            self.redraw();
        }
    }

    impl ShmHandler for Glass {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for Glass {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry_state
        }
        registry_handlers![OutputState];
    }

    /// User data for the blur protocol objects.
    struct BlurData;

    impl Dispatch2<ExtBackgroundEffectManagerV1, Glass> for BlurData {
        fn event(
            &self,
            glass: &mut Glass,
            _: &ExtBackgroundEffectManagerV1,
            event: ext_background_effect_manager_v1::Event,
            _: &Connection,
            _: &QueueHandle<Glass>,
        ) {
            if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
                glass.ext_blur_capable = matches!(
                    flags,
                    WEnum::Value(caps)
                        if caps.contains(ext_background_effect_manager_v1::Capability::Blur)
                );
            }
        }
    }

    // These interfaces have no events.
    macro_rules! no_events {
        ($($interface:ty),+) => {$(
            impl Dispatch2<$interface, Glass> for BlurData {
                fn event(
                    &self,
                    _: &mut Glass,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &Connection,
                    _: &QueueHandle<Glass>,
                ) {
                }
            }
        )+};
    }
    no_events!(
        ExtBackgroundEffectSurfaceV1,
        OrgKdeKwinBlurManager,
        OrgKdeKwinBlur
    );

    delegate_registry!(Glass);
    delegate_dispatch2!(Glass);

    #[cfg(test)]
    mod tests {
        use super::rounded_region;

        fn covers(rects: &[[i32; 4]], x: i32, y: i32) -> bool {
            rects
                .iter()
                .any(|[rx, ry, rw, rh]| x >= *rx && x < rx + rw && y >= *ry && y < ry + rh)
        }

        #[test]
        fn rounded_region_cuts_the_corners_and_keeps_the_middle() {
            let rects = rounded_region(560, 76, 20);
            assert_eq!(rects.len(), 41);
            assert!(!covers(&rects, 0, 0));
            assert!(!covers(&rects, 559, 75));
            assert!(covers(&rects, 280, 0));
            assert!(covers(&rects, 0, 38));
            assert!(covers(&rects, 20, 20));
        }

        #[test]
        fn rounded_region_is_symmetric() {
            let rects = rounded_region(200, 60, 12);
            for y in 0..60 {
                for x in 0..200 {
                    assert_eq!(covers(&rects, x, y), covers(&rects, 199 - x, 59 - y));
                }
            }
        }

        #[test]
        fn zero_radius_is_one_rectangle() {
            assert_eq!(rounded_region(100, 40, 0), vec![[0, 0, 100, 40]]);
        }
    }
}
