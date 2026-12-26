//! What notices a click outside of a menu where the compositor does not do
//! that: surfaces that nobody sees, for as long as the menu is open. Each dock
//! has one below itself, as a part of its own surface, so that its icons still
//! take their clicks; a screen without a dock has a layer of its own.

use std::cell::Cell;

use muelle_core::frame::DockEdge;
use smithay_client_toolkit::{
    compositor::{CompositorState, Surface},
    globals::GlobalData,
    reexports::protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
    subcompositor::SubcompositorState,
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_output::WlOutput, wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface},
};

use crate::shell::Shell;

const NAMESPACE: &str = "muelle-dock-menu";
/// The size of a screen that is not known: larger than any.
const LARGE: i32 = 8192;
/// How far it goes on behind the dock: there may be a panel between the dock
/// and the edge of the screen.
const BEHIND: i32 = 100;

enum Role {
    Below(WlSubsurface, Surface),
    Layer(LayerSurface),
}

/// One pixel that can be seen through, as large as it has to be.
struct Catch {
    viewport: WpViewport,
    role: Role,
    buffer: Buffer,
    /// Once is enough, and more is not allowed while the compositor has it.
    attached: Cell<bool>,
}

impl Catch {
    fn surface(&self) -> &WlSurface {
        match &self.role {
            Role::Below(_, surface) => surface.wl_surface(),
            Role::Layer(layer) => layer.wl_surface(),
        }
    }

    fn cover(&self, (width, height): (i32, i32)) -> Result<(), String> {
        let surface = self.surface();
        self.viewport.set_destination(width.max(1), height.max(1));
        if !self.attached.get() {
            self.buffer
                .attach_to(surface)
                .map_err(|error| error.to_string())?;
            surface.damage_buffer(0, 0, 1, 1);
            self.attached.set(true);
        }
        surface.commit();
        Ok(())
    }
}

impl Drop for Catch {
    fn drop(&mut self) {
        self.viewport.destroy();
        if let Role::Below(subsurface, _) = &self.role {
            subsurface.destroy();
        }
        // The surfaces follow by themselves.
    }
}

pub(crate) struct Catches {
    all: Vec<Catch>,
    pool: SlotPool,
    /// The sizes that all docks had: around another one they would be elsewhere.
    pub docks: Vec<(u32, u32)>,
}

impl Catches {
    pub fn new(shm: &Shm, docks: Vec<(u32, u32)>) -> Result<Self, String> {
        let pool = SlotPool::new(4, shm).map_err(|error| error.to_string())?;
        Ok(Self {
            all: Vec::new(),
            pool,
            docks,
        })
    }

    fn pixel(&mut self) -> Result<Buffer, String> {
        let (buffer, pixels) = self
            .pool
            .create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
            .map_err(|error| error.to_string())?;
        pixels.fill(0);
        Ok(buffer)
    }

    /// Below this dock, at `x` and `y` of its surface. It is there from the next
    /// commit of that on.
    pub fn below(
        &mut self,
        dock: &WlSurface,
        (x, y, width, height): (i32, i32, i32, i32),
        subcompositor: &SubcompositorState,
        viewporter: &WpViewporter,
        qh: &QueueHandle<Shell>,
    ) -> Result<(), String> {
        let buffer = self.pixel()?;
        let (subsurface, surface) = subcompositor.create_subsurface(dock.clone(), qh);
        subsurface.set_position(x, y);
        subsurface.place_below(dock);
        let catch = Catch {
            viewport: viewporter.get_viewport(&surface, qh, GlobalData),
            role: Role::Below(subsurface, surface.into()),
            buffer,
            attached: Cell::new(false),
        };
        catch.cover((width, height))?;
        self.all.push(catch);
        Ok(())
    }

    /// Over the whole of this screen, once the compositor has told its size.
    pub fn over(
        &mut self,
        output: &WlOutput,
        layers: &LayerShell,
        compositor: &CompositorState,
        viewporter: &WpViewporter,
        qh: &QueueHandle<Shell>,
    ) -> Result<(), String> {
        let buffer = self.pixel()?;
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.get_viewport(&surface, qh, GlobalData);
        let layer =
            layers.create_layer_surface(qh, surface, Layer::Top, Some(NAMESPACE), Some(output));
        layer.set_anchor(Anchor::all());
        // Also where panels are.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.all.push(Catch {
            viewport,
            role: Role::Layer(layer),
            buffer,
            attached: Cell::new(false),
        });
        Ok(())
    }

    /// One of them, if it is a layer, has its size.
    pub fn configured(&self, layer: &LayerSurface, size: (u32, u32)) -> Result<(), String> {
        let mut all = self.all.iter();
        let own = all.find(|catch| matches!(&catch.role, Role::Layer(own) if own == layer));
        let whole = |length: u32| i32::try_from(length).unwrap_or(LARGE);
        own.map_or(Ok(()), |catch| catch.cover((whole(size.0), whole(size.1))))
    }

    pub fn has_layer(&self, layer: &LayerSurface) -> bool {
        let mut all = self.all.iter();
        all.any(|catch| matches!(&catch.role, Role::Layer(own) if own == layer))
    }

    pub fn has(&self, surface: &WlSurface) -> bool {
        self.all.iter().any(|catch| catch.surface() == surface)
    }
}

/// The screen as seen from the surface of a dock with this size: x, y, width
/// and height. What panels take of the edge can be on either side of the dock,
/// so it is added on both, and one more, as the middle may be rounded; `span`
/// is what they leave.
pub(crate) fn screen_around(
    edge: DockEdge,
    dock: (u32, u32),
    screen: Option<(i32, i32)>,
    span: Option<u32>,
) -> (i32, i32, i32, i32) {
    let whole = |length: u32| i32::try_from(length).unwrap_or(LARGE);
    let (dock, span) = ((whole(dock.0), whole(dock.1)), span.map(whole));
    let (width, height) = screen.unwrap_or((LARGE, LARGE));
    let along = |length: i32| length + span.map_or(0, |span| (length - span).max(0)) + 2;
    let middle = |dock: i32, length: i32| (dock - length).div_euclid(2);
    match edge {
        DockEdge::Bottom => {
            let width = along(width);
            (
                middle(dock.0, width),
                dock.1 - height,
                width,
                height + BEHIND,
            )
        }
        DockEdge::Left => {
            let height = along(height);
            (-BEHIND, middle(dock.1, height), width + BEHIND, height)
        }
        DockEdge::Right => {
            let height = along(height);
            (
                dock.0 - width,
                middle(dock.1, height),
                width + BEHIND,
                height,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_screen_is_around_a_dock() {
        let around = |edge, dock, span| screen_around(edge, dock, Some((1280, 720)), Some(span));
        // It begins at the left end and at the top of the screen, or one before.
        let bottom = around(DockEdge::Bottom, (400, 127), 1280);
        assert_eq!(bottom, (-441, -593, 1282, 820));
        let left = around(DockEdge::Left, (127, 400), 720);
        assert_eq!(left, (-100, -161, 1380, 722));
        let right = around(DockEdge::Right, (127, 400), 720);
        assert_eq!(right, (-1153, -161, 1380, 722));
    }

    #[test]
    fn a_panel_beside_the_dock_is_covered_wherever_it_is() {
        // 40 at the top or at the bottom: the dock is 20 lower or higher.
        let (_, y, _, height) =
            screen_around(DockEdge::Left, (127, 400), Some((1280, 720)), Some(680));
        for above in [40, 0] {
            let dock = above + (680 - 400) / 2;
            assert!(dock + y <= 0 && dock + y + height >= 720, "{above}");
        }
    }

    #[test]
    fn a_screen_that_is_not_known_is_large() {
        let (x, y, width, height) = screen_around(DockEdge::Bottom, (400, 127), None, None);
        assert!(x < -3800 && y < -4000 && x + width > 4200 && y + height == 227);
    }
}
