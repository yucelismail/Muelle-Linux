//! Starting a program without systemd.

use std::{
    io,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

use crate::{
    Environment,
    launch::{Prepared, TOKENS},
};

/// Starts the program in a session of its own and as nobody's child, so that
/// it outlives the dock and leaves no dead process behind. Returns once it
/// runs, or with the reason why it does not.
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
