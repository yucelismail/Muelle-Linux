//! The Linux dock's side of the Wayland compositor: layer surfaces, frames,
//! blur, input and the window list (plan-linux.md §7.2). For now the surfaces
//! and their blur: one dock per output, which somebody else draws.

#![cfg(target_os = "linux")]

mod blur;
mod canvas;
// The shell does not follow the pointer yet.
#[cfg_attr(not(test), allow(dead_code))]
mod geometry;
#[cfg_attr(not(test), allow(dead_code))]
mod hover;
mod pixels;
mod retry;
mod scale;
mod shell;

pub use canvas::{Area, Canvas, Draw, Item, PixelOrder};
pub use geometry::Placement;
pub use shell::{Error, Options, PlacementFor, Shell};
