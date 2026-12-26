//! The shadow of a menu, on a surface of its own below it. As a part of the
//! menu's surface it would have to be left out of the window geometry, and up
//! to 6.7 KWin then blurs at a place that is as far off.

use std::ops::Range;

use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    globals::GlobalData,
    shm::slot::{Buffer, SlotPool},
    subcompositor::SubcompositorState,
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_shm::Format, wl_subsurface::WlSubsurface, wl_surface::WlSurface},
};

use crate::{canvas::Area, scale::Scale, shell::Shell};

pub(crate) struct Shadow {
    subsurface: WlSubsurface,
    surface: WlSurface,
    viewport: Option<WpViewport>,
    /// What it shows, for as long as the compositor may read it.
    buffer: Option<Buffer>,
}

impl Drop for Shadow {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        self.surface.destroy();
    }
}

impl Shadow {
    pub fn new(
        of: &WlSurface,
        subcompositor: &SubcompositorState,
        viewporter: Option<&WpViewporter>,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<Self, String> {
        // Whoever clicks on it means what is under it.
        let nothing = Region::new(compositor).map_err(|error| error.to_string())?;
        let (subsurface, surface) = subcompositor.create_subsurface(of.clone(), qh);
        subsurface.place_below(of);
        surface.set_input_region(Some(nothing.wl_region()));
        let viewport = viewporter.map(|all| all.get_viewport(&surface, qh, GlobalData));
        Ok(Self {
            subsurface,
            surface,
            viewport,
            buffer: None,
        })
    }

    /// Shows what is around the plate, from the next commit of the menu on.
    /// `at` is its place on that and `size` its own, in logical pixels.
    pub fn show(
        &mut self,
        pool: &mut SlotPool,
        (pixels, plate): (&[u8], Area),
        (at, size): ((i32, i32), (u32, u32)),
        scale: Scale,
        format: Format,
    ) -> Result<(), String> {
        let (width, height) = scale.buffer(size).ok_or("a shadow without a size")?;
        let (columns, rows) = (width.cast_signed(), height.cast_signed());
        let (buffer, own) = pool
            .create_buffer(columns, rows, columns * 4, format)
            .map_err(|error| error.to_string())?;
        // The pool gives some bytes more than were asked for.
        own[..pixels.len()].copy_from_slice(pixels);
        for row in rows_of(plate, width) {
            own[row].fill(0);
        }
        self.subsurface.set_position(at.0, at.1);
        match &self.viewport {
            Some(viewport) => {
                viewport.set_destination(size.0.cast_signed(), size.1.cast_signed());
            }
            None => self.surface.set_buffer_scale(scale.whole()),
        }
        buffer
            .attach_to(&self.surface)
            .map_err(|error| error.to_string())?;
        self.surface.damage_buffer(0, 0, columns, rows);
        self.surface.commit();
        self.buffer = Some(buffer);
        Ok(())
    }
}

/// The bytes of each row of the plate, in a picture this wide.
pub(crate) fn rows_of(plate: Area, width: u32) -> impl Iterator<Item = Range<usize>> {
    (plate.y..plate.y + plate.height).map(move |row| {
        let start = (row * width + plate.x) as usize * 4;
        start..start + plate.width as usize * 4
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_of_a_plate_are_found_in_the_whole_picture() {
        let plate = Area {
            x: 2,
            y: 1,
            width: 3,
            height: 2,
        };
        let rows: Vec<_> = rows_of(plate, 10).collect();
        assert_eq!(rows, [48..60, 88..100]);
    }
}
