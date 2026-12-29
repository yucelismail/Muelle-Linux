use std::{
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        ffi::OsStringExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::with;

/// A folder with the files `is_installed` is asked about, and a second
/// folder for a `PATH` with more than one entry. Both are deleted when the
/// test ends.
struct Programs {
    dir: PathBuf,
    second: PathBuf,
}

static NEXT: AtomicUsize = AtomicUsize::new(0);

impl Programs {
    fn new() -> io::Result<Self> {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "muelle-xdg-{}-programs-{number}",
            std::process::id()
        ));
        let second = dir.join("second");
        fs::create_dir_all(&second)?;
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir(dir.join("room"))?;
        let file = |name: &str, runnable: bool| -> io::Result<()> {
            let path = dir.join(name);
            fs::write(&path, b"")?;
            if runnable {
                make_runnable(&path)?;
            }
            Ok(())
        };
        file("run", true)?;
        file("my", true)?;
        file("still", false)?;
        file("my app", true)?;
        file("bin/run", true)?;
        file("second/later", true)?;
        symlink(dir.join("run"), dir.join("link"))?;
        Ok(Self { dir, second })
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn make_runnable(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[test]
fn try_exec_and_exec_must_both_be_there() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let path = programs.dir.as_os_str();
    for (lines, expected) in [
        ("TryExec=run\nExec=my", true),
        ("TryExec=run\nExec=still", false),
        ("TryExec=run\nExec=nope", false),
        ("TryExec=still\nExec=run", false),
        ("TryExec=room\nExec=run", false),
        ("TryExec=nope\nExec=\nDBusActivatable=true", false),
        ("TryExec=run\nExec=\nDBusActivatable=true", true),
        ("TryExec=run\nExec=", false),
    ] {
        assert_eq!(with(lines)?.is_installed(path), expected, "{lines:?}");
    }
    Ok(())
}

#[test]
fn the_first_word_of_exec_is_checked() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let path = programs.dir.as_os_str();
    for (lines, expected) in [
        ("Exec=run", true),
        ("Exec=my\\ app", true),
        ("Exec=still", false),
        ("Exec=nope", false),
        ("Exec=run --flag x", true),
        ("Exec=room", false),
        ("Exec=bin/run", false),
        (r#"Exec="my app""#, true),
        (r#"Exec="my app"#, false),
        ("Exec=%f", false),
        ("Exec=a=b", false),
    ] {
        assert_eq!(with(lines)?.is_installed(path), expected, "{lines:?}");
    }
    assert!(with("Exec=link")?.is_installed(path));
    Ok(())
}

#[test]
fn an_absolute_path_is_checked_where_it_is() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let path = OsStr::new("/elsewhere");
    let found = format!("Exec=\"{}\"", programs.dir.join("my app").display());
    assert!(with(&found)?.is_installed(path));
    let missing = format!("Exec=\"{}\"", programs.dir.join("no such file").display());
    assert!(!with(&missing)?.is_installed(path));
    Ok(())
}

#[test]
fn a_bare_name_is_searched_in_the_folders_of_path() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let path = format!("{}:{}::", programs.dir.display(), programs.second.display());
    for (lines, expected) in [
        ("Exec=run", true),
        ("Exec=later", true),
        ("Exec=nope", false),
    ] {
        assert_eq!(
            with(lines)?.is_installed(OsStr::new(&path)),
            expected,
            "{lines:?}"
        );
    }
    Ok(())
}

#[test]
fn without_a_program_only_dbus_activatable_counts() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let path = programs.dir.as_os_str();
    for (lines, expected) in [
        ("Exec=", false),
        ("Exec=\nDBusActivatable=true", true),
        ("Exec=run\nDBusActivatable=true", true),
        ("Exec=nope\nDBusActivatable=true", false),
        ("Exec=\"unclosed\nDBusActivatable=true", false),
    ] {
        assert_eq!(with(lines)?.is_installed(path), expected, "{lines:?}");
    }
    Ok(())
}

#[test]
fn a_file_only_others_may_execute_is_not_installed() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let program = programs.dir.join("run");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o610))?;
    // Root may execute a file with any execute bit.
    let root = rustix::process::geteuid().is_root();
    assert_eq!(
        with("Exec=run")?.is_installed(programs.dir.as_os_str()),
        root
    );
    Ok(())
}

#[test]
fn a_folder_of_path_need_not_be_utf8() -> Result<(), Box<dyn Error>> {
    let programs = Programs::new()?;
    let folder = programs.dir.join(OsString::from_vec(b"caf\xe9".to_vec()));
    fs::create_dir(&folder)?;
    fs::write(folder.join("latin"), b"")?;
    make_runnable(&folder.join("latin"))?;
    assert!(with("Exec=latin")?.is_installed(folder.as_os_str()));
    Ok(())
}
