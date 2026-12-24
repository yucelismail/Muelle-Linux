//! Looking up one text in a compiled gettext catalog (`.mo`).
//!
//! Ubuntu takes the translations out of desktop entries and names a catalog
//! instead, which GLib and KDE then read. Only what the search needs is read:
//! a catalog can have many thousands of texts, and one of them is wanted.

use std::{
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use crate::files::open_regular;

const MAGIC: u32 = 0x9504_12DE;
/// Names are short. Anything longer means a damaged catalog.
const MAX_TEXT: usize = 4096;

/// `text` from the catalog `domain`, for the first of `tags` that has it.
/// `folders` are those with a folder for each language, such as
/// `/usr/share/locale`.
pub(crate) fn translate(
    folders: &[PathBuf],
    tags: &[String],
    domain: &str,
    text: &str,
) -> Option<String> {
    // An empty text stands for the catalog's own header.
    if text.is_empty() || !is_file_name(domain) {
        return None;
    }
    let file = format!("{domain}.mo");
    tags.iter()
        .filter(|tag| is_file_name(tag))
        .flat_map(|tag| folders.iter().map(move |folder| folder.join(tag)))
        .find_map(|folder| {
            let path = folder.join("LC_MESSAGES").join(&file);
            look_up(&path, text.as_bytes()).ok().flatten()
        })
}

/// Whether it stays in the folder it is joined to, also on Windows.
fn is_file_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

fn look_up(path: &Path, text: &[u8]) -> io::Result<Option<String>> {
    let mut catalog = Catalog::open(open_regular(path)?)?;
    // The originals are sorted by their bytes.
    let (mut first, mut end) = (0, catalog.count);
    while first < end {
        let middle = first + (end - first) / 2;
        // One byte more than wanted tells a longer text apart.
        let original = catalog.text(catalog.originals, middle, text.len() + 1)?;
        match before_nul(&original).cmp(text) {
            std::cmp::Ordering::Less => first = middle + 1,
            std::cmp::Ordering::Greater => end = middle,
            std::cmp::Ordering::Equal => {
                let translation = catalog.text(catalog.translations, middle, MAX_TEXT + 1)?;
                let translation = before_nul(&translation);
                if translation.len() > MAX_TEXT {
                    return Ok(None);
                }
                // Catalogs in other encodings are no longer made.
                let translation = std::str::from_utf8(translation);
                let translation = translation.ok().filter(|text| !text.is_empty());
                return Ok(translation.map(str::to_owned));
            }
        }
    }
    Ok(None)
}

const fn number(bytes: [u8; 4], big_endian: bool) -> u32 {
    if big_endian {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    }
}

/// Plural forms follow after a zero byte.
fn before_nul(text: &[u8]) -> &[u8] {
    text.split(|byte| *byte == 0).next().unwrap_or_default()
}

struct Catalog<F> {
    file: F,
    /// Of the numbers in the file.
    big_endian: bool,
    count: u32,
    /// Where the tables with the length and the place of each text begin.
    originals: u32,
    translations: u32,
}

impl<F: Read + Seek> Catalog<F> {
    fn open(mut file: F) -> io::Result<Self> {
        let mut header = [[0; 4]; 5];
        file.read_exact(header.as_flattened_mut())?;
        let [magic, revision, count, originals, translations] = header;
        let big_endian = match u32::from_le_bytes(magic) {
            MAGIC => false,
            swapped if swapped == MAGIC.swap_bytes() => true,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let number = |bytes| number(bytes, big_endian);
        // The tables of a later major revision may be others.
        if number(revision) >> 16 > 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            file,
            big_endian,
            count: number(count),
            originals: number(originals),
            translations: number(translations),
        })
    }

    /// At most `most` bytes of a text.
    fn text(&mut self, table: u32, index: u32, most: usize) -> io::Result<Vec<u8>> {
        let mut place = [[0; 4]; 2];
        let entry = u64::from(table) + u64::from(index) * 8;
        self.file.seek(SeekFrom::Start(entry))?;
        self.file.read_exact(place.as_flattened_mut())?;
        let [length, at] = place.map(|bytes| number(bytes, self.big_endian));
        let mut text = vec![0; most.min(length as usize)];
        self.file.seek(SeekFrom::Start(at.into()))?;
        self.file.read_exact(&mut text)?;
        Ok(text)
    }
}

#[cfg(test)]
pub(crate) mod tests;
