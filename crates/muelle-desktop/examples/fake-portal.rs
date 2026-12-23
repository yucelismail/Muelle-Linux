//! A stand-in for the settings portal, for the tests and the measurements.
//! Run it on a bus of its own, never on the user's.
//!
//! It takes the address of the bus from `DBUS_SESSION_BUS_ADDRESS` and
//! commands from stdin, and answers each with one line on stdout:
//!
//! - `set NAMESPACE KEY TYPE VALUE`: changes a value and tells it. TYPE is
//!   `u`, `s` or `ddd` (three numbers).
//! - `put ...`: the same without telling.
//! - `tell ...`: only tells, so that the signal lies.
//! - `hold`: `ReadAll` takes its answer, but does not send it.
//! - `release`: sends what was held.
//! - `fail LENGTH`: from now on `ReadAll` fails, with a text of that length.
//! - `reads`: answers with the number of `ReadAll` calls so far.
//! - `starters`: how many of them would have started a portal that was not
//!   there.
//! - `forge NAME`: tells the program with this unique name alone that the
//!   portal has ended, as only the bus itself should.
//! - `whisper NAME`: tells that program alone that the color scheme changed.
//! - `icons`: tells every program that KDE's icons changed, as KDE's settings
//!   do, past the portal.
//! - `own`: takes the portal's name, after a start with `-`.
//! - `quit`, or the end of stdin: ends.
//!
//! An argument is the bus name to take instead of the portal's, or `-` for
//! none yet.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        collections::HashMap,
        future::poll_fn,
        io::{self, Write},
        sync::{Arc, Mutex, MutexGuard, PoisonError},
        task::{Poll, Waker},
    };

    use muelle_desktop::Settings;
    use zbus::{
        block_on, interface,
        message::{Flags, Header},
        zvariant::{OwnedValue, Value},
    };

    const NAME: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";

    #[derive(Default)]
    struct State {
        settings: Settings,
        reads: usize,
        starters: usize,
        held: bool,
        /// The text of the error to answer with.
        failure: Option<String>,
        waiting: Vec<Waker>,
    }

    #[derive(Clone, Default)]
    struct Portal(Arc<Mutex<State>>);

    impl Portal {
        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    #[interface(name = "org.freedesktop.portal.Settings")]
    impl Portal {
        async fn read_all(
            &self,
            namespaces: Vec<String>,
            #[zbus(header)] header: Header<'_>,
        ) -> zbus::fdo::Result<Settings> {
            let starts = !header.primary().flags().contains(Flags::NoAutoStart);
            let answer = {
                let mut state = self.state();
                state.reads += 1;
                state.starters += usize::from(starts);
                let asked = |name: &String| namespaces.contains(name);
                let found = state.settings.iter().filter(|(name, _)| asked(name));
                found
                    .map(|(name, keys)| (name.clone(), keys.clone()))
                    .collect()
            };
            poll_fn(|context| {
                let mut state = self.state();
                if state.held {
                    state.waiting.push(context.waker().clone());
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
            match self.state().failure.clone() {
                Some(text) => Err(zbus::fdo::Error::Failed(text)),
                None => Ok(answer),
            }
        }
    }

    pub fn main() -> Result<(), Box<dyn std::error::Error>> {
        let name = std::env::args().nth(1);
        let portal = Portal::default();
        let mut connection =
            zbus::connection::Builder::session()?.serve_at(PATH, portal.clone())?;
        let name = name.as_deref().unwrap_or(NAME);
        if name != "-" {
            connection = connection.name(name)?;
        }
        let connection = block_on(connection.build())?;
        answer("ready")?;
        for line in io::stdin().lines() {
            let line = line?;
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.as_slice() {
                [how @ ("set" | "put" | "tell"), namespace, key, rest @ ..] => {
                    let value = value(rest)?;
                    if *how != "tell" {
                        portal
                            .state()
                            .settings
                            .entry((*namespace).to_owned())
                            .or_insert_with(HashMap::new)
                            .insert((*key).to_owned(), value.clone());
                    }
                    if *how != "put" {
                        block_on(connection.emit_signal(
                            None::<&str>,
                            PATH,
                            "org.freedesktop.portal.Settings",
                            "SettingChanged",
                            &(namespace, key, value),
                        ))?;
                    }
                    answer("done")?;
                }
                ["hold"] => {
                    portal.state().held = true;
                    answer("done")?;
                }
                ["fail", length] => {
                    portal.state().failure = Some("x".repeat(length.parse()?));
                    answer("done")?;
                }
                ["release"] => {
                    let mut state = portal.state();
                    state.held = false;
                    let waiting = std::mem::take(&mut state.waiting);
                    drop(state);
                    waiting.into_iter().for_each(Waker::wake);
                    answer("done")?;
                }
                ["reads"] => {
                    let reads = portal.state().reads;
                    answer(&reads.to_string())?;
                }
                ["starters"] => {
                    let starters = portal.state().starters;
                    answer(&starters.to_string())?;
                }
                ["forge", target] => {
                    block_on(connection.emit_signal(
                        Some(*target),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "NameOwnerChanged",
                        &(NAME, ":1.0", ""),
                    ))?;
                    answer("done")?;
                }
                ["whisper", target] => {
                    block_on(connection.emit_signal(
                        Some(*target),
                        PATH,
                        "org.freedesktop.portal.Settings",
                        "SettingChanged",
                        &(
                            "org.freedesktop.appearance",
                            "color-scheme",
                            Value::from(2_u32),
                        ),
                    ))?;
                    answer("done")?;
                }
                ["icons"] => {
                    block_on(connection.emit_signal(
                        None::<&str>,
                        "/KIconLoader",
                        "org.kde.KIconLoader",
                        "iconChanged",
                        &(0_i32,),
                    ))?;
                    answer("done")?;
                }
                ["own"] => {
                    block_on(connection.request_name(NAME))?;
                    answer("done")?;
                }
                ["quit"] => break,
                _ => return Err(format!("unknown command: {line}").into()),
            }
        }
        Ok(())
    }

    /// Whoever reads this waits for the line.
    fn answer(text: &str) -> io::Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{text}")?;
        out.flush()
    }

    fn value(words: &[&str]) -> Result<OwnedValue, Box<dyn std::error::Error>> {
        let value = match words {
            ["u", number] => Value::from(number.parse::<u32>()?),
            ["s", text] => Value::from(*text),
            ["ddd", red, green, blue] => Value::from((
                red.parse::<f64>()?,
                green.parse::<f64>()?,
                blue.parse::<f64>()?,
            )),
            _ => return Err(format!("unknown value: {words:?}").into()),
        };
        Ok(value.try_into_owned()?)
    }
}
