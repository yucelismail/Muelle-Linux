//! One pixel that can be seen through, as large as a surface has to be.

use std::cell::Cell;

use smithay_client_toolkit::{
    globals::GlobalData,
    reexports::protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    },
    shm::slot::{Buffer, SlotPool},
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_shm, wl_surface::WlSurface},
};

use crate::shell::Shell;

/// Must go before the surface it is for.
pub(crate) struct Clear {
    viewport: WpViewport,
    buffer: Buffer,
    /// Once is enough, and more is not allowed while the compositor has it.
    attached: Cell<bool>,
}

impl Clear {
    /// The bytes that each takes of the pool.
    pub const BYTES: usize = 4;

    /// What can fail, before there is a surface.
    pub fn pixel(pool: &mut SlotPool) -> Result<Buffer, String> {
        let (buffer, pixels) = pool
            .create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
            .map_err(|error| error.to_string())?;
        pixels.fill(0);
        Ok(buffer)
    }

    pub fn new(
        surface: &WlSurface,
        pixel: Buffer,
        viewporter: &WpViewporter,
        qh: &QueueHandle<Shell>,
    ) -> Self {
        Self {
            viewport: viewporter.get_viewport(surface, qh, GlobalData),
            buffer: pixel,
            attached: Cell::new(false),
        }
    }

    /// Gives its surface this size, and commits that.
    pub fn cover(&self, surface: &WlSurface, (width, height): (i32, i32)) -> Result<(), String> {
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

impl Drop for Clear {
    fn drop(&mut self) {
        self.viewport.destroy();
    }
}
