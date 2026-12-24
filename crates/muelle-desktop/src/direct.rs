//! Starting a program without systemd.

use std::{
    fs::File,
    io::{self, Read},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

use crate::{
    Environment,
    launch::{Prepared, TOKENS},
};

/// What systemd tells the dock about itself, when the dock is a service. A
/// program that takes it for its own would speak in the dock's name.
const OWN: [&str; 17] = [
    "NOTIFY_SOCKET",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "LISTEN_PID",
    "LISTEN_PIDFDID",
    "LISTEN_FDS",
    "LISTEN_FDNAMES",
    "MAINPID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "SYSTEMD_EXEC_PID",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
    "FDSTORE",
    "CREDENTIALS_DIRECTORY",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
];

/// Starts the program in a session of its own and as nobody's child, so that
/// it outlives the dock and leaves no dead process behind. Returns once it
/// runs, or with the reason why it does not.
///
/// It stays in the dock's control group. Where the dock is a service and
/// systemd still has refused, stopping that service ends the program too.
///
/// The standard library clears the signals that the dock blocks.
pub(crate) fn start(
    prepared: &Prepared,
    environment: &Environment,
    token: Option<&str>,
) -> io::Result<()> {
    let mut command = Command::new(&prepared.program);
    command
        .arg0(&prepared.name)
        .args(&prepared.args)
        .current_dir(&prepared.folder)
        .envs(environment.variables())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in environment.missing().chain(OWN) {
        command.env_remove(name);
    }
    for name in TOKENS {
        match token {
            Some(token) => command.env(name, token),
            None => command.env_remove(name),
        };
    }
    // SAFETY: only system calls, and nothing that allocates or locks.
    unsafe {
        command.pre_exec(detach);
    }
    // The child itself ends in `detach`, so this does not wait for the
    // program. An error of the program's start arrives through `spawn`.
    command.spawn()?.wait().map(drop)
}

/// In the new process: it goes on as its own child, which does not lead the
/// session and so can never get a terminal.
fn detach() -> io::Result<()> {
    // SAFETY: plain system calls without pointers. `_exit` runs nothing of
    // the dock's that is meant for its end.
    unsafe {
        if libc::setsid() == -1 {
            return Err(io::Error::last_os_error());
        }
        match libc::fork() {
            -1 => Err(io::Error::last_os_error()),
            0 => Ok(()),
            _ => libc::_exit(0),
        }
    }
}

/// Whether the file is a shell script that does not say so with `#!`. Text
/// has no zero bytes, and whatever else can be run has some at its start.
pub(crate) fn is_bare_script(program: &Path) -> bool {
    let mut start = Vec::new();
    let read = File::open(program).and_then(|file| file.take(128).read_to_end(&mut start));
    read.is_ok() && !start.is_empty() && !start.starts_with(b"#!") && !start.contains(&0)
}
