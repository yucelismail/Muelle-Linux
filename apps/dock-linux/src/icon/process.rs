//! Draws each icon in a process of its own, which is this program again with
//! an argument that is not documented. A file that makes the drawing crash,
//! hang or take all memory then costs an icon and not the dock, and what
//! drawing leaves in memory is gone with the process.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::Path,
    process::{Child, Command, ExitCode, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{
        DumpableBehavior, Resource, Rlimit, Signal, getrlimit, set_dumpable_behavior,
        set_parent_process_death_signal, setrlimit,
    },
};

use super::{Icon, Refused};
use crate::picture::Pixel;

/// `muelle-linux --draw-icon <side at rest> <largest side> <file>` writes the
/// pixels of both sizes to stdout.
pub const ARGUMENT: &str = "--draw-icon";

const MEMORY: u64 = 512 * 1024 * 1024;
const CPU_SECONDS: u64 = 2;
/// Also for a file system that does not answer, which takes no CPU time.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long a request to stop may go unseen.
const GLANCE: Duration = Duration::from_millis(100);
/// Larger than any icon: 160 points on an output with a scale of 4.
const LARGEST: usize = 1024;

/// Exit codes from this one on are the reasons, in this order.
const FIRST_REASON: u8 = 10;
const REASONS: [Refused; 4] = [
    Refused::Unreadable,
    Refused::NotAFile,
    Refused::TooLarge,
    Refused::Broken,
];

/// An icon at rest and at its largest.
pub type Pair = [Vec<Pixel>; 2];

/// What the process does with the arguments after the first.
pub fn draw(arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let arguments: Vec<OsString> = arguments.collect();
    let [rest, largest, path] = arguments.as_slice() else {
        return ExitCode::from(2);
    };
    let (Some(rest), Some(largest)) = (side(rest), side(largest)) else {
        return ExitCode::from(2);
    };
    if confine().is_err() {
        return ExitCode::FAILURE;
    }
    let icon = match Icon::load(Path::new(path)) {
        Ok(icon) => icon,
        Err(reason) => {
            let index = REASONS.iter().position(|&known| known == reason);
            return ExitCode::from(FIRST_REASON + index.unwrap_or(0) as u8);
        }
    };
    let mut output = io::stdout().lock();
    let written = [rest, largest]
        .into_iter()
        .try_for_each(|side| output.write_all(icon.at(side).as_flattened()))
        .and_then(|()| output.flush());
    if written.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn side(argument: &OsStr) -> Option<usize> {
    let side = argument.to_str()?.parse().ok()?;
    (1..=LARGEST).contains(&side).then_some(side)
}

/// Before the file is opened.
fn confine() -> rustix::io::Result<()> {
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
    for (resource, most) in [(Resource::As, MEMORY), (Resource::Cpu, CPU_SECONDS)] {
        // A lower one that is there already cannot be raised.
        let most = Some(
            getrlimit(resource)
                .maximum
                .map_or(most, |now| now.min(most)),
        );
        let limit = Rlimit {
            current: most,
            maximum: most,
        };
        setrlimit(resource, limit)?;
    }
    Ok(())
}

/// Why the process brought no icon.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    /// Says nothing about the file.
    #[error("stopped")]
    Stopped,
    #[error("{0}")]
    Refused(Refused),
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

/// Has an icon drawn, and waits for it: not on the thread of the docks.
pub fn request(
    path: &Path,
    (rest, largest): (usize, usize),
    stop: &AtomicBool,
) -> Result<Pair, Failure> {
    if [rest, largest]
        .iter()
        .any(|side| !(1..=LARGEST).contains(side))
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    // Also right after an update has replaced the file of the program.
    let mut command = Command::new("/proc/self/exe");
    command
        .arg(ARGUMENT)
        .arg(rest.to_string())
        .arg(largest.to_string())
        .arg(path);
    let sizes = [rest * rest, largest * largest];
    let bytes = collect(command, (sizes[0] + sizes[1]) * 4, PATIENCE, stop)?;
    let pixels = bytes.as_chunks::<4>().0;
    // Laid over the plate, a color above its alpha would overflow.
    if pixels
        .iter()
        .any(|&[r, g, b, alpha]| r.max(g).max(b) > alpha)
    {
        return Err(Failure::Output);
    }
    let (rest, largest) = pixels.split_at(sizes[0]);
    Ok([rest.to_vec(), largest.to_vec()])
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

/// What the command writes, if that is `expected` bytes and it then ends well.
fn collect(
    mut command: Command,
    expected: usize,
    patience: Duration,
    stop: &AtomicBool,
) -> Result<Vec<u8>, Failure> {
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
    command
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut running = Running(command.spawn()?);
    let mut output = running.0.stdout.take().ok_or(Failure::Output)?;
    let mut bytes = Vec::with_capacity(expected);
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
        if bytes.len() > expected {
            return Err(Failure::Output);
        }
    }
    // The end of the output comes a moment before that of the process.
    let status = loop {
        if let Some(status) = running.0.try_wait()? {
            break status;
        }
        thread::sleep(glance()?.min(Duration::from_millis(1)));
    };
    if status.success() {
        return if bytes.len() == expected {
            Ok(bytes)
        } else {
            Err(Failure::Output)
        };
    }
    let reason = status
        .code()
        .and_then(|code| usize::try_from(code - i32::from(FIRST_REASON)).ok())
        .and_then(|index| REASONS.get(index));
    Err(reason.map_or(Failure::Ended(status), |&reason| Failure::Refused(reason)))
}

#[cfg(test)]
mod tests;
