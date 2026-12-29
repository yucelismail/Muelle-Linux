//! Turns names into pictures with cosmic-text. Only in a process of its own,
//! which is over before the caches here would grow.

use std::{collections::BTreeSet, ops::Range};

use cosmic_text::{
    Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, SwashContent, Weight, Wrap, fontdb,
};

use super::{
    Patch, Text, emoji,
    fontconfig::{Face, Fontconfig},
};
use crate::picture::Pixel;

/// Those of `label_brush` in `apps/dock/src/gfx.rs`, in logical pixels: the
/// size of the letters, their weight, and the height of a line of them.
const SIZE: f32 = 13.0;
const WEIGHT: u16 = 500;
const LINE: f32 = 18.0;
/// The widest text, so that its label is 320 wide: the room that Windows
/// keeps beside a dock on a side.
pub const WIDEST: f32 = 320.0 - 2.0 * 11.0;
/// The user's font for programs.
const FAMILY: &str = "sans-serif";
/// Not the one above with a language: a font that the user has chosen for
/// programs would come first, with its emoji in black and white.
const EMOJI: (&str, &str) = ("emoji", "und-zsye");
/// Fonts one name may ask for.
const SEARCHES: usize = 8;

/// Width and height no picture of a name exceeds, whatever the font says.
pub fn largest(scale: f32) -> (usize, usize) {
    let pixels = |length: f32| (length * scale).ceil() as usize;
    // Letters may reach a little out of their place.
    (pixels(WIDEST + SIZE), pixels(2.0 * LINE))
}

pub struct Writer {
    fontconfig: Fontconfig,
    language: String,
    system: FontSystem,
    cache: SwashCache,
    /// The real names of the families.
    family: String,
    /// Once it was asked for.
    emoji: Option<String>,
    /// Each with its family.
    faces: Vec<(Face, Option<String>)>,
    /// What no font has, so that it is looked for once.
    nowhere: BTreeSet<char>,
    scale: f32,
}

impl Writer {
    /// `None` without any font. `language` is one as fontconfig writes them.
    pub fn new(fontconfig: Fontconfig, language: String, scale: f32) -> Option<Self> {
        let mut writer = Self {
            system: FontSystem::new_with_locale_and_db(language.clone(), fontdb::Database::new()),
            fontconfig,
            language,
            cache: SwashCache::new(),
            family: String::new(),
            emoji: None,
            faces: Vec::new(),
            nowhere: BTreeSet::new(),
            scale,
        };
        let face = writer.find((FAMILY, &writer.language), &[])?;
        // Without one that works cosmic-text ends the program.
        writer.family = writer.load(face)?;
        Some(writer)
    }

    pub fn write(&mut self, name: &str) -> Option<Text> {
        let pieces = emoji::pieces(name);
        if self.emoji.is_none() && pieces.iter().any(|&(_, emoji)| emoji) {
            let family = self
                .find(EMOJI, &['\u{1F600}'])
                .and_then(|face| self.load(face));
            // Without such a font emoji are letters like others.
            self.emoji = Some(family.unwrap_or_else(|| self.family.clone()));
        }
        let mut buffer = self.shaped(name, &pieces);
        for _ in 0..SEARCHES {
            let missing: Vec<char> = missing(&buffer, name)
                .into_iter()
                .filter(|c| !self.nowhere.contains(c))
                .collect();
            if missing.is_empty() {
                break;
            }
            let language = language_of(&missing, &self.language);
            let known = self.faces.len();
            if let Some(face) = self.find((FAMILY, language), &missing) {
                self.load(face);
            }
            // One name can need several fonts, so only a search that brings
            // nothing new is the last.
            if self.faces.len() == known {
                self.nowhere.extend(missing);
                break;
            }
            buffer = self.shaped(name, &pieces);
        }
        self.drawn(&buffer)
    }

    fn find(&self, (family, language): (&str, &str), chars: &[char]) -> Option<Face> {
        self.fontconfig.find(family, WEIGHT, language, chars)
    }

    /// Adds one face, and returns its family. The other faces of the file go:
    /// cosmic-text would take the first, which in a Chinese font has the
    /// Japanese forms.
    fn load(&mut self, face: Face) -> Option<String> {
        if let Some((_, family)) = self.faces.iter().find(|(known, _)| *known == face) {
            return family.clone();
        }
        let db = self.system.db_mut();
        let ids = db.load_font_source(fontdb::Source::File(face.file.clone()));
        let mut found = None;
        for id in ids {
            match db.face(id) {
                Some(info) if info.index == face.index => found = Some(id),
                _ => db.remove_face(id),
            }
        }
        let id = found?;
        let families = self.system.db().face(id).map(|info| &info.families);
        let family = families
            .and_then(|names| names.first())
            .map(|(name, _)| name.clone());
        if self.system.get_font(id, Weight(WEIGHT)).is_none() {
            self.system.db_mut().remove_face(id);
            return None;
        }
        self.faces.push((face, family.clone()));
        family
    }

    fn shaped(&mut self, name: &str, pieces: &[(Range<usize>, bool)]) -> Buffer {
        let size = SIZE * self.scale;
        let mut buffer = Buffer::new_empty(Metrics::new(size, (LINE * self.scale).round()));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(Some(WIDEST * self.scale), None);
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        let of = |family| {
            Attrs::new()
                .family(Family::Name(family))
                .weight(Weight(WEIGHT))
        };
        let text = of(&self.family);
        let emoji = self.emoji.as_deref().map_or_else(|| text.clone(), of);
        let spans = pieces.iter().map(|(range, is_emoji)| {
            let attributes = if *is_emoji { &emoji } else { &text };
            (&name[range.clone()], attributes.clone())
        });
        buffer.set_rich_text(spans, &text, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.system, false);
        buffer
    }

    fn drawn(&mut self, buffer: &Buffer) -> Option<Text> {
        let run = buffer.layout_runs().next()?;
        // In a line with a width, text from right to left starts at its end.
        let left = run.glyphs.iter().map(|glyph| glyph.x).reduce(f32::min)?;
        let mut images = Vec::new();
        // The line, and what of the letters lies outside of it.
        let line = (run.line_w.ceil() as i32, run.line_height as i32);
        let (mut from, mut to) = ((0, 0), line);
        for glyph in run.glyphs {
            let place = glyph.physical((-left, run.line_y), 1.0);
            let Some(image) = self
                .cache
                .get_image_uncached(&mut self.system, place.cache_key)
            else {
                continue;
            };
            let at = image.placement;
            let (x, y) = (
                place.x.saturating_add(at.left),
                place.y.saturating_sub(at.top),
            );
            if at.width > 0 && at.height > 0 {
                from = (from.0.min(x), from.1.min(y));
                let end = |start: i32, length: u32| start.saturating_add_unsigned(length);
                to = (to.0.max(end(x, at.width)), to.1.max(end(y, at.height)));
                images.push((x, y, image));
            }
        }
        let (most_wide, most_high) = largest(self.scale);
        let from = (
            start(from.0, line.0, most_wide),
            start(from.1, line.1, most_high),
        );
        let mut sheet = Sheet::new(
            from,
            (to.0.saturating_sub(from.0).unsigned_abs() as usize).clamp(1, most_wide),
            (to.1.saturating_sub(from.1).unsigned_abs() as usize).clamp(1, most_high),
        );
        for (x, y, image) in images {
            let width = image.placement.width as usize;
            match image.content {
                SwashContent::Mask => sheet.cover((x, y), width, &image.data),
                SwashContent::Color => {
                    sheet.paint((x, y), width, image.data.as_chunks::<4>().0);
                }
                // Not asked for.
                SwashContent::SubpixelMask => {}
            }
        }
        Some(sheet.finish())
    }
}

/// Where a sheet of at most this length starts for what begins at `from`, so
/// that the line itself is on it: marks can be piled up far above that.
fn start(from: i32, line: i32, most: usize) -> i32 {
    let most = i32::try_from(most).unwrap_or(i32::MAX);
    from.max(line.saturating_sub(most)).min(0)
}

/// What a name is drawn onto.
struct Sheet {
    origin: (i32, i32),
    width: usize,
    mask: Vec<u8>,
    /// Premultiplied, and empty before the first color.
    colors: Vec<Pixel>,
}

impl Sheet {
    fn new(origin: (i32, i32), width: usize, height: usize) -> Self {
        Self {
            origin,
            width,
            mask: vec![0; width * height],
            colors: Vec::new(),
        }
    }

    /// The pixels of a picture `width` wide that lie on the sheet: their
    /// index there and in the picture.
    fn places(
        &self,
        at: (i32, i32),
        width: usize,
        count: usize,
    ) -> impl Iterator<Item = (usize, usize)> + use<> {
        let (columns, rows) = (self.width, self.mask.len() / self.width);
        let (left, top) = (
            i64::from(at.0) - i64::from(self.origin.0),
            i64::from(at.1) - i64::from(self.origin.1),
        );
        (0..count).filter_map(move |index| {
            let x = usize::try_from(left + (index % width) as i64).ok()?;
            let y = usize::try_from(top + (index / width) as i64).ok()?;
            (x < columns && y < rows).then_some((y * columns + x, index))
        })
    }

    fn cover(&mut self, at: (i32, i32), width: usize, alphas: &[u8]) {
        for (to, from) in self.places(at, width, alphas.len()) {
            self.mask[to] = over(alphas[from], alphas[from], self.mask[to]);
        }
    }

    fn paint(&mut self, at: (i32, i32), width: usize, pixels: &[Pixel]) {
        self.colors.resize(self.mask.len(), [0; 4]);
        for (to, from) in self.places(at, width, pixels.len()) {
            let [r, g, b, alpha] = pixels[from];
            let below = &mut self.colors[to];
            for (below, color) in below.iter_mut().zip([r, g, b, 255]) {
                *below = over(scaled(color, alpha), alpha, *below);
            }
        }
    }

    fn finish(self) -> Text {
        let height = self.mask.len() / self.width;
        let used = || (0..self.colors.len()).filter(|&index| self.colors[index][3] > 0);
        let columns = || used().map(|index| index % self.width);
        let rows = || used().map(|index| index / self.width);
        let sides = (columns().min(), columns().max(), rows().min(), rows().max());
        let color = if let (Some(x), Some(right), Some(y), Some(bottom)) = sides {
            let lines = self
                .colors
                .chunks_exact(self.width)
                .take(bottom + 1)
                .skip(y);
            Some(Patch {
                x,
                y,
                width: right + 1 - x,
                height: bottom + 1 - y,
                pixels: lines.flat_map(|line| &line[x..=right]).copied().collect(),
            })
        } else {
            None
        };
        Text {
            width: self.width,
            height,
            mask: self.mask,
            color,
        }
    }
}

const fn scaled(value: u8, by: u8) -> u8 {
    ((value as u16 * by as u16 + 127) / 255) as u8
}

/// A premultiplied value with this alpha above another.
const fn over(value: u8, alpha: u8, below: u8) -> u8 {
    value.saturating_add(scaled(below, 255 - alpha))
}

fn missing(buffer: &Buffer, name: &str) -> BTreeSet<char> {
    let glyphs = buffer.layout_runs().flat_map(|run| run.glyphs);
    glyphs
        .filter(|glyph| glyph.glyph_id == 0)
        .filter_map(|glyph| name.get(glyph.start..glyph.end))
        .flat_map(str::chars)
        // These need no picture.
        .filter(|&c| !matches!(c, '\u{200C}'..='\u{200F}' | '\u{61C}' | '\u{FE00}'..='\u{FE0F}'))
        .collect()
}

/// The language to ask for with these letters. fontconfig ranks it above the
/// family, so Arabic letters in an English session would get a font that has
/// English, too, instead of the one for Arabic. The session's language stays
/// if it is written with them.
fn language_of<'a>(chars: &[char], session: &'a str) -> &'a str {
    let base = session.split('-').next().unwrap_or(session);
    let Some(&first) = chars.iter().find(|c| c.is_alphabetic()) else {
        return session;
    };
    let (own, usual): (&[&str], &str) = match first as u32 {
        0x0600..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => {
            (&["ar", "fa", "ur", "ps", "ku", "ug"], "ar")
        }
        0x0900..=0x097F => (&["hi", "mr", "ne", "sa"], "hi"),
        0x0980..=0x09FF => (&["bn", "as"], "bn"),
        0x3040..=0x30FF => (&["ja"], "ja"),
        0x1100..=0x11FF | 0xAC00..=0xD7AF => (&["ko"], "ko"),
        // `zh` alone would get the Japanese face of a font for all of them.
        0x3400..=0x9FFF => (&["zh", "ja", "ko"], "zh-cn"),
        _ => return session,
    };
    if own.contains(&base) { session } else { usual }
}

/// A locale such as `pt_BR` as fontconfig writes it.
pub fn language(locale: Option<&str>) -> String {
    match locale.unwrap_or("en") {
        "zh" => "zh-cn".to_owned(),
        locale => locale.replace('_', "-").to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_choose_the_language() {
        for (letter, session, expected) in [
            ('ع', "en", "ar"),
            ('ع', "fa-ir", "fa-ir"),
            ('ह', "ar", "hi"),
            ('中', "ja", "ja"),
            ('中', "tr-tr", "zh-cn"),
            ('…', "pt-br", "pt-br"),
        ] {
            assert_eq!(language_of(&[letter], session), expected);
        }
        assert_eq!(language_of(&['1', 'ع'], "en"), "ar");
    }

    #[test]
    fn locales_are_written_as_fontconfig_does() {
        assert_eq!(language(None), "en");
        assert_eq!(language(Some("pt_BR")), "pt-br");
        assert_eq!(language(Some("zh")), "zh-cn");
        assert_eq!(language(Some("zh_TW")), "zh-tw");
    }

    #[test]
    fn the_line_is_on_the_sheet_whatever_is_piled_up_above_it() {
        assert_eq!(start(-3, 20, 40), -3);
        assert_eq!(start(-500, 20, 40), -20);
        assert_eq!(start(0, 20, 40), 0);
        assert_eq!(start(-5, 50, 40), 0);
    }

    #[test]
    fn what_lies_outside_of_the_sheet_is_cut() {
        let mut sheet = Sheet::new((-1, 0), 3, 2);
        sheet.cover((0, 1), 2, &[10, 20, 30, 40]);
        sheet.cover((-2, -1), 2, &[1, 2, 3, 4]);
        sheet.cover((i32::MAX, i32::MIN), 1, &[9]);
        let text = sheet.finish();
        assert_eq!((text.width, text.height), (3, 2));
        assert_eq!(text.mask, [4, 0, 0, 0, 10, 20]);
        assert_eq!(text.color, None);
    }

    #[test]
    fn colors_are_premultiplied_and_kept_in_a_box() {
        let mut sheet = Sheet::new((0, 0), 4, 3);
        sheet.paint(
            (1, 1),
            2,
            &[[255, 0, 100, 128], [0; 4], [0; 4], [9, 8, 7, 255]],
        );
        let color = sheet.finish().color;
        let expected = Patch {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
            pixels: vec![[128, 0, 50, 128], [0; 4], [0; 4], [9, 8, 7, 255]],
        };
        assert_eq!(color, Some(expected));
    }

    #[test]
    fn a_color_never_exceeds_its_alpha() {
        for color in [0, 1, 127, 254, 255] {
            for alpha in 0..=255 {
                for below in [0, 1, 128, 255] {
                    let value = over(scaled(color, alpha), alpha, scaled(color, below));
                    assert!(value <= over(alpha, alpha, below));
                }
            }
        }
    }
}
