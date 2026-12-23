//! Which applications the user, the distribution or the desktop prefers.
//!
//! Only what the lists name, best first: whether an application is installed
//! is for the caller to check, as the specifications ask.

use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use crate::BaseDirs;

/// The lists of a full desktop have some 50 KB.
const MAX_BYTES: u64 = 1024 * 1024;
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

/// The desktop file IDs of terminals, from the lists of `xdg-terminal-exec`.
#[must_use]
pub fn terminals(dirs: &BaseDirs, current_desktop: &str) -> Vec<String> {
    let settings = dirs.config_paths().map(Path::to_owned);
    let folders = settings.chain(dirs.data_paths("xdg-terminal-exec"));
    let mut ids = Vec::new();
    for text in lists(folders, current_desktop, "xdg-terminals.list") {
        // An action may follow. Other lines start with a sign: comments,
        // options, and entries that are only to be left out or kept.
        let lines = text.lines().map(str::trim);
        let lines = lines.filter(|line| !line.starts_with(['#', '/', '-', '+']));
        add(
            &mut ids,
            lines.map(|line| line.split_once(':').map_or(line, |(id, _)| id)),
        );
    }
    ids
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
    let file = File::open(path).ok()?;
    file.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests;
