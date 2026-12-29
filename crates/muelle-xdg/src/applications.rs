//! Finding the installed applications.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use crate::{BaseDirs, DesktopEntry, Locale};

/// Below one `applications`. Wine makes one for every menu of a program, but a
/// link in there may lead to a whole disk.
const MOST_FOLDERS: usize = 1024;

/// Every installed application by desktop file ID, such as
/// `org.gnome.Nautilus.desktop`.
///
/// The same ID in a more important folder wins. If that file is hidden, the
/// user deleted the application and it is left out; if it cannot be read, the
/// next folder is used. Entries that are only kept out of menus are included,
/// because their windows still need a name and an icon.
///
/// Whether the program itself exists is not checked: some packages leave an
/// entry behind, or install one for a program that is optional.
#[must_use]
pub fn installed(dirs: &BaseDirs, locale: &Locale) -> BTreeMap<String, DesktopEntry> {
    let locale = &locale.clone().with_catalogs(dirs);
    let mut entries = BTreeMap::new();
    for root in dirs.data_paths("applications") {
        for (id, path) in desktop_files(&root) {
            if entries.contains_key(&id) {
                continue;
            }
            if let Ok(entry) = DesktopEntry::read(&path, locale) {
                entries.insert(id, entry);
            }
        }
    }
    entries.retain(|_, entry| !entry.hidden);
    entries
}

/// Single applications, the same as [`installed`] has them, but without
/// reading the files of all the others. It looks at the folders once.
#[derive(Debug)]
pub struct Finder {
    /// Those of more important folders first.
    files: Vec<(String, PathBuf)>,
    locale: Locale,
}

impl Finder {
    #[must_use]
    pub fn new(dirs: &BaseDirs, locale: &Locale) -> Self {
        let roots = dirs.data_paths("applications");
        Self {
            files: roots.flat_map(|root| desktop_files(&root)).collect(),
            locale: locale.clone().with_catalogs(dirs),
        }
    }

    /// The application with this desktop file ID.
    ///
    /// The ID is only compared with those of the files that are there and never
    /// becomes part of a path, so one from the settings cannot lead elsewhere.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<DesktopEntry> {
        let mut files = self.files.iter().filter(|(file_id, _)| file_id == id);
        files
            .find_map(|(_, path)| DesktopEntry::read(path, &self.locale).ok())
            // Hidden: the user deleted it, whatever the next folders have.
            .filter(|entry| !entry.hidden)
    }
}

/// Where to watch for applications that come and go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// It can hold desktop files, and more folders.
    Folder(PathBuf),
    /// Nearest to one that is not there: that starts with `name` in here.
    Above { folder: PathBuf, name: OsString },
}

/// The places that [`installed`] looks at, at most `most`. Those that every
/// application folder starts with come before what is below them, and the
/// user's own come first.
#[must_use]
pub fn places(dirs: &BaseDirs, most: usize) -> Vec<Place> {
    let mut places = Vec::new();
    let roots = dirs.data_paths("applications").map(|root| (root, true));
    let mut pending: VecDeque<_> = roots.collect();
    let mut visited = HashSet::new();
    while places.len() < most
        && let Some((folder, is_root)) = pending.pop_front()
    {
        if !folder.is_dir() {
            // One further down has gone just now, from a folder that is
            // among the places.
            let above = is_root.then(|| nearest(&folder)).flatten();
            places.extend(above.filter(|above| !places.contains(above)));
            continue;
        }
        if !fs::canonicalize(&folder).is_ok_and(|real| visited.insert(real)) {
            continue;
        }
        let mut below: Vec<_> = fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            // Almost all are files, which need no closer look.
            .filter(|item| item.file_type().is_ok_and(|kind| !kind.is_file()))
            .map(|item| item.path())
            .filter(|path| path.is_dir())
            .collect();
        below.sort();
        pending.extend(below.into_iter().map(|path| (path, false)));
        places.push(Place::Folder(folder));
    }
    places
}

fn nearest(missing: &Path) -> Option<Place> {
    let mut path = missing;
    loop {
        let (folder, name) = (path.parent()?, path.file_name()?);
        if folder.is_dir() {
            return Some(Place::Above {
                folder: folder.to_owned(),
                name: name.to_owned(),
            });
        }
        path = folder;
    }
}

/// The `.desktop` files below `root` and their IDs: the path from `root`, with
/// `-` between folders. Those that are less deep come first, so that a link to
/// too many takes the place of none that is nearer.
fn desktop_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut pending = VecDeque::from([(root.to_owned(), String::new())]);
    // Folders may be links, also to one of their parents.
    let mut visited = HashSet::new();
    while visited.len() < MOST_FOLDERS
        && let Some((folder, prefix)) = pending.pop_front()
    {
        let is_new = fs::canonicalize(&folder).is_ok_and(|real| visited.insert(real));
        let Some(items) = is_new.then(|| fs::read_dir(&folder).ok()).flatten() else {
            continue;
        };
        // A folder linked twice is read once; sorting fixes which name it gets.
        let mut paths: Vec<_> = items
            .flatten()
            .map(|item| (item.path(), item.file_type().ok()))
            .collect();
        paths.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (path, kind) in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let id = format!("{prefix}{name}");
            // The folder itself tells it, except where a link leads.
            let kind = kind
                .filter(|kind| !kind.is_symlink())
                .or_else(|| Some(fs::metadata(&path).ok()?.file_type()));
            if kind.is_some_and(|kind| kind.is_dir()) {
                pending.push_back((path, format!("{id}-")));
            } else if kind.is_some_and(|kind| kind.is_file()) && id.ends_with(".desktop") {
                files.push((id, path));
            }
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests;
