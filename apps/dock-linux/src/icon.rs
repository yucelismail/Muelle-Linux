//! Turns the file of an icon into pixels. The files come from any program the
//! user installed, so each has limits that are checked before it is decoded.

use std::{fs::File, io::Read, path::Path};

use rustix::fs::{Mode, OFlags};

use crate::picture::{Bitmap, Pixel};

pub mod gallery;
pub mod process;
mod raster;
mod vector;

const SVG_BYTES: u64 = 2 * 1024 * 1024;
const PNG_BYTES: u64 = 8 * 1024 * 1024;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("it cannot be read")]
    Unreadable,
    #[error("it is not a file")]
    NotAFile,
    #[error("it is too large")]
    TooLarge,
    #[error("it is neither a PNG nor an SVG file, or damaged")]
    Broken,
}

#[derive(Debug)]
pub enum Icon {
    Raster(Bitmap),
    Vector(vector::Drawing),
}

impl Icon {
    /// What kind of file it is follows from the content: names are sometimes
    /// wrong.
    pub fn load(path: &Path) -> Result<Self, Refused> {
        let bytes = read(path)?;
        if bytes.starts_with(PNG_SIGNATURE) {
            raster::decode(&bytes).map(Self::Raster)
        } else if bytes.len() as u64 > SVG_BYTES {
            Err(Refused::TooLarge)
        } else {
            vector::Drawing::parse(&bytes).map(Self::Vector)
        }
    }

    /// `at` for two sizes.
    pub fn both(&self, sides: [usize; 2]) -> [Vec<Pixel>; 2] {
        match self {
            Self::Raster(bitmap) => bitmap.both(sides),
            Self::Vector(_) => sides.map(|side| self.at(side)),
        }
    }

    /// The picture with this many pixels on each side, premultiplied.
    pub fn at(&self, side: usize) -> Vec<Pixel> {
        match self {
            Self::Raster(bitmap) => bitmap.fitted(side),
            Self::Vector(drawing) => drawing.at(side),
        }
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
