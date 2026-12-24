//! Starting applications, on the thread and the connection that also follow
//! the theme (D-05).

use std::{
    ffi::OsString,
    future::{Future, poll_fn},
    io,
    path::PathBuf,
    pin::{Pin, pin},
    task::Poll,
    thread,
};

use async_channel::{Receiver, Sender};
use futures_lite::{Stream, future};
use zbus::{Connection, names::WellKnownName, zvariant::Value};

use crate::{
    Bus, Environment, Theme, direct,
    portal::{self, LONGEST_ERROR, patient},
    systemd::{self, Failure},
};

/// How many launches may wait, and how many may be under way at once.
const MOST: usize = 8;
/// Where programs look for the token that lets their window come to the
/// front: Wayland's name for it, and the older one of X11.
pub(crate) const TOKENS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
const TERMINAL: &str = "xdg-terminal-exec";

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

/// The reason is for the log.
pub type Outcome = Result<(), String>;

/// A program that was found, and all that it is started with.
#[derive(Debug)]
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
            tell(Err("the session bus is gone".to_owned()));
        }
    }
}

/// Hands launches to the thread of [`serve`].
#[derive(Clone)]
pub struct Launcher(Sender<(Launch, Answer)>);

impl Launcher {
    /// Never waits. `tell` is called once, usually on the other thread: when
    /// the program runs or the application has answered, or with the reason
    /// why not. When too many launches wait, that is before this returns.
    /// It may take several seconds, and success does not mean a window.
    pub fn start(&self, launch: Launch, tell: impl FnOnce(Outcome) + Send + 'static) {
        let answer = Answer(Some(Box::new(tell)));
        if let Err(error) = self.0.try_send((launch, answer)) {
            let reason = if error.is_full() {
                "too many launches at once"
            } else {
                "launches have ended"
            };
            error.into_inner().1.give(Err(reason.to_owned()));
        }
    }
}

/// The other end of a [`Launcher`].
pub(crate) struct Launches {
    receiver: Receiver<(Launch, Answer)>,
    environment: Environment,
}

/// Like [`watch`](crate::watch), and also starts applications. Without a bus
/// and after its end they are started without systemd; the thread stays until
/// the last [`Launcher`] is dropped.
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
    let launches = Launches {
        receiver,
        environment,
    };
    let run = move || {
        if let Some(bus) = bus {
            let end = future::block_on(portal::follow(&bus, on_theme, &log, Some(&launches)));
            if let Err(error) = end {
                log(&format!("no more news of the desktop's theme: {error}"));
            }
        } else {
            drop(on_theme);
        }
        future::block_on(launches.start_all(None, &log));
    };
    thread::Builder::new()
        .name("muelle-dbus".into())
        .spawn(run)?;
    Ok(Launcher(sender))
}

impl Launches {
    /// Ends when every [`Launcher`] is gone and nothing is under way.
    pub(crate) async fn start_all(&self, connection: Option<&Connection>, log: &dyn Fn(&str)) {
        let mut waiting = pin!(self.receiver.clone());
        let mut running: Vec<Pin<Box<dyn Future<Output = ()> + '_>>> = Vec::new();
        poll_fn(|context| {
            running.retain_mut(|work| work.as_mut().poll(context).is_pending());
            while running.len() < MOST {
                match waiting.as_mut().poll_next(context) {
                    Poll::Ready(Some((launch, answer))) => {
                        let mut work = Box::pin(async move {
                            let outcome = self.start(&launch, connection, log).await;
                            if let Err(error) = &outcome {
                                log(&short(&format!("cannot start {}: {error}", launch.app)));
                            }
                            answer.give(outcome);
                        });
                        if work.as_mut().poll(context).is_pending() {
                            running.push(work);
                        }
                    }
                    Poll::Ready(None) if running.is_empty() => return Poll::Ready(()),
                    Poll::Ready(None) | Poll::Pending => break,
                }
            }
            Poll::Pending
        })
        .await;
    }

    async fn start(
        &self,
        launch: &Launch,
        connection: Option<&Connection>,
        log: &dyn Fn(&str),
    ) -> Outcome {
        let app = launch.app.strip_suffix(".desktop").unwrap_or(&launch.app);
        let token = launch.token.as_deref();
        let Some(prepared) = self.prepare(&launch.how)? else {
            let connection = connection.ok_or("there is no session bus")?;
            return activate(connection, app, token).await;
        };
        if let Some(connection) = connection {
            let title = &launch.title;
            let environment = &self.environment;
            match systemd::start(connection, app, title, &prepared, environment, token).await {
                Ok(()) => return Ok(()),
                Err(Failure::Failed(error)) => return Err(short(&error)),
                Err(Failure::Refused(error)) => {
                    log(&short(&format!("{app} starts without systemd: {error}")));
                }
            }
        }
        direct::start(&prepared, &self.environment, token)
            .map_err(|error| format!("{}: {error}", prepared.program.display()))
    }

    /// Looks for the program before anything is started: systemd only says
    /// that a job failed. `None` when there is no program to run.
    fn prepare(&self, how: &How) -> Result<Option<Prepared>, String> {
        let How::Run {
            program,
            args,
            folder,
            terminal,
        } = how
        else {
            return Ok(None);
        };
        let find = |name: &OsString| {
            let missing = || format!("there is no program {}", name.display());
            self.environment.program(name).ok_or_else(missing)
        };
        let mut prepared = Prepared {
            program: find(program)?,
            name: program.clone(),
            args: args.clone(),
            folder: self.environment.folder(folder.as_deref()),
        };
        if *terminal {
            // What follows `--` is the program, whatever it is called.
            let inside = ["--".into(), prepared.program.into_os_string()];
            prepared.args.splice(0..0, inside);
            prepared.name = TERMINAL.into();
            prepared.program = find(&prepared.name)?;
        }
        Ok(Some(prepared))
    }
}

/// `org.freedesktop.Application` of the Desktop Entry specification.
async fn activate(connection: &Connection, app: &str, token: Option<&str>) -> Outcome {
    let name = WellKnownName::try_from(app).map_err(|error| short(&error.to_string()))?;
    let path = format!("/{}", app.replace('.', "/").replace('-', "_"));
    let platform: Vec<(&str, Value<'_>)> = match token {
        Some(token) => ["activation-token", "desktop-startup-id"]
            .map(|key| (key, token.into()))
            .into(),
        None => Vec::new(),
    };
    let platform: std::collections::HashMap<_, _> = platform.into_iter().collect();
    let interface = Some("org.freedesktop.Application");
    let body = (platform,);
    let call = connection.call_method(Some(name), path, interface, "Activate", &body);
    match patient(call).await {
        // It has the message, and may only be slow to start.
        Err(zbus::Error::InputOutput(error)) if error.kind() == io::ErrorKind::TimedOut => Ok(()),
        result => result.map(drop).map_err(|error| short(&error.to_string())),
    }
}

/// The text may be any program's.
fn short(text: &str) -> String {
    text.chars().take(LONGEST_ERROR).collect()
}
