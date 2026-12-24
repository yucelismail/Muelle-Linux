//! What a started program gets from the dock's own session, and where the
//! program is.

use std::{
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use rustix::fs::{Access, access};

/// What the user's systemd may not know, or know from another session. It
/// does not start programs in the dock's environment but in its own.
const PASSED_ON: [&str; 7] = [
    "WAYLAND_DISPLAY",
    "DISPLAY",
    // X11 programs may not connect to `DISPLAY` without it.
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_DATA_DIRS",
    "PATH",
];

/// Those that belong to one session. When the dock has none, one that systemd
/// still has is of another session. A compositor has to set them for the dock
/// before it starts it: what it tells systemd alone, and later, is not used.
const OF_SESSION: [&str; 5] = [
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
];

/// The part of the environment that launches need, read once.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    variables: Vec<(&'static str, OsString)>,
    home: Option<PathBuf>,
}

impl Environment {
    #[must_use]
    pub fn of_session() -> Self {
        Self::new(|name| env::var_os(name), env::home_dir())
    }

    #[must_use]
    pub fn new(variable: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Self {
        let variables = PASSED_ON
            .into_iter()
            .filter_map(|name| Some((name, variable(name).filter(|value| !value.is_empty())?)))
            .collect();
        Self { variables, home }
    }

    pub(crate) fn variables(&self) -> impl Iterator<Item = (&'static str, &OsStr)> {
        self.variables
            .iter()
            .map(|(name, value)| (*name, value.as_os_str()))
    }

    /// The variables that a program is not to have.
    pub(crate) fn missing(&self) -> impl Iterator<Item = &'static str> {
        OF_SESSION
            .into_iter()
            .filter(|name| self.variables.iter().all(|(set, _)| set != name))
    }

    /// The file of a program, looked up in the dock's `PATH`: systemd would
    /// look in its own. A path is only taken when it is absolute.
    pub(crate) fn program(&self, name: &OsStr) -> Option<PathBuf> {
        let path = Path::new(name);
        if path.is_absolute() {
            return is_program(path).then(|| path.to_owned());
        }
        if name.is_empty() || name.as_encoded_bytes().contains(&b'/') {
            return None;
        }
        let (_, folders) = self.variables().find(|(name, _)| *name == "PATH")?;
        env::split_paths(folders)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(name))
            .find(|path| is_program(path))
    }

    /// Where the program starts: `wanted` if there is such a folder, or else
    /// the user's.
    pub(crate) fn folder(&self, wanted: Option<&Path>) -> PathBuf {
        [wanted, self.home.as_deref()]
            .into_iter()
            .flatten()
            .find(|folder| folder.is_absolute() && folder.is_dir())
            .unwrap_or(Path::new("/"))
            .to_owned()
    }
}

fn is_program(path: &Path) -> bool {
    path.is_file() && access(path, Access::EXEC_OK).is_ok()
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    fn with_path(path: impl Into<OsString>) -> Environment {
        let path = path.into();
        Environment::new(|name| (name == "PATH").then(|| path.clone()), None)
    }

    #[test]
    fn only_what_is_set_is_passed_on() {
        let environment = Environment::new(
            |name| match name {
                "DISPLAY" => Some("".into()),
                "PATH" => Some("/bin".into()),
                "WAYLAND_DISPLAY" => Some("wayland-7".into()),
                _ => None,
            },
            None,
        );
        let passed: Vec<_> = environment.variables().collect();
        assert_eq!(
            passed,
            [
                ("WAYLAND_DISPLAY", OsStr::new("wayland-7")),
                ("PATH", OsStr::new("/bin"))
            ]
        );
        let missing: Vec<_> = environment.missing().collect();
        assert_eq!(
            missing,
            [
                "DISPLAY",
                "XAUTHORITY",
                "XDG_CURRENT_DESKTOP",
                "XDG_SESSION_TYPE"
            ]
        );
    }

    #[test]
    fn programs_are_found_in_the_path_only() -> std::io::Result<()> {
        let folder = env::temp_dir().join(format!("muelle-programs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        for name in ["one", "two"] {
            fs::create_dir_all(folder.join(name))?;
        }
        let file = |name: &str, mode| {
            let path = folder.join(name);
            fs::write(&path, "")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))
        };
        // Not a program in the first folder, so the second one counts.
        file("one/tool", 0o644)?;
        file("two/tool", 0o755)?;
        fs::create_dir_all(folder.join("one/folder"))?;
        let list = env::join_paths([
            Path::new("relative"),
            &folder.join("one"),
            &folder.join("two"),
        ])
        .map_err(std::io::Error::other)?;
        let environment = with_path(list);
        let find = |name: &str| environment.program(OsStr::new(name));
        let tool = folder.join("two/tool");
        assert_eq!(find("tool"), Some(tool.clone()));
        assert_eq!(find(&tool.to_string_lossy()), Some(tool));
        for missing in ["", "folder", "nothing", "./tool", "two/tool", "/nowhere"] {
            assert_eq!(find(missing), None, "{missing}");
        }
        assert_eq!(Environment::default().program(OsStr::new("sh")), None);
        fs::remove_dir_all(&folder)
    }

    #[test]
    fn a_missing_folder_is_the_home_folder() {
        let folder = |wanted: Option<&str>, home: Option<&str>| {
            Environment::new(|_| None, home.map(PathBuf::from)).folder(wanted.map(Path::new))
        };
        assert_eq!(folder(Some("/usr"), Some("/dev")), Path::new("/usr"));
        assert_eq!(folder(Some("/nowhere"), Some("/dev")), Path::new("/dev"));
        assert_eq!(folder(Some("usr"), Some("/dev")), Path::new("/dev"));
        assert_eq!(folder(None, Some("/dev")), Path::new("/dev"));
        assert_eq!(folder(None, Some("/nowhere")), Path::new("/"));
        assert_eq!(folder(None, None), Path::new("/"));
    }
}
