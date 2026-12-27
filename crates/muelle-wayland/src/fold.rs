//! A menu that folds up again once it is closed. Its popup goes with the first
//! frame, and with it the grab: this is only a picture on the dock's own surface
//! that takes no clicks.
//!
//! KWin takes away a popup as soon as there is a click elsewhere, and fades out
//! what it has shown last. That would be seen above what folds up. So a menu
//! without glass is on the dock's surface before that, while the pointer is on
//! none of its rows, and its popup shows nothing.

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorState, FrameCallbackData, Region, Surface},
    globals::GlobalData,
    reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport,
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
    subcompositor::SubcompositorState,
};
use wayland_client::{
    QueueHandle,
    protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface},
};

use crate::{
    canvas::Area,
    menu::{MOST_BUFFERS, Menu, MenuCanvas, Menus, Spot},
    press::Key,
    shell::{Capabilities, Dock, Shell},
};

/// It is over long before. Only for a compositor that does not ask for the next
/// frame, as nobody sees this one.
const MOST: Duration = Duration::from_secs(2);

pub(crate) struct Fold {
    /// The menu is still open: nothing moves.
    still: bool,
    /// Its popup, which cannot be seen any more. KWin fades out what it has
    /// drawn of one last, so it has to draw that once.
    pub gone: Option<Menu>,
    /// With fractional scales.
    viewport: Option<WpViewport>,
    subsurface: WlSubsurface,
    surface: Surface,
    pool: SlotPool,
    buffers: Vec<Buffer>,
    pub dock: WlSurface,
    pub key: Key,
    pub spot: Spot,
    /// With its shadow, in logical pixels.
    size: (u32, u32),
    plate: Area,
    /// The compositor will say when the next frame may come.
    waiting: bool,
    began: Instant,
}

impl Drop for Fold {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.subsurface.destroy();
        // `surface` follows by itself.
    }
}

impl Fold {
    /// Where the menu is. It is there from the next commit of the dock on.
    pub fn new(
        menu: &Menu,
        subcompositor: &SubcompositorState,
        capabilities: &Capabilities,
        compositor: &CompositorState,
        shm: &Shm,
        qh: &QueueHandle<Shell>,
    ) -> Result<Self, String> {
        let ((x, y), size) = menu.place().ok_or("it was never placed")?;
        let scale = menu.spot.scale;
        let (sides, above, _) = menu.layout.shadow;
        let whole = menu.layout.with_shadow(size);
        let (width, height) = scale
            .buffer(whole)
            .ok_or_else(|| format!("a menu of {size:?}"))?;
        let pool = SlotPool::new(width as usize * height as usize * 4, shm);
        let pool = pool.map_err(|error| error.to_string())?;
        let nowhere = Region::new(compositor).map_err(|error| error.to_string())?;
        let (subsurface, surface) = subcompositor.create_subsurface(menu.dock.clone(), qh);
        surface.set_input_region(Some(nowhere.wl_region()));
        subsurface.set_position(x - sides.cast_signed(), y - above.cast_signed());
        // The dock has frames of its own.
        subsurface.set_desync();
        let viewport = capabilities.fractional.as_ref().map(|protocols| {
            let viewporter = &protocols.viewporter;
            viewporter.get_viewport(&surface, qh, GlobalData)
        });
        match &viewport {
            Some(viewport) => {
                viewport.set_destination(whole.0.cast_signed(), whole.1.cast_signed())
            }
            None => surface.set_buffer_scale(scale.whole()),
        }
        Ok(Self {
            still: false,
            gone: None,
            viewport,
            subsurface,
            surface: surface.into(),
            pool,
            buffers: Vec::new(),
            dock: menu.dock.clone(),
            key: Key::clone(&menu.key),
            spot: menu.spot,
            size: whole,
            plate: Area {
                x: scale.pixels(sides),
                y: scale.pixels(above),
                width: scale.pixels(size.0),
                height: scale.pixels(size.1),
            },
            waiting: false,
            began: Instant::now(),
        })
    }

    /// When it is over even if nobody asks for its next frame.
    pub fn ends(&self) -> Option<Instant> {
        (!self.still).then(|| self.began + MOST)
    }

    /// Draws the next step, unless it is too early. Returns whether there will
    /// be another one: this one stays until then.
    pub fn draw(
        &mut self,
        menus: &mut dyn Menus,
        capabilities: &Capabilities,
        qh: &QueueHandle<Shell>,
    ) -> Result<bool, String> {
        if self.ends().is_some_and(|end| Instant::now() >= end) {
            return Ok(false);
        }
        if self.waiting {
            return Ok(true);
        }
        let surface = self.surface.wl_surface();
        self.buffers
            .retain(|buffer| buffer.slot().has_active_buffers());
        if self.buffers.len() < MOST_BUFFERS {
            let (scale, format) = (self.spot.scale, capabilities.pixels);
            let (width, height) = scale.buffer(self.size).unwrap_or_default();
            let (columns, rows) = (width.cast_signed(), height.cast_signed());
            let (buffer, pixels) = self
                .pool
                .create_buffer(columns, rows, columns * 4, format.shm())
                .map_err(|error| error.to_string())?;
            let drawn = menus.draw(MenuCanvas {
                // A slot may be larger than what it was made for.
                pixels: &mut pixels[..width as usize * height as usize * 4],
                width,
                height,
                plate: self.plate,
                highlighted: None,
                scale: scale.in_120ths(),
                order: format.order(),
                blur: capabilities.blur.protocol().is_some(),
            });
            if !drawn.moves && !self.still {
                return Ok(false);
            }
            buffer
                .attach_to(surface)
                .map_err(|error| error.to_string())?;
            surface.damage_buffer(0, 0, columns, rows);
            self.buffers.push(buffer);
        }
        if !self.still {
            surface.frame(qh, FrameCallbackData(surface.clone()));
        }
        surface.commit();
        self.waiting = !self.still;
        Ok(true)
    }
}

impl Shell {
    /// Has the menu fold up on its dock, but for this row. Returns whether it
    /// does.
    pub(crate) fn fold(&mut self, menu: &Menu, without: Option<usize>) -> bool {
        let Some(index) = self.index_of(&menu.dock) else {
            return false;
        };
        let dock = &self.docks[index];
        // Hyprland cuts what goes beyond the dock, and fades popups by itself.
        if dock.drags_apart || dock.drawn.is_none() || !dock.is_current() || !menu.is_drawn() {
            return false;
        }
        let Some(subcompositor) = &self.capabilities.subcompositor else {
            return false;
        };
        if !self.options.menus.folds(without) {
            return false;
        }
        let (capabilities, qh) = (&self.capabilities, &self.qh);
        let fold = match self.fold.take().filter(|_| menu.aside) {
            Some(mut fold) => {
                fold.still = false;
                fold.began = Instant::now();
                Ok(fold)
            }
            None => Fold::new(
                menu,
                subcompositor,
                capabilities,
                &self.compositor,
                &self.shm,
                qh,
            ),
        };
        let fold = fold.and_then(|mut fold| {
            let goes_on = fold.draw(&mut *self.options.menus, capabilities, qh)?;
            Ok(goes_on.then_some(fold))
        });
        match fold {
            Ok(Some(fold)) => {
                menu.dock.commit();
                self.docks[index].folds = true;
                self.fold = Some(fold);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.log(&format!("a menu goes at once: {error}"));
                false
            }
        }
    }

    /// Has the dock's surface show the open menu, if that stands still and may
    /// be there. Its popup then only takes the clicks.
    pub(crate) fn put_aside(&mut self) -> Result<(), String> {
        let Some(menu) = self.menu.as_ref().filter(|menu| menu.may_be_aside()) else {
            return Ok(());
        };
        let index = self.index_of(&menu.dock);
        let dock = index.map(|index| &self.docks[index]);
        let may = |dock: &Dock| !dock.drags_apart && dock.drawn.is_some() && dock.is_current();
        let all = self.capabilities.subcompositor.as_ref();
        let Some(all) = all.filter(|_| dock.is_some_and(may)) else {
            return Ok(());
        };
        let (capabilities, qh) = (&self.capabilities, &self.qh);
        let mut fold = Fold::new(menu, all, capabilities, &self.compositor, &self.shm, qh)?;
        fold.still = true;
        fold.draw(&mut *self.options.menus, capabilities, qh)?;
        // First there, then gone from the popup: both show the same.
        menu.dock.commit();
        self.fold = Some(fold);
        self.menu
            .as_mut()
            .map_or(Ok(()), |menu| menu.show_nothing(&self.capabilities))
    }

    /// The popup shows the menu itself again, or that is gone.
    pub(crate) fn end_aside(&mut self) {
        if self.fold.as_ref().is_some_and(|fold| fold.still)
            && self.menu.as_ref().is_none_or(|menu| !menu.aside)
        {
            self.fold = None;
        }
    }

    /// Whether this is the surface of a menu that folds up.
    pub(crate) fn is_fold(&self, surface: &WlSurface) -> bool {
        let fold = self.fold.as_ref();
        fold.is_some_and(|fold| fold.surface.wl_surface() == surface)
    }

    pub(crate) fn fold_framed(&mut self) {
        if let Some(fold) = &mut self.fold {
            fold.waiting = false;
            fold.gone = None;
        }
    }

    /// The next step, or the end, also if its icon is about to be elsewhere.
    pub(crate) fn draw_fold(&mut self) {
        let Some(fold) = self.fold.as_ref().filter(|fold| !fold.still) else {
            return;
        };
        let stays = self.index_of(&fold.dock).is_some_and(|index| {
            !self.docks[index].hide.goes() && self.next_spot(index, &fold.key) == Some(fold.spot)
        });
        let Some(fold) = self.fold.as_mut().filter(|_| stays) else {
            return self.end_fold();
        };
        match fold.draw(&mut *self.options.menus, &self.capabilities, &self.qh) {
            Ok(true) => {}
            Ok(false) => {
                self.log("menu folded up");
                self.end_fold();
            }
            Err(error) => {
                self.log(&format!("cannot draw a menu: {error}"));
                self.end_fold();
            }
        }
    }

    /// It is gone at once.
    pub(crate) fn end_fold(&mut self) {
        if self.fold.take().is_none() {
            return;
        }
        for dock in &mut self.docks {
            dock.folds = false;
        }
        // Not while an app of it is still dragged: then the popup is there.
        if self.menu.is_none() {
            self.options.menus.closed();
        }
    }
}
