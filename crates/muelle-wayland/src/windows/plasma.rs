//! KWin's window list. KWin offers it only to programs whose installed
//! desktop file asks for it (plan-linux.md §20, spike c).

use std::collections::HashMap;

use smithay_client_toolkit::{dispatch2::Dispatch2, globals::GlobalData};
use wayland_client::{Connection, Proxy, QueueHandle, globals::GlobalList};
use wayland_protocols_plasma::{
    plasma_virtual_desktop::client::{
        org_kde_plasma_virtual_desktop::{self, OrgKdePlasmaVirtualDesktop},
        org_kde_plasma_virtual_desktop_management::{self, OrgKdePlasmaVirtualDesktopManagement},
    },
    plasma_window_management::client::{
        org_kde_plasma_stacking_order::{self, OrgKdePlasmaStackingOrder},
        org_kde_plasma_window::{self, OrgKdePlasmaWindow},
        org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement, State as Flag},
    },
};

use super::{
    Backend, Handle, Windows,
    cover::Spot,
    model::{Place, State, WindowId},
};
use crate::shell::Shell;

/// From here on the order of the windows is an object of its own.
const ORDER_OBJECT: u32 = 17;

pub(super) struct Plasma {
    manager: OrgKdePlasmaWindowManagement,
    desktops: Option<OrgKdePlasmaVirtualDesktopManagement>,
    /// KWin's names of the windows.
    ids: HashMap<String, WindowId>,
    /// The order that KWin is telling just now.
    order: Option<Vec<WindowId>>,
    /// It has become another one since that was asked.
    stale: bool,
}

impl Plasma {
    pub(super) fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Option<Self> {
        // 16 is Plasma 5.27; 18 is the newest one that the bindings know.
        let manager: OrgKdePlasmaWindowManagement = globals.bind(qh, 16..=18, GlobalData).ok()?;
        let mut plasma = Self {
            manager,
            desktops: globals.bind(qh, 1..=2, GlobalData).ok(),
            ids: HashMap::new(),
            order: None,
            stale: false,
        };
        plasma.ask_order(qh);
        Some(plasma)
    }

    pub(super) const fn has_desktops(&self) -> bool {
        self.desktops.is_some()
    }

    fn ask_order(&mut self, qh: &QueueHandle<Shell>) {
        if self.manager.version() < ORDER_OBJECT {
            return;
        }
        if self.order.is_some() {
            self.stale = true;
        } else {
            self.order = Some(Vec::new());
            self.manager.get_stacking_order(qh, GlobalData);
        }
    }
}

pub(super) fn activate(window: &OrgKdePlasmaWindow) {
    // KWin also restores it then.
    window.set_state(Flag::Active.into(), Flag::Active.into());
}

pub(super) fn minimize(window: &OrgKdePlasmaWindow) {
    window.set_state(Flag::Minimized.into(), Flag::Minimized.into());
}

/// The state, and whether the window is to be left out of docks.
fn read(flags: u32) -> (State, bool) {
    let has = |flag: Flag| flags & u32::from(flag) != 0;
    let state = State {
        active: has(Flag::Active),
        minimized: has(Flag::Minimized),
        attention: has(Flag::DemandsAttention),
        fullscreen: has(Flag::Fullscreen),
    };
    (state, has(Flag::Skiptaskbar))
}

impl Windows {
    const fn plasma(&mut self) -> Option<&mut Plasma> {
        match &mut self.backend {
            Some(Backend::Plasma(plasma)) => Some(plasma),
            _ => None,
        }
    }
}

impl Dispatch2<OrgKdePlasmaWindowManagement, Shell> for GlobalData {
    fn event(
        &self,
        shell: &mut Shell,
        manager: &OrgKdePlasmaWindowManagement,
        event: org_kde_plasma_window_management::Event,
        _: &Connection,
        qh: &QueueHandle<Shell>,
    ) {
        use org_kde_plasma_window_management::Event;
        let windows = &mut shell.windows;
        let Some(Backend::Plasma(plasma)) = &mut windows.backend else {
            return;
        };
        match event {
            Event::WindowWithUuid { uuid, .. } => {
                if let Some(id) = windows.model.add() {
                    let window = manager.get_window_by_uuid(uuid.clone(), qh, id);
                    windows.handles.insert(id, Handle::Plasma(window));
                    plasma.ids.insert(uuid, id);
                }
            }
            Event::StackingOrderChanged2 => plasma.ask_order(qh),
            Event::ShowDesktopChanged { state } => windows.model.set_bare(state != 0),
            // Before `ORDER_OBJECT`.
            Event::StackingOrderUuidChanged { uuids } => {
                let known = uuids.split(';').filter_map(|uuid| plasma.ids.get(uuid));
                windows.model.set_order(known.copied().collect());
            }
            _ => {}
        }
    }
}

impl Dispatch2<OrgKdePlasmaStackingOrder, Shell> for GlobalData {
    fn event(
        &self,
        shell: &mut Shell,
        _: &OrgKdePlasmaStackingOrder,
        event: org_kde_plasma_stacking_order::Event,
        _: &Connection,
        qh: &QueueHandle<Shell>,
    ) {
        use org_kde_plasma_stacking_order::Event;
        let Some(plasma) = shell.windows.plasma() else {
            return;
        };
        match event {
            Event::Window { uuid } => {
                if let (Some(order), Some(&id)) = (&mut plasma.order, plasma.ids.get(&uuid)) {
                    order.push(id);
                }
            }
            Event::Done => {
                let order = plasma.order.take();
                if std::mem::take(&mut plasma.stale) {
                    plasma.ask_order(qh);
                }
                shell.windows.model.set_order(order.unwrap_or_default());
            }
            _ => {}
        }
    }
}

impl Dispatch2<OrgKdePlasmaWindow, Shell> for WindowId {
    fn event(
        &self,
        shell: &mut Shell,
        _: &OrgKdePlasmaWindow,
        event: org_kde_plasma_window::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        use org_kde_plasma_window::Event;
        let model = &mut shell.windows.model;
        match event {
            Event::AppIdChanged { app_id } => model.set_app_id(*self, app_id),
            Event::TitleChanged { title } => model.set_title(*self, title),
            Event::PidChanged { pid } => model.set_pid(*self, pid),
            Event::StateChanged { flags } => {
                let (state, skipped) = read(flags);
                model.set_state(*self, state, skipped);
            }
            Event::ParentWindow { parent } => {
                let parent = parent.and_then(|parent| parent.data::<Self>().copied());
                model.set_parent(*self, parent);
            }
            Event::Geometry {
                x,
                y,
                width,
                height,
            } => {
                let whole = |length| i32::try_from(length).unwrap_or(i32::MAX);
                let spot = Spot {
                    x,
                    y,
                    width: whole(width),
                    height: whole(height),
                };
                model.set_place(*self, |place| *place = Place::Frame(spot));
            }
            Event::VirtualDesktopEntered { id } => model.enter_desktop(*self, id),
            Event::VirtualDesktopLeft { is } => model.leave_desktop(*self, &is),
            Event::InitialState => model.set_ready(*self),
            Event::Unmapped => {
                if let Some(plasma) = shell.windows.plasma() {
                    plasma.ids.retain(|_, id| id != self);
                }
                shell.windows.remove(*self);
            }
            _ => {}
        }
    }
}

impl Dispatch2<OrgKdePlasmaVirtualDesktopManagement, Shell> for GlobalData {
    fn event(
        &self,
        _: &mut Shell,
        manager: &OrgKdePlasmaVirtualDesktopManagement,
        event: org_kde_plasma_virtual_desktop_management::Event,
        _: &Connection,
        qh: &QueueHandle<Shell>,
    ) {
        use org_kde_plasma_virtual_desktop_management::Event;
        if let Event::DesktopCreated { desktop_id, .. } = event {
            manager.get_virtual_desktop(desktop_id.clone(), qh, Desktop(desktop_id));
        }
    }
}

/// KWin's name of a virtual desktop.
struct Desktop(String);

impl Dispatch2<OrgKdePlasmaVirtualDesktop, Shell> for Desktop {
    fn event(
        &self,
        shell: &mut Shell,
        _: &OrgKdePlasmaVirtualDesktop,
        event: org_kde_plasma_virtual_desktop::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        use org_kde_plasma_virtual_desktop::Event;
        // Another one is activated right after this one is left or removed.
        if let Event::Activated = event {
            shell.windows.model.set_desktop(Some(self.0.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_read_one_by_one() {
        let none = State::default();
        assert_eq!(read(0), (none, false));
        assert_eq!(read(0x1000), (none, true));
        // Maximized and keep above are not for the dock.
        assert_eq!(read(0x4 | 0x10), (none, false));
        assert!(read(0x8).0.fullscreen);
        let all = State {
            active: true,
            minimized: true,
            attention: true,
            fullscreen: true,
        };
        assert_eq!(read(u32::MAX), (all, true));
        assert_eq!(read(0x1 | 0x2 | 0x8 | 0x80), (all, false));
    }
}
