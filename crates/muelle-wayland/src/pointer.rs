//! The pointers of the user's seats, and which dock they are on. Touch does
//! not come here: a finger has no place before it taps.

use smithay_client_toolkit::{
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{
            CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
        },
    },
    shm::Shm,
};
use wayland_client::{
    Connection, QueueHandle,
    protocol::{wl_pointer::WlPointer, wl_seat::WlSeat, wl_surface::WlSurface},
};

use crate::{
    menu::Menu,
    press::{Button, Click, Pressed},
    shell::Shell,
};

struct Pointer {
    seat: WlSeat,
    /// The docks know it by this; never used again for another one.
    number: u32,
    themed: ThemedPointer,
    /// Where each button went down, while it is.
    pressed: [Option<Pressed>; Button::COUNT],
}

pub(crate) struct Pointers {
    pub seats: SeatState,
    known: Vec<Pointer>,
    count: u32,
    /// The cursor could not be set, which the log says once.
    failed: bool,
}

impl Pointers {
    pub const fn new(seats: SeatState) -> Self {
        Self {
            seats,
            known: Vec::new(),
            count: 0,
            failed: false,
        }
    }

    pub fn has(&self, seat: &WlSeat) -> bool {
        self.known.iter().any(|pointer| &pointer.seat == seat)
    }

    /// `surface` is for the cursor's picture, where the compositor does not
    /// draw it by name.
    pub fn add(
        &mut self,
        qh: &QueueHandle<Shell>,
        shm: &Shm,
        seat: WlSeat,
        surface: WlSurface,
    ) -> Result<(), String> {
        let themed = self
            .seats
            .get_pointer_with_theme::<Shell, ()>(
                qh,
                &seat,
                shm.wl_shm(),
                surface,
                ThemeSpec::System,
            )
            .map_err(|error| error.to_string())?;
        self.count += 1;
        self.known.push(Pointer {
            seat,
            number: self.count,
            themed,
            pressed: Default::default(),
        });
        Ok(())
    }

    pub fn seat_of(&self, number: u32) -> Option<WlSeat> {
        let mut known = self.known.iter();
        let pointer = known.find(|pointer| pointer.number == number)?;
        Some(pointer.seat.clone())
    }

    /// What its left button is down on.
    pub fn on_left(&self, number: u32) -> Option<&Pressed> {
        let mut known = self.known.iter();
        let pointer = known.find(|pointer| pointer.number == number)?;
        pointer.pressed[Button::Left as usize].as_ref()
    }

    /// Whether this pointer takes along what its left button is down on.
    pub fn pulls(&self, number: u32, at: (f64, f64)) -> bool {
        self.on_left(number)
            .is_some_and(|pressed| pressed.pulls(at))
    }

    /// Whether a drag may start on this surface with the next motion.
    pub fn may_drag(&self, surface: &WlSurface) -> bool {
        let left = |pointer: &Pointer| {
            let pressed = pointer.pressed[Button::Left as usize].as_ref();
            pressed.is_some_and(|pressed| pressed.grip.is_some() && &pressed.surface == surface)
        };
        self.known.iter().any(left)
    }

    /// Forgets the pointer of a seat. Returns its number.
    fn remove(&mut self, seat: &WlSeat) -> Option<u32> {
        let index = self.known.iter().position(|known| &known.seat == seat)?;
        Some(self.known.swap_remove(index).number)
    }
}

impl Shell {
    /// Takes what this button of a pointer is pressed on now. Returns what it
    /// was.
    pub(crate) fn press(
        &mut self,
        number: u32,
        button: Button,
        on: Option<Pressed>,
    ) -> Option<(WlSeat, Pressed)> {
        let mut known = self.pointers.known.iter_mut();
        let pointer = known.find(|pointer| pointer.number == number)?;
        let before = std::mem::replace(&mut pointer.pressed[button as usize], on)?;
        Some((pointer.seat.clone(), before))
    }

    fn release_all(&mut self, number: u32) {
        for button in [Button::Left, Button::Middle, Button::Right] {
            self.press(number, button, None);
        }
    }

    /// The popup that an app is dragged out of still has the pointer.
    fn on_lent(&mut self, event: &PointerEvent, number: u32, lost: bool) {
        match event.kind {
            PointerEventKind::Motion { .. } => self.member_to(number, event.position),
            PointerEventKind::Release { button, .. } => {
                self.button_up(number, button);
                if Button::from_code(button) == Some(Button::Left) {
                    self.member_released(number, event.position, lost);
                }
            }
            PointerEventKind::Press { button, .. } => match Button::from_code(button) {
                Some(Button::Right) => self.close_menu("the right button"),
                Some(Button::Left) => self.close_menu("the button is down again"),
                _ => {}
            },
            // Without a release, such as when the screen is locked.
            PointerEventKind::Leave { .. } => {
                self.release_all(number);
                self.pointer_left(number);
            }
            _ => {}
        }
    }

    fn on_menu(&mut self, event: &PointerEvent, number: u32) {
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                self.menu_has(number, true);
            }
            PointerEventKind::Leave { .. } => self.menu_has(number, false),
            _ => {}
        }
        match event.kind {
            // Its place is not yet the pointer's in Hyprland.
            PointerEventKind::Enter { .. } if self.capabilities.lets_go() => {}
            // It may stay there: the menu can also open under it.
            PointerEventKind::Enter { .. } => self.menu_pointed(event.position),
            PointerEventKind::Axis { .. } => {}
            PointerEventKind::Motion { .. } => {
                self.menu_pointed(event.position);
                if self.menu_pulls(event.position) {
                    self.take_out(number, event.position);
                }
            }
            PointerEventKind::Leave { .. } => self.menu_left(),
            PointerEventKind::Press { button, .. } => {
                if let Some(button) = Button::from_code(button) {
                    self.menu_pressed(button);
                }
            }
            PointerEventKind::Release { button, serial, .. } => {
                // It may have gone down on a dock.
                self.button_up(number, button);
                let seat = self.pointers.seat_of(number);
                if let Some((seat, button)) = seat.zip(Button::from_code(button)) {
                    self.menu_released(seat, button, event.position, serial);
                }
            }
        }
    }

    /// Outside of the menu, where the dock itself has to see to that.
    fn off_menu(&mut self, event: &PointerEvent, number: u32) {
        match event.kind {
            PointerEventKind::Press { .. } => self.fold_menu("a click outside"),
            // It may have gone down on a dock.
            PointerEventKind::Release { button, .. } => self.button_up(number, button),
            _ => {}
        }
    }

    /// At the edge of the screen, where a panel is between that and the dock.
    fn on_trigger(&mut self, event: &PointerEvent, number: u32) {
        match event.kind {
            PointerEventKind::Enter { .. } => {
                self.behind_panel(&event.surface, number, true, event.position);
            }
            PointerEventKind::Motion { .. } => {
                self.behind_panel(&event.surface, number, false, event.position);
            }
            PointerEventKind::Leave { .. } => {
                self.not_behind_panel(&event.surface, number, false);
                self.pointer_left(number);
            }
            PointerEventKind::Press { .. } => {
                self.not_behind_panel(&event.surface, number, true);
                if self.closes_menu() {
                    self.fold_menu("a click outside");
                }
            }
            PointerEventKind::Release { button, .. } => self.button_up(number, button),
            PointerEventKind::Axis { .. } => {}
        }
    }

    /// The pointer of this seat is gone.
    fn close_menu_of(&mut self, seat: &WlSeat) {
        if self.menu.as_ref().is_some_and(|menu| &menu.seat == seat) {
            self.close_menu("its pointer is gone");
        }
    }
}

impl PointerHandler for Shell {
    fn pointer_frame(
        &mut self,
        connection: &Connection,
        _: &QueueHandle<Self>,
        pointer: &WlPointer,
        events: &[PointerEvent],
    ) {
        let pointers = &mut self.pointers;
        let known = |known: &&Pointer| known.themed.pointer() == pointer;
        let Some(pointer) = pointers.known.iter().find(known) else {
            return;
        };
        let number = pointer.number;
        let mut failure = None;
        // It is whatever it was elsewhere until somebody sets it.
        let entered = |event: &PointerEvent| matches!(event.kind, PointerEventKind::Enter { .. });
        if events.iter().any(entered)
            && let Err(error) = pointer.themed.set_cursor(connection, CursorIcon::Default)
            && !std::mem::replace(&mut pointers.failed, true)
        {
            failure = Some(format!("cannot set the cursor: {error}"));
        }
        if let Some(failure) = failure {
            self.log(&failure);
        }
        for (index, event) in events.iter().enumerate() {
            let left = |event: &PointerEvent| matches!(event.kind, PointerEventKind::Leave { .. });
            if self.is_menu(&event.surface) {
                if self.menu.as_ref().is_some_and(Menu::is_lent) {
                    let lost = self.capabilities.lets_go() && events[index..].iter().any(left);
                    self.on_lent(event, number, lost);
                } else {
                    self.on_menu(event, number);
                }
                continue;
            }
            if self.catches(&event.surface) {
                self.off_menu(event, number);
                continue;
            }
            if self.is_trigger(&event.surface) {
                self.on_trigger(event, number);
                continue;
            }
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_at(&event.surface, number, true, event.position);
                }
                PointerEventKind::Motion { .. } => {
                    self.drag_to(number, event.position);
                    self.pointer_at(&event.surface, number, false, event.position);
                }
                PointerEventKind::Leave { .. } => {
                    self.release_all(number);
                    self.pointer_left(number);
                }
                PointerEventKind::Press { button, .. }
                    if self.drags(number) && Button::from_code(button) != Some(Button::Left) =>
                {
                    // The right one gives up, and is for nothing else.
                    if Button::from_code(button) == Some(Button::Right) {
                        self.drag_lost(number, "the right button");
                        self.release_all(number);
                        self.buttons_forgotten(number);
                    }
                }
                PointerEventKind::Press { button, serial, .. } => {
                    // It would have been let go before.
                    self.drag_lost(number, "the button is down again");
                    self.button_down(&event.surface, number, button);
                    let button = Button::from_code(button);
                    let key = self.key_at(&event.surface, event.position);
                    self.rest_is_over(&event.surface, key.as_ref());
                    let still = self.closes_menu().then_some(event.position);
                    let counts = self.menu_lets(&event.surface, key.as_ref(), button);
                    let Some(button) = button else {
                        continue;
                    };
                    let pressed = key.filter(|_| counts).map(|key| Pressed {
                        grip: (button == Button::Left && still.is_none())
                            .then(|| self.grip_at(&event.surface, &key, event.position))
                            .flatten(),
                        surface: event.surface.clone(),
                        key,
                        serial,
                        at: event.position,
                        size: self.size_of(&event.surface),
                        still,
                    });
                    self.press(number, button, pressed);
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.button_up(number, button);
                    let Some(button) = Button::from_code(button) else {
                        continue;
                    };
                    let lost = self.capabilities.lets_go() && events[index..].iter().any(left);
                    if button == Button::Left && self.drag_released(number, event.position, lost) {
                        // Where it is now counts as always again.
                        self.pointer_at(&event.surface, number, false, event.position);
                        continue;
                    }
                    let Some((seat, pressed)) = self.press(number, button, None) else {
                        continue;
                    };
                    // As long as the button is down, all is told to the
                    // surface where that was, wherever the pointer is.
                    let is_still = pressed.is_still(event.position);
                    let Pressed { surface, key, .. } = pressed;
                    if surface == event.surface
                        && (is_still
                            || self.key_at(&surface, event.position).as_ref() == Some(&key))
                    {
                        let serial = match button {
                            Button::Right => pressed.serial,
                            Button::Left | Button::Middle => serial,
                        };
                        self.clicked(Click {
                            key,
                            button,
                            output: None,
                            seat,
                            surface,
                            serial,
                            pressed: pressed.serial,
                        });
                    }
                }
                _ => {}
            }
        }
    }
}

impl SeatHandler for Shell {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.pointers.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && !self.pointers.has(&seat) {
            self.add_pointer(seat);
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(number) = self.pointers.remove(&seat)
        {
            self.close_menu_of(&seat);
            // It may be gone without having left.
            self.pointer_left(number);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        if let Some(number) = self.pointers.remove(&seat) {
            self.close_menu_of(&seat);
            self.pointer_left(number);
        }
    }
}
