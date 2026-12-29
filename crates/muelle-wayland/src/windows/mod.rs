//! The open windows, through what the compositor has for it: KWin's
//! `org_kde_plasma_window_management`, or `zwlr_foreign_toplevel_manager_v1`
//! of Sway, Hyprland and others. On the dock's own connection and thread; the
//! dock works without either, and then knows of no windows.

mod cover;
mod model;
mod plasma;
mod wlr;

use std::collections::BTreeMap;

use smithay_client_toolkit::{dispatch2::Dispatch2, output::OutputState};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::GlobalList,
    protocol::{
        wl_callback::{self, WlCallback},
        wl_output::WlOutput,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use wayland_protocols_plasma::plasma_window_management::client::org_kde_plasma_window::OrgKdePlasmaWindow;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;

pub(crate) use self::cover::Spot;
pub use self::model::{News, State, Window, WindowId};
use self::{
    model::{Model, Place},
    plasma::Plasma,
};
use crate::{canvas::Area, shell::Shell};

/// What this compositor tells about windows and lets the dock do with them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a set of independent abilities"
)]
pub struct Abilities {
    /// A window can be minimized. The protocol for the others has a request
    /// for it, which Sway and Hyprland ignore without saying so.
    pub minimize: bool,
    /// `State::attention` is told.
    pub attention: bool,
    /// `Window::pid` is told.
    pub pid: bool,
    /// Virtual desktops are told.
    pub desktops: bool,
    /// `Windows::order` is the compositor's own. Otherwise it is the order in
    /// which the windows were last active, as far as the dock has seen it.
    pub order: bool,
}

enum Backend {
    Plasma(Plasma),
    Wlr,
}

enum Handle {
    Plasma(OrgKdePlasmaWindow),
    Wlr(ZwlrForeignToplevelHandleV1),
}

impl Handle {
    fn destroy(&self) {
        match self {
            Self::Plasma(window) => window.destroy(),
            Self::Wlr(window) => window.destroy(),
        }
    }
}

pub struct Windows {
    model: Model,
    backend: Option<Backend>,
    handles: BTreeMap<WindowId, Handle>,
}

impl Windows {
    pub(crate) fn bind(
        globals: &GlobalList,
        connection: &Connection,
        qh: &QueueHandle<Shell>,
    ) -> Self {
        let plasma = || Plasma::bind(globals, qh).map(Backend::Plasma);
        let backend = plasma().or_else(|| wlr::bind(globals, qh).then_some(Backend::Wlr));
        let mut model = Model::default();
        match &backend {
            // KWin first names the windows, and describes each only when
            // asked for it.
            Some(Backend::Plasma(_)) => Listing { rounds: 1 }.ask(connection, qh),
            Some(Backend::Wlr) => Listing { rounds: 0 }.ask(connection, qh),
            None => model.set_listed(),
        }
        Self {
            model,
            backend,
            handles: BTreeMap::new(),
        }
    }

    /// For the log.
    pub(crate) const fn protocol(&self) -> &'static str {
        match self.backend {
            Some(Backend::Plasma(_)) => "plasma",
            Some(Backend::Wlr) => "wlr",
            None => "none",
        }
    }

    pub const fn abilities(&self) -> Abilities {
        match &self.backend {
            Some(Backend::Plasma(plasma)) => Abilities {
                minimize: true,
                attention: true,
                pid: true,
                desktops: plasma.has_desktops(),
                order: true,
            },
            Some(Backend::Wlr) | None => Abilities {
                minimize: false,
                attention: false,
                pid: false,
                desktops: false,
                order: false,
            },
        }
    }

    pub fn get(&self, id: WindowId) -> Option<&Window> {
        self.model.get(id)
    }

    /// The window with this `WindowId::number`.
    pub fn numbered(&self, number: u64) -> Option<WindowId> {
        let id = WindowId::numbered(number)?;
        self.get(id).map(|_| id)
    }

    /// In the order in which they opened.
    pub fn iter(&self) -> impl Iterator<Item = (WindowId, &Window)> {
        self.model.iter()
    }

    /// From back to front. Windows of which nothing is known yet are left
    /// out: without `Abilities::order` those that have not been active.
    pub fn order(&self) -> impl DoubleEndedIterator<Item = WindowId> {
        self.model.order()
    }

    /// Whether the window is on the virtual desktop that is shown.
    pub fn is_here(&self, window: &Window) -> bool {
        self.model.is_here(window)
    }

    /// The window whose dialog this one is.
    pub fn parent(&self, id: WindowId) -> Option<WindowId> {
        self.model.parent(id)
    }

    /// Whether the window has the keyboard, or a dialog of it that is not
    /// among the windows here.
    pub fn has_focus(&self, id: WindowId) -> bool {
        self.model.has_focus(id)
    }

    /// Brings the window to the front, also a minimized one.
    pub fn activate(&self, id: WindowId, seat: &WlSeat) {
        match self.handles.get(&id) {
            Some(Handle::Plasma(window)) => plasma::activate(window),
            Some(Handle::Wlr(window)) => {
                // Its protocol does not say that `activate` restores.
                if self.get(id).is_some_and(|window| window.state.minimized) {
                    window.unset_minimized();
                }
                // It may have been unplugged since the click.
                if seat.is_alive() {
                    window.activate(seat);
                }
            }
            None => {}
        }
    }

    /// Without `Abilities::minimize` this may do nothing.
    pub fn minimize(&self, id: WindowId) {
        match self.handles.get(&id) {
            Some(Handle::Plasma(window)) => plasma::minimize(window),
            Some(Handle::Wlr(window)) => window.set_minimized(),
            None => {}
        }
    }

    /// Whether `set_icon` does anything.
    pub(crate) const fn takes_icons(&self) -> bool {
        matches!(self.backend, Some(Backend::Plasma(_)))
    }

    /// Tells where on a dock the icon of the window is, or that it is no longer
    /// there. The others have a request for it too, but none that minimizes.
    pub(crate) fn set_icon(&self, id: WindowId, dock: &WlSurface, area: Option<Area>) {
        if let Some(Handle::Plasma(window)) = self.handles.get(&id) {
            match area {
                Some(area) => {
                    window.set_minimized_geometry(dock, area.x, area.y, area.width, area.height);
                }
                None => window.unset_minimized_geometry(dock),
            }
        }
    }

    /// Asks the window to close. Its program may ask the user first.
    pub fn close(&self, id: WindowId) {
        match self.handles.get(&id) {
            Some(Handle::Plasma(window)) => window.close(),
            Some(Handle::Wlr(window)) => window.close(),
            None => {}
        }
    }

    fn remove(&mut self, id: WindowId) {
        self.model.remove(id);
        // Or the compositor keeps it for as long as the dock runs.
        if let Some(handle) = self.handles.remove(&id) {
            handle.destroy();
        }
    }

    pub(crate) fn outputs_changed(&mut self) {
        self.model.outputs_changed();
    }

    pub(crate) fn output_gone(&mut self, output: &WlOutput) {
        let gone = output.id();
        for &id in self.handles.keys() {
            self.model.set_place(id, |place| {
                if let Place::On(outputs) = place {
                    outputs.retain(|other| *other != gone);
                }
            });
        }
        self.outputs_changed();
    }

    /// Whether windows are where a dock is, see `cover::covers`. `place` is
    /// that of the output and of the bar.
    pub(crate) fn cover(&self, place: Option<(Spot, Spot)>) -> Option<bool> {
        if !self.model.is_listed() {
            return None;
        }
        cover::covers(self.model.front(), self.model.shown(), place)
    }

    /// Whether it is known at all which windows there are.
    pub(crate) const fn are_told(&self) -> bool {
        self.backend.is_some()
    }

    /// Everything that is new since the last time.
    pub(crate) fn take_news(&mut self, outputs: &OutputState) -> Option<News> {
        self.model.take_news(|place| names(place, outputs))
    }
}

/// The names of the outputs of a place.
fn names(place: &Place, outputs: &OutputState) -> Vec<String> {
    let on = |output: &WlOutput| match place {
        Place::Unknown => false,
        Place::On(outputs) => outputs.contains(&output.id()),
        Place::Frame(spot) => outputs.info(output).is_some_and(|info| {
            info.logical_position
                .zip(info.logical_size)
                .is_some_and(|area| has(area, *spot))
        }),
    };
    let there = outputs.outputs().filter(on);
    there
        .filter_map(|output| outputs.info(&output)?.name)
        .collect()
}

/// Whether a window there is on the output with this corner and size. One
/// without a size is on none yet.
fn has(output: ((i32, i32), (i32, i32)), spot: Spot) -> bool {
    spot.is_known() && holds(output, spot.middle())
}

/// Whether the point is in the area with this corner and size.
fn holds(((left, top), (width, height)): ((i32, i32), (i32, i32)), (x, y): (i32, i32)) -> bool {
    let within = |at: i32, start: i32, length: i32| {
        let from = i64::from(at) - i64::from(start);
        (0..i64::from(length)).contains(&from)
    };
    within(x, left, width) && within(y, top, height)
}

/// Follows the first list of windows: once the compositor has come to this
/// `wl_display.sync`, it has answered what was asked before.
struct Listing {
    /// How many more answers there are to wait for.
    rounds: u32,
}

impl Listing {
    fn ask(self, connection: &Connection, qh: &QueueHandle<Shell>) {
        connection.display().sync(qh, self);
    }
}

impl Dispatch2<WlCallback, Shell> for Listing {
    fn event(
        &self,
        shell: &mut Shell,
        _: &WlCallback,
        _: wl_callback::Event,
        connection: &Connection,
        qh: &QueueHandle<Shell>,
    ) {
        match self.rounds.checked_sub(1) {
            Some(rounds) => Self { rounds }.ask(connection, qh),
            None => shell.windows.model.set_listed(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_without_a_size_is_on_no_output() {
        let output = ((0, 0), (1920, 1080));
        let at = |width, height| {
            let (x, y) = (0, 0);
            has(
                output,
                Spot {
                    x,
                    y,
                    width,
                    height,
                },
            )
        };
        assert!(at(1, 1) && at(640, 480));
        assert!(!at(0, 0) && !at(640, 0) && !at(0, 480));
    }

    #[test]
    fn outputs_share_an_edge_without_sharing_points() {
        let (left, right) = (((0, 0), (1920, 1080)), ((1920, -200), (1280, 720)));
        assert!(holds(left, (0, 0)) && holds(left, (1919, 1079)));
        assert!(!holds(left, (1920, 0)) && holds(right, (1920, 0)));
        assert!(!holds(left, (-1, 0)) && !holds(right, (1920, 520)));
        // The whole range that a compositor can send.
        assert!(!holds(((i32::MIN, 0), (i32::MAX, 1)), (i32::MAX, 0)));
        assert!(!holds(((0, 0), (-1, -1)), (0, 0)));
    }
}
