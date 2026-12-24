//! Notices that apps are installed or removed, through inotify. The kernel
//! wakes the dock only when something happens in those folders.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::Path,
};

use muelle_xdg::{
    BaseDirs,
    applications::{Place, places},
};
use rustix::{
    fs::inotify::{self, CreateFlags, ReadFlags, Reader, WatchFlags},
    io::{self, Errno},
};

/// Folders below `applications` are few, except for some Wine users.
const MOST: usize = 64;
/// The docks wait for no more events than these at once.
const EVENTS: usize = 1024;
/// How often the folders are looked at again because they changed meanwhile.
const TRIES: usize = 3;

/// What matters in a folder.
#[derive(Debug, PartialEq, Eq)]
enum Interest {
    /// Desktop files and more folders.
    Apps,
    /// Only this, which leads to a folder of apps once it is there.
    Name(OsString),
}

/// By the number that the kernel gave the watch. It does not come again.
#[derive(Debug, Default)]
pub struct Watches(HashMap<i32, Vec<Interest>>);

pub fn open() -> io::Result<OwnedFd> {
    inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
}

/// Watches the folders as they are now, and no longer those of `before` that
/// are gone. To be called before the apps are read: what changes after that
/// is noticed, even while the dock does not know the new numbers.
pub fn renew(fd: &OwnedFd, dirs: &BaseDirs, before: &Watches) -> Watches {
    let mut numbers: HashSet<i32> = before.0.keys().copied().collect();
    let mut watches = Watches::default();
    let mut watched = Vec::new();
    for _ in 0..TRIES {
        let now = places(dirs, MOST);
        if now == watched {
            break;
        }
        watches = watch(fd, &now);
        numbers.extend(watches.0.keys());
        watched = now;
    }
    for number in numbers {
        if !watches.0.contains_key(&number) {
            // An error if the folder is gone, and its watch with it.
            let _ = inotify::remove_watch(fd, number);
        }
    }
    watches
}

fn watch(fd: &OwnedFd, places: &[Place]) -> Watches {
    let above = WatchFlags::CREATE
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR;
    let apps = above | WatchFlags::CLOSE_WRITE | WatchFlags::DELETE | WatchFlags::MOVED_FROM;
    let mut watches = Watches::default();
    let mut add = |folder: &Path, flags, interest| {
        // An error if it has gone since.
        if let Ok(number) = inotify::add_watch(fd, folder, flags) {
            watches.0.entry(number).or_default().push(interest);
        }
    };
    for place in places {
        if let Place::Above { folder, name } = place {
            add(folder, above, Interest::Name(name.clone()));
        }
    }
    // The flags of the last call count, should a folder be both.
    for place in places {
        if let Place::Folder(folder) = place {
            add(folder, apps, Interest::Apps);
        }
    }
    watches
}

impl Watches {
    /// Takes what has happened, or the first part of much. Returns whether apps may have changed.
    pub fn noticed(&self, fd: &OwnedFd) -> bool {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = Reader::new(fd, &mut buffer);
        let mut noticed = false;
        let mut taken = 0;
        // What has left the kernel must not be lost.
        while taken < EVENTS || !events.is_buffer_empty() {
            taken += 1;
            match events.next() {
                Ok(event) => {
                    let name = event.file_name().map_or(&[][..], |name| name.to_bytes());
                    noticed |= self.concerns(event.wd(), event.events(), name);
                }
                Err(Errno::INTR) => {}
                // Nothing more.
                Err(_) => break,
            }
        }
        noticed
    }

    fn concerns(&self, number: i32, flags: ReadFlags, name: &[u8]) -> bool {
        // Some were lost.
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            return true;
        }
        // The end of a watch, after the reason for it.
        if flags.contains(ReadFlags::IGNORED) {
            return false;
        }
        let Some(interests) = self.0.get(&number) else {
            // `renew` has just added it.
            return true;
        };
        let itself = ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::UNMOUNT;
        flags.intersects(itself)
            || interests.iter().any(|interest| match interest {
                Interest::Apps => flags.contains(ReadFlags::ISDIR) || name.ends_with(b".desktop"),
                Interest::Name(wanted) => wanted.as_bytes() == name,
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, path::PathBuf};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> std::io::Result<Self> {
            let folder =
                env::temp_dir().join(format!("muelle-watch-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder)?;
            Ok(Self(folder))
        }

        fn dirs(&self) -> BaseDirs {
            BaseDirs {
                data_home: self.0.join("home/share"),
                data_dirs: Vec::new(),
                ..BaseDirs::new(|_| None, None)
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_apps_and_folders_are_noticed() -> TestResult {
        let scratch = Scratch::new("apps")?;
        let apps = scratch.0.join("home/share/applications");
        fs::create_dir_all(apps.join("wine"))?;
        let fd = open()?;
        let watches = renew(&fd, &scratch.dirs(), &Watches::default());
        assert_eq!(watches.0.len(), 2);
        assert!(!watches.noticed(&fd));
        fs::write(apps.join("mimeinfo.cache"), "")?;
        fs::write(apps.join("a.desktop.new"), "")?;
        assert!(!watches.noticed(&fd));
        fs::rename(apps.join("a.desktop.new"), apps.join("a.desktop"))?;
        assert!(watches.noticed(&fd));
        assert!(!watches.noticed(&fd), "all was taken");
        fs::write(apps.join("a.desktop"), "changed")?;
        assert!(watches.noticed(&fd));
        fs::write(apps.join("wine/b.desktop"), "")?;
        assert!(watches.noticed(&fd));
        fs::remove_file(apps.join("a.desktop"))?;
        assert!(watches.noticed(&fd));
        fs::create_dir(apps.join("more"))?;
        assert!(watches.noticed(&fd));
        // Not yet known in there, then it is.
        let watches = renew(&fd, &scratch.dirs(), &watches);
        assert_eq!(watches.0.len(), 3);
        fs::write(apps.join("more/c.desktop"), "")?;
        assert!(watches.noticed(&fd));
        Ok(())
    }

    #[test]
    fn a_folder_that_is_not_there_is_waited_for() -> TestResult {
        let scratch = Scratch::new("above")?;
        let fd = open()?;
        let mut watches = renew(&fd, &scratch.dirs(), &Watches::default());
        fs::write(scratch.0.join("other"), "")?;
        assert!(!watches.noticed(&fd));
        for folder in ["home", "home/share", "home/share/applications"] {
            fs::create_dir(scratch.0.join(folder))?;
            assert!(watches.noticed(&fd), "{folder}");
            watches = renew(&fd, &scratch.dirs(), &watches);
            assert_eq!(watches.0.len(), 1);
            // The end of the watch before is no news.
            assert!(!watches.noticed(&fd), "{folder}");
        }
        fs::write(scratch.0.join("home/share/applications/a.desktop"), "")?;
        assert!(watches.noticed(&fd));
        fs::rename(scratch.0.join("home"), scratch.0.join("away"))?;
        fs::remove_dir_all(scratch.0.join("away"))?;
        assert!(watches.noticed(&fd));
        let watches = renew(&fd, &scratch.dirs(), &watches);
        fs::create_dir_all(scratch.0.join("home/share"))?;
        assert!(watches.noticed(&fd));
        Ok(())
    }

    #[test]
    fn a_change_between_the_watch_and_the_answer_is_noticed() -> TestResult {
        let scratch = Scratch::new("between")?;
        let apps = scratch.0.join("home/share/applications");
        fs::create_dir_all(&apps)?;
        let fd = open()?;
        let old = Watches::default();
        let _new = renew(&fd, &scratch.dirs(), &old);
        fs::write(apps.join("a.desktop"), "")?;
        assert!(old.noticed(&fd));
        assert!(old.concerns(-1, ReadFlags::QUEUE_OVERFLOW, b""));
        Ok(())
    }
}
