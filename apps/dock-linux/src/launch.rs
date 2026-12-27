//! Starting the apps of the icons: how each is started, and which are on their
//! way.

use std::{
    ffi::OsString,
    path::PathBuf,
    time::{Duration, Instant},
};

use muelle_wayland::Key;
use muelle_xdg::{CommandLine, DesktopEntry, ExecError};

/// How long an app may take until its window is there. Until then another
/// click on its icon is one of an impatient user. Some apps never have one.
const LONGEST: Duration = Duration::from_secs(10);
/// How long a new window of a started app is safe from a click on the icon,
/// which was meant to start it: the second one of a double click, or one of a
/// user who did not see the window yet. It would minimize the window.
const NEW_FOR: Duration = Duration::from_millis(500);

/// How an app is started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Run {
        program: OsString,
        args: Vec<OsString>,
        folder: Option<PathBuf>,
        terminal: bool,
    },
    /// Over D-Bus, which is only used if there is nothing to run: whoever
    /// starts a program learns why it does not start.
    Activate,
}

impl Command {
    /// `None` if the entry does not say it in a way that can be understood.
    pub fn of(entry: &DesktopEntry) -> Option<Self> {
        let run = Self::run(entry, entry.command_lines(&[]));
        run.or_else(|| entry.dbus_activatable.then_some(Self::Activate))
    }

    /// For one more window of an app that is open, if its entry has something
    /// for that: many apps only bring their window to the front when they are
    /// started again. The names of actions are free, but these are usual.
    pub fn of_new_window(entry: &DesktopEntry) -> Option<Self> {
        let is_that = |id: &str| {
            let letters = id.chars().filter(char::is_ascii_alphabetic);
            let id: String = letters.map(|letter| letter.to_ascii_lowercase()).collect();
            id == "newwindow" || id == "newemptywindow"
        };
        let mut actions = entry.actions.iter().filter(|action| is_that(&action.id));
        actions.find_map(|action| Self::run(entry, entry.action_command_lines(action)))
    }

    fn run(entry: &DesktopEntry, lines: Result<Vec<CommandLine>, ExecError>) -> Option<Self> {
        let line = lines.ok()?.into_iter().next()?;
        Some(Self::Run {
            program: line.program,
            args: line.args,
            folder: entry.working_dir.clone(),
            terminal: entry.terminal,
        })
    }
}

struct Launch {
    number: u64,
    app: Key,
    since: Instant,
    /// The newest window of all at that time. An older one may turn out to be
    /// the app's only later, and is not the one that it opens. Nor is one that
    /// an earlier launch has opened, which then stands here.
    window: u64,
    /// The app was open already. Some never open another window.
    was_open: bool,
    /// An earlier launch of the app has opened its window meanwhile.
    is_another: bool,
}

/// The apps that are being started and have no new window yet.
#[derive(Default)]
pub struct Launches {
    under_way: Vec<Launch>,
    /// Those whose window has come, and when.
    come: Vec<(Key, Instant)>,
    count: u64,
}

impl Launches {
    /// `window` is the number of the newest window of any app, 0 without one,
    /// and `is_open` whether this one has any. Returns the number of the launch.
    pub fn begin(&mut self, app: &Key, window: u64, is_open: bool, now: Instant) -> u64 {
        self.forget_old(now);
        self.count += 1;
        self.under_way.push(Launch {
            number: self.count,
            app: Key::clone(app),
            since: now,
            window,
            was_open: is_open,
            is_another: false,
        });
        self.count
    }

    /// Whether the app is on its way, and not only one more window of it.
    /// `is_open` tells whether it has a window now, wherever that is: if it had
    /// one when it was started and has none any more, nothing may come.
    pub fn has(&mut self, app: &str, is_open: bool, now: Instant) -> bool {
        self.forget_old(now);
        let mut launches = self.under_way.iter();
        launches.any(|launch| {
            &*launch.app == app && !launch.is_another && (is_open || !launch.was_open)
        })
    }

    /// It does not start: the next click tries again. Returns the app, unless
    /// that is over or another launch of it is still under way.
    pub fn failed(&mut self, number: u64, now: Instant) -> Option<Key> {
        self.forget_old(now);
        let mut launches = self.under_way.iter();
        let index = launches.position(|launch| launch.number == number)?;
        let app = self.under_way.remove(index).app;
        let others = self.under_way.iter().any(|launch| launch.app == app);
        (!others).then_some(app)
    }

    /// Whether the window for which the app was started has only just come.
    pub fn has_just_come(&mut self, app: &str, now: Instant) -> bool {
        self.forget_old(now);
        self.come.iter().any(|(come, _)| &**come == app)
    }

    /// Those with a new window are there: each window ends one launch, the
    /// oldest first. `next` tells the number of an app's first window after the
    /// one with this number. Returns the apps of these windows.
    pub fn follow(&mut self, next: impl Fn(&str, u64) -> Option<u64>, now: Instant) -> Vec<Key> {
        self.forget_old(now);
        let mut there = Vec::new();
        let mut index = 0;
        while let Some(launch) = self.under_way.get(index) {
            let Some(window) = next(&launch.app, launch.window) else {
                index += 1;
                continue;
            };
            let app = self.under_way.remove(index).app;
            for later in &mut self.under_way[index..] {
                if later.app == app {
                    later.window = later.window.max(window);
                    later.is_another = true;
                }
            }
            there.push(Key::clone(&app));
            self.come.push((app, now));
        }
        there
    }

    fn forget_old(&mut self, now: Instant) {
        self.under_way
            .retain(|launch| now.duration_since(launch.since) < LONGEST);
        self.come
            .retain(|(_, since)| now.duration_since(*since) < NEW_FOR);
    }
}

#[cfg(feature = "dbus")]
pub use with_dbus::Starter;
#[cfg(not(feature = "dbus"))]
pub use without_dbus::Starter;

#[cfg(feature = "dbus")]
mod with_dbus {
    use calloop::channel::Sender;
    use muelle_desktop::{How, Kind, Launch, Launcher, MagicLamp};

    use super::Command;
    use crate::log;

    /// Hands the launches to the thread that also follows the theme.
    #[derive(Clone, Default)]
    pub struct Starter(Option<(Launcher, Sender<u64>)>);

    impl Starter {
        /// `failed` is told the numbers of the launches that come to nothing.
        pub const fn new(launcher: Launcher, failed: Sender<u64>) -> Self {
            Self(Some((launcher, failed)))
        }

        /// Lets windows flow into the dock. Without that they minimize all the
        /// same.
        pub fn magic_lamp(&self) -> Option<MagicLamp> {
            let (launcher, _) = self.0.as_ref()?;
            Some(MagicLamp::begin(launcher))
        }

        /// Whether it was handed over. The log never says which app.
        pub fn start(
            &self,
            number: u64,
            app: &str,
            title: &str,
            command: Command,
            token: Option<String>,
        ) -> bool {
            let Some((launcher, failed)) = &self.0 else {
                log::line("cannot start an application: there is no thread for it");
                return false;
            };
            let how = match command {
                Command::Run {
                    program,
                    args,
                    folder,
                    terminal,
                } => How::Run {
                    program,
                    args,
                    folder,
                    terminal,
                },
                Command::Activate => How::Activate,
            };
            let launch = Launch {
                app: app.to_owned(),
                title: title.to_owned(),
                how,
                token,
            };
            let failed = failed.clone();
            launcher.start(launch, move |outcome| {
                let Err(problem) = outcome else {
                    return;
                };
                if problem.kind == Kind::Busy {
                    // The only one that the thread knows nothing of.
                    log::line(&format!("cannot start an application: {problem}"));
                }
                // The others may still start.
                if !matches!(problem.kind, Kind::Unanswered | Kind::BusGone) {
                    // An error means that the dock is about to end.
                    let _ = failed.send(number);
                }
            });
            true
        }
    }
}

#[cfg(not(feature = "dbus"))]
mod without_dbus {
    use super::Command;
    use crate::log;

    /// The build that only measures starts nothing.
    #[derive(Clone, Default)]
    pub struct Starter(());

    impl Starter {
        pub fn start(&self, _: u64, _: &str, _: &str, _: Command, _: Option<String>) -> bool {
            log::line("cannot start an application: this build does not know how");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use muelle_xdg::Locale;

    use super::*;

    fn command(lines: &str) -> Option<Command> {
        let text = format!("[Desktop Entry]\nType=Application\nName=An App\n{lines}\n");
        let path = Path::new("/apps/a.desktop");
        Command::of(&DesktopEntry::parse(text.as_bytes(), path, &Locale::default()).ok()?)
    }

    fn run(program: &str, args: &[&str], folder: Option<&str>, terminal: bool) -> Option<Command> {
        Some(Command::Run {
            program: program.into(),
            args: args.iter().map(Into::into).collect(),
            folder: folder.map(Into::into),
            terminal,
        })
    }

    #[test]
    fn an_entry_says_what_to_run() {
        assert_eq!(command("Exec=a"), run("a", &[], None, false));
        assert_eq!(
            command(
                "Exec=\"/opt/An App/a\" --new \"two words\" --name=%c %U\nPath=/opt\nTerminal=true"
            ),
            run(
                "/opt/An App/a",
                &["--new", "two words", "--name=An App"],
                Some("/opt"),
                true
            )
        );
        // What is run is preferred.
        let both = command("Exec=a %u\nDBusActivatable=true");
        assert_eq!(both, run("a", &[], None, false));
    }

    #[test]
    fn one_more_window_is_an_action_of_the_entry() {
        let another = |actions: &str| {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=An App\nExec=a %U\nPath=/opt\n{actions}\n"
            );
            let path = Path::new("/apps/a.desktop");
            let entry = DesktopEntry::parse(text.as_bytes(), path, &Locale::default()).ok()?;
            Command::of_new_window(&entry)
        };
        let action = |id: &str, exec: &str| {
            format!("Actions=other;{id};\n[Desktop Action {id}]\nName=New\n{exec}")
        };
        let new = run("a", &["--new-window"], Some("/opt"), false);
        for id in ["new-window", "NewWindow", "new-empty-window"] {
            assert_eq!(another(&action(id, "Exec=a --new-window %u")), new);
        }
        assert_eq!(
            another(&action("new-private-window", "Exec=a --private")),
            None
        );
        assert_eq!(another(&action("new-window", "")), None, "nothing to run");
        let two = "Actions=new-window;NewWindow;\n[Desktop Action new-window]\nName=New\n\
            [Desktop Action NewWindow]\nName=New\nExec=a --new-window";
        assert_eq!(another(two), new);
        assert_eq!(another(&action("new-window", "Exec=a \"b")), None);
        assert_eq!(another(""), None);
    }

    #[test]
    fn dbus_is_for_what_cannot_be_run() {
        let activate = Some(Command::Activate);
        assert_eq!(command("DBusActivatable=true"), activate);
        assert_eq!(command("Exec=a \"b\nDBusActivatable=true"), activate);
        assert_eq!(command("Exec=a \"b"), None);
        assert_eq!(command(""), None);
    }

    /// For `follow`: the open windows with their apps.
    fn windows(all: &[(&str, u64)]) -> impl Fn(&str, u64) -> Option<u64> {
        move |app, after| {
            let own = all.iter().filter(|(owner, _)| *owner == app);
            own.map(|&(_, window)| window)
                .filter(|&window| window > after)
                .min()
        }
    }

    #[test]
    fn a_launch_ends_with_a_new_window_or_a_failure_or_after_a_while() {
        let start = Instant::now();
        let (a, b) = (Key::from("a"), Key::from("b"));
        let mut launches = Launches::default();
        let first = launches.begin(&a, 0, false, start);
        assert!(launches.has("a", false, start) && !launches.has("b", false, start));
        assert_eq!(launches.failed(first, start).as_deref(), Some("a"));
        assert!(!launches.has("a", false, start));

        // An older window of the app is not the new one, nor is another's.
        launches.begin(&a, 3, false, start);
        launches.begin(&b, 0, false, start);
        launches.follow(windows(&[("a", 3)]), start);
        assert!(launches.has("a", false, start) && launches.has("b", false, start));
        let there = launches.follow(windows(&[("a", 3), ("a", 4)]), start);
        assert_eq!(there, [Key::clone(&a)]);
        assert!(!launches.has("a", false, start) && launches.has("b", false, start));

        // The failure of one that is over does not end the next one.
        let old = launches.begin(&a, 4, false, start);
        launches.follow(windows(&[("a", 5)]), start);
        launches.begin(&a, 5, false, start);
        assert_eq!(launches.failed(old, start), None);
        assert!(launches.has("a", false, start));
        // Nor one of two that are under way.
        let second = launches.begin(&a, 5, false, start);
        assert_eq!(launches.failed(second, start), None);

        let later = start + LONGEST;
        assert!(launches.has("a", false, later - Duration::from_millis(1)));
        assert!(!launches.has("a", false, later));
    }

    /// Its window may be on another desktop, and a click here is to wait for
    /// the new one. Or none comes, and it is closed: then a click starts it.
    #[test]
    fn one_more_window_of_an_open_app_is_waited_for_while_that_is_open() {
        let start = Instant::now();
        let app = Key::from("a");
        let mut launches = Launches::default();
        launches.begin(&app, 1, true, start);
        assert!(launches.has("a", true, start));
        assert!(!launches.has("a", false, start));
        launches.begin(&app, 1, false, start);
        assert!(launches.has("a", false, start));
        // Where it comes, it is still the one that was asked for.
        assert_eq!(
            launches.follow(windows(&[("a", 1), ("a", 2)]), start),
            [app]
        );
    }

    #[test]
    fn a_launch_that_is_over_does_not_count_as_another() {
        let start = Instant::now();
        let app = Key::from("a");
        let mut launches = Launches::default();
        launches.begin(&app, 0, false, start);
        let second = launches.begin(&app, 0, false, start + LONGEST / 2);
        let failed = launches.failed(second, start + LONGEST);
        assert_eq!(failed.as_deref(), Some("a"));
    }

    #[test]
    fn a_window_that_has_just_come_is_left_alone_for_a_moment() {
        let start = Instant::now();
        let app = Key::from("a");
        let mut launches = Launches::default();
        launches.begin(&app, 0, false, start);
        assert!(!launches.has_just_come("a", start));
        // However long the app took.
        let come = start + Duration::from_secs(4);
        launches.follow(windows(&[("a", 1)]), come);
        let soon = come + Duration::from_millis(499);
        assert!(launches.has_just_come("a", soon) && !launches.has_just_come("b", soon));
        // More news of windows does not make it any newer.
        launches.follow(windows(&[("a", 1)]), soon);
        assert!(!launches.has_just_come("a", come + NEW_FOR));
        // Windows that nobody asked the dock for are ordinary ones.
        launches.follow(windows(&[("a", 1), ("a", 2)]), soon);
        assert!(!launches.has_just_come("a", come + NEW_FOR));
    }

    #[test]
    fn each_new_window_is_that_of_one_launch() {
        let start = Instant::now();
        let app = Key::from("a");
        let mut launches = Launches::default();
        launches.begin(&app, 0, false, start);
        launches.begin(&app, 0, false, start);
        launches.follow(windows(&[("a", 1)]), start);
        // The second one is still to come, but the app is there: once its
        // window is closed, a click starts it again.
        assert!(launches.has_just_come("a", start) && !launches.has("a", false, start));
        let later = start + Duration::from_secs(2);
        launches.follow(windows(&[("a", 1)]), later);
        assert!(!launches.has_just_come("a", later), "the same window");
        launches.follow(windows(&[("a", 1), ("a", 2)]), later);
        assert!(launches.has_just_come("a", later));

        // Both at once.
        let end = later + NEW_FOR;
        launches.begin(&app, 2, false, end);
        launches.begin(&app, 2, false, end);
        launches.follow(windows(&[("a", 3), ("a", 4)]), end);
        assert!(launches.under_way.is_empty());
    }
}
