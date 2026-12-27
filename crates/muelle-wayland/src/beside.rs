//! What reaches beyond a dock where its own surface cannot show that. Hyprland
//! squeezes a part of a surface that goes on past its right end until it fits,
//! so beside a dock on the left no name can be read, and an icon that is dragged
//! out of a dock is squeezed too. There both are parts of this layer, which
//! covers the screen.
//!
//! Where the dock is on the screen depends on the panels and on which of them
//! came first, and nobody tells. So two popups of the dock are asked for far
//! beyond two corners of the screen: the compositor moves them to those, and
//! says how far they then are from the dock. They never get a buffer and are not
//! seen. They cannot have the label themselves: Hyprland does not show the parts
//! of a popup.
//!
//! The two do not depend on each other. The layer stays as long as something
//! needs it on that screen; where the dock is on it is asked again whenever the
//! dock changes.
//!
//! The layer is seen through and takes no input.

use muelle_core::frame::DockEdge;
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    globals::GlobalData,
    reexports::protocols::{
        wp::viewporter::client::wp_viewporter::WpViewporter,
        xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor as Edges, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
        xdg::{XdgPositioner, popup::Popup},
    },
    shm::{Shm, slot::SlotPool},
};
use wayland_client::{
    QueueHandle,
    globals::GlobalList,
    protocol::{wl_output::WlOutput, wl_surface::WlSurface},
};

use crate::{
    clear::Clear,
    menu::Popups,
    shell::{Shell, forced},
};

const NAMESPACE: &str = "muelle-dock-beside";
/// Farther than any screen is long.
const FAR: i32 = 16384;

/// Where docks need it, and what it takes.
pub(crate) struct Needed {
    viewporter: WpViewporter,
    /// For the tests, whose compositor would need none.
    everywhere: bool,
    /// This is Hyprland.
    squeezes: bool,
}

impl Needed {
    /// `None` where no dock needs it.
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Option<Self> {
        let everywhere = forced("MUELLE_BESIDE");
        let is_needed = globals
            .contents()
            .with_list(|globals| squeezes(globals.iter().map(|global| global.interface.as_str())));
        if !everywhere && !is_needed {
            return None;
        }
        // Not the one of the fractional scales: those may be missing.
        let viewporter = globals.bind(qh, 1..=1, GlobalData).ok()?;
        Some(Self {
            viewporter,
            everywhere,
            squeezes: is_needed,
        })
    }

    /// For the labels of a dock there. What is dragged always needs it.
    pub fn is_for(&self, edge: DockEdge) -> bool {
        self.everywhere || edge == DockEdge::Left
    }

    /// Where no window has the focus, Hyprland lets go of a button that is
    /// still down once the pointer leaves the dock. Both come in one frame
    /// then, and only then.
    pub const fn lets_go(&self) -> bool {
        self.squeezes
    }
}

/// Whether the compositor that offers these squeezes what is too far right.
fn squeezes<'a>(mut interfaces: impl Iterator<Item = &'a str>) -> bool {
    interfaces.any(|name| name.starts_with("hyprland_"))
}

/// What it is made with.
pub(crate) struct Makers<'a> {
    pub needed: &'a Needed,
    pub layers: &'a LayerShell,
    pub compositor: &'a CompositorState,
    pub shm: &'a Shm,
}

/// The screen that a layer covers, and its logical size, both if known.
pub(crate) type Screen = (Option<WlOutput>, Option<(i32, i32)>);

/// What says where the dock is, as far as it knows. After any change of it the
/// compositor is asked again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub edge: DockEdge,
    /// The size of the dock's surface, and what it reserves.
    pub size: (u32, u32),
    pub zone: i32,
}

/// Where on the dock's surface a corner of the screen is.
enum Asked {
    Popup(Popup),
    Answered((i32, i32)),
    /// The compositor closed the popup before that.
    Never,
}

/// Where the dock is on its screen.
struct Whereabouts {
    place: Place,
    /// The first corner of the screen and the last.
    asked: [Asked; 2],
}

impl Whereabouts {
    fn ask(
        place: Place,
        dock: &LayerSurface,
        xdg: &Popups,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<Self, String> {
        let ask = |far: i32| -> Result<Asked, String> {
            let positioner = XdgPositioner::new(xdg).map_err(|error| error.to_string())?;
            positioner.set_size(1, 1);
            positioner.set_anchor_rect(0, 0, 1, 1);
            positioner.set_anchor(Anchor::TopLeft);
            positioner.set_gravity(Gravity::BottomRight);
            positioner.set_offset(far, far);
            let slides = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
            positioner.set_constraint_adjustment(slides);
            let surface = compositor.create_surface(qh);
            let popup = Popup::from_surface(None, &positioner, qh, surface, xdg)
                .map_err(|error| error.to_string())?;
            dock.get_popup(popup.xdg_popup());
            popup.wl_surface().commit();
            Ok(Asked::Popup(popup))
        };
        let asked = [ask(-FAR)?, ask(FAR)?];
        Ok(Self { place, asked })
    }

    fn asks_with(&self, popup: &Popup) -> bool {
        let mut asked = self.asked.iter();
        asked.any(|asked| matches!(asked, Asked::Popup(own) if own == popup))
    }
}

pub(crate) struct Beside {
    screen: Screen,
    /// `None` once the compositor closed it. The rest stays, so that no other
    /// one is made at once. The pixel goes before the surface it is on.
    layer: Option<(Clear, LayerSurface)>,
    /// As large as the screen, once configured. Nothing can be on it before.
    size: Option<(i32, i32)>,
    dock: Option<Whereabouts>,
}

impl Beside {
    pub fn new(
        screen: Screen,
        makers: &Makers<'_>,
        qh: &QueueHandle<Shell>,
    ) -> Result<Self, String> {
        let Makers {
            needed,
            layers,
            compositor,
            shm,
        } = makers;
        let mut pool = SlotPool::new(Clear::BYTES, *shm).map_err(|error| error.to_string())?;
        let nowhere = Region::new(*compositor).map_err(|error| error.to_string())?;
        let pixel = Clear::pixel(&mut pool)?;
        let surface = compositor.create_surface(qh);
        let clear = Clear::new(&surface, pixel, &needed.viewporter, qh);
        surface.set_input_region(Some(nowhere.wl_region()));
        // Above the dock, on which a label may lie in part.
        let layer = layers.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some(NAMESPACE),
            screen.0.as_ref(),
        );
        layer.set_anchor(Edges::all());
        // Also where panels are.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        Ok(Self {
            screen,
            layer: Some((clear, layer)),
            size: None,
            dock: None,
        })
    }

    pub fn is_on(&self, screen: &Screen) -> bool {
        self.screen == *screen
    }

    /// Whether the compositor was asked where the dock is, as it is now.
    pub fn knows(&self, place: Place) -> bool {
        self.dock.as_ref().is_some_and(|dock| dock.place == place)
    }

    /// Asks where the dock is. Not while there is a menu: it has to be the last
    /// popup.
    pub fn ask(
        &mut self,
        place: Place,
        dock: &LayerSurface,
        xdg: &Popups,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<(), String> {
        // The popups of an earlier question go first.
        self.dock = None;
        self.dock = Some(Whereabouts::ask(place, dock, xdg, compositor, qh)?);
        Ok(())
    }

    /// The dock is about to be elsewhere.
    pub fn forget(&mut self) {
        self.dock = None;
    }

    pub fn asks_with(&self, popup: &Popup) -> bool {
        self.dock.as_ref().is_some_and(|dock| dock.asks_with(popup))
    }

    pub fn is(&self, layer: &LayerSurface) -> bool {
        let own = self.layer.as_ref();
        own.is_some_and(|(_, own)| own == layer)
    }

    pub fn surface(&self) -> Option<&WlSurface> {
        self.layer.as_ref().map(|(_, layer)| layer.wl_surface())
    }

    /// This popup is there on the dock's surface, and has done its work. Without
    /// a place the compositor has closed it, and it stays unknown where this dock
    /// is.
    pub fn answered(&mut self, popup: &Popup, at: Option<(i32, i32)>) {
        let asked = self.dock.iter_mut().flat_map(|dock| &mut dock.asked);
        for asked in asked {
            if matches!(asked, Asked::Popup(own) if own == popup) {
                *asked = at.map_or(Asked::Never, Asked::Answered);
            }
        }
    }

    /// The compositor has told the size of the screen.
    pub fn configured(&mut self, size: (u32, u32)) -> Result<(), String> {
        let Some((clear, layer)) = &self.layer else {
            return Ok(());
        };
        let whole = |length: u32| i32::try_from(length).unwrap_or(FAR);
        let size = (whole(size.0), whole(size.1));
        self.size = Some(size);
        clear.cover(layer.wl_surface(), size)
    }

    /// What was on it has to go before.
    pub fn closed(&mut self) {
        self.size = None;
        self.layer = None;
    }

    /// Where the dock's corner is on it; `None` while nothing can be on it.
    pub fn offset(&self) -> Option<(i32, i32)> {
        match self.dock.as_ref()?.asked {
            [Asked::Answered(first), Asked::Answered(last)] => corner(first, last, self.size?),
            _ => None,
        }
    }
}

/// Where the dock is on a screen of this size, when a popup of one pixel at its
/// first corner and one at its last are there on the dock's surface. `None` if
/// the compositor has left them where they were asked for.
fn corner(first: (i32, i32), last: (i32, i32), screen: (i32, i32)) -> Option<(i32, i32)> {
    let one = |first: i32, last: i32, length: i32| {
        // What the compositor keeps free at the ends is in both.
        (first > -FAR && last < FAR).then(|| (length - 1 - first - last).div_euclid(2))
    };
    Some((
        one(first.0, last.0, screen.0)?,
        one(first.1, last.1, screen.1)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dock_is_found_between_two_corners_of_the_screen() {
        let screen = (1200, 900);
        for dock in [(0, 258), (0, 273), (1073, 258), (400, 773), (50, -20)] {
            // Hyprland keeps popups 4 from the ends.
            for free in [0, 4, 10] {
                let first = (free - dock.0, free - dock.1);
                let last = (1199 - free - dock.0, 899 - free - dock.1);
                assert_eq!(corner(first, last, screen), Some(dock));
            }
        }
    }

    #[test]
    fn a_compositor_that_does_not_move_popups_tells_nothing() {
        let far = (FAR, FAR);
        assert_eq!(corner((-FAR, -FAR), far, (1200, 900)), None);
        assert_eq!(corner((0, -258), far, (1200, 900)), None);
    }

    #[test]
    fn only_hyprland_squeezes() {
        let hyprland = ["wl_shm", "hyprland_toplevel_export_manager_v1"];
        assert!(squeezes(hyprland.into_iter()));
        let others = ["org_kde_plasma_shell", "zwlr_layer_shell_v1"];
        assert!(!squeezes(others.into_iter()));
    }
}
