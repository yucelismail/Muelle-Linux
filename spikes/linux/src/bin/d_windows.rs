//! Phase 0 spike (d): the window list of wlroots-style compositors through
//! `zwlr_foreign_toplevel_manager_v1` (plan-linux.md §11). Result paragraph:
//! plan-linux.md §20.
//!
//! Usage: `d-windows [--sandboxed] [--activate APP_ID] [--minimize APP_ID]
//! [--unminimize APP_ID] [--close APP_ID] [--seconds N]`
//!
//! The program prints the window-list globals the compositor offers, lists
//! every window with its app id, title, state and outputs, then runs the
//! actions in the order given. After each action it waits up to 500 ms for
//! the requested state to come back and prints `result=` with the delay or
//! `no_change`. It then prints window events until `--seconds` have passed
//! (default 0). Lines are `key=value` so a script can grep them.
//!
//! Without the global the program prints `granted=false` and exits with 2.
//!
//! `--sandboxed` connects the way Flatpak does: it opens a second socket
//! with `wp_security_context_v1`, starts itself again on that socket with
//! the remaining arguments and exits with the child's status. Compositors
//! may hide privileged globals from such clients.
//!
//! `--minimize` first sends `set_rectangle` on a surface of our own (a
//! 48×48 rectangle at 10,10), the way the dock gives the compositor the icon
//! to animate the window into.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    imp::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("d-windows runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{
        collections::BTreeMap,
        env,
        os::{
            fd::AsFd,
            unix::net::{UnixListener, UnixStream},
        },
        process::Command,
        time::{Duration, Instant},
    };

    use anyhow::{Context, Result, bail};
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
        globals::{GlobalList, GlobalListContents, registry_queue_init},
        protocol::{
            wl_compositor::WlCompositor, wl_output::WlOutput, wl_registry, wl_seat::WlSeat,
            wl_surface::WlSurface,
        },
    };
    use wayland_protocols::{
        ext::foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        wp::security_context::v1::client::{
            wp_security_context_manager_v1::WpSecurityContextManagerV1,
            wp_security_context_v1::WpSecurityContextV1,
        },
    };
    use wayland_protocols_wlr::foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    };

    const WLR_INTERFACE: &str = "zwlr_foreign_toplevel_manager_v1";

    // `zwlr_foreign_toplevel_handle_v1.state` values, as bits.
    const MAXIMIZED: u32 = 1 << 0;
    const MINIMIZED: u32 = 1 << 1;
    const ACTIVATED: u32 = 1 << 2;
    const FULLSCREEN: u32 = 1 << 3;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Kind {
        Activate,
        Minimize,
        Unminimize,
        Close,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) struct Args {
        pub actions: Vec<(Kind, String)>,
        pub seconds: u64,
        pub sandboxed: bool,
    }

    pub(crate) fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
        let mut args = Args {
            actions: Vec::new(),
            seconds: 0,
            sandboxed: false,
        };
        while let Some(flag) = it.next() {
            let mut value = || it.next().with_context(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--activate" => args.actions.push((Kind::Activate, value()?)),
                "--minimize" => args.actions.push((Kind::Minimize, value()?)),
                "--unminimize" => args.actions.push((Kind::Unminimize, value()?)),
                "--close" => args.actions.push((Kind::Close, value()?)),
                "--seconds" => args.seconds = value()?.parse().context("--seconds")?,
                "--sandboxed" => args.sandboxed = true,
                other => bail!("unknown argument {other}"),
            }
        }
        Ok(args)
    }

    /// The `state` event carries native-endian u32 enum values; keep them as
    /// bits and ignore values we do not know.
    pub(crate) fn state_bits(raw: &[u8]) -> u32 {
        raw.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .filter(|v| *v < 32)
            .fold(0, |bits, v| bits | 1 << v)
    }

    pub(crate) fn state_names(bits: u32) -> String {
        const NAMES: [(u32, &str); 4] = [
            (ACTIVATED, "active"),
            (MINIMIZED, "minimized"),
            (MAXIMIZED, "maximized"),
            (FULLSCREEN, "fullscreen"),
        ];
        let names: Vec<&str> = NAMES
            .iter()
            .filter(|(bit, _)| bits & bit != 0)
            .map(|(_, n)| *n)
            .collect();
        if names.is_empty() {
            "-".into()
        } else {
            names.join(",")
        }
    }

    struct Window {
        proxy: ZwlrForeignToplevelHandleV1,
        app_id: String,
        title: String,
        state: u32,
        outputs: usize,
        ready: bool,
        gone: bool,
    }

    #[derive(Default)]
    struct ExtWindow {
        app_id: String,
        identifier: String,
    }

    struct State {
        start: Instant,
        /// Keyed by the order of announcement.
        windows: Vec<Window>,
        ext: BTreeMap<u32, ExtWindow>,
        /// After the first listing, print every change as it arrives.
        live: bool,
    }

    impl State {
        fn index(&self, proxy: &ZwlrForeignToplevelHandleV1) -> Option<usize> {
            self.windows.iter().position(|w| &w.proxy == proxy)
        }

        fn find(&self, app_id: &str) -> Result<usize> {
            self.windows
                .iter()
                .position(|w| !w.gone && w.app_id == app_id)
                .with_context(|| format!("no window with app_id {app_id}"))
        }
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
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

    delegate_noop!(State: ignore WlCompositor);
    delegate_noop!(State: ignore WlSurface);
    delegate_noop!(State: ignore WlSeat);
    delegate_noop!(State: ignore WlOutput);
    delegate_noop!(State: ignore WpSecurityContextManagerV1);
    delegate_noop!(State: ignore WpSecurityContextV1);

    impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ZwlrForeignToplevelManagerV1,
            event: zwlr_foreign_toplevel_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_foreign_toplevel_manager_v1::Event as E;
            match event {
                E::Toplevel { toplevel } => state.windows.push(Window {
                    proxy: toplevel,
                    app_id: String::new(),
                    title: String::new(),
                    state: 0,
                    outputs: 0,
                    ready: false,
                    gone: false,
                }),
                E::Finished => println!("event manager_finished"),
                _ => {}
            }
        }

        event_created_child!(State, ZwlrForeignToplevelManagerV1, [
            zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
        fn event(
            state: &mut Self,
            proxy: &ZwlrForeignToplevelHandleV1,
            event: zwlr_foreign_toplevel_handle_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_foreign_toplevel_handle_v1::Event as E;
            let Some(i) = state.index(proxy) else {
                return;
            };
            let w = &mut state.windows[i];
            let line = match event {
                E::AppId { app_id } => {
                    w.app_id = app_id;
                    Some("app_id_changed".into())
                }
                E::Title { title } => {
                    w.title = title;
                    Some(format!("title={:?}", w.title))
                }
                E::State { state } => {
                    w.state = state_bits(&state);
                    Some(format!("state={}", state_names(w.state)))
                }
                E::OutputEnter { .. } => {
                    w.outputs += 1;
                    Some("output_enter".into())
                }
                E::OutputLeave { .. } => {
                    w.outputs = w.outputs.saturating_sub(1);
                    Some("output_leave".into())
                }
                E::Parent { parent } => Some(format!("has_parent={}", parent.is_some())),
                E::Done => {
                    let first = !w.ready;
                    w.ready = true;
                    first.then(|| "mapped".into())
                }
                E::Closed => {
                    w.gone = true;
                    w.proxy.destroy();
                    Some("closed".into())
                }
                _ => None,
            };
            if let (true, Some(line)) = (state.live, line) {
                println!(
                    "event t_ms={} app_id={} {line}",
                    state.start.elapsed().as_millis(),
                    state.windows[i].app_id
                );
            }
        }
    }

    impl Dispatch<ExtForeignToplevelListV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ExtForeignToplevelListV1,
            event: ext_foreign_toplevel_list_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
                state
                    .ext
                    .insert(toplevel.id().protocol_id(), ExtWindow::default());
            }
        }

        event_created_child!(State, ExtForeignToplevelListV1, [
            ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
        fn event(
            state: &mut Self,
            proxy: &ExtForeignToplevelHandleV1,
            event: ext_foreign_toplevel_handle_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use ext_foreign_toplevel_handle_v1::Event as E;
            let Some(w) = state.ext.get_mut(&proxy.id().protocol_id()) else {
                return;
            };
            match event {
                E::AppId { app_id } => w.app_id = app_id,
                E::Identifier { identifier } => w.identifier = identifier,
                _ => {}
            }
        }
    }

    /// Opens a security-context socket and runs this program again on it.
    fn run_sandboxed(
        globals: &GlobalList,
        queue: &mut EventQueue<State>,
        state: &mut State,
    ) -> Result<()> {
        let qh = queue.handle();
        let Ok(manager) = globals.bind::<WpSecurityContextManagerV1, _, _>(&qh, 1..=1, ()) else {
            println!("sandbox=unsupported");
            std::process::exit(3);
        };
        let dir = env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
        let path =
            std::path::Path::new(&dir).join(format!("d-windows-sandbox-{}", std::process::id()));
        let listener = UnixListener::bind(&path).context("sandbox socket")?;
        // The compositor stops accepting clients when our end closes.
        let (_keep_open, close_fd) = UnixStream::pair()?;
        let context = manager.create_listener(listener.as_fd(), close_fd.as_fd(), &qh, ());
        context.set_sandbox_engine("org.flatpak".into());
        context.set_app_id("dev.muelle.spike".into());
        context.set_instance_id("1".into());
        context.commit();
        queue.roundtrip(state)?;
        println!("sandbox=connected");
        let status = Command::new(env::current_exe()?)
            .args(env::args().skip(1).filter(|a| a != "--sandboxed"))
            .env("WAYLAND_DISPLAY", &path)
            .status();
        let _ = std::fs::remove_file(&path);
        std::process::exit(status?.code().unwrap_or(1));
    }

    pub fn run() -> Result<()> {
        let args = parse_args(env::args().skip(1))?;
        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let mut state = State {
            start: Instant::now(),
            windows: Vec::new(),
            ext: BTreeMap::new(),
            live: false,
        };
        if args.sandboxed {
            return run_sandboxed(&globals, &mut queue, &mut state);
        }

        globals.contents().with_list(|list| {
            println!("globals_total={}", list.len());
            for g in list {
                if ["toplevel", "window_management", "layer_shell"]
                    .iter()
                    .any(|part| g.interface.contains(part))
                {
                    println!("global {} v{}", g.interface, g.version);
                }
            }
        });

        if let Ok(_list) = globals.bind::<ExtForeignToplevelListV1, _, _>(&qh, 1..=1, ()) {
            queue.roundtrip(&mut state)?;
            queue.roundtrip(&mut state)?;
            println!("ext_windows={}", state.ext.len());
            for w in state.ext.values() {
                println!("ext_window app_id={} identifier={}", w.app_id, w.identifier);
            }
        }

        // Bound before the window list so that output_enter can name them.
        let _outputs: Vec<WlOutput> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| globals.registry().bind(g.name, 1, &qh, ()))
                .collect()
        });

        let t0 = Instant::now();
        let Ok(manager) = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ()) else {
            println!("granted=false");
            std::process::exit(2);
        };
        println!("granted=true bound={WLR_INTERFACE} v{}", manager.version());
        loop {
            queue.roundtrip(&mut state)?;
            if state.windows.iter().all(|w| w.ready) {
                break;
            }
            if t0.elapsed() > Duration::from_secs(2) {
                bail!("initial window state did not arrive within 2 s");
            }
        }
        println!(
            "list_us={} windows={}",
            t0.elapsed().as_micros(),
            state.windows.len()
        );
        for w in &state.windows {
            println!(
                "window app_id={} state={} outputs={} title={:?}",
                w.app_id,
                state_names(w.state),
                w.outputs,
                w.title
            );
        }
        state.live = true;

        let seat: WlSeat = globals.bind(&qh, 1..=1, ()).context("no wl_seat")?;
        let compositor: WlCompositor = globals.bind(&qh, 1..=4, ())?;
        let panel = compositor.create_surface(&qh, ());

        for (kind, app_id) in &args.actions {
            let i = state.find(app_id)?;
            let proxy = state.windows[i].proxy.clone();
            let sent = Instant::now();
            println!(
                "action={kind:?} app_id={app_id} t_ms={}",
                state.start.elapsed().as_millis()
            );
            match kind {
                Kind::Activate => proxy.activate(&seat),
                Kind::Minimize => {
                    proxy.set_rectangle(&panel, 10, 10, 48, 48);
                    proxy.set_minimized();
                }
                Kind::Unminimize => proxy.unset_minimized(),
                Kind::Close => proxy.close(),
            }
            let reached = |w: &Window| match kind {
                Kind::Activate => w.state & ACTIVATED != 0,
                Kind::Minimize => w.state & MINIMIZED != 0,
                Kind::Unminimize => w.state & MINIMIZED == 0,
                Kind::Close => w.gone,
            };
            // An action whose target state already holds proves nothing.
            let already = reached(&state.windows[i]);
            let mut answer = None;
            while sent.elapsed() < Duration::from_millis(500) {
                queue.roundtrip(&mut state)?;
                if answer.is_none() && reached(&state.windows[i]) {
                    answer = Some(sent.elapsed());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            match answer {
                _ if already => println!("result={kind:?} already"),
                Some(t) => println!("result={kind:?} after_us={}", t.as_micros()),
                None => println!("result={kind:?} no_change"),
            }
        }

        let until = Instant::now() + Duration::from_secs(args.seconds);
        while Instant::now() < until {
            queue.roundtrip(&mut state)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        let open = state.windows.iter().filter(|w| !w.gone).count();
        println!("done windows_open={open}");
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn args(list: &[&str]) -> Result<Args> {
            parse_args(list.iter().map(|s| s.to_string()))
        }

        #[test]
        fn parses_actions_in_order() -> Result<()> {
            let a = args(&["--minimize", "foo", "--close", "bar", "--seconds", "3"])?;
            assert_eq!(
                a.actions,
                vec![(Kind::Minimize, "foo".into()), (Kind::Close, "bar".into())]
            );
            assert_eq!((a.seconds, a.sandboxed), (3, false));
            Ok(())
        }

        #[test]
        fn rejects_unknown_and_missing_values() {
            assert!(args(&["--bogus"]).is_err());
            assert!(args(&["--close"]).is_err());
        }

        #[test]
        fn decodes_state_array() {
            let raw: Vec<u8> = [2u32, 1, 900]
                .iter()
                .flat_map(|v| v.to_ne_bytes())
                .collect();
            assert_eq!(state_names(state_bits(&raw)), "active,minimized");
            assert_eq!(state_names(state_bits(&[])), "-");
        }
    }
}
