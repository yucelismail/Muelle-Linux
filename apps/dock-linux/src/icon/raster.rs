//! PNG files.

use std::io::Cursor;

use png::{ColorType, Decoder, Transformations};

use super::Refused;
use crate::picture::{Bitmap, Pixel};

const SIDE: u32 = 2048;

pub fn decode(bytes: &[u8]) -> Result<Bitmap, Refused> {
    let mut decoder = Decoder::new(Cursor::new(bytes));
    // Neither is used, and both can be compressed to almost nothing.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    // Eight bits for each part, and no palette.
    decoder.set_transformations(Transformations::normalize_to_color8());
    let header = decoder.read_header_info().map_err(|_| Refused::Broken)?;
    if header.width > SIDE || header.height > SIDE {
        return Err(Refused::TooLarge);
    }
    let mut reader = decoder.read_info().map_err(|_| Refused::Broken)?;
    let mut data = vec![0; reader.output_buffer_size().ok_or(Refused::TooLarge)?];
    let frame = reader.next_frame(&mut data).map_err(|_| Refused::Broken)?;
    data.truncate(frame.buffer_size());
    let pixels = match frame.color_type {
        ColorType::Grayscale => every(&data, |&[gray]| [gray, gray, gray, 255]),
        ColorType::GrayscaleAlpha => every(&data, |&[gray, alpha]| {
            premultiplied([gray, gray, gray, alpha])
        }),
        ColorType::Rgb => every(&data, |&[red, green, blue]| [red, green, blue, 255]),
        ColorType::Rgba => every(&data, |&pixel| premultiplied(pixel)),
        ColorType::Indexed => return Err(Refused::Broken),
    };
    Ok(Bitmap {
        width: frame.width as usize,
        height: frame.height as usize,
        pixels,
    })
}

fn every<const PARTS: usize>(data: &[u8], pixel: impl Fn(&[u8; PARTS]) -> Pixel) -> Vec<Pixel> {
    data.as_chunks().0.iter().map(pixel).collect()
}

/// Before anything is scaled: the color of clear pixels, which is often
/// black, would otherwise darken the edges.
fn premultiplied(pixel: Pixel) -> Pixel {
    let alpha = u16::from(pixel[3]);
    let dim = |part: u8| ((u16::from(part) * alpha + 127) / 255) as u8;
    [dim(pixel[0]), dim(pixel[1]), dim(pixel[2]), pixel[3]]
}
