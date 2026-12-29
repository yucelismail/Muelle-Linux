//! SVG files. Nothing outside of the file is ever read for one.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use imagesize::ImageType;
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{Error, ImageHrefResolver, ImageKind, Options, Resolvers, Tree},
};

use super::Refused;
use crate::picture::Pixel;

/// Elements inside of each other. Icons have about ten.
const DEPTH: u32 = 128;
/// Of all the pictures in a file together; one that is used again counts
/// again, because it is also decoded again.
const EMBEDDED_PIXELS: u64 = 4_000_000;

#[derive(Debug)]
pub struct Drawing(Box<Tree>);

impl Drawing {
    pub fn parse(bytes: &[u8]) -> Result<Self, Refused> {
        let options = Options {
            max_depth: DEPTH,
            ..Options::default()
        };
        let pixels = AtomicU64::new(0);
        let resolvers = Resolvers {
            image_href: ImageHrefResolver {
                resolve_data: Box::new(|_, data, _, _| embedded(data, &pixels)),
                // The name of a file, which would be read.
                resolve_string: Box::new(|_, _, _| None),
            },
        };
        let tree = Tree::from_data(bytes, &options, &resolvers).map_err(|error| match error {
            Error::ElementsLimitReached => Refused::TooLarge,
            _ => Refused::Broken,
        })?;
        if pixels.load(Ordering::Relaxed) > EMBEDDED_PIXELS {
            return Err(Refused::TooLarge);
        }
        Ok(Self(Box::new(tree)))
    }

    /// In the middle, as large as it fits.
    pub fn at(&self, side: usize) -> Vec<Pixel> {
        let Some(mut pixmap) = u32::try_from(side)
            .ok()
            .and_then(|side| Pixmap::new(side, side))
        else {
            return Vec::new();
        };
        let (width, height) = (self.0.size().width(), self.0.size().height());
        let room = side as f32;
        let scale = room / width.max(height);
        let left = (room - width * scale) / 2.0;
        let top = (room - height * scale) / 2.0;
        let place = Transform::from_scale(scale, scale).post_translate(left, top);
        resvg::render(&self.0, place, &mut pixmap.as_mut());
        // resvg also draws what lies outside of the drawing's own area.
        let within = |at: usize, start: f32| (at + 1) as f32 > start && (at as f32) < room - start;
        let pixels = pixmap.data().as_chunks().0.iter().enumerate();
        pixels
            .map(|(index, &[red, green, blue, alpha])| {
                if within(index % side, left) && within(index / side, top) {
                    // A filter may leave a color stronger than its alpha.
                    [red.min(alpha), green.min(alpha), blue.min(alpha), alpha]
                } else {
                    [0; 4]
                }
            })
            .collect()
    }
}

/// A picture inside of the file, if it is one of the two common kinds; what
/// it says about its kind is not asked. Too many pixels are only counted
/// here: from then on none is kept, and none of them is decoded.
fn embedded(data: Arc<Vec<u8>>, pixels: &AtomicU64) -> Option<ImageKind> {
    let kind = match imagesize::image_type(&data).ok()? {
        ImageType::Png => ImageKind::PNG,
        ImageType::Jpeg => ImageKind::JPEG,
        _ => return None,
    };
    let size = imagesize::blob_size(&data).ok()?;
    let more = (size.width as u64).saturating_mul(size.height as u64);
    let all = pixels.load(Ordering::Relaxed).saturating_add(more);
    pixels.store(all, Ordering::Relaxed);
    (all <= EMBEDDED_PIXELS).then(|| kind(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The beginning of a PNG file, up to its size.
    fn png(width: u32, height: u32) -> Arc<Vec<u8>> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        Arc::new(bytes)
    }

    #[test]
    fn pictures_past_the_most_are_counted_and_not_kept() {
        let pixels = AtomicU64::new(0);
        assert!(embedded(png(2000, 1000), &pixels).is_some());
        assert!(embedded(png(2000, 1000), &pixels).is_some());
        let last = png(1, 1);
        assert!(embedded(Arc::clone(&last), &pixels).is_none());
        assert_eq!(Arc::strong_count(&last), 1);
        assert_eq!(pixels.load(Ordering::Relaxed), EMBEDDED_PIXELS + 1);
    }
}
