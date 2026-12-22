use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use png::{BitDepth, ColorType, Encoder};
use rustix::fs::{CWD, FileType, Mode, mknodat};

use super::*;
use crate::picture::Pixel;

mod vector;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A folder that is deleted when the test ends.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("muelle-icon-{}-{number}", std::process::id());
        let path = env::temp_dir().join(name);
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        let path = self.0.join(name);
        fs::write(&path, bytes)?;
        Ok(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load(path: &Path) -> Result<Bitmap, Refused> {
    match Icon::load(path)? {
        Icon::Raster(bitmap) => Ok(bitmap),
        Icon::Vector(_) => Err(Refused::Broken),
    }
}

fn encoded(
    (width, height): (u32, u32),
    color: ColorType,
    depth: BitDepth,
    data: &[u8],
) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    if color == ColorType::Indexed {
        encoder.set_palette(vec![255, 0, 0, 0, 0, 255]);
        encoder.set_trns(vec![255, 0]);
    }
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(bytes)
}

pub fn png(size: (u32, u32), pixel: Pixel) -> Result<Vec<u8>, png::EncodingError> {
    let data = pixel.repeat((size.0 * size.1) as usize);
    encoded(size, ColorType::Rgba, BitDepth::Eight, &data)
}

/// Only a header with a correct checksum, and the start of the data.
pub fn header(width: u32, height: u32) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, width, height);
    encoder.set_color(ColorType::Rgba);
    drop(encoder.write_header()?);
    Ok(bytes)
}

#[test]
fn every_kind_of_png_is_read() -> TestResult {
    use BitDepth::{Eight, One, Sixteen};
    use ColorType::{Grayscale, GrayscaleAlpha, Indexed, Rgb, Rgba};
    let folder = Folder::new()?;
    for (color, depth, data, expected) in [
        (
            Grayscale,
            Eight,
            &[9, 200][..],
            [[9, 9, 9, 255], [200, 200, 200, 255]],
        ),
        (Grayscale, One, &[0b0100_0000], [[0, 0, 0, 255], [255; 4]]),
        (GrayscaleAlpha, Eight, &[255, 100, 9, 0], [[100; 4], [0; 4]]),
        (
            Rgb,
            Eight,
            &[1, 2, 3, 4, 5, 6],
            [[1, 2, 3, 255], [4, 5, 6, 255]],
        ),
        (
            Rgba,
            Eight,
            &[255, 0, 51, 128, 9, 9, 9, 0],
            [[128, 0, 26, 128], [0; 4]],
        ),
        (
            Rgba,
            Sixteen,
            &[255, 255, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0],
            [[255, 0, 0, 255], [0; 4]],
        ),
        (Indexed, One, &[0b0100_0000], [[255, 0, 0, 255], [0; 4]]),
    ] {
        let path = folder.file("a.png", &encoded((2, 1), color, depth, data)?)?;
        let bitmap = Bitmap {
            width: 2,
            height: 1,
            pixels: expected.to_vec(),
        };
        assert_eq!(load(&path), Ok(bitmap), "{color:?} {depth:?}");
    }
    Ok(())
}

#[test]
fn a_broken_file_is_refused() -> TestResult {
    let folder = Folder::new()?;
    let whole = png((64, 64), [10, 20, 30, 255])?;
    for (name, bytes) in [
        ("empty", &[][..]),
        ("signature", &whole[..8]),
        ("header", &whole[..33]),
        ("half", &whole[..whole.len() / 2]),
        ("text", b"not a picture"),
        ("svgz", b"\x1f\x8b\x08\0\0\0\0\0\0\x03"),
    ] {
        let path = folder.file(name, bytes)?;
        assert_eq!(load(&path), Err(Refused::Broken), "{name}");
    }
    assert!(load(&folder.file("wrong.svg", &whole)?).is_ok());
    Ok(())
}

#[test]
fn only_files_are_opened() -> TestResult {
    let folder = Folder::new()?;
    assert_eq!(load(&folder.0), Err(Refused::NotAFile));
    assert_eq!(load(&folder.0.join("missing")), Err(Refused::Unreadable));
    let pipe = folder.0.join("pipe.png");
    mknodat(CWD, &pipe, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0)?;
    // Nobody writes to it, so waiting would never end.
    assert_eq!(load(&pipe), Err(Refused::NotAFile));
    Ok(())
}

#[test]
fn what_is_too_large_is_refused_before_it_is_decoded() -> TestResult {
    let folder = Folder::new()?;
    let path = folder.file("long.png", &png((1, 1), [0; 4])?)?;
    File::options()
        .write(true)
        .open(&path)?
        .set_len(PNG_BYTES + 1)?;
    assert_eq!(load(&path), Err(Refused::TooLarge));
    for (width, height) in [(65535, 65535), (2049, 1), (1, 2049), (u32::MAX >> 1, 1)] {
        let path = folder.file("wide.png", &header(width, height)?)?;
        assert_eq!(load(&path), Err(Refused::TooLarge), "{width} x {height}");
    }
    assert!(load(&folder.file("most.png", &png((2048, 1), [0; 4])?)?).is_ok());
    Ok(())
}
