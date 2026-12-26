//! Windows for the tests in `scripts/linux`, all of one process. Reads
//! commands from stdin, one per line, and prints `done` after each, once it is
//! on its way to the compositor:
//!
//! - `open APP_ID [NAME]`, where the other commands call the window by its
//!   name, which is also its title; without one it is the app ID;
//! - `dialog APP_ID NAME PARENT`: a window that belongs to another one;
//! - `rename APP_ID NEW`; `title APP_ID [TEXT...]`; `close APP_ID`;
//! - `long APP_ID BYTES`: a title of three-byte characters;
//! - `storm APP_ID HZ SECONDS`: another title this often;
//! - `cycle APP_ID TIMES`: opens a window and closes it 10 ms after it
//!   is there, again and again; prints `cycled` at the end.
//!
//! Prints `asked APP_ID` when the compositor asks a window to close, which
//! then closes.
//!
//! With the arguments `APP_ID NAME` it is an app that somebody starts: it opens
//! that window, to the front if `XDG_ACTIVATION_TOKEN` allows it, reads no
//! commands, and ends with the window.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        env,
        error::Error,
        io::stdin,
        thread,
        time::{Duration, Instant},
    };

    use calloop::{
        EventLoop, LoopHandle,
        channel::{self, Event},
        timer::{TimeoutAction, Timer},
    };
    use calloop_wayland_source::WaylandSource;
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState},
        delegate_dispatch2, delegate_registry,
        dispatch2::Dispatch2,
        output::{OutputHandler, OutputState},
        reexports::protocols::xdg::activation::v1::client::xdg_activation_v1::{
            self, XdgActivationV1,
        },
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
        shell::{
            WaylandSurface,
            xdg::{
                XdgShell,
                window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            },
        },
        shm::{
            Shm, ShmHandler,
            slot::{Buffer, SlotPool},
        },
    };
    use wayland_client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{
            wl_output::{Transform, WlOutput},
            wl_shm::Format,
            wl_surface::WlSurface,
        },
    };

    const SIDE: i32 = 64;

    struct Client {
        registry: RegistryState,
        outputs: OutputState,
        compositor: CompositorState,
        shell: XdgShell,
        shm: Shm,
        buffer: Buffer,
        connection: Connection,
        qh: QueueHandle<Self>,
        /// By name.
        windows: Vec<(String, Window)>,
        /// What to open again, and how often.
        cycle: Option<(String, u32)>,
        handle: LoopHandle<'static, Self>,
        /// For the first window.
        activation: Option<(XdgActivationV1, String)>,
        /// Without commands.
        alone: bool,
        ends: bool,
    }

    struct NoEvents;

    impl Dispatch2<XdgActivationV1, Client> for NoEvents {
        fn event(
            &self,
            _: &mut Client,
            _: &XdgActivationV1,
            _: xdg_activation_v1::Event,
            _: &Connection,
            _: &QueueHandle<Client>,
        ) {
        }
    }

    impl Client {
        fn open(&mut self, app_id: &str, name: &str, parent: Option<usize>) {
            let surface = self.compositor.create_surface(&self.qh);
            let decorations = WindowDecorations::None;
            let window = self.shell.create_window(surface, decorations, &self.qh);
            window.set_app_id(app_id);
            window.set_title(name);
            if let Some(parent) = parent {
                window.set_parent(Some(&self.windows[parent].1));
            }
            window.commit();
            self.windows.push((name.to_owned(), window));
        }

        fn close(&mut self, app_id: &str) {
            if let Some(index) = self.windows.iter().position(|(id, _)| id == app_id) {
                self.windows.remove(index);
            }
        }

        fn run(&mut self, command: &str) -> Result<(), Box<dyn Error>> {
            let words: Vec<&str> = command.split_whitespace().collect();
            let window = |app_id: &str| {
                let mut windows = self.windows.iter();
                let found = windows.find(|(id, _)| id == app_id);
                found.map(|(_, window)| window).ok_or("no such window")
            };
            match words.as_slice() {
                ["open", app_id] => self.open(app_id, app_id, None),
                ["open", app_id, name] => self.open(app_id, name, None),
                ["dialog", app_id, name, parent] => {
                    let parent = self.windows.iter().position(|(id, _)| id == parent);
                    self.open(app_id, name, Some(parent.ok_or("no such window")?));
                }
                ["close", app_id] => self.close(app_id),
                ["title", app_id, title @ ..] => window(app_id)?.set_title(title.join(" ")),
                ["long", app_id, bytes] => {
                    window(app_id)?.set_title("\u{20ac}".repeat(bytes.parse::<usize>()? / 3));
                }
                ["rename", app_id, new] => {
                    window(app_id)?.set_app_id(*new);
                    for (id, _) in &mut self.windows {
                        if id == app_id {
                            (*new).clone_into(id);
                        }
                    }
                }
                ["storm", app_id, rate, seconds] => {
                    let pause = Duration::from_secs(1) / rate.parse::<u32>()?;
                    let end = Instant::now() + Duration::from_secs(seconds.parse()?);
                    let mut count = 0;
                    while Instant::now() < end {
                        count += 1;
                        window(app_id)?.set_title(format!("title {count}"));
                        self.connection.flush()?;
                        thread::sleep(pause);
                    }
                }
                ["cycle", app_id, times] => {
                    self.cycle = Some(((*app_id).to_owned(), times.parse()?));
                    self.open(app_id, app_id, None);
                }
                _ => return Err(format!("unknown command {command}").into()),
            }
            self.connection.flush()?;
            Ok(())
        }
    }

    pub fn main() -> Result<(), Box<dyn Error>> {
        let mut event_loop = EventLoop::<Client>::try_new()?;
        let connection = Connection::connect_to_env()?;
        let (globals, queue) = registry_queue_init::<Client>(&connection)?;
        let qh = queue.handle();
        let shm = Shm::bind(&globals, &qh)?;
        let mut pool = SlotPool::new((SIDE * SIDE * 4) as usize, &shm)?;
        let (buffer, pixels) = pool.create_buffer(SIDE, SIDE, SIDE * 4, Format::Argb8888)?;
        pixels.fill(0xFF);
        let arguments: Vec<String> = env::args().skip(1).collect();
        let activation = match env::var("XDG_ACTIVATION_TOKEN") {
            Ok(token) if !arguments.is_empty() => {
                Some((globals.bind(&qh, 1..=1, NoEvents)?, token))
            }
            _ => None,
        };
        let mut client = Client {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            compositor: CompositorState::bind(&globals, &qh)?,
            shell: XdgShell::bind(&globals, &qh)?,
            shm,
            buffer,
            connection: connection.clone(),
            qh,
            windows: Vec::new(),
            cycle: None,
            handle: event_loop.handle(),
            activation,
            alone: !arguments.is_empty(),
            ends: false,
        };
        WaylandSource::new(connection, queue).insert(event_loop.handle())?;
        if let [app_id, name] = arguments.as_slice() {
            client.open(app_id, name, None);
            while !client.ends {
                event_loop.dispatch(None, &mut client)?;
            }
            return Ok(());
        }
        let (sender, commands) = channel::channel();
        thread::spawn(move || {
            for command in stdin().lines().map_while(Result::ok) {
                if sender.send(command).is_err() {
                    break;
                }
            }
        });
        event_loop
            .handle()
            .insert_source(commands, |event, (), client| match event {
                Event::Msg(command) => match client.run(&command) {
                    Ok(()) => println!("done"),
                    Err(error) => println!("{error}"),
                },
                Event::Closed => client.ends = true,
            })
            .map_err(|error| error.error)?;
        while !client.ends {
            event_loop.dispatch(None, &mut client)?;
        }
        Ok(())
    }

    impl WindowHandler for Client {
        fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
            if let Some(index) = self.windows.iter().position(|(_, other)| other == window) {
                println!("asked {}", self.windows.remove(index).0);
                self.ends |= self.alone;
            }
        }

        fn configure(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            window: &Window,
            _: WindowConfigure,
            _: u32,
        ) {
            // The same buffer for every window: nobody draws in it.
            let surface = window.wl_surface();
            surface.attach(Some(self.buffer.wl_buffer()), 0, 0);
            surface.damage_buffer(0, 0, SIDE, SIDE);
            surface.commit();
            if let Some((activation, token)) = self.activation.take() {
                activation.activate(token, surface);
            }
            let mut windows = self.windows.iter();
            let found = windows.find(|(_, other)| other == window);
            let cycle = self
                .cycle
                .take_if(|(app_id, _)| found.is_some_and(|(id, _)| id == app_id));
            let Some((app_id, times)) = cycle else {
                return;
            };
            let timer = Timer::from_duration(Duration::from_millis(10));
            let added = self.handle.insert_source(timer, move |_, (), client| {
                client.close(&app_id);
                if times > 1 {
                    client.open(&app_id, &app_id, None);
                    client.cycle = Some((app_id.clone(), times - 1));
                } else {
                    println!("cycled");
                }
                TimeoutAction::Drop
            });
            if let Err(error) = added {
                println!("no timer: {error}");
            }
        }
    }

    impl CompositorHandler for Client {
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
            _: Transform,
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

    impl OutputHandler for Client {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.outputs
        }
        fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
        fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    }

    impl ShmHandler for Client {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for Client {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry
        }
        registry_handlers![OutputState];
    }

    delegate_registry!(Client);
    delegate_dispatch2!(Client);
}
