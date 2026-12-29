//! Has all names drawn at once by a process of its own (`helper`).

use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, Write},
    os::unix::process::ExitStatusExt,
    process::{ExitCode, ExitStatus},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use muelle_xdg::Locale;
use rustix::fs::{MemfdFlags, memfd_create};

use super::{
    Patch, Text,
    fontconfig::Fontconfig,
    text::{self, Writer},
};
use crate::helper::{self, Limits, collect, confine};

/// `muelle-linux --draw-labels <scale in 120ths>` writes the pictures of the
/// names in stdin to stdout. Not of arguments: every user of the computer can
/// read those, and the title of a window may be nobody's business.
pub const ARGUMENT: &str = "--draw-labels";

/// More time than for an icon: fontconfig may have to make its cache first.
const LIMITS: Limits = Limits {
    memory: 512 * 1024 * 1024,
    cpu: 10,
    cpu_at_most: 11,
};
const PATIENCE: Duration = Duration::from_secs(15);
/// For all pictures of one call. Names past it are left for the next one; only
/// a picture that is larger by itself is none.
const BYTES: usize = 1024 * 1024;
/// At once.
const NAMES: usize = 256;
/// Names that are tried one by one after a crash.
pub const TRIES: usize = 8;
/// Six numbers of two bytes before each picture: its size, then the place and
/// the size of its colors. All are 0 where there is no picture.
const HEADER: usize = 12;

const NO_FONTCONFIG: u8 = 10;
const NO_FONT: u8 = 11;
/// What Rust ends with after a panic, where that does not abort.
const PANIC: i32 = 101;

/// What the process does with the arguments after the first.
pub fn draw(mut arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let Some(scale) = arguments.next().as_deref().and_then(scale) else {
        return ExitCode::from(2);
    };
    if confine(LIMITS).is_err() {
        return ExitCode::FAILURE;
    }
    let Some(fontconfig) = Fontconfig::open() else {
        return ExitCode::from(NO_FONTCONFIG);
    };
    let language = text::language(Locale::from_env().tags().first().map(String::as_str));
    let Some(mut writer) = Writer::new(fontconfig, language, scale) else {
        return ExitCode::from(NO_FONT);
    };
    let mut names = Vec::new();
    if io::stdin().lock().read_to_end(&mut names).is_err() {
        return ExitCode::FAILURE;
    }
    let mut output = Vec::new();
    let mut left = BYTES;
    for name in taken_apart(&names) {
        let text = name.and_then(|name| writer.write(name));
        if !append(&mut output, text, &mut left) {
            break;
        }
    }
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(&output)
        .and_then(|()| stdout.flush())
        .is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// A file without a name that has all names, each with a zero after it. A pipe
/// would hold up whoever writes for as long as nobody reads.
fn put_together(names: &[Arc<str>]) -> io::Result<File> {
    let mut file = File::from(memfd_create("names", MemfdFlags::CLOEXEC)?);
    for name in names {
        // Names have none, and one more would shift the others.
        file.write_all(name.replace('\0', " ").as_bytes())?;
        file.write_all(&[0])?;
    }
    file.rewind()?;
    Ok(file)
}

fn taken_apart(names: &[u8]) -> impl Iterator<Item = Option<&str>> {
    let names = names.split_inclusive(|&byte| byte == 0);
    names.map(|name| str::from_utf8(name.strip_suffix(&[0])?).ok())
}

/// From a quarter to eight times.
fn scale(argument: &OsStr) -> Option<f32> {
    let scale: u16 = argument.to_str()?.parse().ok()?;
    (30..=960)
        .contains(&scale)
        .then(|| f32::from(scale) / 120.0)
}

/// Whether there was room, which one that is too large for any call does not
/// need: it is written as none.
fn append(output: &mut Vec<u8>, text: Option<Text>, left: &mut usize) -> bool {
    let bytes = |text: &Text| {
        text.mask.len()
            + text
                .color
                .as_ref()
                .map_or(0, |color| color.pixels.len() * 4)
    };
    let fits = text.as_ref().is_none_or(|text| bytes(text) <= *left);
    if !fits && !output.is_empty() {
        return false;
    }
    let Some(text) = text.filter(|_| fits) else {
        output.extend([0; HEADER]);
        return true;
    };
    *left -= bytes(&text);
    let color = text.color.as_ref();
    let place = color.map_or([0; 4], |color| {
        [color.x, color.y, color.width, color.height]
    });
    for number in [text.width, text.height].into_iter().chain(place) {
        // `text::largest` is far below what fits.
        output.extend((number as u16).to_le_bytes());
    }
    output.extend(&text.mask);
    if let Some(color) = color {
        output.extend(color.pixels.as_flattened());
    }
    true
}

/// The pictures of the first of `count` names, if the bytes are exactly that:
/// at least of one.
fn parse(
    bytes: &[u8],
    count: usize,
    (widest, highest): (usize, usize),
) -> Option<Vec<Option<Text>>> {
    let mut rest = bytes;
    let mut texts = Vec::new();
    while texts.len() < count && (!rest.is_empty() || texts.is_empty()) {
        let header = rest.split_off(..HEADER)?;
        let mut numbers = header
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&two| usize::from(u16::from_le_bytes(two)));
        let mut next = || numbers.next().unwrap_or_default();
        let (width, height) = (next(), next());
        let (x, y, columns, rows) = (next(), next(), next(), next());
        if width > widest || height > highest || x + columns > width || y + rows > height {
            return None;
        }
        let mask = rest.split_off(..width * height)?.to_vec();
        let pixels = rest.split_off(..columns * rows * 4)?.as_chunks::<4>().0;
        // Laid over the label, a color above its alpha would overflow.
        if pixels
            .iter()
            .any(|&[r, g, b, alpha]| r.max(g).max(b) > alpha)
        {
            return None;
        }
        texts.push((!mask.is_empty()).then(|| Text {
            width,
            height,
            mask,
            color: (!pixels.is_empty()).then(|| Patch {
                x,
                y,
                width: columns,
                height: rows,
                pixels: pixels.to_vec(),
            }),
        }));
    }
    rest.is_empty().then_some(texts)
}

/// Why there are no labels.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("fontconfig is not installed, or did not start")]
    NoFontconfig,
    #[error("no font can be used")]
    NoFont,
    /// Each of the first names, tried alone.
    #[error("{0} of them cannot be drawn: {1}")]
    Names(usize, Box<Self>),
    #[error(transparent)]
    Helper(#[from] helper::Failure),
}

impl Failure {
    /// Whether one name may be the reason, and the others are fine.
    fn is_crash(&self) -> bool {
        let Self::Helper(helper::Failure::Ended(status)) = self else {
            return false;
        };
        let told = [libc::SIGXCPU, libc::SIGKILL, libc::SIGTERM];
        status.code() == Some(PANIC)
            || status
                .signal()
                .is_some_and(|signal| !told.contains(&signal))
    }
}

/// The pictures of the names, `None` for one that cannot be drawn. There may
/// be fewer than names, but not none: the rest is to be asked for again. Waits
/// for them: not on the thread of the docks. `scale` is in 120ths.
pub fn request(
    names: &[Arc<str>],
    scale: u32,
    stop: &AtomicBool,
) -> Result<Vec<Option<Text>>, Failure> {
    let deadline = Instant::now() + PATIENCE;
    each_if_crashed(names, |names| {
        let mut command = helper::command(ARGUMENT);
        command.arg(scale.to_string());
        let names_file = put_together(names).map_err(helper::Failure::from)?;
        command.stdin(names_file);
        command.envs(env::vars_os().filter(|(name, _)| is_handed_on(name)));
        let most = BYTES + names.len() * HEADER;
        let patience = deadline.saturating_duration_since(Instant::now());
        let (bytes, status) = collect(command, most, patience, stop)?;
        judge(
            &bytes,
            status,
            names.len(),
            text::largest(scale as f32 / 120.0),
        )
    })
}

fn judge(
    bytes: &[u8],
    status: ExitStatus,
    count: usize,
    largest: (usize, usize),
) -> Result<Vec<Option<Text>>, Failure> {
    match status.code() {
        Some(0) => parse(bytes, count, largest).ok_or_else(|| helper::Failure::Output.into()),
        Some(code) if code == i32::from(NO_FONTCONFIG) => Err(Failure::NoFontconfig),
        Some(code) if code == i32::from(NO_FONT) => Err(Failure::NoFont),
        _ => Err(helper::Failure::Ended(status).into()),
    }
}

/// Draws as many names as may be together. When that crashes, the first few
/// are tried alone, so that a name or its font costs only that label. Of those
/// that were not tried nothing is said.
fn each_if_crashed(
    names: &[Arc<str>],
    mut draw: impl FnMut(&[Arc<str>]) -> Result<Vec<Option<Text>>, Failure>,
) -> Result<Vec<Option<Text>>, Failure> {
    let asked = &names[..names.len().min(NAMES)];
    match draw(asked) {
        Err(crash) if crash.is_crash() && asked.len() == 1 => {
            Err(Failure::Names(1, Box::new(crash)))
        }
        Err(crash) if crash.is_crash() => {
            let mut texts = Vec::new();
            for name in asked.chunks(1).take(TRIES) {
                match draw(name) {
                    Ok(text) => texts.extend(text),
                    Err(failure) if failure.is_crash() => texts.push(None),
                    // The time may be over; what is there is there.
                    Err(_) if !texts.is_empty() => break,
                    Err(failure) => return Err(failure),
                }
            }
            if texts.iter().all(Option::is_none) {
                return Err(Failure::Names(texts.len(), Box::new(crash)));
            }
            Ok(texts)
        }
        result => result,
    }
}

/// What fontconfig needs to find the user's settings and fonts, and what
/// tells the language.
fn is_handed_on(name: &OsStr) -> bool {
    let known = [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_DATA_DIRS",
        "XDG_CACHE_HOME",
        "LANG",
        "LANGUAGE",
    ];
    name.to_str().is_some_and(|name| {
        known.contains(&name) || name.starts_with("LC_") || name.starts_with("FONTCONFIG_")
    })
}

#[cfg(test)]
mod tests;
