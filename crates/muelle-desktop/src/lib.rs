//! D-Bus services the Linux dock uses, one small module each
//! (plan-linux.md §5.7). For now the desktop's theme only.

#![cfg(target_os = "linux")]

mod bus;
mod portal;
mod theme;

pub use bus::Bus;
pub use portal::watch;
pub use theme::{Settings, Theme};
