//! Linux paths, file replacement and locking. Every file is in a scratch
//! folder; the real `~/.config` is never read or written.

use std::{
    collections::BTreeSet,
    error::Error,
    io::Read,
    os::unix::fs::MetadataExt,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

use super::*;
use crate::{Hotkey, MOD_WIN};

/// Names the scratch folder for a test that runs itself again as a child.
const CHILD_FOLDER: &str = "MUELLE_TEST_CHILD_FOLDER";
const WRITES: usize = 20;
const REPLACEMENTS: usize = 200;

/// Runs one test of this program again, in its own process and environment.
fn child(test: &str, folder: &Path) -> Command {
    let mut command = Command::new(env::current_exe().unwrap_or_default());
    command
        .args(["--exact", &format!("store::tests::linux::{test}")])
        .env(CHILD_FOLDER, folder)
        .stdout(Stdio::piped());
    command
}

/// A wrong test name would run nothing and still exit with 0.
fn passed(child: Child) -> io::Result<bool> {
    let output = child.wait_with_output()?;
    Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"))
}

#[test]
fn the_environment_picks_the_path_and_no_folder_is_migrated() -> Result<(), Box<dyn Error>> {
    const NAME: &str = "the_environment_picks_the_path_and_no_folder_is_migrated";
    if let Some(folder) = env::var_os(CHILD_FOLDER).map(PathBuf::from) {
        let base = if env::var_os("XDG_CONFIG_HOME").is_some_and(|value| value != "relative") {
            folder.join("xdg")
        } else {
            folder.join("home/.config")
        };
        assert_eq!(default_path(), base.join("muelle/config.json"));
        migrate_legacy_folder();
        return Ok(());
    }
    let path = scratch("linux-environment");
    let folder = path.parent().ok_or("parent")?;
    let old_folders = ["", "xdg", "home/.config"].map(|base| folder.join(base).join("WinDock"));
    for old in &old_folders {
        fs::create_dir_all(old)?;
    }
    for value in [None, Some("relative".into()), Some(folder.join("xdg"))] {
        let mut command = child(NAME, folder);
        command
            .current_dir(folder)
            .env("HOME", folder.join("home"))
            .env("APPDATA", folder)
            .env_remove("XDG_CONFIG_HOME");
        if let Some(value) = &value {
            command.env("XDG_CONFIG_HOME", value);
        }
        assert!(passed(command.spawn()?)?, "{value:?}");
    }
    for old in &old_folders {
        assert!(old.is_dir());
        assert!(!old.with_file_name("Muelle").exists());
        assert!(!old.with_file_name("muelle").exists());
    }
    Ok(())
}

#[test]
fn saving_replaces_the_file_and_never_shows_a_partial_one() -> Result<(), Box<dyn Error>> {
    let path = scratch("linux-replace");
    let first = Config::default();
    save(&path, &first)?;
    let mut old = File::open(&path)?;
    let old_inode = old.metadata()?.ino();

    let done = AtomicBool::new(false);
    thread::scope(|scope| -> Result<(), Box<dyn Error>> {
        let reader = scope.spawn(|| {
            let mut complete = true;
            while !done.load(Ordering::Relaxed) {
                complete &= matches!(load(&path), Ok(Some(_)));
            }
            complete
        });
        // Loading is too slow to notice a file that is gone for a moment.
        let watcher = scope.spawn(|| {
            let mut present = true;
            while !done.load(Ordering::Relaxed) {
                present &= path.exists();
            }
            present
        });
        let written = (0..REPLACEMENTS).try_for_each(|count| {
            // Files of very different lengths make a partial read visible.
            let pinned = (0..count % 2 * 2000).map(|app| format!("app-{app}"));
            save(
                &path,
                &Config {
                    pinned: pinned.collect(),
                    ..Config::default()
                },
            )
        });
        done.store(true, Ordering::Relaxed);
        assert!(reader.join().is_ok_and(|complete| complete));
        assert!(watcher.join().is_ok_and(|present| present));
        Ok(written?)
    })?;

    // A reader that opened the file earlier still has the whole old version.
    let mut text = String::new();
    old.read_to_string(&mut text)?;
    assert_eq!(serde_json::from_str::<Config>(&text)?, first);
    assert_ne!(fs::metadata(&path)?.ino(), old_inode);
    assert!(!path.with_extension("json.tmp").exists());
    Ok(())
}

#[test]
fn a_file_that_cannot_be_read_or_replaced_is_an_error() -> Result<(), Box<dyn Error>> {
    // A folder in its place fails for every user, root included.
    let path = scratch("linux-blocked");
    fs::create_dir_all(&path)?;
    assert!(matches!(load(&path), Err(ConfigError::Io { .. })));
    let saved = save(&path, &Config::default());
    assert!(matches!(saved, Err(ConfigError::Io { .. })));
    assert!(path.is_dir());
    Ok(())
}

#[test]
fn saving_waits_for_a_short_lock_and_gives_up_on_a_long_one() -> Result<(), Box<dyn Error>> {
    let path = scratch("linux-waiting");
    let first = Config::default();
    save(&path, &first)?;
    let second = Config {
        icon_size: 64,
        ..Config::default()
    };

    let writer = lock_for_write(&path)?;
    let blocked = save(&path, &second);
    assert!(
        matches!(blocked, Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock)
    );
    assert_eq!(load(&path)?, Some(first));
    drop(writer);

    // A busy machine may release the lock too late, so one success is enough.
    let waited = (0..10).any(|_| {
        let Ok(writer) = lock_for_write(&path) else {
            return false;
        };
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(writer);
        });
        let saved = save(&path, &second);
        release.join().is_ok() && saved.is_ok()
    });
    assert!(waited);
    assert_eq!(load(&path)?, Some(second));
    Ok(())
}

/// Adds its own pins one by one, waiting when the other writer has the lock.
fn add_pins(path: &Path, writer: &str) -> Result<(), ConfigError> {
    for count in 0..WRITES {
        loop {
            let result = update(path, |saved| {
                let mut config = saved.unwrap_or_default();
                config.pinned.push(format!("{writer}-{count}"));
                Ok(config)
            });
            match result {
                Ok(_) => break,
                Err(ConfigError::Io { source, .. })
                    if source.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[test]
fn two_processes_saving_together_lose_no_edit() -> Result<(), Box<dyn Error>> {
    const NAME: &str = "two_processes_saving_together_lose_no_edit";
    if let Some(folder) = env::var_os(CHILD_FOLDER).map(PathBuf::from) {
        return Ok(add_pins(&folder.join("config.json"), "settings")?);
    }
    let path = scratch("linux-two-writers");
    let folder = path.parent().ok_or("parent")?;
    fs::create_dir_all(folder)?;
    let settings = child(NAME, folder).spawn()?;
    let dock = add_pins(&path, "dock");
    assert!(passed(settings)?);
    dock?;
    let pinned = load(&path)?.unwrap_or_default().pinned;
    let expected: BTreeSet<String> = ["dock", "settings"]
        .iter()
        .flat_map(|writer| (0..WRITES).map(move |count| format!("{writer}-{count}")))
        .collect();
    assert_eq!(pinned.len(), expected.len());
    assert_eq!(BTreeSet::from_iter(pinned), expected);
    Ok(())
}

/// The file holds text, not key codes, so a file from Windows needs no
/// migration: `Win` is the Super key here, and saving keeps the same text.
#[test]
fn a_windows_shortcut_is_read_as_super_and_saved_unchanged() -> Result<(), Box<dyn Error>> {
    let path = scratch("linux-shortcut");
    fs::create_dir_all(path.parent().ok_or("parent")?)?;
    for (text, key) in [("Win+S", 'S'), ("Win+Space", ' ')] {
        fs::write(&path, format!(r#"{{"search":{{"hotkey":"{text}"}}}}"#))?;
        let config = load(&path)?.unwrap_or_default();
        let expected = Hotkey {
            modifiers: MOD_WIN,
            key: key.into(),
        };
        assert_eq!(config.search.shortcut(), expected);
        save(&path, &config)?;
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(saved["search"]["hotkey"], text);
    }
    assert_eq!(Config::default().search.hotkey, "Win+S");
    Ok(())
}

#[test]
fn the_folder_of_the_settings_is_private() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let path = scratch("private");
    assert!(update_intact(&path, |_| Some(Config::default())).is_ok());
    let folder = path.parent().map(fs::metadata).transpose()?;
    let mode = folder.map(|folder| folder.permissions().mode() & 0o777);
    assert_eq!(mode, Some(0o700));
    Ok(())
}

#[test]
fn the_files_are_private_in_a_folder_that_is_not() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let path = scratch("open");
    let folder = path.parent().map(Path::to_owned).unwrap_or_default();
    fs::create_dir_all(&folder)?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?;
    let lock = path.with_extension("json.lock");
    let mode = |path: &Path| Ok::<_, io::Error>(fs::metadata(path)?.permissions().mode() & 0o777);
    // New ones, and those that an older version has left.
    for _ in 0..2 {
        assert!(update_intact(&path, |_| Some(Config::default())).is_ok());
        assert_eq!((mode(&path)?, mode(&lock)?), (0o600, 0o600));
        let left = beside(&path, ".tmp");
        fs::write(&left, "")?;
        for path in [&path, &lock, &left] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o664))?;
        }
    }
    Ok(())
}

/// Some keep their settings elsewhere, with a link to them in `~/.config`.
#[test]
fn a_link_to_the_settings_stays_one() -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::symlink;

    let path = scratch("linked");
    let folder = path.parent().ok_or("parent")?;
    fs::create_dir_all(folder.join("kept"))?;
    // Two links, the first relative and the second absolute, to a file that is
    // not there yet.
    let real = folder.join("kept/muelle.json");
    symlink("kept/link.json", &path)?;
    symlink(&real, folder.join("kept/link.json"))?;
    let is_link = || fs::symlink_metadata(&path).is_ok_and(|data| data.is_symlink());

    let pinned = |id: &str| Config {
        pinned: vec![id.into()],
        ..Config::default()
    };
    let saved = || fs::read_to_string(&real).unwrap_or_default();
    save(&path, &pinned("one.desktop"))?;
    assert!(is_link() && saved().contains("one.desktop"));
    update(&path, |_| Ok(pinned("two.desktop")))?;
    assert!(is_link() && saved().contains("two.desktop"));
    update_intact(&path, |_| Some(pinned("three.desktop")))?;
    assert!(is_link() && saved().contains("three.desktop"));

    // What cannot be read is kept beside the file, and the link still leads
    // to the settings.
    fs::write(&real, "{")?;
    update(&path, |saved| Ok(saved.unwrap_or_default()))?;
    assert!(is_link() && load(&path)?.is_some());
    assert_eq!(
        fs::read_to_string(real.with_extension("json.corrupt"))?,
        "{"
    );

    // The names of other files there are not taken.
    let other = folder.join("kept/muelle.linux");
    fs::remove_file(&path)?;
    symlink(&other, &path)?;
    fs::write(&other, "[")?;
    update(&path, |saved| Ok(saved.unwrap_or_default()))?;
    assert_eq!(
        fs::read_to_string(folder.join("kept/muelle.linux.corrupt"))?,
        "["
    );
    assert_eq!(
        fs::read_to_string(real.with_extension("json.corrupt"))?,
        "{"
    );

    // Links in a circle are an error, and stay.
    fs::remove_file(&path)?;
    symlink("config.json", &path)?;
    assert!(save(&path, &Config::default()).is_err() && is_link());
    assert!(update(&path, |_| Ok(Config::default())).is_err() && is_link());
    assert!(update_intact(&path, |_| Some(Config::default())).is_err() && is_link());
    fs::remove_dir_all(folder)?;
    Ok(())
}
