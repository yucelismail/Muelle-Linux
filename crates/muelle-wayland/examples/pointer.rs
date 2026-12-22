//! A pointer for the tests in `scripts/linux`, through
//! `zwlr_virtual_pointer_v1`: they run compositors without any input device.
//!
//! Reads commands from stdin, one per line, and prints `done` after each,
//! once the compositor has read it:
//!
//! - `size W H`: what the coordinates below are parts of, first of all;
//! - `move X Y`;
//! - `sweep X Y X2 Y2 SECONDS`: there and back again in a second each time, a
//!   motion every 2 ms, as from a fast mouse;
//! - `bounce X Y X2 Y2 TIMES MS`: between two places, this long at each;
//! - `gone`: takes the device away; the next motion brings a new one.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        error::Error,
        io::{BufRead, stdin},
        thread::sleep,
        time::{Duration, Instant},
    };

    use wayland_client::{
        Connection, Dispatch, EventQueue, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::wl_registry::{self, WlRegistry},
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::{self, ZwlrVirtualPointerManagerV1},
        zwlr_virtual_pointer_v1::{self, ZwlrVirtualPointerV1},
    };

    struct State;

    struct Pointer {
        queue: EventQueue<State>,
        manager: ZwlrVirtualPointerManagerV1,
        device: Option<ZwlrVirtualPointerV1>,
        size: (u32, u32),
        started: Instant,
    }

    impl Pointer {
        fn place(&mut self, x: f64, y: f64) -> Result<(), Box<dyn Error>> {
            /// Places are sent in parts of a pixel.
            const PARTS: f64 = 64.0;
            let qh = self.queue.handle();
            let manager = &self.manager;
            let device = self
                .device
                .get_or_insert_with(|| manager.create_virtual_pointer(None, &qh, ()));
            let time = self.started.elapsed().as_millis() as u32;
            let part = |at: f64| (at * PARTS).max(0.0) as u32;
            let (width, height) = self.size;
            let (width, height) = (part(width.into()), part(height.into()));
            device.motion_absolute(time, part(x), part(y), width, height);
            device.frame();
            self.queue.flush()?;
            Ok(())
        }

        fn run(&mut self, line: &str) -> Result<(), Box<dyn Error>> {
            let mut words = line.split_whitespace();
            let command = words.next().unwrap_or_default();
            let numbers = words.map(str::parse).collect::<Result<Vec<f64>, _>>()?;
            match (command, numbers.as_slice()) {
                ("size", &[width, height]) => self.size = (width as u32, height as u32),
                ("move", &[x, y]) => self.place(x, y)?,
                ("sweep", &[x, y, x2, y2, seconds]) => {
                    let start = Instant::now();
                    while start.elapsed().as_secs_f64() < seconds {
                        let turn = start.elapsed().as_secs_f64() * std::f64::consts::TAU;
                        let at = (1.0 - turn.cos()) / 2.0;
                        self.place(x + (x2 - x) * at, y + (y2 - y) * at)?;
                        sleep(Duration::from_millis(2));
                    }
                }
                ("bounce", &[x, y, x2, y2, times, pause]) => {
                    for _ in 0..times as u32 {
                        for (x, y) in [(x, y), (x2, y2)] {
                            self.place(x, y)?;
                            sleep(Duration::from_millis(pause as u64));
                        }
                    }
                }
                ("gone", []) => {
                    if let Some(device) = self.device.take() {
                        device.destroy();
                    }
                }
                _ => return Err(format!("unknown command: {line}").into()),
            }
            self.queue.roundtrip(&mut State)?;
            Ok(())
        }
    }

    pub fn main() -> Result<(), Box<dyn Error>> {
        let connection = Connection::connect_to_env()?;
        let (globals, queue) = registry_queue_init::<State>(&connection)?;
        let manager = globals.bind(&queue.handle(), 1..=2, ())?;
        let mut pointer = Pointer {
            queue,
            manager,
            device: None,
            size: (1, 1),
            started: Instant::now(),
        };
        println!("ready");
        for line in stdin().lock().lines() {
            pointer.run(&line?)?;
            println!("done");
        }
        Ok(())
    }

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
        fn event(
            _: &mut Self,
            _: &ZwlrVirtualPointerManagerV1,
            _: zwlr_virtual_pointer_manager_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
        fn event(
            _: &mut Self,
            _: &ZwlrVirtualPointerV1,
            _: zwlr_virtual_pointer_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
}
