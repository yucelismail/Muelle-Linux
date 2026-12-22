//! The Linux dock's side of the Wayland compositor: layer surfaces, frames,
//! blur, input and the window list (plan-linux.md §7.2). For now the surfaces
//! only: one plain bar per output.

#![cfg(target_os = "linux")]

mod geometry;
mod pixels;
mod retry;
mod scale;
mod shell;

pub use geometry::Placement;
pub use shell::{Error, Options, PlacementFor, Shell};
