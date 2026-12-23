//! The names of the apps, each shown while the pointer is on its icon. A
//! process of its own turns them into pictures (`process`): fonts are files
//! from outside, and cosmic-text ends the program when it finds none.

mod emoji;
mod fontconfig;
pub mod name;
pub mod pill;
pub mod process;
pub mod store;
mod text;

use crate::picture::Pixel;

/// A name as a picture, without its color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub width: usize,
    pub height: usize,
    /// How much of each pixel the letters cover.
    pub mask: Vec<u8>,
    pub color: Option<Patch>,
}

/// The part of a name that has colors of its own: from the first emoji to
/// the last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
}
