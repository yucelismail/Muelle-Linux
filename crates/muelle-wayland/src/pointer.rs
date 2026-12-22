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

use crate::shell::Shell;

struct Pointer {
    seat: WlSeat,
    /// The docks know it by this; never used again for another one.
    number: u32,
    themed: ThemedPointer,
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

    fn has(&self, seat: &WlSeat) -> bool {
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
        });
        Ok(())
    }

    /// Forgets the pointer of a seat. Returns its number.
    fn remove(&mut self, seat: &WlSeat) -> Option<u32> {
        let index = self.known.iter().position(|known| &known.seat == seat)?;
        Some(self.known.swap_remove(index).number)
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
        for event in events {
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_at(&event.surface, number, true, event.position);
                }
                PointerEventKind::Motion { .. } => {
                    self.pointer_at(&event.surface, number, false, event.position);
                }
                PointerEventKind::Leave { .. } => self.pointer_left(number),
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
            // It may be gone without having left.
            self.pointer_left(number);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        if let Some(number) = self.pointers.remove(&seat) {
            self.pointer_left(number);
        }
    }
}
