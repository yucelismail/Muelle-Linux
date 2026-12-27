//! Draws each icon in a process of its own, which is this program again with
//! an argument that is not documented. A file that makes the drawing crash,
//! hang or take all memory then costs an icon and not the dock, and what
//! drawing leaves in memory is gone with the process.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::Path,
    process::{ExitCode, ExitStatus},
    sync::atomic::AtomicBool,
    time::Duration,
};

use super::{Icon, Refused};
use crate::{
    helper::{self, Limits, collect, confine},
    picture::Pixel,
};

/// `muelle-linux --draw-icon <side at rest> <largest side> <file>` writes the
/// pixels of both sizes to stdout.
pub const ARGUMENT: &str = "--draw-icon";

const LIMITS: Limits = Limits {
    memory: 512 * 1024 * 1024,
    cpu: 2,
    cpu_at_most: 2,
};
/// Also for a file system that does not answer, which takes no CPU time.
const PATIENCE: Duration = Duration::from_secs(3);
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
    if confine(LIMITS).is_err() {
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
    let written = icon
        .both([rest, largest])
        .iter()
        .try_for_each(|pixels| output.write_all(pixels.as_flattened()))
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

/// Why the process brought no icon.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("{0}")]
    Refused(Refused),
    #[error(transparent)]
    Helper(#[from] helper::Failure),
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
        let error = io::Error::from(io::ErrorKind::InvalidInput);
        return Err(helper::Failure::from(error).into());
    }
    let mut command = helper::command(ARGUMENT);
    command
        .arg(rest.to_string())
        .arg(largest.to_string())
        .arg(path);
    let sizes = [rest * rest, largest * largest];
    let expected = (sizes[0] + sizes[1]) * 4;
    let bytes = whole(collect(command, expected, PATIENCE, stop)?, expected)?;
    let pixels = bytes.as_chunks::<4>().0;
    // Laid over the plate, a color above its alpha would overflow.
    if pixels
        .iter()
        .any(|&[r, g, b, alpha]| r.max(g).max(b) > alpha)
    {
        return Err(helper::Failure::Output.into());
    }
    let (rest, largest) = pixels.split_at(sizes[0]);
    Ok([rest.to_vec(), largest.to_vec()])
}

/// The output, if that is `expected` bytes and the process ended well.
fn whole((bytes, status): (Vec<u8>, ExitStatus), expected: usize) -> Result<Vec<u8>, Failure> {
    if status.success() {
        return if bytes.len() == expected {
            Ok(bytes)
        } else {
            Err(helper::Failure::Output.into())
        };
    }
    let reason = status
        .code()
        .and_then(|code| usize::try_from(code - i32::from(FIRST_REASON)).ok())
        .and_then(|index| REASONS.get(index));
    Err(match reason {
        Some(&reason) => Failure::Refused(reason),
        None => helper::Failure::Ended(status).into(),
    })
}

#[cfg(test)]
mod tests;
