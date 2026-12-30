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
    /// The icon under a pointer, and that pointer.
    fn icon_pointed(&self) -> Option<(usize, u32, Key)> {
        self.docks.iter().enumerate().find_map(|(index, dock)| {
            let (pointer, along) = dock.hover.by()?;
            let item = dock.geometry.icon_at(dock.drawn.as_ref()?.pose, along)?;
            let key = dock.placement.keys.get(item)?.clone()?;
            Some((index, pointer, key))
        })
    }

    /// Follows the pointer: opens the popup, and closes it.
    pub(crate) fn follow_rest(&mut self) {
        let now = Instant::now();
        let pointed = self.icon_pointed();
        let icon = pointed.as_ref().map(|(index, _, key)| {
            let surface = self.docks[*index].layer.wl_surface();
            (surface.clone(), Key::clone(key))
        });
        if self.resting.quiet != icon {
            self.resting.quiet = None;
        }
        let mut shows_it = false;
        if let Some(menu) = self.menu.as_mut().filter(|menu| menu.hover) {
            let own = |(surface, key): &Icon| surface == &menu.dock && key == &menu.key;
            shows_it = icon.as_ref().is_some_and(own);
            if shows_it || menu.inside.is_some() {
                menu.left = None;
            } else if now >= *menu.left.get_or_insert(now) + LINGER {
                self.close_menu("the pointer has left");
            }
        }
        let may_open = |index: usize| {
            let dock = &self.docks[index];
            // Another menu has been asked for.
            self.menu.as_ref().is_none_or(|menu| menu.hover)
                && self.fold.is_none()
                && dock.hide.is_out()
                && !dock.hide.is_pressed()
                && dock.drag.is_none()
        };
        let wanted = pointed.zip(icon).filter(|((index, _, key), icon)| {
            let output = self.docks[*index].name.as_deref();
            !shows_it
                && self.resting.quiet.as_ref() != Some(icon)
                && may_open(*index)
                && self.options.menus.previews(key, output)
        });
        let Some(((index, pointer, key), icon)) = wanted else {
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
                key,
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
