//! Reading and saving `config.json` safely while Settings and the Dock share it.

#[cfg(windows)]
use std::env;
use std::{
    borrow::Cow,
    fs::{self, File, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use thiserror::Error;

use crate::Config;

/// How long to wait for another writer.
const PATIENCE: Duration = Duration::from_millis(if cfg!(windows) { 80 } else { 1000 });

/// Error reading or saving the configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not access `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{path}` is not a valid configuration: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("could not serialize the configuration")]
    Serialize(#[from] serde_json::Error),
}

/// Moves the settings folder from before the app was renamed to Muelle.
#[cfg(windows)]
pub fn migrate_legacy_folder() {
    let roaming = PathBuf::from(env::var_os("APPDATA").unwrap_or_default());
    let (old, new) = (roaming.join("WinDock"), roaming.join("Muelle"));
    if old.is_dir() && !new.exists() {
        let _ = fs::rename(old, new);
    }
}

/// Does nothing: only Windows had releases under the old name.
#[cfg(not(windows))]
pub fn migrate_legacy_folder() {}

#[cfg(windows)]
#[must_use]
pub fn default_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("Muelle")
        .join("config.json")
}

/// `$XDG_CONFIG_HOME/muelle/config.json`, or `~/.config/muelle/config.json`.
#[cfg(not(windows))]
#[must_use]
pub fn default_path() -> PathBuf {
    muelle_xdg::BaseDirs::from_env()
        .config_home
        .join("muelle")
        .join("config.json")
}

/// Reads the configuration. Returns `Ok(None)` if the file does not exist yet.
pub fn load(path: &Path) -> Result<Option<Config>, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    // Notepad on older Windows 10 and PowerShell 5.1's UTF8 encoding start the
    // file with a byte order mark, which is not JSON.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text)
        .map(|config: Config| Some(config.sanitized()))
        .map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
}

/// Replaces the configuration under the same lock used by incremental edits.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let _lock = lock_for_write(path)?;
    write_config(&linked(path)?, config)
}

/// Reads, changes and publishes one version while other writers wait. Readers
/// can still load the last complete version without acquiring the lock.
pub fn update(
    path: &Path,
    edit: impl FnOnce(Option<Config>) -> Result<Config, ConfigError>,
) -> Result<Config, ConfigError> {
    let _lock = lock_for_write(path)?;
    let path = &*linked(path)?;
    let saved = match load(path) {
        Ok(saved) => saved,
        // An unreadable file made every later save fail, so no setting could
        // change again (issue #98). Keep it for repair; start from defaults.
        Err(ConfigError::Parse { .. }) => {
            fs::rename(path, beside(path, ".corrupt")).map_err(|source| ConfigError::Io {
                path: path.to_owned(),
                source,
            })?;
            None
        }
        Err(error) => return Err(error),
    };
    let config = edit(saved)?.sanitized();
    write_config(path, &config)?;
    Ok(config)
}

/// Like [`update`], but leaves a file that cannot be read as it is and returns
/// the error. `edit` gets what is saved, and returns `None` to change nothing.
pub fn update_intact(
    path: &Path,
    edit: impl FnOnce(Option<Config>) -> Option<Config>,
) -> Result<(), ConfigError> {
    let _lock = lock_for_write(path)?;
    match edit(load(path)?) {
        Some(config) => write_config(&linked(path)?, &config.sanitized()),
        None => Ok(()),
    }
}

/// Updates only preferences explicitly changed in Settings. The roster and
/// schema version belong to the dock and may have changed since Settings opened.
pub fn update_preferences(
    path: &Path,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<Config, ConfigError> {
    update(path, |saved| {
        let mut fields = serde_json::to_value(saved.unwrap_or_default())?;
        if let Some(fields) = fields.as_object_mut() {
            for (key, value) in patch {
                if fields.contains_key(&key)
                    && !matches!(
                        key.as_str(),
                        "version"
                            | "pinned"
                            | "groups"
                            | "pinnedFolders"
                            | "recent"
                            | "taskbarPins"
                    )
                {
                    fields.insert(key, value);
                }
            }
        }
        serde_json::from_value(fields).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    })
}

/// Where the settings really are: on Unix, some keep them elsewhere, with a
/// link to them here. A rename onto the link would replace it. To be asked
/// under the lock, which is beside the link.
fn linked(path: &Path) -> Result<Cow<'_, Path>, ConfigError> {
    /// As the kernel, for links that lead to each other.
    const MOST: usize = 40;
    let mut real = Cow::Borrowed(path);
    if cfg!(not(unix)) {
        return Ok(real);
    }
    for _ in 0..=MOST {
        // Also one to a file that is not there yet.
        let Ok(target) = fs::read_link(&real) else {
            return Ok(real);
        };
        // Relative to the folder of the link, unless it is absolute.
        real = Cow::Owned(real.parent().unwrap_or(Path::new("")).join(target));
    }
    Err(ConfigError::Io {
        path: path.to_owned(),
        source: io::Error::other("too many links that lead to each other"),
    })
}

/// A file next to this one, with more at the end of its name: what a link
/// leads to can have any extension.
fn beside(path: &Path, more: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(more);
    name.into()
}

#[cfg(not(unix))]
fn create_folder(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)
}

/// 0700 is what the base directory specification asks for. It keeps other
/// users from reading the settings and from holding their lock.
#[cfg(unix)]
fn create_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
}

/// For the files next to the settings, one of which becomes them. On Unix only
/// the user can read them, also in a folder that others can: who can open the
/// lock can hold it.
fn private_file() -> fs::OpenOptions {
    let mut options = File::options();
    options.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }
    options
}

/// The same for one that was there before. If that fails, it is as it was.
fn make_private(file: &File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = file;
}

fn lock_for_write(path: &Path) -> Result<File, ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(folder) = path.parent() {
        create_folder(folder).map_err(io_error)?;
    }
    // Lock a separate file so the atomic rename cannot replace the lock.
    // Closing the handle releases it, including when a process exits.
    let lock = private_file()
        .read(true)
        .truncate(false)
        .open(path.with_extension("json.lock"))
        .map_err(io_error)?;
    make_private(&lock);
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if start.elapsed() < PATIENCE => {
                thread::sleep(Duration::from_millis(4));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io_error(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Settings and the Dock are both saving the configuration",
                )));
            }
            Err(TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
}

/// The new name reaches the disk only with its folder. It is there for everyone
/// in any case, so a file system that cannot do this is no failure.
fn sync_folder(path: &Path) {
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        // A bare name is in the current folder.
        let here = folder.as_os_str().is_empty();
        let folder = if here { Path::new(".") } else { folder };
        let _ = File::open(folder).and_then(|folder| folder.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn write_config(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let temporary = beside(path, ".tmp");
    let text = serde_json::to_string_pretty(config)?;
    // Reach the disk before the rename publishes it: after a power cut, a
    // renamed file whose data was still cached can come back empty or zeroed.
    let mut file = private_file()
        .truncate(true)
        .open(&temporary)
        .map_err(io_error)?;
    make_private(&file);
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    drop(file);
    let start = Instant::now();
    loop {
        match fs::rename(&temporary, path) {
            Ok(()) => {
                sync_folder(path);
                return Ok(());
            }
            // Windows can report ACCESS_DENIED as well as SHARING/LOCK_VIOLATION
            // while a scanner/reader briefly omits FILE_SHARE_DELETE. Retry only
            // publication, under the writer lock; never remove the saved file.
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                    && start.elapsed() < Duration::from_millis(80) =>
            {
                thread::sleep(Duration::from_millis(4));
            }
            Err(error) => return Err(io_error(error)),
        }
    }
}

#[cfg(test)]
mod tests;
