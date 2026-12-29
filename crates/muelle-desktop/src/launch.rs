//! Starting applications, on the thread and the connection that also follow
//! the theme (D-05).

use std::{
    cell::Cell,
    collections::HashMap,
    ffi::OsString,
    fmt,
    future::{Future, poll_fn},
    io,
    path::PathBuf,
    pin::{Pin, pin},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::Poll,
    thread,
};

use async_channel::{Receiver, Sender};
use futures_lite::{Stream, future};
use zbus::{Connection, names::WellKnownName, zvariant::Value};

use crate::{
    Bus, Environment, Theme, direct, effect,
    portal::{self, closed, patient},
    systemd::{self, Failure},
};

/// How many launches may wait, and how many may be under way at once.
const MOST: usize = 8;
/// How many threads may be stuck with a folder that does not answer.
const MOST_ASIDE: usize = 2 * MOST;
/// Where programs look for the token that lets their window come to the
/// front: Wayland's name for it, and the older one of X11.
pub(crate) const TOKENS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
const TERMINAL: &str = "xdg-terminal-exec";
/// In characters.
const LONGEST_TITLE: usize = 128;
const LONGEST_DETAIL: usize = 256;

/// An application to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The desktop file ID, with or without `.desktop`.
    pub app: String,
    /// For whoever looks at the running services.
    pub title: String,
    pub how: How,
    /// From the compositor, if it gave one in time.
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    Run {
        program: OsString,
        args: Vec<OsString>,
        /// The home folder is used when there is no such folder.
        folder: Option<PathBuf>,
        terminal: bool,
    },
    /// Over D-Bus, for an application that has no command line.
    Activate,
}

pub type Outcome = Result<(), Problem>;

/// Why an application did not start. As text it is only the kind, which is
/// fit for the log: that is not to tell what the user starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub kind: Kind,
    /// May name the application, its files or the user. Not for the log.
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// Too many launches wait. Only [`Launcher::start`] says so, and it is not
    /// in the log.
    Busy,
    /// Its text cannot be passed on.
    BadText,
    NoProgram,
    NoTerminal,
    /// It can only be started over D-Bus, and there is no bus.
    NoBus,
    /// The bus went away meanwhile. It may have been started.
    BusGone,
    /// It may still start.
    Unanswered,
    /// The folders that it needs do not answer, or those of too many others.
    /// It does not start.
    FilesUnanswered,
    /// The system could not run the program.
    Failed(io::ErrorKind),
    /// systemd could not run the program.
    ServiceFailed,
    /// The application, or the bus for it, said no.
    NotActivated,
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Busy => "too many launches at once",
            Self::BadText => "its text cannot be passed on",
            Self::NoProgram => "its program is not there",
            Self::NoTerminal => "there is no xdg-terminal-exec",
            Self::NoBus => "there is no session bus",
            Self::BusGone => "the session bus is gone",
            Self::Unanswered => "no answer in time",
            Self::FilesUnanswered => "its files do not answer",
            Self::Failed(kind) => return write!(formatter, "it does not run: {kind}"),
            Self::ServiceFailed => "its service failed",
            Self::NotActivated => "it was not activated",
        })
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(formatter)
    }
}

impl std::error::Error for Problem {}

impl Problem {
    pub(crate) fn new(kind: Kind, detail: impl fmt::Display) -> Self {
        // The text may be any program's.
        let detail = detail.to_string().chars().take(LONGEST_DETAIL).collect();
        Self { kind, detail }
    }
}

impl From<Kind> for Problem {
    fn from(kind: Kind) -> Self {
        Self::new(kind, "")
    }
}

/// A program that was found, and all that it is started with.
#[derive(Clone, Debug)]
pub(crate) struct Prepared {
    pub program: PathBuf,
    /// What the program sees as its own name.
    pub name: OsString,
    pub args: Vec<OsString>,
    pub folder: PathBuf,
}

/// Tells how a launch went, exactly once, also when it was left behind.
struct Answer(Option<Box<dyn FnOnce(Outcome) + Send>>);

impl Answer {
    fn give(mut self, outcome: Outcome) {
        if let Some(tell) = self.0.take() {
            tell(outcome);
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(tell) = self.0.take() {
            tell(Err(Kind::BusGone.into()));
        }
    }
}

/// Hands launches to the thread of [`serve`].
#[derive(Clone)]
pub struct Launcher {
    launches: Sender<(Launch, Answer)>,
    /// Apart, or the end of the dock would wait for slow launches.
    effects: Sender<Effect>,
}

/// One of KWin's effects that is to be used instead of another.
pub(crate) struct Effect {
    pub old: &'static str,
    pub new: &'static str,
    /// Ends when that is no longer wanted. `None` for one that is wanted in
    /// any case.
    pub wanted: Option<Receiver<()>>,
    done: mpsc::Sender<bool>,
}

impl Launcher {
    /// Never waits. `tell` is called once, usually on the other thread: when
    /// the program runs or the application has answered, or with the reason
    /// why not. When too many launches wait, that is before this returns.
    /// It may take several seconds, and success does not mean a window.
    pub fn start(&self, launch: Launch, tell: impl FnOnce(Outcome) + Send + 'static) {
        let answer = Answer(Some(Box::new(tell)));
        if let Err(error) = self.launches.try_send((launch, answer)) {
            error.into_inner().1.give(Err(Kind::Busy.into()));
        }
    }

    /// Never waits. The answer is whether KWin uses the new effect because of
    /// this; there is none without a bus, and when too much waits.
    pub(crate) fn replace_effect(
        &self,
        old: &'static str,
        new: &'static str,
        wanted: Option<Receiver<()>>,
    ) -> mpsc::Receiver<bool> {
        let (done, answer) = mpsc::channel();
        // One that is not taken is dropped, which ends the waiting.
        let _ = self.effects.try_send(Effect {
            old,
            new,
            wanted,
            done,
        });
        answer
    }
}

/// The other end of a [`Launcher`].
pub(crate) struct Launches {
    receiver: Receiver<(Launch, Answer)>,
    effects: Receiver<Effect>,
    environment: Arc<Environment>,
    aside: Aside,
}

/// Like [`watch`](crate::watch), and also starts applications. Without a bus
/// and after its end they are started without systemd; the thread stays until
/// the last [`Launcher`] is dropped. The log never says which application.
///
/// # Errors
///
/// When the thread cannot be started.
pub fn serve(
    bus: Option<Bus>,
    environment: Environment,
    on_theme: impl Fn(Option<Theme>) + Send + 'static,
    log: impl Fn(&str) + Send + 'static,
) -> io::Result<Launcher> {
    let (sender, receiver) = async_channel::bounded(MOST);
    // One at the start of the dock, and one at its end.
    let (effect_sender, effects) = async_channel::bounded(2);
    let launches = Launches {
        receiver,
        effects,
        environment: Arc::new(environment),
        aside: Aside::default(),
    };
    let run = move || {
        if let Some(bus) = bus {
            let end = future::block_on(portal::follow(&bus, on_theme, &log, Some(&launches)));
            if let Err(error) = end {
                log(&format!("no more use of the session bus: {error}"));
            }
        } else {
            drop(on_theme);
        }
        future::block_on(launches.start_all(None, &Cell::new(false), &log));
    };
    thread::Builder::new()
        .name("muelle-dbus".into())
        .spawn(run)?;
    Ok(Launcher {
        launches: sender,
        effects: effect_sender,
    })
}

impl Launches {
    /// Ends when nothing is under way, and the bus has ended or every
    /// [`Launcher`] is gone. What comes after the end of the bus does without.
    pub(crate) async fn start_all(
        &self,
        connection: Option<&Connection>,
        bus_ended: &Cell<bool>,
        log: &dyn Fn(&str),
    ) {
        let mut waiting = pin!(self.receiver.clone());
        let mut effects = pin!(self.effects.clone());
        let mut running: Vec<Pin<Box<dyn Future<Output = ()> + '_>>> = Vec::new();
        poll_fn(|context| {
            running.retain_mut(|work| work.as_mut().poll(context).is_pending());
            let connection = connection.filter(|_| !bus_ended.get());
            // Before the launches: one that comes after this look at the effects
            // must still be taken, even if nobody is left to send another.
            let no_more_effects = loop {
                let effect = match effects.as_mut().poll_next(context) {
                    Poll::Ready(Some(effect)) => effect,
                    Poll::Ready(None) => break true,
                    Poll::Pending => break false,
                };
                // Whoever waits is told by the end of `effect`.
                let Some(connection) = connection else {
                    continue;
                };
                let mut work = Box::pin(async move {
                    let done = effect::replace(connection, &effect, log).await;
                    // An error means that the dock no longer waits.
                    let _ = effect.done.send(done);
                });
                if work.as_mut().poll(context).is_pending() {
                    running.push(work);
                }
            };
            while running.len() < MOST {
                match waiting.as_mut().poll_next(context) {
                    Poll::Ready(Some((launch, answer))) => {
                        let mut work = Box::pin(async move {
                            let outcome = self.start(launch, connection, log).await;
                            if let Err(problem) = &outcome {
                                log(&format!("cannot start an application: {problem}"));
                            }
                            answer.give(outcome);
                        });
                        if work.as_mut().poll(context).is_pending() {
                            running.push(work);
                        }
                    }
                    Poll::Ready(None) if no_more_effects && running.is_empty() => {
                        return Poll::Ready(());
                    }
                    Poll::Ready(None) | Poll::Pending => break,
                }
            }
            if running.is_empty() && bus_ended.get() {
                return Poll::Ready(());
            }
            Poll::Pending
        })
        .await;
    }

    async fn start(
        &self,
        launch: Launch,
        connection: Option<&Connection>,
        log: &dyn Fn(&str),
    ) -> Outcome {
        // The bus ends the connection of whoever sends one, and with it the
        // theme and all other launches.
        if launch.has_nul() {
            return Err(Kind::BadText.into());
        }
        let app = launch.app.strip_suffix(".desktop").unwrap_or(&launch.app);
        let token = launch.token.as_deref();
        let How::Run {
            program,
            args,
            folder,
            terminal,
        } = launch.how
        else {
            let connection = connection.ok_or(Kind::NoBus)?;
            return activate(connection, app, token).await;
        };
        let environment = Arc::clone(&self.environment);
        let prepared = self
            .aside
            .run(move || prepare(&environment, program, args, folder, terminal))
            .await
            .map_err(|problem| match problem.kind {
                Kind::Unanswered => Kind::FilesUnanswered.into(),
                _ => problem,
            })??;
        if let Some(connection) = connection {
            let title = plain(&launch.title);
            let environment = &self.environment;
            match systemd::start(connection, app, &title, &prepared, environment, token).await {
                Ok(()) => return Ok(()),
                Err(Failure::Failed(problem)) => return Err(problem),
                Err(Failure::Refused(why)) => {
                    log(&format!("an application starts without systemd: {why}"));
                }
            }
        }
        let environment = Arc::clone(&self.environment);
        let token = launch.token;
        self.aside
            .run(move || direct::start(&prepared, &environment, token.as_deref()))
            .await?
            .map_err(|error| Problem::new(Kind::Failed(error.kind()), error))
    }
}

impl Launch {
    fn has_nul(&self) -> bool {
        let has = |bytes: &[u8]| bytes.contains(&0);
        let in_command = match &self.how {
            How::Run { program, args, .. } => std::iter::once(program)
                .chain(args)
                .any(|text| has(text.as_encoded_bytes())),
            How::Activate => false,
        };
        in_command
            || has(self.app.as_bytes())
            || self
                .token
                .as_ref()
                .is_some_and(|token| has(token.as_bytes()))
    }
}

/// systemd writes the title into a file as it is, where a new line would be
/// one more setting, and a backslash at the end would take the next one in.
fn plain(title: &str) -> String {
    let title: String = title
        .chars()
        .map(|char| if char.is_control() { ' ' } else { char })
        .take(LONGEST_TITLE)
        .collect();
    title.trim_end_matches('\\').to_owned()
}

/// Looks for the program before anything is started: systemd only says that a
/// job failed.
fn prepare(
    environment: &Environment,
    program: OsString,
    mut args: Vec<OsString>,
    folder: Option<PathBuf>,
    terminal: bool,
) -> Result<Prepared, Problem> {
    let mut name = program;
    let mut program = environment
        .program(&name)
        .ok_or_else(|| Problem::new(Kind::NoProgram, name.display()))?;
    if terminal {
        // What follows `--` is the program, whatever it is called.
        args.splice(0..0, ["--".into(), program.into_os_string()]);
        name = TERMINAL.into();
        program = environment.program(&name).ok_or(Kind::NoTerminal)?;
    }
    if direct::is_bare_script(&program) {
        // As shells and the C library do, but systemd does not.
        args.insert(0, program.into_os_string());
        name = "sh".into();
        program = "/bin/sh".into();
    }
    Ok(Prepared {
        program,
        name,
        args,
        folder: environment.folder(folder.as_deref()),
    })
}

/// Work that touches files, which can take forever with a network folder that
/// is gone. On the thread of the bus it would stop everything else.
#[derive(Default)]
struct Aside(Arc<AtomicUsize>);

/// One of the threads, for as long as it runs.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Aside {
    /// Whether `work` is done when this gives up on it is not known.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Problem> {
        let taken = self.0.fetch_add(1, Ordering::Relaxed);
        let place = Place(Arc::clone(&self.0));
        if taken >= MOST_ASIDE {
            // Not `Busy`: that is only said to whom the log is not told.
            return Err(Kind::FilesUnanswered.into());
        }
        let (sender, receiver) = async_channel::bounded(1);
        let run = move || {
            let result = work();
            drop(place);
            let _ = sender.try_send(result);
        };
        thread::Builder::new()
            .name("muelle-launch".into())
            .spawn(run)
            .map_err(|error| Problem::new(Kind::Failed(error.kind()), error))?;
        patient(async { receiver.recv().await.map_err(|_| closed()) })
            .await
            .map_err(|_| Kind::Unanswered.into())
    }
}

/// `org.freedesktop.Application` of the Desktop Entry specification.
async fn activate(connection: &Connection, app: &str, token: Option<&str>) -> Outcome {
    let refused = |error: zbus::Error| Problem::new(Kind::NotActivated, error);
    let name = WellKnownName::try_from(app).map_err(|error| refused(error.into()))?;
    let path = format!("/{}", app.replace('.', "/").replace('-', "_"));
    let mut platform: HashMap<&str, Value<'_>> = HashMap::new();
    if let Some(token) = token {
        for key in ["activation-token", "desktop-startup-id"] {
            platform.insert(key, token.into());
        }
    }
    let interface = Some("org.freedesktop.Application");
    let body = (platform,);
    let call = connection.call_method(Some(name), path, interface, "Activate", &body);
    match patient(call).await {
        // It has the message, and may only be slow to start.
        Err(zbus::Error::InputOutput(error)) if error.kind() == io::ErrorKind::TimedOut => Ok(()),
        Err(error @ zbus::Error::InputOutput(_)) => Err(Problem::new(Kind::BusGone, error)),
        result => result.map(drop).map_err(refused),
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    #[test]
    fn a_title_is_one_short_line() {
        assert_eq!(plain(r"a\b\\"), r"a\b");
        assert_eq!(plain("one\nX=two\r\0\u{85}é"), "one X=two   é");
        assert_eq!(plain(&"é".repeat(500)).chars().count(), LONGEST_TITLE);
    }

    #[test]
    fn the_text_of_a_problem_is_fit_for_the_log() {
        let problem = Problem::new(Kind::NoProgram, "/home/someone/secret".repeat(100));
        assert_eq!(problem.to_string(), "its program is not there");
        assert_eq!(problem.detail.len(), LONGEST_DETAIL);
        let problem = Problem::from(Kind::Failed(io::ErrorKind::NotFound));
        assert_eq!(problem.to_string(), "it does not run: entity not found");
    }

    /// The end of the dock, with a KWin that is slow and then hangs.
    #[test]
    fn the_end_waits_for_both_answers_together() {
        let (launches, _launches) = async_channel::bounded(1);
        let (sender, effects) = async_channel::bounded(2);
        let launcher = Launcher {
            launches,
            effects: sender,
        };
        let lamp = crate::MagicLamp::begin(&launcher);
        let kwin = thread::spawn(move || {
            let first = effects.recv_blocking().ok()?;
            thread::sleep(Duration::from_millis(200));
            first.done.send(true).ok()?;
            // Kept, and not answered.
            effects.recv_blocking().ok()
        });
        let start = std::time::Instant::now();
        lamp.end();
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(290), "{took:?}");
        assert!(took < Duration::from_millis(450), "{took:?}");
        let last = kwin.join().ok().flatten();
        assert_eq!(last.map(|effect| effect.new), Some("squash"));
    }

    #[test]
    fn it_goes_on_as_long_as_an_effect_may_come() {
        let (launches, receiver) = async_channel::bounded(1);
        let (sender, effects) = async_channel::bounded(1);
        let all = Launches {
            receiver,
            effects,
            environment: Arc::new(Environment::default()),
            aside: Aside::default(),
        };
        let ended = Cell::new(false);
        let mut work = pin!(all.start_all(None, &ended, &|_| {}));
        drop(launches);
        assert!(future::block_on(future::poll_once(work.as_mut())).is_none());
        drop(sender);
        assert!(future::block_on(future::poll_once(work.as_mut())).is_some());
    }

    #[test]
    fn work_that_hangs_is_left_and_does_not_pile_up() {
        let aside = Aside::default();
        let kind = |result: Result<bool, Problem>| result.map_err(|problem| problem.kind);
        let mut held = Vec::new();
        for _ in 0..MOST_ASIDE {
            let (hold, wait) = mpsc::channel::<()>();
            held.push(hold);
            let work = aside.run(move || wait.recv().is_ok());
            // Started, and given up like a launch when the bus ends.
            assert!(future::block_on(future::poll_once(work)).is_none());
        }
        assert_eq!(
            future::block_on(aside.run(|| true)),
            Err(Kind::FilesUnanswered.into())
        );
        drop(held);
        let mut result = Err(Kind::FilesUnanswered);
        for _ in 0..2000 {
            result = kind(future::block_on(aside.run(|| true)));
            if result.is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(result, Ok(true));
        let (_hold, wait) = mpsc::channel::<()>();
        let hangs = future::block_on(aside.run(move || wait.recv().is_ok()));
        assert_eq!(kind(hangs), Err(Kind::Unanswered));
    }
}
