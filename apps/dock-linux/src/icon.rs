//! Turns the file of an icon into pixels. The files come from any program the
//! user installed, so each has limits that are checked before it is decoded.

use std::{fs::File, io::Read, path::Path};

use rustix::fs::{Mode, OFlags};

use crate::picture::Bitmap;

mod raster;

const PNG_BYTES: u64 = 8 * 1024 * 1024;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Unreadable,
    NotAFile,
    TooLarge,
    Broken,
}

/// The picture in the file. What kind it is follows from the content: names
/// are sometimes wrong.
pub fn load(path: &Path) -> Result<Bitmap, Refused> {
    let bytes = read(path)?;
    if bytes.starts_with(PNG_SIGNATURE) {
        raster::decode(&bytes)
    } else {
        Err(Refused::Broken)
    }
}

/// Reads the file once, so that it cannot change between a check and its use.
fn read(path: &Path) -> Result<Vec<u8>, Refused> {
    // Opening a pipe would otherwise wait for someone to write to it.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = rustix::fs::open(path, flags, Mode::empty()).map_err(|_| Refused::Unreadable)?;
    let file = File::from(file);
    let meta = file.metadata().map_err(|_| Refused::Unreadable)?;
    if !meta.is_file() {
        return Err(Refused::NotAFile);
    }
    if meta.len() > PNG_BYTES {
        return Err(Refused::TooLarge);
    }
    let mut bytes = Vec::new();
    // It may have grown since.
    file.take(PNG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refused::Unreadable)?;
    if bytes.len() as u64 > PNG_BYTES {
        return Err(Refused::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
