//! The Linux dock's side of the Wayland compositor: layer surfaces, frames,
//! blur, input and the window list (plan-linux.md §7.2). One dock per output,
//! which somebody else draws.

#![cfg(target_os = "linux")]

mod activation;
mod anchor;
mod beside;
mod blur;
mod canvas;
mod catch;
mod clear;
mod drag;
mod fold;
mod frames;
mod geometry;
mod hide;
mod hover;
mod icons;
mod label;
mod menu;
mod order;
mod pixels;
mod pointer;
mod press;
mod preview;
mod retry;
mod ring;
mod scale;
mod shadow;
mod shell;
mod trigger;
mod windows;

pub use activation::WithToken;
pub use canvas::{AROUND, Area, Canvas, Draw, DrawAway, Item, Lifts, PixelOrder};
pub use drag::{Aim, DragCanvas, DragOver, Drags, Dropped};
pub use geometry::{Hiding, Placement};
pub use label::{LabelCanvas, Labels};
pub use menu::{Chosen, Kept, MenuCanvas, MenuDrawn, MenuLayout, MenuPlace, Menus, Taken};
pub use press::{Button, Click, Key};
pub use shell::{
    Error, FollowWindows, OnClick, Options, Peek, Peeks, PlacementFor, Shell, WindowsIn,
};
pub use windows::{Abilities, News, State, Window, WindowId, Windows};
