//! From logical pixels to those of the screen.

use smithay_client_toolkit::reexports::protocols::wp::{
    fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1,
    viewporter::client::wp_viewport::WpViewport,
};

/// Far above any real dock. A wrong size must end in an error, not in filling
/// the memory.
const MAX_SIDE: u32 = 16_384;
const MAX_BYTES: u32 = 64 * 1024 * 1024;

/// Larger steps would make the surface visibly too large.
const MAX_STEP: u32 = 40;

/// How many pixels of the screen a logical one takes, in 120ths, as the
/// fractional scale protocol counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scale(u32);

impl Scale {
    pub const ONE: Self = Self(120);

    /// `None` for 0, which no screen has.
    pub fn from_120ths(value: u32) -> Option<Self> {
        (value > 0).then_some(Self(value))
    }

    /// `None` unless it is positive.
    pub fn from_whole(value: i32) -> Option<Self> {
        Self::from_120ths(u32::try_from(value).ok()?.checked_mul(120)?)
    }

    /// For a surface without a viewport, whose scale is a whole number.
    pub fn whole(self) -> i32 {
        (self.0 / 120).max(1).cast_signed()
    }

    pub const fn in_120ths(self) -> u32 {
        self.0
    }

    pub fn factor(self) -> f64 {
        f64::from(self.0) / 120.0
    }

    /// Position or length in the buffer, to the nearest pixel.
    pub fn pixels(self, logical: u32) -> u32 {
        let pixels = (u64::from(logical) * u64::from(self.0) + 60) / 120;
        u32::try_from(pixels).unwrap_or(u32::MAX)
    }

    /// Logical lengths that are multiples of this are whole pixels, so the
    /// compositor shows the buffer without resampling it. 1 where that would
    /// take too long a step.
    pub fn step(self) -> u32 {
        let step = 120 / gcd(self.0, 120);
        if step > MAX_STEP { 1 } else { step }
    }

    /// The buffer for a surface of this size; `None` past the limits.
    pub fn buffer(self, size: (u32, u32)) -> Option<(u32, u32)> {
        let (width, height) = (self.pixels(size.0), self.pixels(size.1));
        let bytes = width.checked_mul(4)?.checked_mul(height)?;
        let fits = width.min(height) > 0 && width.max(height) <= MAX_SIDE && bytes <= MAX_BYTES;
        fits.then_some((width, height))
    }
}

const fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The protocol objects that give one surface a fractional scale. They must
/// go before their surface does.
#[derive(Debug)]
pub(crate) struct Fractional {
    pub viewport: WpViewport,
    pub scale: WpFractionalScaleV1,
}

impl Drop for Fractional {
    fn drop(&mut self) {
        self.scale.destroy();
        self.viewport.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(value: u32) -> Scale {
        Scale(value)
    }

    #[test]
    fn zero_is_no_scale() {
        assert_eq!(Scale::from_120ths(0), None);
        assert_eq!(Scale::from_whole(0), None);
        assert_eq!(Scale::from_whole(-1), None);
        assert_eq!(Scale::from_whole(i32::MAX), None);
        assert_eq!(Scale::from_whole(2), Some(at(240)));
        assert_eq!(
            (at(240).whole(), at(150).whole(), at(60).whole()),
            (2, 1, 1)
        );
    }

    #[test]
    fn steps_make_whole_pixels() {
        let steps = [120, 126, 132, 150, 180, 210, 240, 121].map(|value| at(value).step());
        // 1x, 1.05x, 1.1x, 1.25x, 1.5x, 1.75x, 2x, and one with no usable step.
        assert_eq!(steps, [1, 20, 10, 4, 2, 4, 1, 1]);
    }

    #[test]
    fn a_length_goes_to_the_nearest_pixel() {
        assert_eq!(at(150).pixels(128), 160);
        assert_eq!(at(150).pixels(127), 159);
        assert_eq!(at(180).pixels(1), 2);
        assert_eq!(at(240).pixels(u32::MAX), u32::MAX);
    }

    #[test]
    fn a_buffer_past_the_limits_is_refused() {
        assert_eq!(Scale::ONE.buffer((MAX_SIDE, 1)), Some((MAX_SIDE, 1)));
        assert_eq!(Scale::ONE.buffer((MAX_SIDE + 1, 1)), None);
        assert_eq!(at(240).buffer((MAX_SIDE, 1)), None);
        assert_eq!(Scale::ONE.buffer((4096, 4096)), Some((4096, 4096)));
        assert_eq!(Scale::ONE.buffer((4096, 4097)), None);
        assert_eq!(at(150).buffer((4096, 4096)), None);
        assert_eq!(Scale::ONE.buffer((u32::MAX, 1)), None);
        assert_eq!(Scale::ONE.buffer((0, 1)), None);
    }
}
