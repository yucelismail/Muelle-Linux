//! Muelle for Linux. For now a dock with the icons of the pinned and the open
//! apps, which starts and switches between them (plan-linux.md §11, Phase 3).

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod apps;
#[cfg(target_os = "linux")]
mod badge;
#[cfg(target_os = "linux")]
mod bounce;
#[cfg(target_os = "linux")]
mod click;
#[cfg(target_os = "linux")]
mod drag;
#[cfg(target_os = "linux")]
mod first;
#[cfg(target_os = "linux")]
mod frame;
#[cfg(target_os = "linux")]
mod group;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(target_os = "linux")]
mod icon;
#[cfg(target_os = "linux")]
mod label;
#[cfg(target_os = "linux")]
mod launch;
#[cfg(target_os = "linux")]
mod log;
#[cfg(target_os = "linux")]
mod memory;
#[cfg(target_os = "linux")]
mod menu;
#[cfg(target_os = "linux")]
mod palette;
#[cfg(target_os = "linux")]
mod picture;
#[cfg(target_os = "linux")]
mod plate;
#[cfg(target_os = "linux")]
mod previews;
#[cfg(target_os = "linux")]
mod proc;
#[cfg(target_os = "linux")]
mod tile;
#[cfg(target_os = "linux")]
mod watch;
#[cfg(target_os = "linux")]
mod worker;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    use calloop::signals::{Signal, Signals};

    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let is = |argument: &str| first.as_deref() == Some(argument.as_ref());
    let draws_icon = is(icon::process::ARGUMENT);
    let draws_labels = is(label::process::ARGUMENT);
    if first.is_some() && !draws_icon && !draws_labels {
        say("usage: muelle-linux");
        return ExitCode::from(2);
    }
    // Before the log: its folder would belong to root afterwards, and the
    // user's own dock could not write there.
    if rustix::process::geteuid().is_root() {
        say("muelle-linux: refusing to run as root; start it as your own user");
        return ExitCode::FAILURE;
    }
    if draws_icon {
        return icon::process::draw(arguments);
    }
    if draws_labels {
        return label::process::draw(arguments);
    }
    memory::keep_little();
    helper::can_wait();
    // Before the first log line: it starts a thread, and a signal that some
    // thread does not block would end the process there, without cleanup.
    let signals = match Signals::new(&[Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP]) {
        Ok(signals) => signals,
        Err(error) => {
            say(&format!("muelle-linux: cannot watch for signals: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "?".to_owned());
    log::line(&format!(
        "process started, version {}; desktop {desktop}",
        env!("CARGO_PKG_VERSION")
    ));
    let code = match app::run(signals) {
        Ok(()) => {
            log::line("process ended");
            ExitCode::SUCCESS
        }
        Err(error) => {
            let text = format!("{error:#}");
            log::line(&text);
            // The reason must reach whoever started the dock by hand, also
            // when stderr is a pipe or a file; the log itself then skips it.
            if !log::echoes() {
                say(&format!("muelle: {}", log::clean(&text)));
            }
            ExitCode::FAILURE
        }
    };
    log::flush();
    code
}

/// Not `eprintln!`: it panics, and changes the exit code, when stderr cannot
/// be written.
#[cfg(target_os = "linux")]
fn say(text: &str) {
    use std::io::Write;

    let _ = writeln!(std::io::stderr(), "{text}");
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only");
    std::process::exit(1);
}
