//! Finds the application of a window.
//!
//! cargo run -p muelle-xdg --example match -- <app_id or WM_CLASS> [pid]
//!
//! With a pid, the process's program and command line are read from `/proc`,
//! as the dock does when the window system gives one.

use std::{env, fs, path::PathBuf, process::ExitCode};

use muelle_xdg::{AppMatcher, BaseDirs, Locale, Window, installed};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(app_id) = args.next() else {
        eprintln!("usage: match <app_id or WM_CLASS> [pid]");
        return ExitCode::FAILURE;
    };
    let pid = match args.next().map(|pid| pid.parse::<u32>()) {
        None => None,
        Some(Ok(pid)) => Some(pid),
        Some(Err(_)) => {
            eprintln!("the pid must be a number");
            return ExitCode::FAILURE;
        }
    };
    let exe: Option<PathBuf> = pid
        .as_ref()
        .and_then(|pid| fs::read_link(format!("/proc/{pid}/exe")).ok());
    let command_line: Vec<String> = pid
        .as_ref()
        .and_then(|pid| fs::read(format!("/proc/{pid}/cmdline")).ok())
        .map(|bytes| {
            bytes
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect()
        })
        .unwrap_or_default();

    let entries = installed(&BaseDirs::from_env(), &Locale::from_env());
    let matcher = AppMatcher::new(&entries);
    let window = Window {
        app_id: &app_id,
        exe: exe.as_deref(),
        args: &command_line,
    };
    match matcher.find(window) {
        Some(found) => {
            let name = entries
                .get(found.id)
                .map_or("", |entry| entry.name.as_str());
            println!("{}\t{name}\t{:?}", found.id, found.rule);
            ExitCode::SUCCESS
        }
        None => {
            println!("no application");
            ExitCode::FAILURE
        }
    }
}
