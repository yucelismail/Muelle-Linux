//! Puts the settings, the signals and the compositor together.

use std::{
    cell::{Cell, LazyCell, RefCell},
    env,
    os::fd::OwnedFd,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
    generic::Generic,
    ping::{PingSource, make_ping},
    signals::Signals,
    timer::{TimeoutAction, Timer},
};
use muelle_config::{Appearance, Config, DockPosition, Look, WindowPreviews};
use muelle_core::{frame::DockEdge, layout::Metrics, roster::is_group_id};
use muelle_wayland::{
    Aim, Button, Canvas, Chosen, Click, DragCanvas, DragOver, Drags, Draw, Dropped, Hiding, Item,
    Kept, Key, LabelCanvas, Labels, MenuCanvas, MenuDrawn, MenuLayout, MenuPlace, Menus, Options,
    Peek, PixelOrder, Placement, Shell, Taken, WindowId, Windows, WithToken,
};
use muelle_xdg::{BaseDirs, IconDirs, Locale, applications::Finder};

use crate::{
    apps::{Apps, Open, Slot},
    badge,
    bounce::{self, Bounces},
    click::{self, Able, Action},
    frame,
    group::{self, Member},
    icon::{
        gallery::{Gallery, Sides},
        process,
    },
    label::{
        self, Text,
        pill::{self, Pill},
        store::Store,
    },
    launch::{Launches, Starter},
    log, memory,
    menu::{self, AppMenu, MenuAction, Row, Strings},
    palette::{self, Color, Palette},
    picture::{Picture, Place, Target},
    plate::{self, Form, Painter, Scene},
    previews::{self, Card, Hit},
    tile,
    worker::{self, News, Worker},
};

#[cfg(feature = "dbus")]
use calloop::channel::{Event, channel, sync_channel};

/// How long the first drawing waits for the desktop's theme. Longer would
/// show as a late dock, shorter would often show the wrong colors first.
const THEME_WAIT: Duration = Duration::from_millis(50);

/// `indicator_gutter` of `apps/dock/src/scene.rs`: the dot of an open app
/// with 3 above and 2 below it.
const DOT_ROOM: f32 = 3.0 + 4.0 + 2.0;

/// How long after the last pictures every dock has been drawn with them.
const UNUSED_AFTER: Duration = Duration::from_secs(1);

/// How long nothing may happen in the folders of the apps before they are
/// read again: a package brings many files.
const SETTLED_AFTER: Duration = Duration::from_millis(300);

/// Within this time a second click on the same app is part of a double click,
/// which would undo what the first one did.
const DOUBLE_CLICK: Duration = Duration::from_millis(300);

/// Sizes whose picture is kept, one for each scale in use.
const KEPT_BOXES: usize = 4;

/// Shows the dock until a signal or the end of the session.
pub fn run(signals: Signals) -> Result<()> {
    let mut event_loop = EventLoop::try_new().context("cannot create the event loop")?;
    let result = show(&mut event_loop, signals);
    // Dropping the source of the signals would let them through again, and a
    // second one would end the process before the log is written.
    std::mem::forget(event_loop);
    result
}

fn show(event_loop: &mut EventLoop<'static, Shell>, signals: Signals) -> Result<()> {
    event_loop
        .handle()
        .insert_source(signals, |event, (), shell| {
            log::line(&format!("stopping on {:?}", event.signal()));
            shell.stop();
        })
        .map_err(|error| anyhow!("cannot watch for signals: {error}"))?;
    let path = muelle_config::default_path();
    let (config, keep) = worker::settings(&path, log::line);
    let appearance = config.appearance;
    let desktop = Rc::new(Desktop::default());
    let dirs = BaseDirs::from_env();
    let apps = apps(&config, &dirs);
    let store = store(event_loop, apps.names())?;
    let (work_ping, worked) = make_ping().context("cannot watch for the installed apps")?;
    let worker = Worker::new(
        dirs.clone(),
        path,
        config.clone(),
        keep,
        apps.lists(),
        work_ping,
        log::line,
    );
    let (ping, pinged) = make_ping().context("cannot watch for icons")?;
    let icon_dirs = IconDirs::new(&dirs, env::home_dir().as_deref());
    let gallery = Gallery::new(apps.icons(), icon_dirs, ping, process::request, log::line);
    let gallery = Rc::new(RefCell::new(gallery));
    let launches = Rc::new(RefCell::new(Launches::default()));
    let bounces = Bounces::new(config.bounce_on_open, apps.differ_by_output());
    let bounces = Rc::new(RefCell::new(bounces));
    // Before the compositor is asked: the answer may then be there for the
    // first drawing, which waits only a moment for it.
    #[cfg(feature = "dbus")]
    let (follows, starter) = use_bus(
        event_loop,
        appearance,
        Rc::clone(&desktop),
        &gallery,
        (&launches, &bounces),
    )?;
    #[cfg(not(feature = "dbus"))]
    let (follows, starter) = (false, Starter::default());
    let live = Rc::new(Live {
        apps: RefCell::new(apps),
        changes: Cell::default(),
        gallery: Rc::clone(&gallery),
        store: Rc::clone(&store),
        worker: RefCell::new(worker),
        handle: event_loop.handle(),
        tidying: Cell::new(None),
        settling: Cell::new(None),
        clicked: RefCell::new(None),
        launches,
        bounces,
        peeks: RefCell::default(),
        landing: landing(&config),
        together: config.click_shows_windows,
        previews: config.window_previews,
        starter,
    });
    show_icons(event_loop, pinged, Rc::clone(&live))?;
    // Last of all that can fail: from here on the worker is ended below.
    follow_apps(event_loop, worked, &live)?;
    let worker = Rc::clone(&live);
    let labels = Names {
        live: Rc::clone(&live),
        appearance,
        desktop: Rc::clone(&desktop),
    };
    let strings = Strings::new(config.language, Locale::from_env().tags());
    let menus = AppMenus {
        live: Rc::clone(&live),
        appearance,
        desktop: Rc::clone(&desktop),
        strings,
        open: None,
        seen: 0,
        scale: 0,
        painter: Painter::default(),
    };
    let drags = ItemDrags {
        live: Rc::clone(&live),
        appearance,
        desktop: Rc::clone(&desktop),
        tiles: Tiles::default(),
        boxes: Vec::new(),
    };
    let other_desktops = config.show_other_workspaces;
    #[cfg(feature = "dbus")]
    let lamp = Rc::new(RefCell::new(None));
    #[cfg(feature = "dbus")]
    let (own_lamp, genie) = (Rc::clone(&lamp), config.genie);
    let items_by_output = live.apps.borrow().differ_by_output();
    let clicks = Rc::clone(&live);
    let owners = Rc::clone(&live);
    let (bouncing, peeking) = (Rc::clone(&live), Rc::clone(&live));
    let hidden = Rc::clone(&live);
    let options = Options {
        every_output: config.dock_all_displays,
        output: config.dock_monitor.clone(),
        placement: {
            let live = Rc::clone(&live);
            Box::new(move |output| placement(&config, live.apps.borrow().list(output), output))
        },
        items_by_output,
        draw: if plain() {
            Box::new(move |canvas| draw_plain(canvas, desktop.look(appearance).light))
        } else {
            drawing(appearance, desktop, Rc::clone(&live))
        },
        draw_away: Box::new(move |sides, scale| {
            hidden.need((sides.0 as usize, sides.1 as usize), scale);
        }),
        labels: Box::new(labels),
        windows: Box::new(move |windows, news| {
            if news.first {
                log::line(&format!("windows at the start: {}", windows.iter().count()));
                live.apps.borrow_mut().windows_are_listed();
                live.bounces.borrow_mut().started(Instant::now());
                // Only the compositor that shows the dock is meant, and of
                // those only KWin minimizes.
                #[cfg(feature = "dbus")]
                if genie && windows.abilities().minimize {
                    own_lamp.replace(live.starter.magic_lamp());
                }
            }
            // Nothing else about them is shown yet.
            let shown = [&news.opened, &news.closed, &news.changed];
            let shown = shown.iter().any(|ids| !ids.is_empty());
            // Also when the first list is empty: what opens next is new.
            let follows = news.first || shown || (news.desktop && !other_desktops);
            follows && live.follow(windows)
        }),
        click: Box::new(move |windows, click| clicks.click(windows, click)),
        menus: Box::new(menus),
        drags: Box::new(drags),
        windows_in: Box::new(move |windows, output, tell| owners.windows_in(windows, output, tell)),
        lifts: Box::new(move |output, now| bouncing.lifts(output, now)),
        peeks: Box::new(move || peeking.peeks.take()),
        hold: follows.then_some(THEME_WAIT),
        log: log::line,
    };
    let result = Shell::connect(&event_loop.handle(), options).and_then(|shell| {
        if shell.has_menus() {
            store.borrow_mut().set_rows(menu::names(&strings));
        }
        // Not before: the first scan writes the settings, and a dock that
        // cannot be shown is to leave nothing behind.
        worker.worker.borrow_mut().scan();
        shell.run(event_loop)
    });
    #[cfg(feature = "dbus")]
    if let Some(lamp) = lamp.take() {
        lamp.end();
    }
    // The event loop keeps it, so its end would not come by itself.
    // First what saves the settings: nothing may keep it from that.
    worker.worker.borrow_mut().finish();
    gallery.borrow_mut().finish();
    store.borrow_mut().finish();
    Ok(result?)
}

/// How long a hidden dock is out for a window that is minimized: until that has
/// arrived, and a moment to see it there (`MINIMIZE_PEEK_HOLD` of
/// `apps/dock/src/app/activation.rs`).
fn landing(config: &Config) -> Duration {
    let flight = if config.genie {
        config.genie_speed.seconds()
    } else {
        0.0
    };
    Duration::from_secs_f32(flight + 0.8)
}

/// What is in the docks, and its pictures.
struct Live {
    apps: RefCell<Apps>,
    /// How often the apps or their windows may have changed.
    changes: Cell<u64>,
    gallery: Rc<RefCell<Gallery>>,
    store: Rc<RefCell<Store>>,
    worker: RefCell<Worker>,
    handle: LoopHandle<'static, Shell>,
    /// The timer of `tidy_later`.
    tidying: Cell<Option<RegistrationToken>>,
    /// The timer of `scan_later`.
    settling: Cell<Option<RegistrationToken>>,
    /// The app whose click was last followed, and when.
    clicked: RefCell<Option<(Key, Instant)>>,
    launches: Rc<RefCell<Launches>>,
    bounces: Rc<RefCell<Bounces>>,
    /// What the docks are still to come out for.
    peeks: RefCell<Vec<Peek>>,
    /// How long they do for a window that is minimized.
    landing: Duration,
    /// A click minimizes all windows of an app: `click_shows_windows`.
    together: bool,
    previews: WindowPreviews,
    starter: Starter,
}

impl Live {
    /// A dock is drawn with icons of these sizes and at this scale, or will be
    /// once it is no longer hidden.
    fn need(&self, sides: Sides, scale: f64) {
        let mut gallery = self.gallery.borrow_mut();
        gallery.need(sides);
        let mut store = self.store.borrow_mut();
        store.need((scale * 120.0).round() as u32);
        // Otherwise it starts when the last icon is there.
        if gallery.is_idle() {
            store.start_next();
        }
    }

    /// Lets go of what the docks no longer show, once all of them have been
    /// drawn. Until then an earlier call must not.
    fn tidy_later(self: &Rc<Self>) {
        if let Some(timer) = self.tidying.take() {
            self.handle.remove(timer);
        }
        let live = Rc::clone(self);
        let turns = (self.gallery.borrow().turn(), self.store.borrow().turn());
        let timer = Timer::from_duration(UNUSED_AFTER);
        let timer = self.handle.insert_source(timer, move |_, (), _| {
            live.tidying.set(None);
            // Otherwise the end of what is on its way comes back to this.
            if live.gallery.borrow_mut().forget_unused(turns.0) {
                live.store.borrow_mut().forget_unused(turns.1);
                memory::give_back();
            }
            TimeoutAction::Drop
        });
        // Without it, sizes that are no longer used stay a while.
        self.tidying.set(timer.ok());
    }

    /// Reads the installed apps once nothing more happens to them.
    fn scan_later(self: &Rc<Self>) {
        if let Some(timer) = self.settling.take() {
            self.handle.remove(timer);
        }
        let live = Rc::clone(self);
        let timer = Timer::from_duration(SETTLED_AFTER);
        let timer = self.handle.insert_source(timer, move |_, (), _| {
            live.settling.set(None);
            live.worker.borrow_mut().scan();
            TimeoutAction::Drop
        });
        self.settling.set(timer.ok());
    }

    /// Takes what the worker has found out. Returns whether the docks have
    /// other items now, as `follow`; `None` if nothing about the windows is new.
    fn take_work(self: &Rc<Self>, windows: &Windows) -> Option<bool> {
        let all = self.worker.borrow_mut().take_news();
        let mut changed = false;
        for news in all {
            let mut apps = self.apps.borrow_mut();
            changed |= match news {
                News::Catalog(catalog, first) => {
                    let again = apps.set_catalog(*catalog);
                    if let Some(lists) = first {
                        apps.set_lists(lists);
                        self.worker.borrow_mut().saved(apps.lists());
                    }
                    drop(apps);
                    if again {
                        // The memory of the one before is free.
                        self.tidy_later();
                    }
                    true
                }
                News::NoCatalog => {
                    apps.give_up();
                    true
                }
                News::Process(window, pid, process) => apps.set_process(window, pid, process),
            };
        }
        changed.then(|| self.follow(windows))
    }

    /// Takes the open windows. Returns whether the docks have other items
    /// now; they are then to be arranged anew before anything is drawn.
    fn follow(self: &Rc<Self>, windows: &Windows) -> bool {
        let open = windows.iter().map(|(id, window)| Open {
            number: id.number(),
            parent: windows.parent(id).map(WindowId::number),
            app_id: &window.app_id,
            pid: window.pid,
            here: windows.is_here(window),
            outputs: &window.outputs,
            // The two may change one after the other.
            attention: window.state.attention && !window.state.active,
            minimized: window.state.minimized,
        });
        let changed = self.apps.borrow_mut().follow(open);
        self.changes.set(self.changes.get() + 1);
        let apps = self.apps.borrow();
        let next = |app: &str, after| apps.window_after(app, after);
        let now = Instant::now();
        let there = self.launches.borrow_mut().follow(next, now);
        drop(apps);
        let calls = self.apps.borrow_mut().take_calls();
        let mut bounces = self.bounces.borrow_mut();
        // First, as they are more than the one hop of a new app.
        for (app, outputs) in &calls.asking {
            bounces.asks(app, outputs, now);
        }
        for (app, outputs) in &calls.opened {
            if !there.iter().any(|come| **come == **app) {
                bounces.opened(app, outputs, now);
            }
        }
        for app in &there {
            bounces.land(app, now);
        }
        drop(bounces);
        // Where the icons bounce, or where the window goes to.
        let by_output = self.apps.borrow().differ_by_output();
        let asking = calls.asking.into_iter().map(|(_, outputs)| Peek {
            outputs: if by_output { outputs } else { Vec::new() },
            or_all: false,
            lasts: bounce::attention(),
        });
        let minimized = calls.minimized.into_iter().map(|(_, outputs)| Peek {
            outputs,
            // Its icon is then in the docks of other outputs, too.
            or_all: !by_output,
            lasts: self.landing,
        });
        self.peeks.borrow_mut().extend(asking.chain(minimized));
        let asks = self.apps.borrow_mut().take_asks();
        let mut worker = self.worker.borrow_mut();
        worker.ask(asks);
        worker.save(self.apps.borrow().lists());
        drop(worker);
        if changed {
            let apps = self.apps.borrow();
            let (mut gallery, mut store) = (self.gallery.borrow_mut(), self.store.borrow_mut());
            gallery.set_icons(apps.icons());
            // The drawing that follows has the new ones drawn.
            store.set_names(apps.names());
            store.next_turn();
            drop((gallery, store));
            self.tidy_later();
        }
        changed
    }

    /// How high the icons of the dock on this output are, if any bounces.
    fn lifts(&self, output: Option<&str>, now: Instant) -> Option<Vec<f32>> {
        let mut bounces = self.bounces.borrow_mut();
        if bounces.is_empty() {
            return None;
        }
        bounces.forget_old(now);
        let apps = self.apps.borrow();
        apps.lifts(output, |app| bounces.lift(app, output, now))
    }

    /// Tells the windows that count in the dock on this output, with the items
    /// they belong to.
    fn windows_in(
        &self,
        windows: &Windows,
        output: Option<&str>,
        tell: &mut dyn FnMut(&str, WindowId),
    ) {
        let apps = self.apps.borrow();
        for (app, number) in apps.windows_in(output) {
            if let Some(id) = windows.numbered(number) {
                tell(apps.item_of(app), id);
            }
        }
    }

    /// Does what a click on an app is for. What it returns starts the app.
    fn click(self: &Rc<Self>, windows: &Windows, click: &Click) -> Option<WithToken> {
        let now = Instant::now();
        if click.button == Button::Middle {
            return self.start(windows, click, now);
        }
        if self.launches.borrow_mut().has_just_come(&click.key, now) {
            return None;
        }
        let again = |(key, at): &(Key, Instant)| {
            *key == click.key && now.duration_since(*at) < DOUBLE_CLICK
        };
        if self.clicked.borrow().as_ref().is_some_and(again) {
            return None;
        }
        let apps = self.apps.borrow();
        let numbers = apps.windows_of(&click.key, click.output.as_deref());
        let numbers: Vec<u64> = numbers.collect();
        if numbers.is_empty() {
            // It may be open: then a second one is not what the user wants.
            // Nor is it when the first one is still to show its window.
            let is_open = apps.all_windows_of(&click.key).next().is_some();
            let mut launches = self.launches.borrow_mut();
            let wait = !apps.knows_windows(now) || launches.has(&click.key, is_open, now);
            drop(launches);
            drop(apps);
            return if wait {
                None
            } else {
                self.start(windows, click, now)
            };
        }
        // Those of which no place is known have not been active: they are
        // behind the others.
        let placed: Vec<_> = windows.order().collect();
        let all = windows.iter().map(|(id, _)| id);
        let mut ids: Vec<_> = all.filter(|id| !placed.contains(id)).collect();
        ids.extend(placed);
        ids.retain(|id| numbers.contains(&id.number()));
        let open = ids.iter().filter_map(|&id| Some((id, windows.get(id)?)));
        let open: Vec<_> = open.collect();
        let list = open.iter().map(|&(id, window)| {
            let parent = windows.parent(id);
            click::Window {
                parent: parent.and_then(|parent| open.iter().position(|&(id, _)| id == parent)),
                active: windows.has_focus(id),
                minimized: window.state.minimized,
                here: windows.is_here(window),
            }
        });
        let abilities = windows.abilities();
        let able = Able {
            minimize: abilities.minimize,
            desktops: abilities.desktops,
        };
        match click::action(&list.collect::<Vec<_>>(), able, self.together) {
            Action::Activate(which) => {
                for index in which {
                    windows.activate(open[index].0, &click.seat);
                }
            }
            Action::Minimize(which) => {
                for index in which {
                    windows.minimize(open[index].0);
                }
            }
            Action::Nothing => return None,
        }
        self.clicked.replace(Some((Arc::clone(&click.key), now)));
        None
    }

    /// The rows of the menu for this item, if it has one.
    fn rows(&self, windows: &Windows, click: &Click) -> Option<Vec<Row>> {
        let key = &*click.key;
        let apps = self.apps.borrow();
        if let Some(members) = apps.members(key, click.output.as_deref()) {
            let row = |member: Member| MenuAction::Member {
                app: member.app,
                name: member.name,
                icon: member.icon,
            };
            return Some(menu::group_rows(members.into_iter().map(row).collect()));
        }
        let state = apps.menu_state(key)?;
        let own: Vec<u64> = apps.all_windows_of(key).collect();
        // A dialog comes with its window.
        let is_dialog = |id| {
            let parent = windows.parent(id);
            parent.is_some_and(|parent| own.contains(&parent.number()))
        };
        let open = windows.iter().filter_map(|(id, window)| {
            let number = id.number();
            if !own.contains(&number) || is_dialog(id) {
                return None;
            }
            let title = label::name::title(&window.title, menu::TITLE)?.into();
            Some(MenuAction::Window { number, title })
        });
        Some(menu::rows(state, open.take(menu::WINDOWS).collect()))
    }

    /// Whether so many windows are shown beside their icon.
    fn has_previews(&self, windows: usize) -> bool {
        windows
            >= match self.previews {
                WindowPreviews::Always => 1,
                WindowPreviews::Multiple => 2,
                WindowPreviews::Never => return false,
            }
    }

    /// The windows of an app to choose from.
    fn cards(&self, windows: &Windows, app: &str, output: Option<&str>) -> Vec<Card> {
        let apps = self.apps.borrow();
        let own = apps.main_windows_of(app, output);
        let cards = own.into_iter().filter_map(|number| {
            let window = windows.get(windows.numbered(number)?)?;
            let title = label::name::title(&window.title, previews::TITLE);
            let title = title.map_or_else(|| apps.name_of(app, output), |title| title.into());
            Some(Card { number, title })
        });
        cards.collect()
    }

    /// Does what a row of an app's menu is for, with the windows as they are now.
    fn choose(self: &Rc<Self>, windows: &Windows, action: &MenuAction, click: &Click) -> Chosen {
        let app = &*click.key;
        match action {
            MenuAction::Window { number, .. } => {
                // It may have closed meanwhile.
                if let Some(id) = windows.numbered(*number) {
                    windows.activate(id, &click.seat);
                }
                return Chosen::default();
            }
            MenuAction::Member { app, .. } => {
                return Chosen {
                    start: self.click(windows, &click.on(Arc::clone(app))),
                    ..Chosen::default()
                };
            }
            MenuAction::Open | MenuAction::NewWindow => {
                return Chosen {
                    start: self.start(windows, click, Instant::now()),
                    ..Chosen::default()
                };
            }
            MenuAction::Quit => {
                // They may ask whether to save something, and stay.
                for number in self.apps.borrow().all_windows_of(app) {
                    if let Some(id) = windows.numbered(number) {
                        windows.close(id);
                    }
                }
                return Chosen::default();
            }
            MenuAction::Keep { kept } => self.apps.borrow_mut().keep(app, !kept),
            MenuAction::Forget => self.apps.borrow_mut().forget(app),
            MenuAction::Ungroup => self.apps.borrow_mut().dissolve(app),
        }
        Chosen {
            start: None,
            rearranged: self.follow(windows),
            stays: false,
        }
    }

    /// Starts an app as soon as there is a token, or none in time.
    fn start(self: &Rc<Self>, windows: &Windows, click: &Click, now: Instant) -> Option<WithToken> {
        let key = &click.key;
        let apps = self.apps.borrow();
        let (name, command) = apps.to_start(key)?;
        let Some(command) = command else {
            log::line("cannot start an application: its entry does not say how");
            return None;
        };
        let window = windows.iter().map(|(id, _)| id.number()).max();
        let running = apps.window_after(key, 0).is_some();
        let number = self
            .launches
            .borrow_mut()
            .begin(key, window.unwrap_or(0), running, now);
        let output = click.output.as_deref();
        let mut bounces = self.bounces.borrow_mut();
        bounces.launch(key, output, running, now);
        drop(bounces);
        // The second click of two does not try again what has failed at once.
        self.clicked.replace(Some((Arc::clone(key), now)));
        let (live, key) = (Rc::clone(self), Arc::clone(key));
        Some(Box::new(move |token| {
            let with = if token.is_some() { "with" } else { "without" };
            log::line(&format!("starting an application {with} a token"));
            if !live.starter.start(number, &key, &name, command, token) {
                failed(&live.launches, &live.bounces, number);
            }
        }))
    }
}

/// A launch comes to nothing.
fn failed(launches: &RefCell<Launches>, bounces: &RefCell<Bounces>, number: u64) {
    let now = Instant::now();
    if let Some(app) = launches.borrow_mut().failed(number, now) {
        bounces.borrow_mut().land(&app, now);
    }
}

/// The apps in the dock as the disk has them at the start.
fn apps(config: &Config, dirs: &BaseDirs) -> Apps {
    let locale = Locale::from_env();
    let path = env::var_os("PATH").unwrap_or_default();
    let finder = LazyCell::new(|| Finder::new(dirs, &locale));
    let find = |id: &str| finder.find(id);
    let apps = Apps::new(config, &path, find);
    let hidden = apps.hidden().join(", ");
    if !hidden.is_empty() {
        log::line(&format!("pinned but not installed: {hidden}"));
    }
    apps
}

/// Takes the installed apps once they are read, and has them read again
/// whenever they change. Until then the docks show only what is pinned and what
/// was used last.
fn follow_apps(
    event_loop: &EventLoop<'static, Shell>,
    worked: PingSource,
    live: &Rc<Live>,
) -> Result<()> {
    let news = Rc::clone(live);
    event_loop
        .handle()
        .insert_source(worked, move |(), (), shell| {
            if let Some(other_items) = news.take_work(shell.windows()) {
                if other_items {
                    shell.rearrange();
                }
                // Also without them a window may belong to another one now.
                shell.windows_moved();
            }
        })
        .map_err(|error| anyhow!("cannot watch for the installed apps: {error}"))?;
    if let Some(inotify) = live.worker.borrow().inotify() {
        let live = Rc::clone(live);
        let source: Generic<Arc<OwnedFd>> = Generic::new(inotify, Interest::READ, Mode::Level);
        event_loop
            .handle()
            .insert_source(source, move |_, _, _| {
                if live.worker.borrow_mut().noticed() {
                    live.scan_later();
                }
                Ok(PostAction::Continue)
            })
            .map_err(|error| anyhow!("cannot watch the folders of the apps: {error}"))?;
    }
    Ok(())
}

/// The pictures of the icons come while the dock is already there.
fn show_icons(
    event_loop: &EventLoop<'static, Shell>,
    pinged: PingSource,
    live: Rc<Live>,
) -> Result<()> {
    event_loop
        .handle()
        .insert_source(pinged, move |(), (), shell| {
            let changed = live.gallery.borrow_mut().take_news();
            if changed {
                live.store.borrow_mut().next_turn();
                shell.redraw();
            }
            if live.gallery.borrow().is_idle() {
                // Otherwise the drawing does it, if no icon is missing then.
                if !changed {
                    live.store.borrow_mut().start_next();
                }
                live.tidy_later();
            }
        })
        .map_err(|error| anyhow!("cannot watch for icons: {error}"))?;
    Ok(())
}

/// The pictures of the names, which come after those of the icons.
fn store(
    event_loop: &EventLoop<'static, Shell>,
    names: Vec<Arc<str>>,
) -> Result<Rc<RefCell<Store>>> {
    let (ping, pinged) = make_ping().context("cannot watch for labels")?;
    let store = Store::new(names, ping, label::process::request, log::line);
    let store = Rc::new(RefCell::new(store));
    let news = Rc::clone(&store);
    event_loop
        .handle()
        .insert_source(pinged, move |(), (), shell| {
            if news.borrow_mut().take_news() {
                shell.relabel();
            }
            news.borrow_mut().start_next();
        })
        .map_err(|error| anyhow!("cannot watch for labels: {error}"))?;
    Ok(store)
}

/// The names of the apps as the labels of the docks.
struct Names {
    live: Rc<Live>,
    appearance: Appearance,
    desktop: Rc<Desktop>,
}

impl Names {
    fn with<T>(
        &self,
        output: Option<&str>,
        item: usize,
        scale: u32,
        use_it: impl FnOnce(&Text) -> T,
    ) -> Option<T> {
        let apps = self.live.apps.borrow();
        let Slot::App { name, .. } = apps.list(output).get(item)? else {
            return None;
        };
        self.live.store.borrow().text(name, scale).map(use_it)
    }
}

impl Labels for Names {
    fn plate(&mut self, output: Option<&str>, item: usize, scale: u32) -> Option<(u32, u32)> {
        let plate = |text: &Text| pill::plate(text, scale as f32 / 120.0);
        let (width, height) = self.with(output, item, scale, plate)?;
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    }

    fn draw(&mut self, canvas: LabelCanvas<'_>) {
        let colors = palette::label(self.desktop.look(self.appearance).light);
        let pill = Pill {
            width: canvas.width as usize,
            plate: area(canvas.plate),
            tip: canvas.tip,
            arrow: canvas.arrow as f32,
            edge: canvas.edge,
            scale: canvas.scale as f32 / 120.0,
            order: order(canvas.order),
        };
        self.with(canvas.output, canvas.item, canvas.scale, |text| {
            pill.draw(canvas.pixels, text, colors);
        });
    }
}

enum Opened {
    Rows(AppMenu),
    Group(group::View),
    Previews(previews::View),
}

/// The menus of the apps in the docks.
struct AppMenus {
    live: Rc<Live>,
    appearance: Appearance,
    desktop: Rc<Desktop>,
    strings: Strings,
    open: Option<Opened>,
    /// `Live::changes` when it was last compared with the apps.
    seen: u64,
    /// Of the previews that are open, in 120ths.
    scale: u32,
    painter: Painter,
}

fn menu_canvas(canvas: MenuCanvas<'_>) -> menu::Canvas<'_> {
    menu::Canvas {
        pixels: canvas.pixels,
        width: canvas.width as usize,
        height: canvas.height as usize,
        plate: area(canvas.plate),
        highlighted: canvas.highlighted,
        scale: canvas.scale as f32 / 120.0,
        order: order(canvas.order),
    }
}

impl Menus for AppMenus {
    fn open(&mut self, windows: &Windows, click: &Click, place: &MenuPlace) -> Option<MenuLayout> {
        let scale = place.scale;
        if self.opens_at_once(&click.key) && click.button == Button::Left {
            let apps = self.live.apps.borrow();
            let members = apps.members(&click.key, click.output.as_deref())?;
            drop(apps);
            if members.is_empty() {
                return None;
            }
            let mut store = self.live.store.borrow_mut();
            store.need(scale);
            let names = members.iter().map(|member| Arc::clone(&member.name));
            store.set_titles(scale, names.collect());
            store.start_next();
            let view = group::View::new(members, place, |name| store.text(name, scale));
            let layout = view.layout();
            self.open = Some(Opened::Group(view));
            return Some(layout);
        }
        let rows = self.live.rows(windows, click)?;
        if rows.is_empty() {
            return None;
        }
        let titles = rows.iter().filter_map(|row| match &row.action {
            MenuAction::Window { title: name, .. } | MenuAction::Member { name, .. } => {
                Some(Arc::clone(name))
            }
            _ => None,
        });
        let mut store = self.live.store.borrow_mut();
        store.need(scale);
        store.set_titles(scale, titles.collect());
        store.start_next();
        let text = |name: &str| store.text(name, scale);
        let mut menu = AppMenu::new(rows, &self.strings, scale as f32 / 120.0, text);
        // The compositor would first move it over the dock, and only then have
        // it shorter.
        let gap = if place.edge.is_vertical() {
            0
        } else {
            menu::GAP
        };
        let layout = menu.within(place.room.1.saturating_sub(gap));
        self.open = Some(Opened::Rows(menu));
        Some(layout)
    }

    fn previews(&self, key: &str, output: Option<&str>) -> bool {
        let apps = self.live.apps.borrow();
        self.live
            .has_previews(apps.main_windows_of(key, output).len())
    }

    fn preview(
        &mut self,
        windows: &Windows,
        click: &Click,
        place: &MenuPlace,
        again: bool,
    ) -> Option<MenuLayout> {
        let (key, output) = (&*click.key, click.output.as_deref());
        let cards = self.live.cards(windows, key, output);
        // The last one of several stays until the pointer has left.
        if cards.is_empty() || !(again || self.live.has_previews(cards.len())) {
            return None;
        }
        let icon = self.live.apps.borrow().icon_of(key).map(Arc::from);
        let view = previews::View::new(cards, icon, place, again);
        let mut store = self.live.store.borrow_mut();
        store.need(place.scale);
        store.set_titles(place.scale, view.titles());
        store.start_next();
        let layout = view.layout();
        self.scale = place.scale;
        self.open = Some(Opened::Previews(view));
        Some(layout)
    }

    fn fit(&mut self, height: u32) -> Option<MenuLayout> {
        self.open.as_mut().map(|open| match open {
            Opened::Rows(menu) => menu.fit(height),
            Opened::Group(view) => view.fit(height),
            Opened::Previews(view) => view.fit(height),
        })
    }

    fn opens_at_once(&self, key: &str) -> bool {
        is_group_id(key)
    }

    fn keeps(&mut self, windows: &Windows, key: &str, output: Option<&str>) -> Kept {
        if let Some(Opened::Previews(view)) = &mut self.open {
            let cards = self.live.cards(windows, key, output);
            let mut store = self.live.store.borrow_mut();
            let scale = self.scale;
            let kept = view.follow(cards, |title| store.text(title, scale).is_some());
            if kept == Kept::Redrawn {
                store.set_titles(scale, view.titles());
                store.start_next();
            }
            return kept;
        }
        let changes = self.live.changes.get();
        if !is_group_id(key) || std::mem::replace(&mut self.seen, changes) == changes {
            return Kept::Same;
        }
        let Some(members) = self.live.apps.borrow().members(key, output) else {
            return Kept::Gone;
        };
        match &mut self.open {
            Some(Opened::Group(view)) => view.follow(members),
            Some(Opened::Rows(menu)) => {
                if menu.members().eq(members.iter().map(|member| &member.app)) {
                    Kept::Same
                } else {
                    Kept::Gone
                }
            }
            Some(Opened::Previews(_)) | None => Kept::Same,
        }
    }

    fn draw(&mut self, canvas: MenuCanvas<'_>) -> MenuDrawn {
        let Some(open) = &mut self.open else {
            return MenuDrawn::default();
        };
        let store = self.live.store.borrow();
        let gallery = self.live.gallery.borrow();
        // The dock may not have been drawn since that has changed.
        self.desktop.blur.set(canvas.blur);
        let look = self.desktop.look(self.appearance);
        let colors = palette::menu(look, self.desktop.accent.get());
        let scale = canvas.scale;
        let menu = match open {
            Opened::Rows(menu) => menu,
            Opened::Previews(view) => {
                let mut canvas = menu_canvas(canvas);
                let side = (previews::ICON * canvas.scale).round() as usize;
                let icon = view.icon.clone();
                let icon = icon.and_then(|icon| gallery.nearest(&icon, side));
                let corner = menu::corner(canvas.scale);
                let text = |name: &str| store.text(name, scale);
                let moves = view.draw(&mut self.painter, &mut canvas, &colors, text, icon);
                return MenuDrawn {
                    columns: None,
                    blurred: look.glass.has_backdrop().then_some(corner),
                    moves,
                };
            }
            Opened::Group(view) => {
                let colors = group::Colors {
                    glass: Palette::new(look),
                    light: look.light,
                    label: palette::label(look.light),
                    ink: colors.ink,
                };
                let canvas = group::Canvas {
                    size: (canvas.width as usize, canvas.height as usize),
                    pixels: canvas.pixels,
                    plate: area(canvas.plate),
                    highlighted: canvas.highlighted,
                    scale: scale as f32 / 120.0,
                    order: order(canvas.order),
                };
                let corner = view.corner(canvas.scale);
                let side = view.icon_side(canvas.scale);
                let moves = view.draw(
                    &mut self.painter,
                    canvas,
                    &colors,
                    |name| store.text(name, scale),
                    |icon| gallery.nearest(icon, side),
                );
                return MenuDrawn {
                    columns: view.layout().columns,
                    blurred: corner.filter(|_| look.glass.has_backdrop()),
                    moves,
                };
            }
        };
        let mut canvas = menu_canvas(canvas);
        let side = (menu::ICON * canvas.scale).round() as usize;
        menu.draw(
            &mut self.painter,
            &mut canvas,
            &self.strings,
            &colors,
            |name| store.text(name, scale),
            |icon| gallery.nearest(icon, side),
        );
        let corner = menu::corner(canvas.scale);
        MenuDrawn {
            columns: None,
            blurred: look.glass.has_backdrop().then_some(corner),
            moves: false,
        }
    }

    fn choose(&mut self, windows: &Windows, row: usize, click: &Click) -> Chosen {
        if let Some(Opened::Previews(view)) = &self.open {
            return match view.hit(row, click.button == Button::Middle) {
                Some(Hit::Activate(number)) => {
                    if let Some(id) = windows.numbered(number) {
                        windows.activate(id, &click.seat);
                    }
                    Chosen::default()
                }
                Some(Hit::Close(number)) => {
                    if let Some(id) = windows.numbered(number) {
                        windows.close(id);
                    }
                    // It may ask whether to save something, and stay.
                    Chosen {
                        stays: true,
                        ..Chosen::default()
                    }
                }
                None => Chosen::default(),
            };
        }
        let action = match &self.open {
            Some(Opened::Rows(menu)) => menu.rows.get(row).map(|row| row.action.clone()),
            Some(Opened::Group(view)) => view.action(row),
            Some(Opened::Previews(_)) | None => None,
        };
        action.map_or_else(Chosen::default, |action| {
            self.live.choose(windows, &action, click)
        })
    }

    fn takes(&self, row: usize) -> Option<Taken> {
        match &self.open {
            Some(Opened::Group(view)) => view.takes(row),
            _ => None,
        }
    }

    fn folds(&mut self, without: Option<usize>) -> bool {
        match &mut self.open {
            Some(Opened::Group(view)) => view.fold(without),
            _ => false,
        }
    }

    fn closed(&mut self) {
        self.open = None;
        // Titles are only kept for as long as they are seen.
        self.live.store.borrow_mut().set_titles(0, Vec::new());
        self.live.tidy_later();
    }
}

/// What the drawing depends on besides the settings. Dark until the desktop
/// says something else, as on Windows.
#[derive(Debug, Default)]
struct Desktop {
    light: Cell<bool>,
    high_contrast: Cell<bool>,
    /// Whether the compositor could blur at the last drawing.
    blur: Cell<bool>,
    /// Menus have it, and the dots of open apps.
    accent: Cell<Option<[u8; 3]>>,
}

impl Desktop {
    fn look(&self, appearance: Appearance) -> Look {
        palette::look(
            appearance,
            self.light.get(),
            self.high_contrast.get(),
            self.blur.get(),
        )
    }

    fn dot(&self, appearance: Appearance) -> (Color, Color) {
        let light = self.look(appearance).light;
        palette::dot(light, self.high_contrast.get(), self.accent.get())
    }

    /// Takes the desktop's theme. Returns whether the dock now looks
    /// different.
    #[cfg(feature = "dbus")]
    fn take(&self, theme: &muelle_desktop::Theme, appearance: Appearance) -> bool {
        let before = (self.look(appearance), self.dot(appearance));
        self.light.set(theme.light);
        self.high_contrast.set(theme.high_contrast);
        let part = |part: f64| (part * 255.0).round() as u8;
        self.accent.set(theme.accent.map(|color| color.map(part)));
        before != (self.look(appearance), self.dot(appearance))
    }
}

/// The items of the docks as something to drag.
struct ItemDrags {
    live: Rc<Live>,
    appearance: Appearance,
    desktop: Rc<Desktop>,
    tiles: Tiles,
    boxes: Vec<Picture>,
}

impl Drags for ItemDrags {
    fn takes(&self, key: &str) -> bool {
        self.live.apps.borrow().drags(key)
    }

    fn over(&self, over: &DragOver<'_>) -> Aim {
        self.live.apps.borrow().aim(over)
    }

    fn draw(&mut self, canvas: DragCanvas<'_>) {
        if plain() {
            return draw_plain_icon(canvas);
        }
        let (rest, largest) = canvas.icon_sides;
        let sides = (rest as usize, largest as usize);
        let mut target = Target {
            pixels: canvas.pixels,
            width: canvas.width as usize,
            order: order(canvas.order),
        };
        let place = Place {
            x: canvas.inset as f32,
            y: canvas.inset as f32,
            side: largest as f32,
        };
        let look = self.desktop.look(self.appearance);
        let gallery = self.live.gallery.borrow();
        let apps = self.live.apps.borrow();
        let icon = match canvas.item {
            Some(item) => {
                let slot = apps.list(canvas.output).get(item);
                slot.and_then(|slot| self.tiles.icon(slot, sides, look, &gallery))
            }
            // Out of an open group.
            None => {
                let icon = apps.icon_of(canvas.key);
                icon.and_then(|icon| gallery.picture(icon, sides))
            }
        };
        let picture = icon.unwrap_or_else(|| neutral(&mut self.boxes, sides));
        picture.draw(&mut target, place);
    }

    fn dropped(&mut self, windows: &Windows, dropped: Dropped<'_>) -> bool {
        self.live.apps.borrow_mut().drop_at(&dropped);
        self.live.follow(windows)
    }
}

fn drawing(appearance: Appearance, desktop: Rc<Desktop>, live: Rc<Live>) -> Draw {
    let mut painter = Painter::default();
    let mut boxes: Vec<Picture> = Vec::new();
    let mut trials: Vec<Picture> = Vec::new();
    let mut tiles = Tiles::default();
    Box::new(move |canvas| {
        desktop.blur.set(canvas.blur);
        let look = desktop.look(appearance);
        let bar = area(canvas.bar);
        let items: Vec<plate::Item> = canvas
            .items
            .iter()
            .enumerate()
            .filter(|(index, _)| canvas.absent != Some(*index))
            .filter_map(|(_, &(item, place))| match item {
                Item::Separator => Some(plate::Item::Separator(place)),
                Item::Icon { dots: 0 } => None,
                Item::Icon { dots } => Some(plate::Item::Running(place, dots)),
            })
            .collect();
        let scene = Scene {
            size: (canvas.width as usize, canvas.height as usize),
            plate: bar,
            items: &items,
            icon: canvas.icon_sides.0 as usize,
            edge: canvas.edge,
            scale: canvas.scale as f32,
            order: order(canvas.order),
            form: Form::BAR,
        };
        let (indicator, ring) = desktop.dot(appearance);
        let palette = Palette {
            indicator,
            ring,
            ..Palette::new(look)
        };
        painter.draw(canvas.pixels, &scene, &palette);
        let mut target = Target {
            pixels: canvas.pixels,
            width: scene.size.0,
            order: scene.order,
        };
        let sides = canvas.icon_sides;
        let sides = (sides.0 as usize, sides.1 as usize);
        live.need(sides, canvas.scale);
        let gallery = live.gallery.borrow();
        if cfg!(feature = "frame-times") && gallery.is_empty() {
            // As expensive to draw as icons, where there are none.
            trials.retain(|trial| trial.is_for(sides.0, sides.1));
            let trial = || Picture::trial(sides.0, sides.1);
            trials.resize_with(canvas.items.len(), trial);
        }
        let apps = live.apps.borrow();
        let slots = apps.list(canvas.output);
        for (index, (&place, slot)) in canvas.raised.iter().zip(slots).enumerate() {
            if canvas.absent != Some(index) && !matches!(slot, Slot::Separator(_)) {
                let place = Place {
                    x: place.x,
                    y: place.y,
                    side: place.width,
                };
                if canvas.onto == Some(index) {
                    frame::draw(&mut target, place, scene.scale, look.light);
                }
                let picture = tiles
                    .icon(slot, sides, look, &gallery)
                    .or_else(|| trials.get(index))
                    .unwrap_or_else(|| neutral(&mut boxes, sides));
                picture.draw(&mut target, place);
                if let Slot::App { attention, .. } | Slot::Box { attention, .. } = slot
                    && *attention
                {
                    badge::draw(&mut target, place, scene.scale, look.light);
                }
            }
        }
        if let Some(before) = canvas.line {
            let place = frame::between(canvas.raised, before, bar, canvas.edge, scene.scale);
            if let Some(place) = place {
                frame::line(&mut target, place, look.light);
            }
        }
        look.glass
            .has_backdrop()
            .then(|| plate::corner(bar, canvas.edge))
    })
}

/// The pictures of groups, with what they were made from.
#[derive(Default)]
struct Tiles {
    turn: u64,
    look: Option<Look>,
    made: Vec<Tile>,
}

struct Tile {
    icons: Vec<Option<Arc<str>>>,
    sides: Sides,
    picture: Picture,
}

impl Tiles {
    /// The picture of an app or a group, if it is there.
    fn icon<'a>(
        &'a mut self,
        slot: &Slot,
        sides: Sides,
        look: Look,
        gallery: &'a Gallery,
    ) -> Option<&'a Picture> {
        match slot {
            Slot::App {
                icon: Some(icon), ..
            } => gallery.picture(icon, sides),
            Slot::Box {
                id: Some(_), icons, ..
            } => Some(self.of(icons, sides, look, gallery)),
            _ => None,
        }
    }

    fn of(
        &mut self,
        icons: &[Option<Arc<str>>],
        sides: Sides,
        look: Look,
        gallery: &Gallery,
    ) -> &Picture {
        if (self.turn, self.look) != (gallery.turn(), Some(look)) {
            (self.turn, self.look) = (gallery.turn(), Some(look));
            self.made.clear();
        }
        let is_it = |tile: &Tile| tile.icons == icons && tile.sides == sides;
        let index = self.made.iter().position(is_it);
        let index = index.unwrap_or_else(|| {
            let picture = |icon: &Option<Arc<str>>| gallery.picture(icon.as_deref()?, sides);
            let shown: Vec<_> = icons.iter().take(tile::SHOWN).map(picture).collect();
            let tile = tile::picture(sides, &shown, icons.len(), palette::tile(look));
            self.made.push(Tile {
                icons: icons.to_vec(),
                sides,
                picture: tile,
            });
            self.made.len() - 1
        });
        &self.made[index].picture
    }
}

/// The box for icons of this size, which is made when it is new.
fn neutral(boxes: &mut Vec<Picture>, (rest, largest): (usize, usize)) -> &Picture {
    let index = boxes.iter().position(|kept| kept.is_for(rest, largest));
    let index = index.unwrap_or_else(|| {
        if boxes.len() == KEPT_BOXES {
            boxes.remove(0);
        }
        boxes.push(Picture::neutral(rest, largest));
        boxes.len() - 1
    });
    &boxes[index]
}

const fn order(order: PixelOrder) -> plate::Order {
    match order {
        PixelOrder::Rgba => plate::Order::Rgba,
        PixelOrder::Bgra => plate::Order::Bgra,
    }
}

fn area(area: muelle_wayland::Area) -> plate::Area {
    plate::Area {
        x: area.x as usize,
        y: area.y as usize,
        width: area.width as usize,
        height: area.height as usize,
    }
}

/// The tests' way to a bar of one color with sharp corners, whose place they
/// can read from the screen to the pixel. Not in release builds.
fn plain() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MUELLE_PLAIN").is_some()
}

fn draw_plain(canvas: Canvas<'_>, light: bool) -> Option<f32> {
    let [red, green, blue] = if light {
        [0xE2, 0xE2, 0xE4]
    } else {
        [0x1C, 0x1C, 0x22]
    };
    let color = match canvas.order {
        PixelOrder::Rgba => [red, green, blue, 0xFF],
        PixelOrder::Bgra => [blue, green, red, 0xFF],
    };
    let bar = canvas.bar;
    let pixels = canvas.pixels.as_chunks_mut::<4>().0;
    for (y, line) in (0..).zip(pixels.chunks_exact_mut(canvas.width as usize)) {
        line.fill([0; 4]);
        if (bar.y..bar.y + bar.height).contains(&y) {
            line[bar.x as usize..][..bar.width as usize].fill(color);
        }
    }
    None
}

/// Also of one color, which nothing else has.
fn draw_plain_icon(canvas: DragCanvas<'_>) {
    let (from, side) = (canvas.inset as usize, canvas.icon_sides.1 as usize);
    let pixels = canvas.pixels.as_chunks_mut::<4>().0;
    let lines = pixels.chunks_exact_mut(canvas.width as usize);
    for line in lines.skip(from).take(side) {
        line[from..from + side].fill([0xFF, 0x00, 0xFF, 0xFF]);
    }
}

/// Keeps the docks in the desktop's colors, and starts apps. Without a session
/// bus there is nothing to follow, but the thread is there for the apps.
/// Returns whether an answer is to be expected; whatever comes first then
/// releases the first drawing.
#[cfg(feature = "dbus")]
fn use_bus(
    event_loop: &EventLoop<'static, Shell>,
    appearance: Appearance,
    desktop: Rc<Desktop>,
    gallery: &Rc<RefCell<Gallery>>,
    (launches, bounces): (&Rc<RefCell<Launches>>, &Rc<RefCell<Bounces>>),
) -> Result<(bool, Starter)> {
    let bus = muelle_desktop::Bus::session();
    let follows = bus.is_some();
    if !follows {
        log::line("no session bus: default theme");
    }
    let gallery = Rc::clone(gallery);
    let (sender, themes) = sync_channel(1);
    event_loop
        .handle()
        .insert_source(themes, move |event, (), shell| {
            if let Event::Msg(Some(theme)) = event {
                log::line(&describe(&theme));
                gallery.borrow_mut().set_theme(&theme.icon_theme);
                if desktop.take(&theme, appearance) {
                    shell.redraw();
                }
            }
            // Also when the theme cannot be read or the thread has ended.
            shell.release();
        })
        .map_err(|error| anyhow!("cannot watch for the theme: {error}"))?;
    let send = move |theme| {
        // An error means that the dock is about to end.
        let _ = sender.send(theme);
    };
    let environment = muelle_desktop::Environment::of_session();
    let launcher = match muelle_desktop::serve(bus, environment, send, log::line) {
        Ok(launcher) => launcher,
        Err(error) => {
            log::line(&format!("default theme used, and no apps start: {error}"));
            return Ok((false, Starter::default()));
        }
    };
    let (launches, bounces) = (Rc::clone(launches), Rc::clone(bounces));
    let (sender, failures) = channel();
    event_loop
        .handle()
        .insert_source(failures, move |event, (), _| {
            if let Event::Msg(number) = event {
                failed(&launches, &bounces, number);
            }
        })
        .map_err(|error| anyhow!("cannot watch for apps that do not start: {error}"))?;
    Ok((follows, Starter::new(launcher, sender)))
}

#[cfg(feature = "dbus")]
fn describe(theme: &muelle_desktop::Theme) -> String {
    let scheme = if theme.light { "light" } else { "dark" };
    let accent = theme.accent.map_or_else(
        || "none".to_owned(),
        |[red, green, blue]| format!("{red:.2} {green:.2} {blue:.2}"),
    );
    let contrast = if theme.high_contrast {
        "high"
    } else {
        "normal"
    };
    format!(
        "desktop theme: {scheme}, accent {accent}, contrast {contrast}, icons {}",
        theme.icon_theme
    )
}

/// Space is reserved even when the settings hide the dock: hiding comes with
/// Phase 4 (plan-linux.md §11), and until then the dock is always there.
fn placement(config: &Config, slots: &[Slot], output: Option<&str>) -> Placement {
    let (gap, padding) = config.dock_density.spacing();
    let icon = |dots| Item::Icon {
        dots: if config.show_indicators { dots } else { 0 },
    };
    let items = slots.iter().map(|slot| match slot {
        Slot::Separator(_) => Item::Separator,
        // For a group one dot says that something in it is open.
        Slot::Box { running, .. } => icon(u8::from(*running)),
        Slot::App { dots, .. } => icon(*dots),
    });
    let keys = slots.iter().map(|slot| match slot {
        // A group has a menu; a left click opens it later (plan-linux.md §11).
        Slot::App { id, .. } | Slot::Box { id: Some(id), .. } => Some(Arc::clone(id)),
        Slot::Separator(_) | Slot::Box { id: None, .. } => None,
    });
    Placement {
        edge: match config.dock_position_for(output) {
            DockPosition::Bottom => DockEdge::Bottom,
            DockPosition::Left => DockEdge::Left,
            DockPosition::Right => DockEdge::Right,
        },
        items: items.collect(),
        keys: keys.collect(),
        metrics: Metrics {
            icon: config.effective_icon_size() as f32,
            gap,
            padding,
            edge_padding: if config.show_indicators {
                DOT_ROOM
            } else {
                0.0
            },
            ..Metrics::DEFAULT
        },
        max_scale: config.max_scale(),
        edge_gap: config.dock_edge_gap,
        window_gap: config.dock_window_gap,
        hide: config.hides_automatically().then(|| Hiding {
            speed: config.dock_auto_hide_speed.omega(),
            // Always hiding wins.
            smart: !config.auto_hide,
        }),
    }
}

#[cfg(test)]
mod tests {
    use muelle_config::DockDensity;

    use std::ffi::OsStr;

    use super::*;
    use crate::apps::Lists;

    /// What the desktop says about itself reaches the look, and only what
    /// changes it counts as a change.
    #[cfg(feature = "dbus")]
    #[test]
    fn only_what_is_seen_causes_a_drawing() {
        let theme = |light, high_contrast| muelle_desktop::Theme {
            light,
            high_contrast,
            ..muelle_desktop::Theme::default()
        };
        let desktop = Desktop::default();
        let auto = Appearance::Auto;
        assert!(!desktop.take(&theme(false, false), auto));
        assert!(desktop.take(&theme(true, false), auto));
        assert!(desktop.look(auto).light);
        let mut accent = theme(true, false);
        accent.accent = Some([1.0, 0.0, 0.0]);
        accent.icon_theme = "breeze".to_owned();
        // The dots have it.
        assert!(desktop.take(&accent, auto));
        assert!(!desktop.take(&accent, auto));
        // Without blur the glass is opaque in any case, but the dots change.
        assert!(desktop.take(&theme(true, true), auto));
        desktop.blur.set(true);
        assert!(!desktop.look(auto).glass.has_backdrop());
        assert!(desktop.take(&theme(true, false), auto));
        assert!(desktop.look(auto).glass.has_backdrop());
        // Always light.
        assert!(!desktop.take(&theme(false, false), Appearance::Light));
        assert!(desktop.take(&theme(false, true), Appearance::Light));
    }

    fn nothing() -> std::io::Result<Rc<Live>> {
        let dirs = IconDirs {
            themes: Vec::new(),
            pixmaps: Vec::new(),
        };
        let (ping, _) = make_ping()?;
        let gallery = Gallery::new(Vec::new(), dirs, ping, process::request, log::line);
        let (ping, _) = make_ping()?;
        let store = Store::new(Vec::new(), ping, label::process::request, log::line);
        Ok(Rc::new(Live {
            apps: RefCell::new(Apps::new(&Config::default(), OsStr::new(""), |_| None)),
            changes: Cell::default(),
            gallery: Rc::new(RefCell::new(gallery)),
            store: Rc::new(RefCell::new(store)),
            handle: EventLoop::try_new()
                .map_err(std::io::Error::other)?
                .handle(),
            tidying: Cell::new(None),
            settling: Cell::new(None),
            clicked: RefCell::new(None),
            launches: Rc::default(),
            bounces: Rc::default(),
            peeks: RefCell::default(),
            landing: Duration::ZERO,
            together: true,
            previews: WindowPreviews::Multiple,
            starter: Starter::default(),
            worker: RefCell::new(Worker::new(
                BaseDirs::new(|_| None, None),
                "/nonexistent".into(),
                Config::default(),
                worker::Keep::Never,
                Lists::default(),
                make_ping()?.0,
                log::line,
            )),
        }))
    }

    fn drawn(draw: &mut Draw, blur: bool) -> (Vec<u8>, Option<f32>) {
        let bar = muelle_wayland::Area {
            x: 50,
            y: 50,
            width: 100,
            height: 66,
        };
        let mut pixels = vec![0xA5; 200 * 170 * 4];
        let radius = draw(Canvas {
            output: None,
            pixels: &mut pixels,
            width: 200,
            height: 170,
            bar,
            items: &[],
            raised: &[],
            absent: None,
            onto: None,
            line: None,
            icon_sides: (48, 77),
            edge: DockEdge::Bottom,
            scale: 1.0,
            order: PixelOrder::Rgba,
            blur,
        });
        (pixels, radius)
    }

    #[test]
    fn glass_is_only_drawn_where_it_can_be_blurred() -> std::io::Result<()> {
        let desktop = Rc::new(Desktop::default());
        let mut draw = drawing(Appearance::Frosted, Rc::clone(&desktop), nothing()?);
        let alpha = |pixels: &[u8]| pixels[(90 * 200 + 100) * 4 + 3];
        let (glass, radius) = drawn(&mut draw, true);
        assert_eq!((alpha(&glass), radius), (144, Some(66.0 * 0.36)));
        let (solid, radius) = drawn(&mut draw, false);
        assert_eq!((alpha(&solid), radius), (255, None));
        desktop.high_contrast.set(true);
        assert_eq!(drawn(&mut draw, true), (solid, None));
        Ok(())
    }

    #[test]
    fn boxes_are_made_once_for_each_size() {
        let mut boxes = Vec::new();
        for _ in 0..2 {
            for sides in [(48, 77), (60, 97), (96, 154), (48, 48)] {
                assert!(neutral(&mut boxes, sides).is_for(sides.0, sides.1));
            }
            assert_eq!(boxes.len(), KEPT_BOXES);
        }
        for side in 1..20 {
            neutral(&mut boxes, (side, side));
            assert_eq!(boxes.len(), KEPT_BOXES);
        }
    }

    #[cfg(feature = "dbus")]
    #[test]
    fn the_theme_is_one_line() {
        let mut theme = muelle_desktop::Theme::default();
        assert_eq!(
            describe(&theme),
            "desktop theme: dark, accent none, contrast normal, icons hicolor"
        );
        theme.light = true;
        theme.accent = Some([0.0, 0.333, 1.0]);
        theme.high_contrast = true;
        assert_eq!(
            describe(&theme),
            "desktop theme: light, accent 0.00 0.33 1.00, contrast high, icons hicolor"
        );
    }

    const fn group(running: bool) -> Slot {
        Slot::Box {
            id: None,
            icons: Vec::new(),
            running,
            attention: false,
        }
    }

    #[test]
    fn the_dock_has_a_place_for_every_slot() {
        let config = Config::default();
        let app = Slot::App {
            id: "a.desktop".into(),
            icon: None,
            name: "A".into(),
            dots: 2,
            attention: false,
        };
        let slots = [app, Slot::Separator(None), group(false)];
        let placement = placement(&config, &slots, None);
        let metrics = Metrics {
            edge_padding: 9.0,
            ..Metrics::DEFAULT
        };
        let icon = |dots| Item::Icon { dots };
        let expected = [icon(2), Item::Separator, icon(0)];
        assert_eq!(placement.items, expected);
        assert_eq!(placement.keys, [Some(Key::from("a.desktop")), None, None]);
        assert_eq!(placement.metrics, metrics);
        assert_eq!((placement.edge_gap, placement.window_gap), (8, 8));
        assert_eq!(placement.max_scale, 77.0 / 48.0);
        let hides = |auto_hide, smart_hide| {
            let config = Config {
                auto_hide,
                smart_hide,
                ..config.clone()
            };
            super::placement(&config, &slots, None).hide
        };
        let how = |smart| Some(Hiding { speed: 36.0, smart });
        // As on Windows a new dock is a smart one.
        assert_eq!(placement.hide, how(true));
        assert_eq!(hides(false, false), None);
        assert_eq!(hides(true, false), how(false));
        assert_eq!(hides(true, true), how(false));
    }

    #[test]
    fn the_dots_have_room_only_when_they_are_wanted() {
        let mut config = Config::default();
        let open = [group(true)];
        let shown = |config: &Config| {
            let placement = placement(config, &open, None);
            (placement.metrics.edge_padding, placement.items[0])
        };
        assert_eq!(shown(&config), (9.0, Item::Icon { dots: 1 }));
        config.show_indicators = false;
        assert_eq!(shown(&config), (0.0, Item::Icon { dots: 0 }));
    }

    #[test]
    fn sizes_come_from_the_settings() {
        let config = Config {
            icon_size: 64,
            magnification: false,
            dock_density: DockDensity::Compact,
            ..Config::default()
        };
        let placement = placement(&config, &[], None);
        assert_eq!(placement.metrics.icon, 64.0);
        assert_eq!(
            (placement.metrics.gap, placement.metrics.padding),
            (8.0, 6.0)
        );
        assert_eq!(placement.max_scale, 1.0);
    }

    #[test]
    fn an_output_has_its_own_edge_only_with_docks_everywhere() {
        let mut config = Config {
            dock_position: DockPosition::Right,
            ..Config::default()
        };
        config
            .dock_position_by_display
            .insert("DP-1".into(), DockPosition::Left);
        assert_eq!(placement(&config, &[], Some("DP-1")).edge, DockEdge::Right);
        config.dock_all_displays = true;
        assert_eq!(placement(&config, &[], Some("DP-1")).edge, DockEdge::Left);
        assert_eq!(placement(&config, &[], Some("DP-2")).edge, DockEdge::Right);
        assert_eq!(placement(&config, &[], None).edge, DockEdge::Right);
    }
}
