//! The order of the colors in a buffer.

use wayland_client::protocol::wl_shm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelFormat {
    /// Red first in memory, as tiny-skia draws: nothing to convert.
    Abgr8888,
    /// Blue first in memory. Every compositor takes it.
    Argb8888,
}

impl PixelFormat {
    pub fn choose(offered: &[wl_shm::Format]) -> Self {
        if offered.contains(&wl_shm::Format::Abgr8888) {
            Self::Abgr8888
        } else {
            Self::Argb8888
        }
    }

    pub const fn shm(self) -> wl_shm::Format {
        match self {
            Self::Abgr8888 => wl_shm::Format::Abgr8888,
            Self::Argb8888 => wl_shm::Format::Argb8888,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Abgr8888 => "ABGR8888",
            Self::Argb8888 => "ARGB8888",
        }
    }

    /// The bytes of one pixel, from `0xAARRGGBB`.
    pub const fn bytes(self, color: u32) -> [u8; 4] {
        let [blue, green, red, alpha] = color.to_le_bytes();
        match self {
            Self::Abgr8888 => [red, green, blue, alpha],
            Self::Argb8888 => [blue, green, red, alpha],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_keep_their_places() {
        let color = 0xAA11_2233;
        assert_eq!(PixelFormat::Abgr8888.bytes(color), [0x11, 0x22, 0x33, 0xAA]);
        assert_eq!(PixelFormat::Argb8888.bytes(color), [0x33, 0x22, 0x11, 0xAA]);
    }

    #[test]
    fn the_order_that_needs_no_conversion_is_preferred() {
        use wl_shm::Format::{Abgr8888, Argb8888, Xrgb8888};
        let offered = [Argb8888, Xrgb8888, Abgr8888];
        assert_eq!(PixelFormat::choose(&offered), PixelFormat::Abgr8888);
        assert_eq!(PixelFormat::choose(&offered[..2]), PixelFormat::Argb8888);
        assert_eq!(PixelFormat::choose(&[]), PixelFormat::Argb8888);
    }
}
