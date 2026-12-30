//! The menu of an icon: a popup of the dock's surface, which the compositor
//! places, keeps on the screen, and closes at a click outside. Somebody else
//! knows what is in it and draws it; here a row is only a number.
//!
//! Where the popup's grab is known to work that does the last part. In Sway
//! the keys can go to the wrong window after it; there and in compositors that
//! nobody has tried `catch` has surfaces for the clicks outside, and the keys
//! stay where they are.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use muelle_core::{frame::DockEdge, layout::Rect};
use smithay_client_toolkit::{
    compositor::FrameCallbackData,
    compositor::{CompositorState, Region},
    dispatch2::Dispatch2,
    error::GlobalError,
    globals::{GlobalData, ProvidesBoundGlobal},
    reexports::protocols::{
        wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        xdg::shell::client::{
            xdg_positioner::{Anchor, ConstraintAdjustment, Gravity},
            xdg_wm_base::XdgWmBase,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::LayerSurface,
        xdg::{
            XdgPositioner,
            popup::{Popup, PopupConfigure, PopupHandler},
        },
    },
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, Proxy, QueueHandle, WEnum,
    globals::GlobalList,
    protocol::{
        wl_keyboard::{self, KeyState, WlKeyboard},
        wl_output::WlOutput,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};

use crate::{
    activation::WithToken,
    blur::{Effect, rounded},
    canvas::{Area, PixelOrder, placed},
    catch::{Catches, screen_around},
    drag::Drag,
    press::{Button, Click, Key, is_near},
    scale::Scale,
    shadow::{Shadow, rows_of},
    shell::{Capabilities, Shell},
    windows::Windows,
};

/// As with labels: one on the screen, one on its way there, one to draw into.
pub(crate) const MOST_BUFFERS: usize = 3;
/// Escape in `linux/input-event-codes.h`. This key is the same on every
/// keyboard, so nothing has to be known of layouts.
const ESCAPE: u32 = 1;
/// Hyprland closes the menu for a click on the dock before it tells the dock
/// of that click, which then belongs to the menu all the same.
const SAME_CLICK: Duration = Duration::from_millis(100);
/// How far a popup goes in each direction while an app is dragged out of it
/// where the button would not be heard of outside: farther than any screen.
const BEYOND: i32 = 8192;

/// How large a menu is and where its rows are, in logical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuLayout {
    pub size: (u32, u32),
    /// From top to bottom, each from its first line to the one after its last.
    pub rows: Vec<Range<u32>>,
    /// The same from left to right, for rows that are not as wide as the menu.
    pub columns: Option<Vec<Range<u32>>>,
    /// What is between the rows is no part of it: a click there is one beside
    /// the menu.
    pub loose: bool,
    /// Between the icon and it.
    pub gap: u32,
    /// What is to be above the middle of the icon, from the left, unless that
    /// is its own middle.
    pub center: Option<u32>,
    /// Room around it for its shadow: at both sides, above and below.
    pub shadow: (u32, u32, u32),
}

impl MenuLayout {
    /// The surface of a menu that has this size.
    pub(crate) const fn with_shadow(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let (sides, above, below) = self.shadow;
        (width + 2 * sides, height + above + below)
    }

    /// In whole pixels, so that the compositor need not resample it.
    fn in_pixels(mut self, scale: Scale) -> Self {
        let whole = |length: u32| length.max(1).next_multiple_of(scale.step());
        self.size = (whole(self.size.0), whole(self.size.1));
        let (sides, above, below) = self.shadow;
        let room = |length: u32| length.next_multiple_of(scale.step());
        self.shadow = (room(sides), room(above), room(below));
        self
    }

    /// The row at this place of a menu that has this size now.
    fn row_at(&self, size: (u32, u32), (x, y): (f64, f64)) -> Option<usize> {
        // Hyprland also tells of places outside.
        if x < 0.0 || y < 0.0 || x >= f64::from(size.0) || y >= f64::from(size.1) {
            return None;
        }
        let is_in =
            |range: &Range<u32>, at| (f64::from(range.start)..f64::from(range.end)).contains(&at);
        let columns = self.columns.as_ref();
        // The last one is drawn above the others.
        (0..self.rows.len()).rfind(|&index| {
            let column = columns.and_then(|columns| columns.get(index));
            is_in(&self.rows[index], y) && column.is_none_or(|column| is_in(column, x))
        })
    }
}

/// A buffer to fill, every pixel of it.
#[derive(Debug)]
pub struct MenuCanvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    /// The menu itself. What is around it is only shown below it.
    pub plate: Area,
    /// The row under the pointer.
    pub highlighted: Option<usize>,
    /// In 120ths.
    pub scale: u32,
    pub order: PixelOrder,
    /// Whether the compositor can blur what is behind it.
    pub blur: bool,
}

/// Where a menu is about to open.
#[derive(Clone, Copy, Debug)]
pub struct MenuPlace {
    /// The edge of the screen that the dock is on.
    pub edge: DockEdge,
    /// From the icon to the other side of the screen, and how much there is
    /// along the dock: width and height, in logical pixels.
    pub room: (u32, u32),
    /// The side of an icon at rest.
    pub icon: u32,
    /// In 120ths.
    pub scale: u32,
}

/// How a menu was drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuDrawn {
    /// Those of `MenuLayout`, as they are now: a name may turn out to be wider.
    pub columns: Option<Vec<Range<u32>>>,
    /// The radius of its corners, in pixels, if what is behind it is to be
    /// blurred, which takes `MenuCanvas::blur`.
    pub blurred: Option<f32>,
    /// It is to be drawn again for the next frame.
    pub moves: bool,
}

/// What follows from a chosen row.
#[derive(Default)]
pub struct Chosen {
    /// Called once, with a token that lets the window of a started app come to
    /// the front.
    pub start: Option<WithToken>,
    /// The docks have other items now, as with `Shell::rearrange`.
    pub rearranged: bool,
    /// The menu does not go.
    pub stays: bool,
}

/// What a drag takes out of a menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Taken {
    pub key: Key,
    /// The corner of its icon in the menu, and the side of that, in logical
    /// pixels.
    pub icon: (f32, f32),
    pub side: f32,
}

/// What has become of an open menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Same,
    /// It has fewer rows, and is no larger than before. It stays where it is,
    /// under the pointer.
    Smaller(MenuLayout),
    /// It looks different, with all rows where they were.
    Redrawn,
    /// It has other rows.
    Gone,
}

/// Whoever knows what the menus are for. There is one at a time.
pub trait Menus {
    /// The menu for this click; `None` if there is none for what it is on.
    fn open(&mut self, windows: &Windows, click: &Click, place: &MenuPlace) -> Option<MenuLayout>;

    /// Whether `preview` would have something for this item. Asked after each
    /// round of events while the pointer is on its icon.
    fn previews(&self, key: &str, output: Option<&str>) -> bool;

    /// What to show for the item that the pointer rests on; `click` only says
    /// which it is. It is a menu like the others from then on, and the middle
    /// button is for its rows, too. `again` if it was there just now, and has
    /// other rows.
    fn preview(
        &mut self,
        windows: &Windows,
        click: &Click,
        place: &MenuPlace,
        again: bool,
    ) -> Option<MenuLayout>;

    /// The menu that is open can only be this high, or again as high as it was
    /// to be. Where its rows are then.
    fn fit(&mut self, height: u32) -> Option<MenuLayout>;

    /// Whether the left button opens the menu of this item, too.
    fn opens_at_once(&self, key: &str) -> bool;

    /// Asked after each round of events, for the item and the output that the
    /// menu was opened for.
    fn keeps(&mut self, windows: &Windows, key: &str, output: Option<&str>) -> Kept;

    /// Asked again after `Shell::relabel`, `Shell::redraw` and `Kept::Redrawn`.
    fn draw(&mut self, canvas: MenuCanvas<'_>) -> MenuDrawn;

    /// `click` is the one on the row, for the item whose menu it is.
    fn choose(&mut self, windows: &Windows, row: usize, click: &Click) -> Chosen;

    /// What can be dragged into the dock by this row.
    fn takes(&self, row: usize) -> Option<Taken>;

    /// The menu goes. Returns whether that is to be seen: `draw` is then asked
    /// for it, without this row, until nothing moves any more.
    fn folds(&mut self, without: Option<usize>) -> bool;

    /// It is gone, whether something was chosen or not.
    fn closed(&mut self);
}

/// What popups are made with. The toolkit's own type also wants windows, which
/// there are none of.
pub(crate) struct Popups {
    base: XdgWmBase,
    /// For `Catches`, where a grab is not known to work.
    catching: Option<WpViewporter>,
}

impl Popups {
    pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Option<Self> {
        let grabs = globals.contents().with_list(|globals| {
            grab_works(globals.iter().map(|global| global.interface.as_str()))
        });
        let catching = if grabs {
            None
        } else {
            Some(globals.bind(qh, 1..=1, GlobalData).ok()?)
        };
        let base = globals.bind(qh, 1..=5, GlobalData).ok()?;
        Some(Self { base, catching })
    }

    /// Whether it needs subsurfaces.
    pub const fn catches(&self) -> bool {
        self.catching.is_some()
    }
}

// For a popup and for its positioner; what was added in 6 is for windows.
impl ProvidesBoundGlobal<XdgWmBase, 5> for Popups {
    fn bound_global(&self) -> Result<XdgWmBase, GlobalError> {
        Ok(self.base.clone())
    }
}

impl ProvidesBoundGlobal<XdgWmBase, 6> for Popups {
    fn bound_global(&self) -> Result<XdgWmBase, GlobalError> {
        Ok(self.base.clone())
    }
}

/// Whether the grab of a popup works in the compositor that offers these.
fn grab_works<'a>(mut interfaces: impl Iterator<Item = &'a str>) -> bool {
    interfaces.any(|name| name == "org_kde_plasma_shell" || name.starts_with("hyprland_"))
}

/// What a menu opens for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opens {
    Clicked,
    /// See `preview.rs`.
    Resting,
    /// In place of one that was there for the same and has other rows now.
    Again {
        /// Where that was: the icon may be smaller now that the pointer is on
        /// the popup, which is to stay under it.
        anchor: (i32, i32, i32, i32),
        /// `Menu::left`.
        left: Option<Instant>,
    },
}

/// What is in the menu's buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Picture {
    size: (u32, u32),
    highlighted: Option<usize>,
    /// Those of the shell.
    version: u64,
    label_version: u64,
}

/// Where the icon is. The menu goes when that changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spot {
    pub edge: DockEdge,
    /// Of the dock's surface: what it is to be, and what it is.
    pub size: (u32, u32),
    pub configured: (u32, u32),
    pub index: usize,
    /// On the surface, and the icon's place on it, at rest.
    pub bar: Area,
    pub place: Rect,
    pub scale: Scale,
}

/// The last word on a pointer: where it is on the dock and whether it came
/// there, or `None` once it left.
type LastWord = Option<(bool, (f64, f64))>;

pub(crate) struct Menu {
    /// `None` without subsurfaces.
    shadow: Option<Shadow>,
    /// What blurs behind it.
    effect: Option<Effect>,
    /// For which size, radius and `Shell::version` the two are.
    around: Option<((u32, u32), Option<f32>, u64)>,
    /// With fractional scales.
    viewport: Option<WpViewport>,
    /// Without a grab.
    catches: Option<Catches>,
    /// Only for Escape, and only with a grab: without one no key comes.
    keyboard: Option<WlKeyboard>,
    popup: Popup,
    pub dock: WlSurface,
    pub key: Key,
    output: Option<String>,
    pub seat: WlSeat,
    /// Nobody has asked for it: `preview.rs` has it come and go.
    pub hover: bool,
    /// The pointers that are on it, and since when none is there or on its icon.
    /// The latter only with `hover`.
    pub inside: Vec<u32>,
    pub left: Option<Instant>,
    pub spot: Spot,
    /// What it is beside: x, y, width and height on the dock's surface.
    anchor: (i32, i32, i32, i32),
    pub layout: MenuLayout,
    /// Its corner on the dock's surface.
    position: Option<(i32, i32)>,
    /// What the compositor has left of it, once it has answered.
    size: Option<(u32, u32)>,
    pool: SlotPool,
    buffers: Vec<Buffer>,
    /// What was last drawn, with its shadow. Kept because the allocator would
    /// get this much from the system for every frame.
    whole: Vec<u8>,
    /// The compositor will say when the next frame may come.
    waiting: bool,
    drawn: Option<Picture>,
    /// The last picture was not the last one of what it shows.
    moves: bool,
    highlighted: Option<usize>,
    /// The row on which a button went down, and which one that was.
    pressed: Option<usize>,
    pressed_by: Button,
    /// Where the pointer was last, and where it was then.
    pointed: Option<(f64, f64)>,
    pressed_at: Option<(f64, f64)>,
    /// It is seen on the dock's surface, and the popup shows nothing.
    pub aside: bool,
    /// Only while an app is dragged out of it: the popup cannot be seen, and is
    /// there for the pointer. Its corner on the dock's surface.
    lent: Option<(f64, f64)>,
    /// It goes `BEYOND` its place meanwhile.
    grown: bool,
    /// What the dock is still to be told: it stands still meanwhile.
    pointers: Vec<(u32, LastWord)>,
    opened: Instant,
    shown: bool,
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.let_go_of_keys();
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        // `popup` follows by itself, before the surface of the dock.
    }
}

impl Menu {
    pub fn is_on(&self, dock: &WlSurface) -> bool {
        &self.dock == dock
    }

    /// For the log.
    const fn called(&self) -> &'static str {
        if self.hover { "preview" } else { "menu" }
    }

    /// Whether this button is for its rows.
    fn takes(&self, button: Button) -> bool {
        button == Button::Left || (self.hover && button == Button::Middle)
    }

    /// Keeps what the dock is not told now.
    pub fn keep(&mut self, pointer: u32, word: LastWord) {
        match self
            .pointers
            .iter_mut()
            .find(|(known, _)| *known == pointer)
        {
            Some((_, last)) => {
                let came = |word: LastWord| word.is_some_and(|(entered, _)| entered);
                // It came, however much it has moved since.
                let entered = came(*last) || came(word);
                *last = word.map(|(_, at)| (entered, at));
            }
            None => self.pointers.push((pointer, word)),
        }
    }

    fn let_go_of_keys(&mut self) {
        if let Some(keyboard) = self.keyboard.take()
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
    }

    /// Its corner on the dock's surface, and its size.
    pub fn place(&self) -> Option<((i32, i32), (u32, u32))> {
        Some((self.position?, self.size?))
    }

    pub const fn is_drawn(&self) -> bool {
        self.drawn.is_some()
    }

    pub const fn is_lent(&self) -> bool {
        self.lent.is_some()
    }

    /// Whether it stands still and can be shown by the dock: not with glass,
    /// which only blurs behind the popup. Without a grab the compositor does
    /// not close it.
    pub fn may_be_aside(&self) -> bool {
        !self.hover
            && !self.aside
            && !self.waiting
            && !self.moves
            && !self.is_lent()
            && self.shadow.is_none()
            && self.layout.shadow == (0, 0, 0)
            && self.catches.is_none()
            && self.drawn.is_some_and(|drawn| drawn.highlighted.is_none())
    }

    /// Only takes clicks from now on, until it is drawn again.
    pub fn show_nothing(&mut self, capabilities: &Capabilities) -> Result<(), String> {
        let (scale, size) = (self.spot.scale, self.size.unwrap_or_default());
        let (width, height) = (scale.pixels(size.0), scale.pixels(size.1));
        self.clear(width.cast_signed(), height.cast_signed(), capabilities)?;
        self.popup.wl_surface().commit();
        self.aside = true;
        Ok(())
    }

    /// Without a commit.
    fn clear(
        &mut self,
        width: i32,
        height: i32,
        capabilities: &Capabilities,
    ) -> Result<(), String> {
        self.buffers
            .retain(|buffer| buffer.slot().has_active_buffers());
        let (buffer, pixels) = self
            .pool
            .create_buffer(width, height, width * 4, capabilities.pixels.shm())
            .map_err(|error| error.to_string())?;
        // A slot may be larger than what it was made for.
        let bytes = width.unsigned_abs() as usize * height.unsigned_abs() as usize * 4;
        pixels[..bytes].fill(0);
        let surface = self.popup.wl_surface();
        buffer
            .attach_to(surface)
            .map_err(|error| error.to_string())?;
        surface.damage_buffer(0, 0, width, height);
        self.buffers.push(buffer);
        Ok(())
    }

    /// Makes the popup invisible, but keeps it: the compositor tells it of the
    /// button that went down on it.
    fn lend(
        &mut self,
        capabilities: &Capabilities,
        catching: Option<&WpViewporter>,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<(), String> {
        let ((x, y), size) = self.place().ok_or("it was never placed")?;
        let scale = self.spot.scale;
        let surface = self.popup.wl_surface().clone();
        let (width, height) = if catching.is_some() {
            (1, 1)
        } else {
            (scale.pixels(size.0), scale.pixels(size.1))
        };
        self.clear(width.cast_signed(), height.cast_signed(), capabilities)?;
        self.shadow = None;
        let _replaced = capabilities
            .blur
            .apply(&mut self.effect, &surface, &[], compositor, qh)
            .map_err(|error| error.to_string())?;
        let corner = (f64::from(x), f64::from(y));
        if let Some(viewporter) = catching {
            // Sway tells nothing of what happens outside of the popup.
            let new = || viewporter.get_viewport(&surface, qh, GlobalData);
            let viewport = self.viewport.get_or_insert_with(new);
            let (wide, high) = (size.0.cast_signed(), size.1.cast_signed());
            viewport.set_destination(wide + 2 * BEYOND, high + 2 * BEYOND);
            surface.set_buffer_scale(1);
            surface.set_input_region(None);
            let xdg = self.popup.xdg_surface();
            xdg.set_window_geometry(BEYOND, BEYOND, wide, high);
        }
        surface.commit();
        self.grown = catching.is_some();
        self.aside = false;
        self.lent = Some(corner);
        self.highlighted = None;
        self.pressed = None;
        // The dock follows the pointer again.
        self.pointers.clear();
        Ok(())
    }

    /// From its next commit on the pointer is on what is below it.
    fn takes_nothing(&self, compositor: &CompositorState) -> Result<(), String> {
        let nowhere = Region::new(compositor).map_err(|error| error.to_string())?;
        let surface = self.popup.wl_surface();
        surface.set_input_region(Some(nowhere.wl_region()));
        Ok(())
    }

    fn row_at(&self, at: (f64, f64)) -> Option<usize> {
        self.layout.row_at(self.size?, at)
    }

    /// Returns whether there was a buffer.
    fn draw(
        &mut self,
        picture: Picture,
        menus: &mut dyn Menus,
        capabilities: &Capabilities,
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<bool, String> {
        let (scale, format) = (self.spot.scale, capabilities.pixels);
        let whole = self.layout.with_shadow(picture.size);
        let (width, height) = scale
            .buffer(whole)
            .ok_or_else(|| format!("a menu of {:?}", picture.size))?;
        self.buffers
            .retain(|buffer| buffer.slot().has_active_buffers());
        if self.buffers.len() >= MOST_BUFFERS {
            return Ok(false);
        }
        let (sides, above, _) = self.layout.shadow;
        let plate = Area {
            x: scale.pixels(sides),
            y: scale.pixels(above),
            width: scale.pixels(picture.size.0),
            height: scale.pixels(picture.size.1),
        };
        let mut all = std::mem::take(&mut self.whole);
        all.clear();
        all.resize(width as usize * height as usize * 4, 0);
        let MenuDrawn {
            columns: now,
            blurred: radius,
            moves,
        } = menus.draw(MenuCanvas {
            pixels: &mut all,
            width,
            height,
            plate,
            highlighted: picture.highlighted,
            scale: scale.in_120ths(),
            order: format.order(),
            blur: capabilities.blur.protocol().is_some(),
        });
        if now.is_some() && self.layout.columns != now {
            self.layout.columns = now;
            self.around = None;
        }
        let (columns, rows) = (plate.width.cast_signed(), plate.height.cast_signed());
        let (buffer, own) = self
            .pool
            .create_buffer(columns, rows, columns * 4, format.shm())
            .map_err(|error| error.to_string())?;
        let lines = own.chunks_exact_mut(plate.width as usize * 4);
        for (line, row) in lines.zip(rows_of(plate, width)) {
            line.copy_from_slice(&all[row]);
        }
        let surface = self.popup.wl_surface();
        let (wide, high) = (picture.size.0.cast_signed(), picture.size.1.cast_signed());
        let around = Some((picture.size, radius, picture.version));
        // Only gone once the commit below has replaced it.
        let mut _replaced = None;
        if let Some(shadow) = &mut self.shadow
            && (self.around != around || moves || self.moves)
        {
            let place = ((-sides.cast_signed(), -above.cast_signed()), whole);
            shadow.show(&mut self.pool, (&all, plate), place, scale, format.shm())?;
            // Otherwise the shadow would count, too.
            let xdg = self.popup.xdg_surface();
            xdg.set_window_geometry(0, 0, wide, high);
        }
        if self.around != around {
            if let Some(columns) = self.layout.columns.as_ref().filter(|_| self.layout.loose) {
                let region = Region::new(compositor).map_err(|error| error.to_string())?;
                let end = |range: &Range<u32>| (range.end - range.start).cast_signed();
                for (row, column) in self.layout.rows.iter().zip(columns) {
                    let (x, y) = (column.start.cast_signed(), row.start.cast_signed());
                    region.add(x, y, end(column), end(row));
                }
                surface.set_input_region(Some(region.wl_region()));
            }
            let own = Area {
                x: 0,
                y: 0,
                ..plate
            };
            let boxes = radius.map_or_else(Vec::new, |radius| rounded(own, radius, scale));
            _replaced = capabilities
                .blur
                .apply(&mut self.effect, surface, &boxes, compositor, qh)
                .map_err(|error| error.to_string())?;
            self.around = around;
        }
        match &self.viewport {
            Some(viewport) => viewport.set_destination(wide, high),
            None => surface.set_buffer_scale(scale.whole()),
        }
        buffer
            .attach_to(surface)
            .map_err(|error| error.to_string())?;
        surface.damage_buffer(0, 0, columns, rows);
        surface.frame(qh, FrameCallbackData(surface.clone()));
        surface.commit();
        self.waiting = true;
        self.moves = moves;
        self.buffers.push(buffer);
        self.whole = all;
        self.drawn = Some(picture);
        self.aside = false;
        Ok(true)
    }
}

/// A menu that the compositor has closed, for `SAME_CLICK`.
pub(crate) struct Dismissed {
    at: Instant,
    dock: WlSurface,
    key: Key,
}

/// Whether a press on the dock still counts when it closes a menu: only that of
/// the right button on another icon, for its menu.
fn counts(button: Button, on_own_icon: bool) -> bool {
    button == Button::Right && !on_own_icon
}

/// Where the pointer is on a popup as large as it was before it has grown. Sway
/// 1.11 counts from the corner it has now, once it has come to that, but 1.9
/// from the one it had when the button went down. No pointer goes that far at
/// once.
fn since(before: (f64, f64), at: (f64, f64)) -> (f64, f64) {
    let beyond = f64::from(BEYOND);
    let far = |at: (f64, f64)| (at.0 - before.0).hypot(at.1 - before.1);
    let moved = (at.0 - beyond, at.1 - beyond);
    if far(moved) < far(at) { moved } else { at }
}

/// The icon and what is between it and the side of the bar that faces the
/// screen.
fn up_to_bar(edge: DockEdge, icon: Rect, bar: Area) -> Rect {
    let mut around = icon;
    match edge {
        DockEdge::Bottom => {
            around.y = icon.y.min(bar.y as f32);
            around.height += icon.y - around.y;
        }
        DockEdge::Left => {
            around.width = (icon.width).max((bar.x + bar.width) as f32 - icon.x);
        }
        DockEdge::Right => {
            around.x = icon.x.min(bar.x as f32);
            around.width += icon.x - around.x;
        }
    }
    around
}

/// The rectangle around `icon`, in pixels, in whole logical pixels of the
/// surface: x, y, width and height.
fn anchor_rect(icon: Rect, scale: Scale, size: (u32, u32)) -> (i32, i32, i32, i32) {
    let factor = scale.factor() as f32;
    let within = |place: f32, most: u32| (place / factor).round().clamp(0.0, most as f32) as i32;
    let (left, top) = (within(icon.x, size.0), within(icon.y, size.1));
    let right = within(icon.x + icon.width, size.0);
    let bottom = within(icon.y + icon.height, size.1);
    // Nothing may be empty.
    let (width, height) = ((right - left).max(1), (bottom - top).max(1));
    (left, top, width, height)
}

fn place(positioner: &XdgPositioner, edge: DockEdge, layout: &MenuLayout) {
    let gap = layout.gap.cast_signed();
    let middle = layout.size.0.cast_signed() / 2;
    let aside = layout
        .center
        .map_or(0, |center| middle - center.cast_signed());
    let (anchor, gravity, offset) = match edge {
        DockEdge::Bottom => (Anchor::Top, Gravity::Top, (aside, -gap)),
        DockEdge::Left => (Anchor::Right, Gravity::Right, (gap, 0)),
        DockEdge::Right => (Anchor::Left, Gravity::Left, (-gap, 0)),
    };
    positioner.set_anchor(anchor);
    positioner.set_gravity(gravity);
    positioner.set_offset(offset.0, offset.1);
    let flips = if edge.is_vertical() {
        ConstraintAdjustment::FlipX
    } else {
        ConstraintAdjustment::FlipY
    };
    let slides = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
    positioner.set_constraint_adjustment(flips | slides | ConstraintAdjustment::ResizeY);
}

impl Shell {
    /// Opens the menu for a click. By the protocol only the serial of the press
    /// takes a grab.
    pub(crate) fn open_menu(&mut self, click: &Click) {
        self.open_popup(click, Opens::Clicked);
    }

    pub(crate) fn open_popup(&mut self, click: &Click, opens: Opens) {
        let hover = opens != Opens::Clicked;
        self.close_menu("another one opens");
        self.end_fold();
        self.end_drags("a menu opens");
        let Some(xdg) = &self.xdg else {
            return;
        };
        let Some(index) = self.index_of(&click.surface) else {
            return;
        };
        // It may have gone since the click.
        if !self.pointers.has(&click.seat) {
            return;
        }
        let dock = &self.docks[index];
        let Some(drawn) = dock
            .drawn
            .filter(|_| !dock.hide.goes() && dock.is_current())
        else {
            return;
        };
        let Some(spot) = dock.spot_of(&click.key) else {
            return;
        };
        let scale = drawn.scale;
        if scale != spot.scale {
            return;
        }
        let edge = dock.geometry.edge();
        // Where the icon will be: it may still grow.
        let drawing = placed(&dock.geometry, drawn.size, scale, dock.hover.goal());
        let Some(&(_, icon)) = drawing.items.get(spot.index) else {
            return;
        };
        let icon = up_to_bar(edge, icon, drawing.bar);
        let (anchor, left) = match opens {
            Opens::Again { anchor, left } => (anchor, left),
            _ => (anchor_rect(icon, scale, drawn.size), None),
        };
        let (x, y, width, height) = anchor;
        let screen = dock.screen().unwrap_or((i32::MAX, i32::MAX));
        let room = match edge {
            DockEdge::Bottom => (screen.0, screen.1 - (drawn.size.1.cast_signed() - y)),
            DockEdge::Left => (screen.0 - x - width, screen.1),
            DockEdge::Right => (screen.0 - (drawn.size.0.cast_signed() - x), screen.1),
        };
        let place_of = MenuPlace {
            edge,
            room: (room.0.max(0).cast_unsigned(), room.1.max(0).cast_unsigned()),
            icon: spot.place.width.round() as u32,
            scale: scale.in_120ths(),
        };
        let menus = &mut self.options.menus;
        let layout = if hover {
            let again = opens != Opens::Resting;
            menus.preview(&self.windows, click, &place_of, again)
        } else {
            menus.open(&self.windows, click, &place_of)
        };
        let Some(layout) = layout else {
            return;
        };
        let layout = layout.in_pixels(scale);
        let size = layout.size;
        let build = || -> Result<(Popup, SlotPool), String> {
            let positioner = XdgPositioner::new(xdg).map_err(|error| error.to_string())?;
            positioner.set_size(size.0.cast_signed(), size.1.cast_signed());
            positioner.set_anchor_rect(x, y, width, height);
            place(&positioner, edge, &layout);
            let surface = self.compositor.create_surface(&self.qh);
            let popup = Popup::from_surface(None, &positioner, &self.qh, surface, xdg)
                .map_err(|error| error.to_string())?;
            let (width, height) = scale
                .buffer(layout.with_shadow(size))
                .ok_or_else(|| format!("a menu of {size:?}"))?;
            let pool = new_pool(width, height, &self.shm)?;
            Ok((popup, pool))
        };
        let (popup, pool) = match build() {
            Ok(parts) => parts,
            Err(error) => {
                self.options.menus.closed();
                self.log(&format!("no menu: {error}"));
                return;
            }
        };
        // The menu is to be the only popup, and above all.
        for dock in &mut self.docks {
            dock.drop_beside();
        }
        self.docks[index].layer.get_popup(popup.xdg_popup());
        let catching = xdg.catching.clone().filter(|_| !hover);
        // Before the grab gives the menu the keys. A seat without a keyboard
        // must not be asked for one.
        let seats = &self.pointers.seats;
        let has_keyboard = seats
            .info(&click.seat)
            .is_some_and(|seat| seat.has_keyboard);
        let mut keyboard = None;
        if catching.is_none() && !hover {
            keyboard = has_keyboard.then(|| click.seat.get_keyboard(&self.qh, MenuKeys));
            popup.xdg_popup().grab(&click.seat, click.pressed);
        }
        let viewport = self.capabilities.fractional.as_ref().map(|protocols| {
            let surface = popup.wl_surface();
            protocols
                .viewporter
                .get_viewport(surface, &self.qh, GlobalData)
        });
        let viewporter = self.capabilities.fractional.as_ref();
        let casts = layout.shadow != (0, 0, 0);
        let all = self.capabilities.subcompositor.as_ref().filter(|_| casts);
        let shadow = all.map(|all| {
            Shadow::new(
                popup.wl_surface(),
                all,
                viewporter.map(|protocols| &protocols.viewporter),
                &self.compositor,
                &self.qh,
            )
        });
        let shadow = shadow.and_then(|shadow| {
            let said = |error: &String| self.log(&format!("a menu without shadow: {error}"));
            shadow.inspect_err(said).ok()
        });
        popup.wl_surface().commit();
        let catches = catching.map(|viewporter| self.catch_clicks(&viewporter));
        let catches = match catches.transpose() {
            Ok(catches) => catches,
            Err(error) => {
                // A click on the dock still closes the menu.
                self.log(&format!("clicks outside of the menu are not seen: {error}"));
                None
            }
        };
        self.menu = Some(Menu {
            shadow,
            effect: None,
            around: None,
            viewport,
            catches,
            keyboard,
            popup,
            dock: click.surface.clone(),
            key: Key::clone(&click.key),
            output: click.output.clone(),
            seat: click.seat.clone(),
            hover,
            inside: Vec::new(),
            left,
            spot,
            anchor,
            layout,
            position: None,
            size: None,
            pool,
            buffers: Vec::new(),
            whole: Vec::new(),
            waiting: false,
            drawn: None,
            moves: false,
            highlighted: None,
            pressed: None,
            pressed_by: Button::Left,
            pointed: None,
            pressed_at: None,
            aside: false,
            lent: None,
            grown: false,
            pointers: Vec::new(),
            opened: Instant::now(),
            shown: false,
        });
        let dock = &mut self.docks[index];
        (dock.menu, dock.preview) = (!hover, hover);
    }

    /// Has all screens tell of clicks that are for no dock.
    fn catch_clicks(&self, viewporter: &WpViewporter) -> Result<Catches, String> {
        let mut catches = Catches::new(&self.shm, self.dock_sizes().collect())?;
        let Some(subcompositor) = &self.capabilities.subcompositor else {
            return Err("there are no subsurfaces".into());
        };
        for dock in &self.docks {
            let surface = dock.layer.wl_surface();
            // Also while it is only measured: that may change nothing.
            let whole = dock.drawn.filter(|_| dock.is_whole());
            let size = whole.map_or(dock.geometry.size, |drawn| drawn.size);
            let edge = dock.geometry.edge();
            let around = screen_around(edge, size, dock.screen(), dock.span());
            catches.below(surface, around, subcompositor, viewporter, &self.qh)?;
            // Another one is about to be drawn, with a size that its buffer does
            // not have yet: that takes it along.
            if whole.is_some() {
                surface.commit();
            }
        }
        // Not above a dock whose place is not known.
        if self.docks.iter().all(|dock| dock.outputs.first().is_some()) {
            let has_dock = |output: &WlOutput| {
                let mut docks = self.docks.iter();
                docks.any(|dock| dock.outputs.first() == Some(output))
            };
            for output in self.outputs().filter(|output| !has_dock(output)) {
                let (layers, compositor) = (&self.layer_shell, &self.compositor);
                catches.over(&output, layers, compositor, viewporter, &self.qh)?;
            }
        }
        Ok(catches)
    }

    /// Whether this surface is only there for the clicks outside of the menu.
    pub(crate) fn catches(&self, surface: &WlSurface) -> bool {
        let catches = self.menu.as_ref().and_then(|menu| menu.catches.as_ref());
        catches.is_some_and(|catches| catches.has(surface))
    }

    fn dock_sizes(&self) -> impl Iterator<Item = (u32, u32)> {
        self.docks.iter().map(|dock| dock.geometry.size)
    }

    /// The screens or their docks are others now, and not all of them would tell
    /// of a click any more.
    pub(crate) fn close_catching_menu(&mut self) {
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.catches.is_some())
        {
            self.close_menu("the screens have changed");
        }
    }

    /// The compositor has closed this layer, which is no dock.
    pub(crate) fn catch_closed(&mut self, layer: &LayerSurface) {
        let catches = self.menu.as_ref().and_then(|menu| menu.catches.as_ref());
        if catches.is_some_and(|catches| catches.has_layer(layer)) {
            self.close_catching_menu();
        }
    }

    /// One of those that are layers has its size.
    pub(crate) fn catch_configured(&self, layer: &LayerSurface, size: (u32, u32)) {
        let catches = self.menu.as_ref().and_then(|menu| menu.catches.as_ref());
        if let Some(Err(error)) = catches.map(|catches| catches.configured(layer, size)) {
            self.log(&format!("clicks on a screen are not seen: {error}"));
        }
    }

    /// The only way for a menu to go. The dock then hears of what its pointers
    /// did meanwhile. Nothing happens without a menu.
    pub(crate) fn close_menu(&mut self, why: &str) {
        self.menu_goes(why, false, false);
    }

    /// The same where the user closes it, who may see how it folds up.
    pub(crate) fn fold_menu(&mut self, why: &str) {
        self.menu_goes(why, true, false);
    }

    /// `dismissed`: the compositor shows the popup no more.
    fn menu_goes(&mut self, why: &str, folds: bool, dismissed: bool) {
        let Some(mut menu) = self.menu.take() else {
            return;
        };
        self.chosen = None;
        self.log(&format!("{} closed: {why}", menu.called()));
        if menu.hover && (dismissed || !menu.shown) {
            self.never_shown((menu.dock.clone(), Key::clone(&menu.key)));
        }
        let (pointers, surface) = (std::mem::take(&mut menu.pointers), menu.dock.clone());
        if menu.is_lent() {
            self.end_member_drag(&surface, why);
        } else if folds && self.fold(&menu, None) && !menu.aside && !dismissed {
            let (capabilities, compositor) = (&self.capabilities, &self.compositor);
            // A click there is for what is seen.
            let gone = menu
                .takes_nothing(compositor)
                .and_then(|()| menu.lend(capabilities, None, compositor, &self.qh));
            match (gone, &mut self.fold) {
                (Ok(()), Some(fold)) => {
                    // No more clicks and keys for it.
                    menu.catches = None;
                    menu.let_go_of_keys();
                    fold.gone = Some(menu);
                }
                (Err(error), _) => self.log(&format!("a menu is seen for longer: {error}")),
                _ => {}
            }
        }
        self.end_aside();
        if self.fold.is_none() {
            self.options.menus.closed();
        }
        let Some(index) = self.index_of(&surface) else {
            return;
        };
        let dock = &mut self.docks[index];
        (dock.menu, dock.preview) = (false, false);
        for (pointer, word) in pointers {
            match word {
                Some((entered, at)) => self.pointer_at(&surface, pointer, entered, at),
                None => self.docks[index].left(pointer),
            }
        }
    }

    /// Whether this is the surface of the menu.
    pub(crate) fn is_menu(&self, surface: &WlSurface) -> bool {
        let menu = self.menu.as_ref();
        menu.is_some_and(|menu| menu.popup.wl_surface() == surface)
    }

    /// A pointer is on the menu, or no longer.
    pub(crate) fn menu_has(&mut self, pointer: u32, is_there: bool) {
        if let Some(menu) = &mut self.menu {
            menu.inside.retain(|&other| other != pointer);
            if is_there {
                menu.inside.push(pointer);
            }
        }
    }

    pub(crate) fn menu_pointed(&mut self, at: (f64, f64)) {
        if let Some(menu) = &mut self.menu {
            menu.highlighted = menu.row_at(at);
            menu.pointed = Some(at);
        }
    }

    pub(crate) fn menu_left(&mut self) {
        if let Some(menu) = &mut self.menu {
            menu.highlighted = None;
            menu.pressed = None;
        }
    }

    /// A button went down on the menu.
    pub(crate) fn menu_pressed(&mut self, button: Button) {
        if let Some(menu) = self.menu.as_mut().filter(|menu| menu.takes(button)) {
            menu.pressed_by = button;
            // Not the place: until the pointer moves, Hyprland's is made up.
            menu.pressed = menu.highlighted;
            menu.pressed_at = menu.pointed;
        }
    }

    /// The place on the dock's surface of one on the popup, while an app is
    /// dragged out of that.
    pub(crate) fn lent_at(&mut self, at: (f64, f64)) -> Option<(WlSurface, (f64, f64))> {
        let menu = self.menu.as_mut()?;
        let corner = menu.lent?;
        let (x, y) = match menu.pointed {
            Some(before) if menu.grown => since(before, at),
            _ => at,
        };
        menu.pointed = Some((x, y));
        Some((menu.dock.clone(), (corner.0 + x, corner.1 + y)))
    }

    /// Whether the pointer takes along what the button is down on.
    pub(crate) fn menu_pulls(&self, at: (f64, f64)) -> bool {
        self.menu.as_ref().is_some_and(|menu| {
            let from = menu.pressed_at.filter(|_| menu.pressed.is_some());
            from.is_some_and(|from| !is_near(from, at))
        })
    }

    /// Starts to drag an app out of the menu. The rest of that folds up.
    pub(crate) fn take_out(&mut self, pointer: u32, at: (f64, f64)) {
        let Some(mut menu) = self.menu.take() else {
            return;
        };
        let taken = self.taken(&menu, pointer, at);
        let mut fails = false;
        // The dock hears of them now.
        let mut pointers = Vec::new();
        let lent = taken.and_then(|(index, drag)| {
            let row = menu.pressed;
            self.fold(&menu, row);
            let catching = self.xdg.as_ref().and_then(|xdg| xdg.catching.as_ref());
            let (capabilities, compositor) = (&self.capabilities, &self.compositor);
            let known = menu.pointers.clone();
            let lent = menu.lend(capabilities, catching, compositor, &self.qh);
            if lent.is_ok() {
                pointers = known;
            }
            if let Err(error) = &lent {
                self.log(&format!("nothing can be taken out of the menu: {error}"));
                fails = true;
            }
            lent.ok().map(|()| (index, drag))
        });
        // Not again with each motion. It can still be a click.
        menu.pressed_at = None;
        self.menu = Some(menu);
        if let Some((index, drag)) = lent {
            self.docks[index].menu = false;
            self.docks[index].end_drag();
            for (other, word) in pointers {
                match word {
                    Some((entered, at)) if other != pointer => {
                        let size = self.docks[index].told_size();
                        self.told(index, other, entered, at, size);
                    }
                    _ => self.docks[index].left(other),
                }
            }
            self.docks[index].drag = Some(drag);
            self.log("drag started: out of a group");
            self.member_to(pointer, at);
        } else if fails {
            // The rest of it folds up already.
            self.close_menu("it cannot be drawn");
        }
    }

    /// The dock of the menu, and what is dragged out of it.
    fn taken(&self, menu: &Menu, pointer: u32, at: (f64, f64)) -> Option<(usize, Drag)> {
        let taken = self.options.menus.takes(menu.pressed?)?;
        let index = self.index_of(&menu.dock)?;
        let (from, ((x, y), _)) = (menu.pressed_at?, menu.place()?);
        let part = |at: f64, corner: f32| {
            let part = (at as f32 - corner) / taken.side.max(1.0);
            // It may have been the name.
            part.clamp(0.0, 1.0)
        };
        let grip = (part(from.0, taken.icon.0), part(from.1, taken.icon.1));
        let at = (f64::from(x) + at.0, f64::from(y) + at.1);
        let may = self.capabilities.subcompositor.is_some()
            && !self
                .docks
                .iter()
                .any(|dock| dock.drag.as_ref().is_some_and(Drag::is_held))
            && self.docks[index].arrangement == self.arrangement
            && self.docks[index].is_current();
        let drag = self.docks[index].member_drag(pointer, taken.key, &menu.key, grip, at);
        drag.filter(|_| may).map(|drag| (index, drag))
    }

    /// And up again.
    pub(crate) fn menu_released(
        &mut self,
        seat: WlSeat,
        button: Button,
        at: (f64, f64),
        serial: u32,
    ) {
        let menu = self.menu.as_mut();
        let Some(menu) = menu.filter(|menu| menu.pressed_by == button) else {
            return;
        };
        let row = menu
            .pressed
            .take()
            .filter(|&row| menu.row_at(at) == Some(row));
        if let Some(row) = row {
            let click = Click {
                key: Key::clone(&menu.key),
                button,
                output: menu.output.clone(),
                seat,
                surface: menu.popup.wl_surface().clone(),
                serial,
                pressed: serial,
            };
            // `settle` does it once the list of windows is the newest one.
            self.chosen = Some((row, click));
        }
    }

    /// Whether a button that goes down now closes a menu, or has just done so.
    pub(crate) fn closes_menu(&self) -> bool {
        let dismissed = self.dismissed.as_ref();
        self.menu.is_some() || dismissed.is_some_and(|last| last.at.elapsed() < SAME_CLICK)
    }

    /// A button went down on a dock. Returns whether that is for the icon it is
    /// on, and not only for the menu that it closes.
    pub(crate) fn menu_lets(
        &mut self,
        surface: &WlSurface,
        key: Option<&Key>,
        button: Option<Button>,
    ) -> bool {
        let dismissed = self.dismissed.take();
        let own = |dock: &WlSurface, own: &Key| dock == surface && key == Some(own);
        let on_own_icon = if let Some(menu) = &self.menu {
            let on_own_icon = own(&menu.dock, &menu.key);
            self.fold_menu("a click on the dock");
            on_own_icon
        } else if let Some(last) = dismissed.filter(|last| last.at.elapsed() < SAME_CLICK) {
            own(&last.dock, &last.key)
        } else {
            return true;
        };
        button.is_some_and(|button| counts(button, on_own_icon))
    }

    /// Does what the chosen row is for.
    pub(crate) fn choose(&mut self) {
        let Some((row, click)) = self.chosen.take() else {
            return;
        };
        let chosen = self.options.menus.choose(&self.windows, row, &click);
        if chosen.rearranged {
            self.rearrange();
        }
        // While the menu is there: the token is for a click on its surface.
        if let Some(then) = chosen.start {
            self.with_token(&click, then);
        }
        if !chosen.stays {
            self.fold_menu("a row is chosen");
        }
    }

    /// Where the icon of this item is about to be.
    pub(crate) fn next_spot(&self, index: usize, key: &Key) -> Option<Spot> {
        let dock = &self.docks[index];
        if dock.arrangement == self.arrangement {
            dock.next_spot(&dock.placement, key)
        } else {
            dock.next_spot(&self.placement(dock.name.as_deref()), key)
        }
    }

    /// Closes the menu if its icon is about to be elsewhere.
    pub(crate) fn check_menu(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        let Some(index) = self.index_of(&menu.dock) else {
            return self.close_menu("its dock is gone");
        };
        let dock = &self.docks[index];
        if menu.is_lent() && !dock.drag.as_ref().is_some_and(Drag::is_held) {
            return self.close_menu("its app is let go");
        }
        if dock.hide.goes() {
            return self.close_menu("the dock hides");
        }
        let next = self.next_spot(index, &menu.key);
        // An app that is dragged is let go on the popup, wherever that is.
        let catches = menu.catches.as_ref().filter(|_| !menu.is_lent());
        if next != Some(menu.spot) {
            self.close_menu("its icon has moved");
        } else if catches
            .is_some_and(|catches| !self.dock_sizes().eq(catches.docks.iter().copied()))
        {
            self.close_menu("another dock has changed");
        } else if let Some(menu) = self.menu.as_mut().filter(|menu| !menu.is_lent()) {
            let (menus, output) = (&mut self.options.menus, menu.output.as_deref());
            match menus.keeps(&self.windows, &menu.key, output) {
                Kept::Same => {}
                Kept::Redrawn => menu.drawn = None,
                Kept::Smaller(layout) => {
                    menu.layout = layout.in_pixels(menu.spot.scale);
                    menu.size = menu.size.map(|_| menu.layout.size);
                    let at = menu.pointed.filter(|_| !menu.inside.is_empty());
                    menu.highlighted = at.and_then(|at| menu.row_at(at));
                    menu.pressed = None;
                    menu.around = None;
                    menu.drawn = None;
                    // Its number may now be that of another row.
                    self.chosen = None;
                    let ((width, height), called) = (menu.layout.size, menu.called());
                    self.log(&format!("{called} smaller; {width}x{height}"));
                }
                Kept::Gone if menu.hover => {
                    let click = Click {
                        key: Key::clone(&menu.key),
                        button: Button::Left,
                        output: menu.output.clone(),
                        seat: menu.seat.clone(),
                        surface: menu.dock.clone(),
                        serial: 0,
                        pressed: 0,
                    };
                    let (anchor, left) = (menu.anchor, menu.left);
                    self.open_popup(&click, Opens::Again { anchor, left });
                }
                Kept::Gone => self.close_menu("its rows have changed"),
            }
        }
    }

    pub(crate) fn draw_menu(&mut self) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        let Some(size) = menu.size.filter(|_| !menu.waiting && !menu.is_lent()) else {
            return;
        };
        let picture = Picture {
            size,
            highlighted: menu.highlighted,
            version: self.version,
            label_version: self.label_version,
        };
        if menu.drawn == Some(picture) && !menu.moves {
            if let Err(error) = self.put_aside() {
                self.log(&format!("cannot draw a menu: {error}"));
                self.close_menu("it cannot be drawn");
            }
            return;
        }
        let menus = &mut *self.options.menus;
        match menu.draw(
            picture,
            menus,
            &self.capabilities,
            &self.compositor,
            &self.qh,
        ) {
            Ok(_) => {}
            Err(error) => {
                self.log(&format!("cannot draw a menu: {error}"));
                self.close_menu("it cannot be drawn");
            }
        }
    }

    /// The compositor is ready for the next frame of the menu.
    pub(crate) fn menu_framed(&mut self) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        menu.waiting = false;
        let called = menu.called();
        if !std::mem::replace(&mut menu.shown, true) {
            let (width, height) = menu.size.unwrap_or_default();
            let took = menu.opened.elapsed().as_secs_f32() * 1000.0;
            let text = format!("{called} shown; {width}x{height}, after {took:.1} ms");
            self.log(&text);
        }
        self.end_aside();
    }
}

fn new_pool(width: u32, height: u32, shm: &Shm) -> Result<SlotPool, String> {
    let bytes = width as usize * height as usize * 4;
    SlotPool::new(bytes, shm).map_err(|error| error.to_string())
}

impl PopupHandler for Shell {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        configure: PopupConfigure,
    ) {
        let menu = self.menu.as_mut().filter(|menu| &menu.popup == popup);
        if let Some(menu) = menu {
            let (width, height) = menu.layout.size;
            let fits = |given: i32, wanted: u32| match u32::try_from(given) {
                Ok(given) if given > 0 => given.min(wanted),
                _ => wanted,
            };
            let size = (fits(configure.width, width), fits(configure.height, height));
            let before = menu.size.map_or(height, |size| size.1);
            menu.size = Some(size);
            menu.position = Some(configure.position);
            if size.1 != before
                && let Some(layout) = self.options.menus.fit(size.1)
            {
                // The size stays the one that was asked for.
                menu.layout.rows = layout.rows;
                menu.layout.columns = layout.columns;
                menu.around = None;
                menu.highlighted = None;
                menu.pressed = None;
                // Its number may now be that of another row.
                self.chosen = None;
            }
            // It is to be answered with a drawing, also of the same size.
            menu.drawn = None;
        } else if let Some(beside) = self.beside(|beside| beside.asks_with(popup)) {
            beside.answered(popup, Some(configure.position));
        }
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        let menu = self.menu.as_ref().filter(|menu| &menu.popup == popup);
        let Some(menu) = menu else {
            if let Some(beside) = self.beside(|beside| beside.asks_with(popup)) {
                beside.answered(popup, None);
            }
            return;
        };
        // Nobody has clicked to have the other one gone.
        self.dismissed = (!menu.hover).then(|| Dismissed {
            at: Instant::now(),
            dock: menu.dock.clone(),
            key: Key::clone(&menu.key),
        });
        self.menu_goes("by the compositor", true, true);
    }
}

/// Of the keyboard that a menu listens to.
struct MenuKeys;

impl Dispatch2<WlKeyboard, Shell> for MenuKeys {
    fn event(
        &self,
        shell: &mut Shell,
        keyboard: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if let wl_keyboard::Event::Key {
            key: ESCAPE,
            state: WEnum::Value(KeyState::Pressed),
            ..
        } = event
        {
            let menu = shell.menu.as_ref();
            if menu.is_some_and(|menu| menu.keyboard.as_ref() == Some(keyboard)) {
                shell.fold_menu("Escape");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_stays_where_it_is_when_the_popup_grows() {
        let beyond = f64::from(BEYOND);
        let mut before = (170.0, 100.0);
        // From one end of a wide desktop to the other, in both ways to count.
        for place in [(236.0, -190.0), (-3000.0, -900.0), (900.0, 40.0)] {
            let grown = (place.0 + beyond, place.1 + beyond);
            assert_eq!(since(before, place), place);
            assert_eq!(since(before, grown), place);
            before = place;
        }
    }

    fn layout() -> MenuLayout {
        MenuLayout {
            size: (200, 81),
            // With a line between the second and the third.
            rows: vec![6..30, 30..54, 63..75],
            columns: None,
            loose: false,
            gap: 8,
            center: None,
            shadow: (18, 13, 23),
        }
    }

    #[test]
    fn rows_beside_each_other_are_told_apart() {
        let mut layout = layout();
        layout.rows = vec![0..20, 0..20, 20..40];
        layout.columns = Some(vec![0..50, 60..100, 30..40]);
        let at = |x: f64, y: f64| layout.row_at((200, 81), (x, y));
        assert_eq!((at(10.0, 5.0), at(60.0, 5.0)), (Some(0), Some(1)));
        assert_eq!((at(55.0, 5.0), at(10.0, 30.0)), (None, None));
        assert_eq!(at(39.0, 30.0), Some(2));
        // The one that is above.
        layout.rows[2] = 10..40;
        assert_eq!(layout.row_at((200, 81), (35.0, 15.0)), Some(2));
    }

    #[test]
    fn a_row_is_found_only_inside_of_the_menu() {
        let layout = layout();
        let at = |x: f64, y: f64| layout.row_at((200, 81), (x, y));
        assert_eq!(at(0.0, 6.0), Some(0));
        assert_eq!(at(199.9, 29.9), Some(0));
        assert_eq!(at(100.0, 30.0), Some(1));
        assert_eq!(at(100.0, 70.0), Some(2));
        // Above the first, on the line, and below the last.
        assert_eq!(
            (at(9.0, 5.9), at(9.0, 58.0), at(9.0, 75.0)),
            (None, None, None)
        );
        // What Hyprland tells of the rest of the screen.
        assert_eq!((at(-1.0, 10.0), at(200.0, 10.0)), (None, None));
        assert_eq!(at(10.0, -3.0), None);
        // The compositor has cut it.
        assert_eq!(layout.row_at((200, 60), (100.0, 70.0)), None);
    }

    #[test]
    fn only_another_icon_gets_its_menu_from_the_click_that_closes_one() {
        assert!(counts(Button::Right, false));
        assert!(!counts(Button::Right, true));
        for button in [Button::Left, Button::Middle] {
            assert!(!counts(button, false) && !counts(button, true));
        }
    }

    #[test]
    fn the_grab_is_for_kwin_and_hyprland() {
        let works = |names: &[&str]| grab_works(names.iter().copied());
        assert!(works(&["wl_shm", "org_kde_plasma_shell"]));
        assert!(works(&["hyprland_toplevel_export_manager_v1"]));
        // Sway has this one of KDE.
        assert!(!works(&[
            "org_kde_kwin_server_decoration_manager",
            "xdg_wm_base"
        ]));
    }

    #[test]
    fn a_menu_is_beside_the_bar_or_a_larger_icon() {
        let bar = Area {
            x: 20,
            y: 30,
            width: 66,
            height: 66,
        };
        let icon = |x, y, side| Rect {
            x,
            y,
            width: side,
            height: side,
        };
        let sides = |edge, icon| {
            let Rect {
                x,
                y,
                width,
                height,
            } = up_to_bar(edge, icon, bar);
            (x, y, x + width, y + height)
        };
        let small = icon(29.0, 39.0, 48.0);
        assert_eq!(sides(DockEdge::Bottom, small), (29.0, 30.0, 77.0, 87.0));
        assert_eq!(sides(DockEdge::Left, small), (29.0, 39.0, 86.0, 87.0));
        assert_eq!(sides(DockEdge::Right, small), (20.0, 39.0, 77.0, 87.0));
        let large = icon(10.0, 10.0, 80.0);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            assert_eq!(sides(edge, large), (10.0, 10.0, 90.0, 90.0));
        }
    }

    #[test]
    fn the_anchor_is_the_icon_in_logical_pixels_and_on_the_surface() {
        let icon = Rect {
            x: 150.0,
            y: -3.0,
            width: 72.0,
            height: 72.0,
        };
        let scale = Scale::from_120ths(180).unwrap_or(Scale::ONE);
        assert_eq!(anchor_rect(icon, scale, (400, 100)), (100, 0, 48, 46));
        // Past the end of the surface something is left.
        assert_eq!(anchor_rect(icon, scale, (100, 100)), (100, 0, 1, 46));
    }
}
