//! Which applications the user, the distribution or the desktop prefers.
//!
//! Only what the lists name, best first: whether an application is installed
//! is for the caller to check, as the specifications ask.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

use crate::{BaseDirs, files::open_regular};

/// The lists of a full desktop have some 50 KB.
const MAX_BYTES: u64 = 256 * 1024;
const DEFAULTS: &str = "[Default Applications]";

/// The desktop file IDs for a content type such as `inode/directory`, or for
/// links as `x-scheme-handler/http` (MIME Applications specification 1.0.1).
///
/// Only `[Default Applications]` counts. What else can open the type, which
/// the lists add and remove, is a long way from what the user wants.
/// `current_desktop` is the value of `XDG_CURRENT_DESKTOP`.
#[must_use]
pub fn for_type(dirs: &BaseDirs, current_desktop: &str, content_type: &str) -> Vec<String> {
    let settings = dirs.config_paths().map(Path::to_owned);
    let folders = settings.chain(dirs.data_paths("applications"));
    let mut ids = Vec::new();
    for text in lists(folders, current_desktop, "mimeapps.list") {
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                inside = line == DEFAULTS;
            } else if inside
                && let Some((key, value)) = line.split_once('=')
                && key.trim() == content_type
            {
                add(&mut ids, value.split(';'));
            }
        }
    }
    ids
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Terminals {
    /// Desktop file IDs, best first.
    pub preferred: Vec<String>,
    /// Those not to be taken even if there is no other.
    pub excluded: Vec<String>,
}

/// From the lists of `xdg-terminal-exec`. What the first of them says about a
/// terminal counts.
#[must_use]
pub fn terminals(dirs: &BaseDirs, current_desktop: &str) -> Terminals {
    let settings = dirs.config_paths().map(Path::to_owned);
    let folders = settings.chain(dirs.data_paths("xdg-terminal-exec"));
    let mut terminals = Terminals::default();
    // Not to be excluded by a later list.
    let mut kept = Vec::new();
    for text in lists(folders, current_desktop, "xdg-terminals.list") {
        for line in text.lines().map(str::trim) {
            if line.starts_with(['#', '/']) {
                continue;
            }
            let Terminals {
                preferred,
                excluded,
            } = &mut terminals;
            let has = |ids: &[String], id: &str| ids.iter().any(|known| known == id);
            if let Some(id) = line.strip_prefix('-').map(str::trim) {
                if !has(preferred, id) && !has(&kept, id) {
                    add(excluded, [id].into_iter());
                }
            } else if let Some(id) = line.strip_prefix('+') {
                add(&mut kept, [id].into_iter());
            } else {
                // An action may follow.
                let id = line.split_once(':').map_or(line, |(id, _)| id).trim();
                if !has(excluded, id) {
                    add(preferred, [id].into_iter());
                }
            }
        }
    }
    terminals
}

fn add<'a>(ids: &mut Vec<String>, more: impl Iterator<Item = &'a str>) {
    for id in more.map(str::trim) {
        if id.ends_with(".desktop") && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
}

/// The texts of the files with this name, best first. In each folder those of
/// the current desktop come before the one for all.
fn lists(
    folders: impl Iterator<Item = PathBuf>,
    current_desktop: &str,
    name: &str,
) -> impl Iterator<Item = String> {
    let desktops = current_desktop.split(':');
    let mut names: Vec<_> = desktops
        .filter(|desktop| !desktop.is_empty() && !desktop.contains('/'))
        .map(|desktop| format!("{}-{name}", desktop.to_ascii_lowercase()))
        .collect();
    names.push(name.to_owned());
    folders
        .flat_map(move |folder| {
            let paths: Vec<_> = names.iter().map(|name| folder.join(name)).collect();
            paths
        })
        .filter_map(|path| read(&path))
}

fn read(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    let file = open_regular(path).ok()?;
    file.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests;
