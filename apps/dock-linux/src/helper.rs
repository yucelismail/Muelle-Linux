//! What the dock has done by processes of their own: this program again with
//! an argument that is not documented. Whatever goes wrong with a file from
//! outside then costs a picture and not the dock, and what the work leaves in
//! memory is gone with the process.

use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{
        DumpableBehavior, Resource, Rlimit, Signal, getrlimit, set_dumpable_behavior,
        set_parent_process_death_signal, setrlimit,
    },
};

/// How long a request to stop may go unseen.
const GLANCE: Duration = Duration::from_millis(100);

/// How long the end of the dock waits for each of its threads. A folder can be
/// huge, or on a server that does not answer.
pub const END_WAIT: Duration = Duration::from_secs(2);

/// Waits for a thread that was told to stop, but not for ever: one that is left
/// behind ends with the program, and what it has started ends with it.
pub fn end(thread: JoinHandle<()>, what: &str, log: fn(&str)) {
    let start = Instant::now();
    while !thread.is_finished() && start.elapsed() < END_WAIT {
        thread::sleep(Duration::from_millis(2));
    }
    if thread.is_finished() {
        let _ = thread.join();
    } else {
        log(&format!(
            "the thread for the {what} does not end; it is left behind"
        ));
    }
}

/// Lets the dock hear how what it starts has ended. Whoever starts the dock
/// may have had that ignored, and a program inherits it: then an app that runs
/// counts as failed, and so does each picture. Before anything is started.
pub fn can_wait() {
    // SAFETY: it only sets what is the default, and runs no code of its own.
    unsafe {
        libc::signal(libc::SIGCHLD, libc::SIG_DFL);
    }
}

/// What a process may use.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Bytes of address space.
    pub memory: u64,
    /// Seconds of CPU time.
    pub cpu: u64,
    /// The same, past which nothing helps. Where it is larger, the end by
    /// `cpu` can be told from a crash and from being killed.
    pub cpu_at_most: u64,
}

/// For the process itself, before it opens anything.
pub fn confine(limits: Limits) -> rustix::io::Result<()> {
    // Not to be left behind by a dock that was killed.
    set_parent_process_death_signal(Some(Signal::KILL))?;
    // One that was killed before this line: nobody reads the output then.
    let stdout = io::stdout();
    let mut output = [PollFd::new(&stdout, PollFlags::empty())];
    poll(&mut output, Some(&Timespec::default()))?;
    if output[0].revents().contains(PollFlags::ERR) {
        return Err(rustix::io::Errno::PIPE);
    }
    // No core dump of a crash, and no other program of the user looks inside.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    for (resource, current, maximum) in [
        (Resource::As, limits.memory, limits.memory),
        (Resource::Cpu, limits.cpu, limits.cpu_at_most),
    ] {
        // A lower one that is there already cannot be raised.
        let there = getrlimit(resource).maximum.unwrap_or(maximum);
        let limit = Rlimit {
            current: Some(current.min(there)),
            maximum: Some(maximum.min(there)),
        };
        setrlimit(resource, limit)?;
    }
    Ok(())
}

/// Why the process brought nothing.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    /// Says nothing about the file.
    #[error("stopped")]
    Stopped,
    #[error("it took too long")]
    Late,
    #[error("drawing it failed: {0}")]
    Ended(ExitStatus),
    #[error("drawing it gave something else than pixels")]
    Output,
    /// Says nothing about the file either.
    #[error("the process that draws: {0}")]
    Process(#[from] io::Error),
}

/// This program with `argument`, and with nothing of the environment.
pub fn command(argument: &str) -> Command {
    // Also right after an update has replaced the file of the program.
    let mut command = bare("/proc/self/exe");
    command.arg(argument);
    command
}

fn bare(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env_clear().current_dir("/").stdin(Stdio::null());
    command
}

/// Ends the process on every way out, and leaves no zombie.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Does nothing to one that has ended and was waited for.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What the command writes, which is `most` bytes at most, and how it ended.
/// Waits for it: not on the thread of the docks.
pub fn collect(
    mut command: Command,
    most: usize,
    patience: Duration,
    stop: &AtomicBool,
) -> Result<(Vec<u8>, ExitStatus), Failure> {
    let deadline = Instant::now() + patience;
    // How long to wait for the next thing to happen.
    let glance = || {
        let left = deadline.saturating_duration_since(Instant::now());
        if stop.load(Ordering::Relaxed) {
            Err(Failure::Stopped)
        } else if left.is_zero() {
            Err(Failure::Late)
        } else {
            Ok(left.min(GLANCE))
        }
    };
    // Not even begun for a dock that ends.
    glance()?;
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut running = Running(command.spawn()?);
    let mut output = running.0.stdout.take().ok_or(Failure::Output)?;
    let mut bytes = Vec::new();
    let mut part = [0; 16 * 1024];
    loop {
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: glance()?.subsec_nanos().into(),
        };
        match poll(&mut [PollFd::new(&output, PollFlags::IN)], Some(&wait)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(Failure::Process(error.into())),
        }
        let count = output.read(&mut part)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&part[..count]);
        if bytes.len() > most {
            return Err(Failure::Output);
        }
    }
    // The end of the output comes a moment before that of the process.
    loop {
        if let Some(status) = running.0.try_wait()? {
            return Ok((bytes, status));
        }
        thread::sleep(glance()?.min(Duration::from_millis(1)));
    }
}

#[cfg(test)]
mod tests;
