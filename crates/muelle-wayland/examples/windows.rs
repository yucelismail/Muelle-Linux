//! A dock without icons that tells which windows it knows of, for the tests
//! in `scripts/linux`. Prints a line for each piece of news, and one for each
//! window in it; titles only as their length. Reads commands from stdin, one
//! per line, and prints `done` after each:
//!
//! - `list`: all windows, from back to front as far as that is known;
//! - `activate APP_ID`, `minimize APP_ID`, `close APP_ID`: the first window
//!   with this app ID.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::{error::Error, io::stdin, thread};

    use calloop::{
        EventLoop,
        channel::{self, Event},
    };
    use muelle_core::{frame::DockEdge, layout::Metrics};
    use muelle_wayland::{
        Aim, Chosen, Click, DragCanvas, DragOver, Drags, Dropped, Item, Kept, LabelCanvas, Labels,
        MenuCanvas, MenuDrawn, MenuLayout, MenuPlace, Menus, News, Options, Placement, Shell,
        Taken, WindowId, Windows,
    };

    struct NoDrags;

    impl Drags for NoDrags {
        fn takes(&self, _: &str) -> bool {
            false
        }

        fn over(&self, _: &DragOver<'_>) -> Aim {
            Aim::home(0)
        }

        fn draw(&mut self, _: DragCanvas<'_>) {}

        fn dropped(&mut self, _: &Windows, _: Dropped<'_>) -> bool {
            false
        }
    }

    struct NoMenus;

    impl Menus for NoMenus {
        fn open(&mut self, _: &Windows, _: &Click, _: &MenuPlace) -> Option<MenuLayout> {
            None
        }

        fn previews(&self, _: &str, _: Option<&str>) -> bool {
            false
        }

        fn preview(
            &mut self,
            _: &Windows,
            _: &Click,
            _: &MenuPlace,
            _: bool,
        ) -> Option<MenuLayout> {
            None
        }

        fn fit(&mut self, _: u32) -> Option<MenuLayout> {
            None
        }

        fn opens_at_once(&self, _: &str) -> bool {
            false
        }

        fn keeps(&mut self, _: &Windows, _: &str, _: Option<&str>) -> Kept {
            Kept::Same
        }

        fn draw(&mut self, _: MenuCanvas<'_>) -> MenuDrawn {
            MenuDrawn::default()
        }

        fn choose(&mut self, _: &Windows, _: usize, _: &Click) -> Chosen {
            Chosen::default()
        }

        fn takes(&self, _: usize) -> Option<Taken> {
            None
        }

        fn folds(&mut self, _: Option<usize>) -> bool {
            false
        }

        fn closed(&mut self) {}
    }

    struct NoLabels;

    impl Labels for NoLabels {
        fn plate(&mut self, _: Option<&str>, _: usize, _: u32) -> Option<(u32, u32)> {
            None
        }
        fn draw(&mut self, _: LabelCanvas<'_>) {}
    }

    fn line(windows: &Windows, id: WindowId) -> String {
        let Some(window) = windows.get(id) else {
            return "gone".to_owned();
        };
        let mut words = vec![
            format!("app={}", window.app_id),
            format!("title={}", window.title.len()),
            format!("pid={}", window.pid.is_some()),
            format!("on={}", window.outputs.join(",")),
            format!("here={}", windows.is_here(window)),
        ];
        let state = window.state;
        for (is, word) in [
            (state.active, "active"),
            (state.minimized, "minimized"),
            (state.attention, "attention"),
        ] {
            if is {
                words.push(word.to_owned());
            }
        }
        words.join(" ")
    }

    fn tell(windows: &Windows, news: &News) -> bool {
        if news.first {
            println!("first {}", news.opened.len());
        }
        for &id in &news.opened {
            println!("opened {}", line(windows, id));
        }
        for &id in &news.changed {
            println!("changed {}", line(windows, id));
        }
        for _ in &news.closed {
            println!("closed, {} left", windows.iter().count());
        }
        for (is, what) in [
            (news.retitled, "retitled"),
            (news.reordered, "reordered"),
            (news.desktop, "desktop"),
        ] {
            if is {
                println!("{what}");
            }
        }
        false
    }

    fn run(shell: &Shell, command: &str) {
        let windows = shell.windows();
        let (command, app_id) = command.split_once(' ').unwrap_or((command, ""));
        let found = windows.iter().find(|(_, window)| window.app_id == app_id);
        match (command, found, shell.seat()) {
            ("list", ..) => {
                for id in windows.order() {
                    println!("order {}", line(windows, id));
                }
            }
            ("activate", Some((id, _)), Some(seat)) => windows.activate(id, &seat),
            ("minimize", Some((id, _)), _) => windows.minimize(id),
            ("close", Some((id, _)), _) => windows.close(id),
            _ => println!("cannot {command} {app_id}"),
        }
        println!("done");
    }

    pub fn main() -> Result<(), Box<dyn Error>> {
        let mut event_loop = EventLoop::try_new()?;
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
            .insert_source(commands, |event, (), shell: &mut Shell| match event {
                Event::Msg(command) => run(shell, &command),
                Event::Closed => shell.stop(),
            })
            .map_err(|error| error.error)?;
        let options = Options {
            every_output: false,
            output: None,
            placement: Box::new(|_| Placement {
                edge: DockEdge::Bottom,
                items: vec![Item::Icon { dots: 0 }],
                keys: vec![None],
                metrics: Metrics::DEFAULT,
                max_scale: 1.0,
                edge_gap: 0,
                window_gap: 0,
                hide: None,
            }),
            items_by_output: false,
            draw: Box::new(|canvas| {
                canvas.pixels.fill(0xFF);
                None
            }),
            draw_away: Box::new(|_, _| {}),
            labels: Box::new(NoLabels),
            windows: Box::new(tell),
            menus: Box::new(NoMenus),
            drags: Box::new(NoDrags),
            click: Box::new(|_, _| None),
            windows_in: Box::new(|_, _, _| {}),
            lifts: Box::new(|_, _| None),
            peeks: Box::new(Vec::new),
            hold: None,
            log: |text| println!("log {text}"),
        };
        Shell::connect(&event_loop.handle(), options)?.run(&mut event_loop)?;
        Ok(())
    }
}
