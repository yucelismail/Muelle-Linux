//! The edge of the screen under a hidden dock, where a panel lies between the
//! two. The dock ends where the panel begins, so nothing stops the pointer in
//! the dock's own strip, and one at the very edge is on the panel. This surface
//! lies there over the panel, as long as the bar and as thin as can be.
//!
//! It is only there while the dock is away: the panel has its clicks at the
//! edge back once the dock is out, and a panel that has come meanwhile is again
//! below the next one.

use std::time::{Duration, Instant};

use muelle_core::frame::DockEdge;
use smithay_client_toolkit::{
    shell::{
        WaylandSurface,
        wlr_layer::{KeyboardInteractivity, LayerSurface},
    },
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::protocol::{wl_output::WlOutput, wl_shm, wl_surface::WlSurface};

use crate::geometry::oriented;

/// How deep it is, as the strip of a dock without a panel.
const DEPTH: u32 = 2;
/// How soon the compositor tells of a pointer under which it comes.
const UNDER: Duration = Duration::from_millis(250);

pub(crate) struct Trigger {
    /// `None` once the compositor closed it. The rest stays, so that no other
    /// one is made for this output while the dock is away.
    layer: Option<LayerSurface>,
    output: WlOutput,
    size: (u32, u32),
    /// Nothing that can be seen. It takes no more than its own bytes.
    buffer: Option<Buffer>,
    /// Since when that is there.
    shown: Option<Instant>,
}

impl Trigger {
    /// `layer` is new, and anchored to the edge.
    pub fn new(layer: LayerSurface, output: WlOutput, size: (u32, u32)) -> Self {
        // Also where panels are.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(size.0, size.1);
        layer.commit();
        Self {
            layer: Some(layer),
            output,
            size,
            buffer: None,
            shown: None,
        }
    }

    pub fn is(&self, layer: &LayerSurface) -> bool {
        self.layer.as_ref() == Some(layer)
    }

    pub fn is_on(&self, surface: &WlSurface) -> bool {
        self.layer
            .as_ref()
            .is_some_and(|layer| layer.wl_surface() == surface)
    }

    /// Where that is along the edge, from the middle: another one may have
    /// another length.
    pub fn off_middle(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let middle = |length: u32| f64::from(length) / 2.0;
        (x - middle(self.size.0), y - middle(self.size.1))
    }

    pub fn is_at(&self, output: &WlOutput) -> bool {
        self.output == *output
    }

    pub fn fits(&self, output: &WlOutput, size: (u32, u32)) -> bool {
        self.output == *output && self.size == size
    }

    /// Whether a pointer that enters now may have been there before.
    pub fn is_new(&self) -> bool {
        self.shown.is_none_or(|shown| shown.elapsed() < UNDER)
    }

    pub fn closed(&mut self) {
        self.layer = None;
        self.buffer = None;
    }

    /// The compositor lets it show something. Only what is shown takes the
    /// pointer.
    pub fn configured(&mut self, shm: &Shm) -> Result<(), String> {
        let (Some(layer), None) = (&self.layer, &self.buffer) else {
            return Ok(());
        };
        let whole = |length: u32| i32::try_from(length).map_err(|error| error.to_string());
        let (width, height) = (whole(self.size.0)?, whole(self.size.1)?);
        let stride = width.saturating_mul(4);
        let bytes = self.size.0 as usize * self.size.1 as usize * 4;
        let mut pool = SlotPool::new(bytes, shm).map_err(|error| error.to_string())?;
        let (buffer, pixels) = pool
            .create_buffer(width, height, stride, wl_shm::Format::Argb8888)
            .map_err(|error| error.to_string())?;
        pixels.fill(0);
        let surface = layer.wl_surface();
        buffer
            .attach_to(surface)
            .map_err(|error| error.to_string())?;
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        self.buffer = Some(buffer);
        self.shown = Some(Instant::now());
        Ok(())
    }
}

/// As long as the bar, and as what panels take of the edge on either side: the
/// dock is in the middle of what they leave, and this one in that of the edge.
/// `whole` is how long the edge is, and `free` what is left, if that is known.
pub(crate) fn size(edge: DockEdge, bar: u32, whole: u32, free: Option<u32>) -> (u32, u32) {
    let taken = free.map_or(0, |free| whole.saturating_sub(free));
    let length = bar.saturating_add(taken).min(whole).max(1);
    oriented(edge, length, DEPTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reaches_wherever_the_bar_may_be() {
        assert_eq!(size(DockEdge::Bottom, 400, 1920, None), (400, 2));
        assert_eq!(size(DockEdge::Bottom, 400, 1920, Some(1920)), (400, 2));
        // A panel of 60 at one end moves the dock by 30.
        assert_eq!(size(DockEdge::Bottom, 400, 1920, Some(1860)), (460, 2));
        assert_eq!(size(DockEdge::Right, 1000, 1080, Some(900)), (2, 1080));
        assert_eq!(size(DockEdge::Left, 0, 1080, None), (2, 1));
    }
}
