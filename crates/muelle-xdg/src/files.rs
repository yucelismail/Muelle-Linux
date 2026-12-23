//! Opening files that anyone may have put there.

use std::{
    fs::{self, File},
    io,
    path::Path,
};

/// Only a regular file: opening a pipe would wait for someone to write.
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    if fs::metadata(path)?.is_file() {
        File::open(path)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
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
