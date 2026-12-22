//! The Linux dock's side of the Wayland compositor: layer surfaces, frames,
//! blur, input and the window list (plan-linux.md §7.2). For now the surfaces
//! only: one plain bar per output, at scale 1.

#![cfg(target_os = "linux")]

mod retry;
mod shell;

pub use shell::{Error, Options, Placement, PlacementFor, Shell};
