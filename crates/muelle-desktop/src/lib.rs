//! D-Bus services the Linux dock uses, one small module each
//! (plan-linux.md §5.7): the desktop's theme, starting applications, and KWin's
//! animation for windows that are minimized.

#![cfg(target_os = "linux")]

mod bus;
mod direct;
mod effect;
mod environment;
mod launch;
mod portal;
mod systemd;
mod theme;

pub use bus::Bus;
pub use effect::MagicLamp;
pub use environment::Environment;
pub use launch::{How, Kind, Launch, Launcher, Outcome, Problem, serve};
pub use portal::watch;
pub use theme::{Settings, Theme};
