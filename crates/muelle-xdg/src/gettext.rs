//! Looking up one text in a compiled gettext catalog (`.mo`).
//!
//! Ubuntu takes the translations out of desktop entries and names a catalog
//! instead, which GLib and KDE then read. Only what the search needs is read:
//! a catalog can have many thousands of texts, and one of them is wanted.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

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

/// Whether it stays in the folder it is joined to.
fn is_file_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

fn look_up(path: &Path, text: &[u8]) -> io::Result<Option<String>> {
    let mut catalog = Catalog::open(File::open(path)?)?;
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
                if translation.len() > MAX_TEXT {
                    return Ok(None);
                }
                let translation = std::str::from_utf8(before_nul(&translation));
                let translation = translation.ok().filter(|text| !text.is_empty());
                return Ok(translation.map(str::to_owned));
            }
        }
    }
    Ok(None)
}

/// Plural forms follow after a zero byte.
fn before_nul(text: &[u8]) -> &[u8] {
    text.split(|byte| *byte == 0).next().unwrap_or_default()
}

struct Catalog<F> {
    file: F,
    /// Written on a machine with the other byte order.
    big_endian: bool,
    count: u32,
    /// Where the tables with the length and the place of each text begin.
    originals: u32,
    translations: u32,
}

impl<F: Read + Seek> Catalog<F> {
    fn open(file: F) -> io::Result<Self> {
        let mut catalog = Self {
            file,
            big_endian: false,
            count: 0,
            originals: 0,
            translations: 0,
        };
        let [magic, _] = catalog.pair(0)?;
        catalog.big_endian = magic == MAGIC.swap_bytes();
        if magic != MAGIC && !catalog.big_endian {
            return Err(io::ErrorKind::InvalidData.into());
        }
        [catalog.count, catalog.originals] = catalog.pair(8)?;
        [catalog.translations, _] = catalog.pair(16)?;
        Ok(catalog)
    }

    fn pair(&mut self, at: u64) -> io::Result<[u32; 2]> {
        let mut bytes = [0; 8];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut bytes)?;
        let [a, b, c, d, e, f, g, h] = bytes;
        Ok([[a, b, c, d], [e, f, g, h]].map(|bytes| {
            if self.big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        }))
    }

    /// At most `most` bytes of a text.
    fn text(&mut self, table: u32, index: u32, most: usize) -> io::Result<Vec<u8>> {
        let [length, at] = self.pair(u64::from(table) + u64::from(index) * 8)?;
        let mut text = vec![0; most.min(length as usize)];
        self.file.seek(SeekFrom::Start(at.into()))?;
        self.file.read_exact(&mut text)?;
        Ok(text)
    }
}

#[cfg(test)]
pub(crate) mod tests;
