//! Folders of the XDG Base Directory specification.

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// The user's base folders. None of them is created or checked here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseDirs {
    pub config_home: PathBuf,
    /// System settings folders, most important first. `config_home` is not
    /// included.
    pub config_dirs: Vec<PathBuf>,
    pub cache_home: PathBuf,
    pub state_home: PathBuf,
    pub data_home: PathBuf,
    /// `None` when the session did not set one: the specification has no
    /// default, so the caller decides what to do without it.
    pub runtime_dir: Option<PathBuf>,
    /// System data folders, most important first. `data_home` is not included.
    pub data_dirs: Vec<PathBuf>,
}

impl BaseDirs {
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(|name| env::var_os(name), env::home_dir())
    }

    /// Empty and relative values are ignored, as the specification asks.
    /// Without a usable home the defaults start at `/`, so writing reports an
    /// error instead of leaving files in whatever folder the program was
    /// started from.
    #[must_use]
    pub fn new(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Self {
        let home = home
            .filter(|path| is_absolute(path))
            .unwrap_or_else(|| PathBuf::from("/"));
        let folder = |name| {
            var(name)
                .map(PathBuf::from)
                .filter(|path| is_absolute(path))
        };
        let folders = |name, default: &[&str]| {
            let mut folders: Vec<PathBuf> = var(name)
                .map(|value| {
                    env::split_paths(&value)
                        .filter(|path| is_absolute(path))
                        .collect()
                })
                .unwrap_or_default();
            if folders.is_empty() {
                folders = default.iter().map(PathBuf::from).collect();
            }
            folders
        };
        Self {
            config_home: folder("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            cache_home: folder("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")),
            state_home: folder("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state")),
            data_home: folder("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
            runtime_dir: folder("XDG_RUNTIME_DIR"),
            config_dirs: folders("XDG_CONFIG_DIRS", &["/etc/xdg"]),
            data_dirs: folders("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]),
        }
    }

    /// Every settings folder, the user's own first.
    pub fn config_paths(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(&self.config_home)
            .chain(&self.config_dirs)
            .map(PathBuf::as_path)
    }

    /// `name` inside every data folder, the user's own first.
    pub fn data_paths(&self, name: &str) -> impl Iterator<Item = PathBuf> {
        std::iter::once(&self.data_home)
            .chain(&self.data_dirs)
            .map(move |folder| folder.join(name))
    }
}

/// The same as `Path::is_absolute` on Unix. On Windows that also wants a drive
/// letter, which would make these Unix paths impossible to test there.
fn is_absolute(path: &Path) -> bool {
    path.has_root()
}

#[cfg(test)]
mod tests;
