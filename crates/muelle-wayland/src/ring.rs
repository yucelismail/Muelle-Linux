//! The buffers that magnification draws into, in a pool of their own: they
//! are only there while a dock moves, and their memory goes with them.

use smithay_client_toolkit::shm::{
    Shm,
    slot::{Buffer, SlotPool},
};

use crate::pixels::PixelFormat;

/// One on the screen, one on its way there, one to draw into.
const MOST: usize = 3;

pub(crate) struct Ring {
    pool: SlotPool,
    size: (i32, i32),
    pixels: PixelFormat,
    buffers: Vec<Buffer>,
}

impl Ring {
    /// Room for buffers of this many pixels, which only takes memory once it
    /// is drawn into.
    pub fn new(shm: &Shm, size: (i32, i32), pixels: PixelFormat) -> Result<Self, String> {
        // Within the limits of `Scale::buffer`, also three times. The pool
        // starts each at a multiple of 64.
        let bytes = (size.0.unsigned_abs() * size.1.unsigned_abs() * 4) as usize;
        let pool = SlotPool::new(bytes.next_multiple_of(64) * MOST, shm);
        Ok(Self {
            pool: pool.map_err(|error| error.to_string())?,
            size,
            pixels,
            buffers: Vec::new(),
        })
    }

    pub fn is_for(&self, size: (i32, i32), pixels: PixelFormat) -> bool {
        (self.size, self.pixels) == (size, pixels)
    }

    /// A buffer that the compositor does not hold, with what was last drawn
    /// into it; `None` while it holds all of them.
    pub fn free(&mut self) -> Result<Option<(&Buffer, &mut [u8])>, String> {
        let pool = &mut self.pool;
        let free = |buffer: &Buffer| !buffer.slot().has_active_buffers();
        let index = match self.buffers.iter().position(free) {
            Some(index) => index,
            None if self.buffers.len() == MOST => return Ok(None),
            None => {
                let (width, height) = self.size;
                let (buffer, _) = pool
                    .create_buffer(width, height, width * 4, self.pixels.shm())
                    .map_err(|error| error.to_string())?;
                self.buffers.push(buffer);
                self.buffers.len() - 1
            }
        };
        let buffer = &self.buffers[index];
        Ok(buffer.canvas(pool).map(|canvas| (buffer, canvas)))
    }
}
