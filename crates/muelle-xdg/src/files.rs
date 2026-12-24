//! Opening files that anyone may have put there.

use std::{fs::File, io, path::Path};

/// Only a regular file: reading a pipe would wait for someone to write.
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let file = open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

/// Without waiting for the other end of a pipe. For a regular file the flag
/// changes nothing.
#[cfg(unix)]
fn open(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};

    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    Ok(rustix::fs::open(path, flags, Mode::empty())?.into())
}

#[cfg(not(unix))]
fn open(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;

    use rustix::fs::{CWD, Mode, mkfifoat};

    use super::*;

    #[test]
    fn a_pipe_is_not_waited_for() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("muelle-pipe-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR)?;
        assert!(open_regular(&path).is_err());
        fs::remove_file(&path)
    }
}
