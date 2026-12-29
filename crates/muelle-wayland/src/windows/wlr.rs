//! The window list of Sway, Hyprland and other compositors. It has no process
//! IDs, no places within an output and no virtual desktops.

use std::sync::{Arc, OnceLock};

use smithay_client_toolkit::{dispatch2::Dispatch2, globals::GlobalData};
use wayland_client::{Connection, Proxy, QueueHandle, backend::ObjectData, globals::GlobalList};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, State as Flag, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use super::{
    Handle,
    model::{Place, State, WindowId},
};
use crate::shell::Shell;

/// Whether the compositor has it. There is nothing to keep: the windows come
/// by themselves.
pub(super) fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> bool {
    let manager = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(qh, 1..=3, GlobalData);
    manager.is_ok()
}

/// `raw` is an array of numbers in the order of this machine.
fn read(raw: &[u8]) -> State {
    let mut state = State::default();
    for number in raw.as_chunks::<4>().0 {
        match Flag::try_from(u32::from_ne_bytes(*number)) {
            Ok(Flag::Activated) => state.active = true,
            Ok(Flag::Minimized) => state.minimized = true,
            Ok(Flag::Fullscreen) => state.fullscreen = true,
            _ => {}
        }
    }
    state
}

/// Which window a handle is; the compositor creates it, so it gets this only
/// afterwards. Never for a window past the most that are followed.
#[derive(Default)]
struct Which(OnceLock<WindowId>);

impl Dispatch2<ZwlrForeignToplevelManagerV1, Shell> for GlobalData {
    fn event(
        &self,
        shell: &mut Shell,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        use zwlr_foreign_toplevel_manager_v1::Event;
        let windows = &mut shell.windows;
        match event {
            Event::Toplevel { toplevel } => {
                let which = toplevel.data::<Which>();
                if let (Some(which), Some(id)) = (which, windows.model.add()) {
                    let _ = which.0.set(id);
                    windows.handles.insert(id, Handle::Wlr(toplevel));
                } else {
                    toplevel.destroy();
                }
            }
            Event::Finished => {
                for (_, handle) in std::mem::take(&mut windows.handles) {
                    handle.destroy();
                }
                windows.model.clear();
                windows.backend = None;
                // Without windows no dock hides for them.
                shell.rearrange();
                shell.log("windows: the compositor tells no more");
            }
            _ => {}
        }
    }

    fn event_created_child(_: u16, qh: &QueueHandle<Shell>) -> Arc<dyn ObjectData> {
        // The only event that brings an object is `toplevel`.
        qh.make_data::<ZwlrForeignToplevelHandleV1, _>(Which::default())
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, Shell> for Which {
    fn event(
        &self,
        shell: &mut Shell,
        _: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let Some(&id) = self.0.get() else {
            return;
        };
        let model = &mut shell.windows.model;
        match event {
            Event::AppId { app_id } => model.set_app_id(id, app_id),
            Event::Title { title } => model.set_title(id, title),
            Event::State { state } => {
                let state = read(&state);
                model.set_state(id, state, false);
                if state.active {
                    model.raise(id);
                }
            }
            Event::OutputEnter { output } => {
                let output = output.id();
                model.set_place(id, |place| match place {
                    Place::On(outputs) if outputs.contains(&output) => {}
                    Place::On(outputs) => outputs.push(output),
                    _ => *place = Place::On(vec![output]),
                });
            }
            Event::OutputLeave { output } => {
                let output = output.id();
                model.set_place(id, |place| {
                    if let Place::On(outputs) = place {
                        outputs.retain(|other| *other != output);
                    }
                });
            }
            Event::Parent { parent } => {
                let which = parent.as_ref().and_then(|parent| parent.data::<Self>());
                model.set_parent(id, which.and_then(|which| which.0.get().copied()));
            }
            Event::Done => model.set_ready(id),
            Event::Closed => shell.windows.remove(id),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_read_whatever_else_is_in_the_array() {
        let raw =
            |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|n| n.to_ne_bytes()).collect() };
        assert_eq!(read(&[]), State::default());
        // Maximized, unknown.
        assert_eq!(read(&raw(&[0, 99, u32::MAX])), State::default());
        assert!(read(&raw(&[0, 3])).fullscreen);
        let state = read(&raw(&[2, 1]));
        assert!(state.active && state.minimized && !state.attention);
        // A piece of a number at the end.
        assert!(read(&[&raw(&[2])[..], &[1, 0]].concat()).active);
    }
}
