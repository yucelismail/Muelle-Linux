//! Phase 0 spike (c): the KDE window list through
//! `org_kde_plasma_window_management` (plan-linux.md §11). Result paragraph:
//! plan-linux.md §20.
//!
//! Usage: `c-windows [--activate APP_ID] [--minimize APP_ID]
//! [--unminimize APP_ID] [--seconds N]`
//!
//! The program lists every window with its app id, title, pid, state and
//! geometry, then runs the actions in the order given and prints each
//! window event it receives until `--seconds` have passed (default 0: exit
//! after the actions). Lines are `key=value` so a script can grep them.
//!
//! KWin hides the global from clients that are not allowed to use it: the
//! client's executable must be the `Exec` of an installed desktop file that
//! lists the interface in `X-KDE-Wayland-Interfaces`. Without the global the
//! program prints `granted=false` and exits with 2.
//!
//! `--minimize` first sends `set_minimized_geometry` on a surface of our
//! own (a 48×48 rectangle at 10,10), the way the dock gives KWin the icon
//! to animate the window into.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    imp::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("c-windows runs on Linux only.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{
        collections::BTreeMap,
        env,
        time::{Duration, Instant},
    };

    use anyhow::{Context, Result, bail};
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface},
    };
    use wayland_protocols_plasma::plasma_window_management::client::{
        org_kde_plasma_window::{self, OrgKdePlasmaWindow},
        org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement},
    };

    const ACTIVE: u32 = 0x1;
    const MINIMIZED: u32 = 0x2;
    const WM_INTERFACE: &str = "org_kde_plasma_window_management";

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Action {
        Activate(String),
        Minimize(String),
        Unminimize(String),
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) struct Args {
        pub actions: Vec<Action>,
        pub seconds: u64,
    }

    pub(crate) fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
        let mut args = Args {
            actions: Vec::new(),
            seconds: 0,
        };
        while let Some(flag) = it.next() {
            let mut value = || it.next().with_context(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "--activate" => args.actions.push(Action::Activate(value()?)),
                "--minimize" => args.actions.push(Action::Minimize(value()?)),
                "--unminimize" => args.actions.push(Action::Unminimize(value()?)),
                "--seconds" => args.seconds = value()?.parse().context("--seconds")?,
                other => bail!("unknown argument {other}"),
            }
        }
        Ok(args)
    }

    /// Names of the state bits the dock cares about, for the log.
    pub(crate) fn state_names(flags: u32) -> String {
        const NAMES: [(u32, &str); 6] = [
            (0x1, "active"),
            (0x2, "minimized"),
            (0x4, "maximized"),
            (0x8, "fullscreen"),
            (0x80, "attention"),
            (0x1000, "skiptaskbar"),
        ];
        let names: Vec<&str> = NAMES
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .map(|(_, n)| *n)
            .collect();
        if names.is_empty() {
            "-".into()
        } else {
            names.join(",")
        }
    }

    #[derive(Default)]
    struct Window {
        proxy: Option<OrgKdePlasmaWindow>,
        app_id: String,
        title: String,
        pid: u32,
        state: u32,
        geometry: (i32, i32, u32, u32),
        ready: bool,
        gone: bool,
    }

    struct State {
        start: Instant,
        windows: BTreeMap<String, Window>,
        /// After the first listing, print every change as it arrives.
        live: bool,
    }

    impl State {
        fn log(&self, uuid: &str, what: &str) {
            if self.live {
                let w = &self.windows[uuid];
                println!(
                    "event t_ms={} app_id={} {what}",
                    self.start.elapsed().as_millis(),
                    w.app_id
                );
            }
        }

        fn find(&self, app_id: &str) -> Result<&Window> {
            self.windows
                .values()
                .find(|w| !w.gone && w.app_id == app_id)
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

    impl Dispatch<WlCompositor, ()> for State {
        fn event(
            _: &mut Self,
            _: &WlCompositor,
            _: <WlCompositor as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSurface, ()> for State {
        fn event(
            _: &mut Self,
            _: &WlSurface,
            _: <WlSurface as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<OrgKdePlasmaWindowManagement, ()> for State {
        fn event(
            state: &mut Self,
            wm: &OrgKdePlasmaWindowManagement,
            event: org_kde_plasma_window_management::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let org_kde_plasma_window_management::Event::WindowWithUuid { uuid, .. } = event {
                let proxy = wm.get_window_by_uuid(uuid.clone(), qh, uuid.clone());
                state.windows.insert(
                    uuid,
                    Window {
                        proxy: Some(proxy),
                        ..Default::default()
                    },
                );
            }
        }
    }

    impl Dispatch<OrgKdePlasmaWindow, String> for State {
        fn event(
            state: &mut Self,
            _: &OrgKdePlasmaWindow,
            event: org_kde_plasma_window::Event,
            uuid: &String,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use org_kde_plasma_window::Event as E;
            let Some(w) = state.windows.get_mut(uuid) else {
                return;
            };
            let line = match event {
                E::AppIdChanged { app_id } => {
                    w.app_id = app_id;
                    Some("app_id_changed".into())
                }
                E::TitleChanged { title } => {
                    w.title = title;
                    Some(format!("title={:?}", w.title))
                }
                E::PidChanged { pid } => {
                    w.pid = pid;
                    Some(format!("pid={pid}"))
                }
                E::StateChanged { flags } => {
                    w.state = flags;
                    Some(format!("state={}", state_names(flags)))
                }
                E::Geometry {
                    x,
                    y,
                    width,
                    height,
                } => {
                    w.geometry = (x, y, width, height);
                    Some(format!("geometry={x},{y},{width}x{height}"))
                }
                E::InitialState => {
                    w.ready = true;
                    Some("mapped".into())
                }
                E::Unmapped => {
                    w.gone = true;
                    Some("unmapped".into())
                }
                _ => None,
            };
            if let Some(line) = line {
                state.log(uuid, &line);
            }
        }
    }

    pub fn run() -> Result<()> {
        let args = parse_args(env::args().skip(1))?;
        let exe = std::fs::read_link("/proc/self/exe").unwrap_or_default();
        println!("exe={}", exe.display());

        let conn = Connection::connect_to_env().context("no Wayland display")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let mut state = State {
            start: Instant::now(),
            windows: BTreeMap::new(),
            live: false,
        };

        let advertised = globals.contents().with_list(|list| {
            list.iter()
                .find(|g| g.interface == WM_INTERFACE)
                .map(|g| g.version)
        });
        let Some(version) = advertised else {
            println!("granted=false");
            std::process::exit(2);
        };
        // v16 is enough: v17 only adds the stacking-order object.
        let wm: OrgKdePlasmaWindowManagement = globals.bind(&qh, 13..=16, ())?;
        println!(
            "granted=true advertised_version={version} bound_version={}",
            wm.version()
        );

        // Window announcements arrive on the first roundtrip, their initial
        // state on the next ones.
        let t0 = Instant::now();
        loop {
            queue.roundtrip(&mut state)?;
            if state.windows.values().all(|w| w.ready) {
                break;
            }
            if t0.elapsed() > Duration::from_secs(2) {
                bail!("initial window state did not arrive within 2 s");
            }
        }
        println!(
            "list_ms={} windows={}",
            t0.elapsed().as_millis(),
            state.windows.len()
        );
        for w in state.windows.values() {
            let (x, y, wd, ht) = w.geometry;
            println!(
                "window app_id={} pid={} state={} geometry={x},{y},{wd}x{ht} title={:?}",
                w.app_id,
                w.pid,
                state_names(w.state),
                w.title
            );
        }
        state.live = true;

        let compositor: WlCompositor = globals.bind(&qh, 1..=4, ())?;
        let panel = compositor.create_surface(&qh, ());

        for action in &args.actions {
            let (app_id, label) = match action {
                Action::Activate(a) => (a, "activate"),
                Action::Minimize(a) => (a, "minimize"),
                Action::Unminimize(a) => (a, "unminimize"),
            };
            let w = state.find(app_id)?;
            let proxy = w.proxy.clone().context("window without proxy")?;
            println!(
                "action={label} app_id={app_id} t_ms={}",
                state.start.elapsed().as_millis()
            );
            match action {
                Action::Activate(_) => proxy.set_state(ACTIVE, ACTIVE),
                Action::Minimize(_) => {
                    proxy.set_minimized_geometry(&panel, 10, 10, 48, 48);
                    proxy.set_state(MINIMIZED, MINIMIZED);
                }
                Action::Unminimize(_) => proxy.set_state(MINIMIZED, 0),
            }
            // Let the compositor answer before the next action.
            let until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < until {
                queue.roundtrip(&mut state)?;
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        let until = Instant::now() + Duration::from_secs(args.seconds);
        while Instant::now() < until {
            queue.roundtrip(&mut state)?;
            std::thread::sleep(Duration::from_millis(50));
        }
        let open = state.windows.values().filter(|w| !w.gone).count();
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
            let a = args(&["--minimize", "foo", "--activate", "bar", "--seconds", "3"])?;
            assert_eq!(
                a.actions,
                vec![
                    Action::Minimize("foo".into()),
                    Action::Activate("bar".into())
                ]
            );
            assert_eq!(a.seconds, 3);
            Ok(())
        }

        #[test]
        fn rejects_unknown_and_missing_values() {
            assert!(args(&["--bogus"]).is_err());
            assert!(args(&["--activate"]).is_err());
        }

        #[test]
        fn names_state_bits() {
            assert_eq!(state_names(0), "-");
            assert_eq!(state_names(0x1 | 0x2 | 0x200), "active,minimized");
        }
    }
}
