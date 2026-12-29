//! Finding icon files (Icon Theme specification 0.13).
//!
//! A theme is read once; each of its folders is listed the first time a
//! lookup needs it, so a lookup is a few hash checks instead of thousands of
//! file system calls. Files added after that are not seen until a new
//! [`IconLookup`] is made, which is also what a theme change needs.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::BaseDirs;

/// The theme every other one falls back to.
pub const FALLBACK_THEME: &str = "hicolor";
/// In the order the specification prefers them. It also names XPM, which the
/// dock cannot draw: a PNG or SVG further down the search is the better find.
const EXTENSIONS: [&str; 2] = ["png", "svg"];
/// What an `Icon=` name may wrongly end with.
const NAME_ENDINGS: [&str; 3] = ["png", "svg", "xpm"];
/// Real chains are two or three themes long; this only stops a broken one.
const MAX_THEMES: usize = 16;
/// Folders of one theme; `hicolor` has about 650.
const MAX_DIRS: usize = 2000;
/// What the file names that one lookup reads may take in memory, about. Large
/// themes have some hundred thousand names; one made to do harm can name the
/// same full folder again and again.
const MAX_NAMES: usize = 64 * 1024 * 1024;
/// What a name takes besides its own bytes, about.
const NAME: usize = 64;
/// The largest `index.theme` in use is about 100 KB.
const MAX_INDEX_BYTES: u64 = 1024 * 1024;

/// Where icons are looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconDirs {
    /// Folders that hold themes, most important first.
    pub themes: Vec<PathBuf>,
    /// Folders of loose icons, used after every theme.
    pub pixmaps: Vec<PathBuf>,
}

impl IconDirs {
    /// `~/.icons`, then `icons` in every data folder; `pixmaps` in every data
    /// folder, and `/usr/share/pixmaps`, which the specification names.
    #[must_use]
    pub fn new(dirs: &BaseDirs, home: Option<&Path>) -> Self {
        let mut themes: Vec<PathBuf> = home
            .filter(|home| home.has_root())
            .map(|home| home.join(".icons"))
            .into_iter()
            .collect();
        themes.extend(dirs.data_paths("icons"));
        let mut pixmaps: Vec<PathBuf> = dirs.data_paths("pixmaps").collect();
        let usr = PathBuf::from("/usr/share/pixmaps");
        if !pixmaps.contains(&usr) {
            pixmaps.push(usr);
        }
        Self { themes, pixmaps }
    }
}

/// Finds icons in one theme, the themes it inherits from and `hicolor`.
#[derive(Debug)]
pub struct IconLookup {
    themes: Vec<Theme>,
    /// The theme folders themselves, then the pixmaps folders: loose icons,
    /// the specification's last resort.
    loose: Vec<Folder>,
    /// What is left of `MAX_NAMES`.
    room: AtomicUsize,
}

impl IconLookup {
    /// A theme that is not installed is skipped, so the lookup still finds
    /// what `hicolor` and the loose icons have.
    #[must_use]
    pub fn new(dirs: &IconDirs, theme: &str) -> Self {
        let mut themes = Vec::new();
        let mut seen = HashSet::new();
        load_chain(dirs, theme, &mut themes, &mut seen);
        if seen.insert(FALLBACK_THEME.to_owned())
            && let Some(theme) = Theme::load(dirs, FALLBACK_THEME)
        {
            themes.push(theme);
        }
        Self {
            themes,
            loose: dirs
                .themes
                .iter()
                .chain(&dirs.pixmaps)
                .cloned()
                .map(Folder::new)
                .collect(),
            room: AtomicUsize::new(MAX_NAMES),
        }
    }

    /// The installed themes that are searched, in order.
    pub fn themes(&self) -> impl Iterator<Item = &str> {
        self.themes.iter().map(|theme| theme.name.as_str())
    }

    /// The file for an `Icon=` value at `size` pixels and `scale`.
    ///
    /// An absolute path is returned if it is a file, whatever its format.
    /// Other values are names, for which only PNG and SVG files are found;
    /// a `.png`, `.svg` or `.xpm` at their end, in any case, is dropped, since
    /// many entries write one although the specification asks them not to.
    /// A size or scale of 0 counts as 1.
    #[must_use]
    pub fn find(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        let path = Path::new(icon);
        if path.has_root() {
            return path.is_file().then(|| path.to_owned());
        }
        let name = without_extension(icon);
        if name.is_empty() || name.contains('/') {
            return None;
        }
        let want = Want {
            size: size.max(1),
            scale: scale.max(1),
        };
        let files = EXTENSIONS.map(|extension| format!("{name}.{extension}").into());
        self.themes
            .iter()
            .find_map(|theme| theme.find(&files, want, &self.room))
            .or_else(|| {
                let mut loose = self.loose.iter();
                loose.find_map(|folder| folder.find(&files, &self.room))
            })
    }
}

/// The theme, then what it inherits, depth first and in the listed order, as
/// the specification's lookup does. `hicolor` is left for the end.
fn load_chain(dirs: &IconDirs, name: &str, themes: &mut Vec<Theme>, seen: &mut HashSet<String>) {
    if name == FALLBACK_THEME || themes.len() >= MAX_THEMES || !seen.insert(name.to_owned()) {
        return;
    }
    let Some(theme) = Theme::load(dirs, name) else {
        return;
    };
    let parents = theme.inherits.clone();
    themes.push(theme);
    for parent in parents {
        load_chain(dirs, &parent, themes, seen);
    }
}

/// The files that an icon may have, in the order of `EXTENSIONS`.
type Files = [OsString; EXTENSIONS.len()];

/// See [`DirMeta::rank`].
type Rank = (bool, u32, u32, bool, Reverse<u32>);

#[derive(Debug, Clone, Copy)]
struct Want {
    size: u32,
    scale: u32,
}

#[derive(Debug)]
struct Theme {
    name: String,
    inherits: Vec<String>,
    dirs: Vec<SubDir>,
}

impl Theme {
    /// The first `index.theme` found describes the theme; its folders are
    /// then looked for below every theme folder.
    fn load(dirs: &IconDirs, name: &str) -> Option<Self> {
        // One plain name: not `t/`, `t/.` or a path, which would load a
        // theme twice under another name.
        let mut parts = Path::new(name).components();
        let single = matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(part)), None) if part == OsStr::new(name)
        );
        if !single {
            return None;
        }
        let index = dirs
            .themes
            .iter()
            .find_map(|root| read_index(&root.join(name).join("index.theme")))?;
        let groups = groups(&index);
        let main = groups.get("Icon Theme")?;
        let mut names = list(main.get("Directories").copied());
        names.extend(list(main.get("ScaledDirectories").copied()));
        let mut seen = HashSet::new();
        // A folder must stay inside the theme: no `..`, no absolute path.
        names.retain(|dir| is_relative_below(dir) && seen.insert(dir.clone()));
        names.truncate(MAX_DIRS);
        let roots: Vec<PathBuf> = dirs.themes.iter().map(|root| root.join(name)).collect();
        let dirs = names
            .into_iter()
            .filter_map(|dir| {
                let meta = DirMeta::read(groups.get(dir.as_str())?)?;
                let folders = roots
                    .iter()
                    .map(|root| Folder::new(root.join(&dir)))
                    .collect();
                Some(SubDir { meta, folders })
            })
            .collect();
        let mut inherits = list(main.get("Inherits").copied());
        let mut seen = HashSet::new();
        inherits.retain(|parent| seen.insert(parent.clone()));
        // More would not be loaded, and each is looked for on the disk.
        inherits.truncate(MAX_THEMES);
        inherits.shrink_to_fit();
        Some(Self {
            name: name.to_owned(),
            inherits,
            dirs,
        })
    }

    /// The best folder that has the icon; see [`DirMeta::rank`]. Folders are
    /// tried best first, so worse ones are not listed at all once the icon
    /// is found; equal ones keep the listed order.
    fn find(&self, files: &Files, want: Want, room: &AtomicUsize) -> Option<PathBuf> {
        let mut order: Vec<(Rank, &SubDir)> = self
            .dirs
            .iter()
            .map(|dir| (dir.meta.rank(want), dir))
            .collect();
        order.sort_by_key(|(rank, _)| *rank);
        order.into_iter().find_map(|(_, dir)| dir.find(files, room))
    }
}

#[derive(Debug)]
struct SubDir {
    meta: DirMeta,
    /// The same folder below every theme folder.
    folders: Vec<Folder>,
}

impl SubDir {
    fn find(&self, files: &Files, room: &AtomicUsize) -> Option<PathBuf> {
        self.folders
            .iter()
            .find_map(|folder| folder.find(files, room))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirMeta {
    size: u32,
    scale: u32,
    kind: Kind,
    min: u32,
    max: u32,
    threshold: u32,
}

impl DirMeta {
    /// A folder without a usable `Size` is skipped, as the specification
    /// asks. Other keys fall back to their defaults.
    fn read(group: &HashMap<&str, &str>) -> Option<Self> {
        let number = |key| group.get(key).and_then(|value| value.parse::<u32>().ok());
        let size = number("Size").filter(|size| *size > 0)?;
        let kind = match group.get("Type").copied() {
            Some("Fixed") => Kind::Fixed,
            Some("Scalable") => Kind::Scalable,
            _ => Kind::Threshold,
        };
        Some(Self {
            size,
            scale: number("Scale").filter(|scale| *scale > 0).unwrap_or(1),
            kind,
            min: number("MinSize").unwrap_or(size),
            max: number("MaxSize").unwrap_or(size),
            threshold: number("Threshold").unwrap_or(2),
        })
    }

    /// `DirectoryMatchesSize` of the specification.
    fn matches(&self, want: Want) -> bool {
        if self.scale != want.scale {
            return false;
        }
        match self.kind {
            Kind::Fixed => want.size == self.size,
            Kind::Scalable => (self.min..=self.max).contains(&want.size),
            Kind::Threshold => {
                let low = self.size.saturating_sub(self.threshold);
                let high = self.size.saturating_add(self.threshold);
                (low..=high).contains(&want.size)
            }
        }
    }

    /// Lower is better. A folder of the wanted size and scale comes first,
    /// as in the specification, then its distance. That is 0 for
    /// every folder whose range holds the size, so ties are common; like GTK,
    /// they go to the folder whose own size is nearest, then to a fixed size
    /// over a scalable one, then to the larger, since shrinking looks better
    /// than enlarging. The specification leaves ties open.
    fn rank(&self, want: Want) -> Rank {
        let wanted = want.size.saturating_mul(want.scale);
        let pixels = self.size.saturating_mul(self.scale);
        (
            !self.matches(want),
            self.distance(want),
            pixels.abs_diff(wanted),
            self.kind == Kind::Scalable,
            Reverse(pixels),
        )
    }

    /// `DirectorySizeDistance` of the specification, in device pixels.
    fn distance(&self, want: Want) -> u32 {
        let wanted = want.size.saturating_mul(want.scale);
        let at = |size: u32| size.saturating_mul(self.scale);
        let (low, high) = match self.kind {
            Kind::Fixed => (self.size, self.size),
            Kind::Scalable => (self.min, self.max),
            // The specification measures from `MinSize` and `MaxSize` here
            // too, not from the threshold's edges.
            Kind::Threshold => {
                let low = at(self.size.saturating_sub(self.threshold));
                let high = at(self.size.saturating_add(self.threshold));
                if wanted < low {
                    return at(self.min).saturating_sub(wanted);
                }
                if wanted > high {
                    return wanted.saturating_sub(at(self.max));
                }
                return 0;
            }
        };
        if wanted < at(low) {
            at(low) - wanted
        } else {
            wanted.saturating_sub(at(high))
        }
    }
}

/// A folder whose file names are read the first time they are needed.
#[derive(Debug)]
struct Folder {
    path: PathBuf,
    names: OnceLock<HashSet<OsString>>,
}

impl Folder {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            names: OnceLock::new(),
        }
    }

    /// Names for which there is no `room` left count as not there.
    fn find(&self, files: &Files, room: &AtomicUsize) -> Option<PathBuf> {
        let names = self.names.get_or_init(|| {
            // Taken before a name is kept, so that threads can share it.
            let fits = |name: &OsString| {
                let size = name.len() + NAME;
                let order = Ordering::Relaxed;
                room.try_update(order, order, |left| left.checked_sub(size))
                    .is_ok()
            };
            if room.load(Ordering::Relaxed) <= NAME {
                return HashSet::new();
            }
            let Ok(items) = fs::read_dir(&self.path) else {
                return HashSet::new();
            };
            let names = items.flatten().map(|item| item.file_name());
            names.take_while(fits).collect()
        });
        // A folder or a broken link with an icon's name is not an icon.
        files.iter().find_map(|file| {
            if !names.contains(file) {
                return None;
            }
            let path = self.path.join(file);
            path.is_file().then_some(path)
        })
    }
}

fn without_extension(icon: &str) -> &str {
    NAME_ENDINGS
        .into_iter()
        .find_map(|extension| {
            let at = icon.len().checked_sub(extension.len() + 1)?;
            let (stem, end) = (icon.get(..at)?, icon.get(at..)?);
            let matches = end.strip_prefix('.')?.eq_ignore_ascii_case(extension);
            matches.then_some(stem)
        })
        .unwrap_or(icon)
}

/// Every part a plain name: a relative path that cannot leave its folder.
fn is_relative_below(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// An `index.theme` that is a regular file of a sane size. Something else
/// with that name, such as a pipe, would block or fill memory.
fn read_index(path: &Path) -> Option<Vec<u8>> {
    // Checked before opening: opening a pipe would already block.
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_INDEX_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_INDEX_BYTES).then_some(bytes)
}

/// `index.theme` lists are separated by commas.
fn list(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The keys of every group of an `index.theme`. Translated keys are not
/// needed and are left out; lines that are not UTF-8 are skipped.
fn groups(bytes: &[u8]) -> HashMap<&str, HashMap<&str, &str>> {
    let mut groups: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut current = None;
    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(line) = std::str::from_utf8(line).map(str::trim) else {
            continue;
        };
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            current = header.strip_suffix(']');
            if let Some(name) = current {
                groups.entry(name).or_default();
            }
            continue;
        }
        let Some(group) = current.and_then(|name| groups.get_mut(name)) else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim_end();
        if !key.contains('[') {
            group.insert(key, value.trim_start());
        }
    }
    groups
}

#[cfg(test)]
mod tests;
