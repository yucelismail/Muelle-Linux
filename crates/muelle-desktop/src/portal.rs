//! The theme from the settings portal (`org.freedesktop.portal.Settings`),
//! now and whenever it changes.
//!
//! The value in a change signal is not used: the portal joins several
//! backends, and passes on the signal of one whose value another one
//! overrides. A signal only means that the settings are to be read again.
//!
//! KDE's portal has a new icon theme at once, but does not tell it (6.6.7).
//! So the signal that KDE's own programs use for it is heard too.

use std::{
    cell::Cell,
    future::Future,
    io,
    pin::pin,
    thread,
    time::{Duration, Instant},
};

use async_io::Timer;
use futures_lite::{
    StreamExt,
    future::{self, or, poll_once},
};
use zbus::{
    Connection, Message, MessageStream,
    connection::Builder,
    message::Type,
    proxy::{CacheProperties, MethodFlags, Proxy},
};

use crate::{
    Bus, Settings, Theme,
    launch::Launches,
    theme::{APPEARANCE, ICON_THEMES},
};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
pub(crate) const BUS: &str = "org.freedesktop.DBus";
pub(crate) const BUS_PATH: &str = "/org/freedesktop/DBus";
const KDE_ICONS: &str = "org.kde.KIconLoader";
/// How many messages may wait. They are taken all the time, and any program
/// can send some that hold open files.
const WAITING: usize = 8;
/// The longest wait for one answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// How much of the text of an error counts, in characters.
const LONGEST_ERROR: usize = 256;
/// Between two readings: any program can send the signal for new icons, as
/// often as it likes.
const PACE: Duration = Duration::from_millis(100);

/// Calls `on_theme` with the desktop's theme, and again after each change,
/// on a thread of its own; with `None` when it cannot be read, such as
/// without a portal, for whoever waits for the first answer. The thread ends
/// when the bus is gone, and drops `on_theme`; there is no second connection.
///
/// Signals that must not end the process are to be blocked before.
///
/// # Errors
///
/// When the thread cannot be started.
pub fn watch(
    bus: Bus,
    on_theme: impl Fn(Option<Theme>) + Send + 'static,
    log: impl Fn(&str) + Send + 'static,
) -> io::Result<()> {
    let run = move || {
        if let Err(error) = future::block_on(follow(&bus, on_theme, &log, None)) {
            log(&format!("no more news of the desktop's theme: {error}"));
        }
    };
    thread::Builder::new()
        .name("muelle-dbus".into())
        .spawn(run)
        .map(drop)
}

/// Also starts what `launches` brings, on the same connection.
pub(crate) async fn follow(
    bus: &Bus,
    on_theme: impl Fn(Option<Theme>),
    log: &dyn Fn(&str),
    launches: Option<&Launches>,
) -> zbus::Result<()> {
    let connection = Builder::async_io_unix_stream(bus.connect()?)
        .internal_executor(false)
        .max_queued(WAITING);
    let connection = patient(connection.build()).await?;
    let executor = connection.executor().clone();
    // The connection's own work, which would otherwise get one more thread.
    let drive = || async {
        loop {
            executor.tick().await;
        }
    };
    let bus_ended = Cell::new(false);
    let mut launching = pin!(async {
        if let Some(launches) = launches {
            launches.start_all(Some(&connection), &bus_ended, log).await;
        }
    });
    let mut launched = false;
    // Without launches there is still the theme.
    let launching_meanwhile = async {
        launching.as_mut().await;
        launched = true;
        future::pending().await
    };
    let following = async {
        let error = match read_and_wait(&connection, on_theme, log).await {
            Err(error) if launches.is_some() && !lost(&error) => error,
            result => return result,
        };
        // The bus is still there for the launches.
        log(&format!("no more news of the desktop's theme: {error}"));
        for rule in rules() {
            let ended =
                connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "RemoveMatch", &rule);
            // Those that were never added are not there to remove.
            let _ = patient(ended).await;
        }
        let mut messages = MessageStream::from(&connection);
        while let Some(message) = messages.next().await {
            message?;
        }
        Err(closed())
    };
    let end = or(or(following, drive()), launching_meanwhile).await;
    if !launched {
        // Those under way may be past the bus, or go on without it. Each has
        // its own limit of time.
        bus_ended.set(true);
        let rest = async {
            launching.await;
            Ok(())
        };
        let _ = or(rest, drive()).await;
    }
    // What launches left to the executor holds the connection, and the
    // connection holds the executor. Without this neither would ever go.
    let rest = async {
        while !executor.is_empty() {
            executor.tick().await;
        }
    };
    or(rest, async {
        Timer::after(PACE).await;
    })
    .await;
    end
}

async fn read_and_wait(
    connection: &Connection,
    on_theme: impl Fn(Option<Theme>),
    log: impl Fn(&str),
) -> zbus::Result<()> {
    let mut news = News {
        messages: MessageStream::from(connection),
        stale: true,
        running: true,
        told: false,
    };
    for rule in rules() {
        let subscribed = connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "AddMatch", &rule);
        news.during(patient(subscribed)).await??;
    }
    let portal: Proxy<'_> = zbus::proxy::Builder::new(connection)
        .destination(PORTAL)?
        .path(PATH)?
        .interface(INTERFACE)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let namespaces = [APPEARANCE, ICON_THEMES[0].0, ICON_THEMES[1].0];
    let wanted = (namespaces.as_slice(),);
    // Only the first reading may start the portal. One that has ended is not
    // needed before some other program starts it.
    let mut flags = None;
    let mut last = None;
    let mut read: Option<Instant> = None;
    let mut failure = None;
    news.drain().await?;
    if !news.stale {
        // It ended just now, and may never come back. Whoever waits for the
        // first answer is not to wait for that.
        on_theme(None);
        log("cannot read the desktop's theme: the portal has ended");
    }
    loop {
        news.gather().await?;
        if let Some(rest) = read.and_then(|read| PACE.checked_sub(read.elapsed())) {
            news.during(Timer::after(rest)).await?;
            // The portal may have ended meanwhile.
            if !news.stale {
                continue;
            }
        }
        news.stale = false;
        news.told = false;
        let answer = portal.call_with_flags::<_, _, Settings>(
            "ReadAll",
            flags.into_iter().collect(),
            &wanted,
        );
        flags = Some(MethodFlags::NoAutoStart);
        match news.during(patient(answer)).await? {
            Ok(settings) => {
                failure = None;
                let theme = Theme::read(&settings.unwrap_or_default());
                if last.as_ref() != Some(&theme) {
                    on_theme(Some(theme.clone()));
                    last = Some(theme);
                }
            }
            Err(error) if lost(&error) => return Err(error),
            Err(error) => {
                // Nobody tells of a portal that was never there. A newer word
                // from the bus counts more than this answer.
                if absent(&error) && !news.told {
                    news.running = false;
                    news.stale = false;
                }
                // It is kept, and the text may be any program's.
                let error: String = error.to_string().chars().take(LONGEST_ERROR).collect();
                if failure.as_ref() != Some(&error) {
                    on_theme(None);
                    log(&format!("cannot read the desktop's theme: {error}"));
                    failure = Some(error);
                }
            }
        }
        read = Some(Instant::now());
        while !news.stale {
            news.next().await?;
        }
    }
}

/// What the bus is to send. The filters keep the other settings of GNOME and
/// the other programs on the bus from waking the dock.
fn rules() -> Vec<String> {
    let changed = format!(
        "type='signal',sender='{PORTAL}',path='{PATH}',interface='{INTERFACE}',\
         member='SettingChanged'"
    );
    let mut rules = vec![
        format!(
            "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',\
             arg0='{PORTAL}'"
        ),
        format!("{changed},arg0='{APPEARANCE}'"),
        // From whichever program changed them.
        format!("type='signal',path='/KIconLoader',interface='{KDE_ICONS}',member='iconChanged'"),
    ];
    for (namespace, key) in ICON_THEMES {
        rules.push(format!("{changed},arg0='{namespace}',arg1='{key}'"));
    }
    rules
}

/// What the signals so far mean.
struct News {
    messages: MessageStream,
    /// The settings are to be read again.
    stale: bool,
    /// Whether the portal runs, as far as is known.
    running: bool,
    /// The bus has said so since the last reading began.
    told: bool,
}

impl News {
    /// Waits for one message. An error means that the bus is gone.
    async fn next(&mut self) -> zbus::Result<()> {
        let message = self.messages.next().await.ok_or_else(closed)??;
        self.take(&message);
        Ok(())
    }

    fn take(&mut self, message: &Message) {
        let header = message.header();
        if header.message_type() != Type::Signal {
            return;
        }
        // Any program can send a signal to this connection alone, past the
        // rules. The bus writes the sender, so that one is true.
        let sender = header.sender().map(|sender| sender.as_str());
        let alone = header.destination().is_some();
        let interface = header.interface().map(|interface| interface.as_str());
        let member = header.member().map(|member| member.as_str());
        match (interface, member) {
            (Some(INTERFACE), Some("SettingChanged")) | (Some(KDE_ICONS), Some("iconChanged"))
                if !alone =>
            {
                self.stale = self.running;
            }
            (Some(BUS), Some("NameOwnerChanged")) if sender == Some(BUS) => {
                let body = message.body();
                if let Ok((PORTAL, _, owner)) = body.deserialize::<(&str, &str, &str)>() {
                    self.told = true;
                    self.running = !owner.is_empty();
                    self.stale = self.running;
                }
            }
            _ => {}
        }
    }

    /// Takes the messages that have already arrived, without waiting.
    async fn drain(&mut self) -> zbus::Result<()> {
        while let Some(result) = poll_once(self.next()).await {
            result?;
        }
        Ok(())
    }

    /// The same, and after that something is to be read, now or later.
    async fn gather(&mut self) -> zbus::Result<()> {
        loop {
            self.drain().await?;
            if self.stale {
                return Ok(());
            }
            self.next().await?;
        }
    }

    /// Runs `work` and meanwhile keeps taking messages: the connection stops
    /// reading, also the answer that `work` waits for, once too many are
    /// left waiting. The outer error means that the bus is gone.
    async fn during<T>(&mut self, work: impl Future<Output = T>) -> zbus::Result<T> {
        or(async { Ok(work.await) }, async {
            loop {
                self.next().await?;
            }
        })
        .await
    }
}

/// Whether the bus is gone, and not only an answer late.
fn lost(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::InputOutput(error) if error.kind() != io::ErrorKind::TimedOut)
}

/// Whether nobody has the portal's name.
fn absent(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, ..) = error else {
        return false;
    };
    matches!(
        name.as_str(),
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner"
    )
}

pub(crate) fn closed() -> zbus::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the session bus is gone").into()
}

/// Gives up on an answer that does not come.
pub(crate) async fn patient<T>(answer: impl Future<Output = zbus::Result<T>>) -> zbus::Result<T> {
    or(answer, async {
        Timer::after(PATIENCE).await;
        Err(io::Error::new(io::ErrorKind::TimedOut, "no answer").into())
    })
    .await
}
