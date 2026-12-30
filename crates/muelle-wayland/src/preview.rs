//! The windows of an app beside its icon, for a pointer that rests on that. It
//! is a popup like a menu (`menu.rs`), but nobody has asked for it: it takes no
//! grab and no keys, the dock goes on as if it were not there, and it goes when
//! the pointer has left both.

use std::time::{Duration, Instant};

use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_surface::WlSurface;

use crate::{
    menu::Opens,
    press::{Button, Click, Key},
    shell::Shell,
};

/// How long the pointer rests on an icon before (`PREVIEW_DWELL_MS` of
/// `apps/dock/src/app.rs`).
const DWELL: Duration = Duration::from_millis(420);
/// And how long it may be elsewhere, such as between the icon and the popup,
/// where nobody tells of it (`multi_window_view.rs` in `apps/dock/src`).
const LINGER: Duration = Duration::from_millis(400);

/// An icon in a dock.
type Icon = (WlSurface, Key);

#[derive(Default)]
pub(crate) struct Resting {
    /// The icon under the pointer, if it has something to show, and since when.
    on: Option<(Icon, Instant)>,
    /// Shows nothing until the pointer has been elsewhere: it was clicked, or
    /// there was nothing.
    quiet: Option<Icon>,
}

impl Resting {
    pub fn ends(&self) -> Option<Instant> {
        self.on.as_ref().map(|&(_, since)| since + DWELL)
    }
}

impl Shell {
    /// The icons under the pointers, each with its dock and that pointer.
    fn icons_pointed(&self) -> Vec<(usize, u32, Icon)> {
        let docks = self.docks.iter().enumerate();
        let pointed = docks.filter_map(|(index, dock)| {
            let (pointer, along) = dock.hover.by()?;
            let item = dock.geometry.icon_at(dock.drawn.as_ref()?.pose, along)?;
            let key = dock.placement.keys.get(item)?.clone()?;
            Some((index, pointer, (dock.layer.wl_surface().clone(), key)))
        });
        pointed.collect()
    }

    /// Whether the popup could open beside an icon of this dock now.
    fn may_show(&self, index: usize, key: &Key) -> bool {
        let dock = &self.docks[index];
        let scale = dock.drawn.as_ref().map(|drawn| drawn.scale);
        // Another menu has been asked for.
        self.menu.as_ref().is_none_or(|menu| menu.hover)
            && self.fold.is_none()
            && self.docks.iter().all(|dock| dock.drag.is_none())
            && dock.hide.is_out()
            && !dock.hide.is_pressed()
            // Else a moment later.
            && dock.is_current()
            && dock.spot_of(key).map(|spot| spot.scale) == scale
    }

    /// Follows the pointer: opens the popup, and closes it.
    pub(crate) fn follow_rest(&mut self) {
        let now = Instant::now();
        let pointed = self.icons_pointed();
        let is_pointed = |icon: &Icon| pointed.iter().any(|(_, _, other)| other == icon);
        if !self.resting.quiet.as_ref().is_some_and(is_pointed) {
            self.resting.quiet = None;
        }
        let mut open = None;
        if let Some(menu) = self.menu.as_mut().filter(|menu| menu.hover) {
            let own = (menu.dock.clone(), Key::clone(&menu.key));
            if is_pointed(&own) || !menu.inside.is_empty() {
                menu.left = None;
            } else if now >= *menu.left.get_or_insert(now) + LINGER {
                self.close_menu("the pointer has left");
            }
            open = Some(own).filter(is_pointed);
        }
        let mut pointed = pointed.into_iter();
        // One pointer after the other.
        let wanted = pointed.find(|(index, _, icon)| {
            let output = self.docks[*index].name.as_deref();
            open.is_none()
                && self.resting.quiet.as_ref() != Some(icon)
                && self.may_show(*index, &icon.1)
                && self.options.menus.previews(&icon.1, output)
        });
        let Some((index, pointer, icon)) = wanted else {
            self.resting.on = None;
            return;
        };
        let since = match &self.resting.on {
            Some((before, since)) if *before == icon => *since,
            _ => now,
        };
        if now < since + DWELL {
            self.resting.on = Some((icon, since));
            return;
        }
        self.resting.on = None;
        if let Some(seat) = self.pointers.seat_of(pointer) {
            let click = Click {
                key: Key::clone(&icon.1),
                button: Button::Left,
                output: self.docks[index].name.clone(),
                seat,
                surface: icon.0.clone(),
                serial: 0,
                pressed: 0,
            };
            self.open_popup(&click, Opens::Resting);
        }
        if self.menu.is_none() {
            // Not again and again.
            self.resting.quiet = Some(icon);
        }
    }

    /// When `follow_rest` has something to do, though nothing happens.
    pub(crate) fn rest_ends(&self) -> Option<Instant> {
        let left = self.menu.as_ref().and_then(|menu| menu.left);
        let goes = left.map(|left| left + LINGER);
        goes.into_iter().chain(self.resting.ends()).min()
    }

    /// A button goes down on a dock, on this icon. That is not only for the
    /// popup, as it is with a menu.
    pub(crate) fn rest_is_over(&mut self, surface: &WlSurface, key: Option<&Key>) {
        if self.menu.as_ref().is_some_and(|menu| menu.hover) {
            self.close_menu("a click on the dock");
        }
        self.resting.on = None;
        self.resting.quiet = key.map(|key| (surface.clone(), Key::clone(key)));
    }

    /// The popup has gone without having been on the screen.
    pub(crate) fn never_shown(&mut self, icon: Icon) {
        self.resting.quiet = Some(icon);
    }
}
