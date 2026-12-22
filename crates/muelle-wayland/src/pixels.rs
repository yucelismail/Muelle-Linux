//! The order of the colors in a buffer.

use wayland_client::protocol::wl_shm;

use crate::canvas::PixelOrder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelFormat {
    /// Red first in memory, as tiny-skia will draw icons: nothing to convert.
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

    /// The names are from the highest byte down, so in memory it is reversed.
    pub const fn order(self) -> PixelOrder {
        match self {
            Self::Abgr8888 => PixelOrder::Rgba,
            Self::Argb8888 => PixelOrder::Bgra,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_keep_their_places() {
        assert_eq!(PixelFormat::Abgr8888.order(), PixelOrder::Rgba);
        assert_eq!(PixelFormat::Argb8888.order(), PixelOrder::Bgra);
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
