//! Notices that apps are installed or removed, through inotify. The kernel
//! wakes the dock only when something happens in those folders.

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs,
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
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
    /// Desktop files and more folders in this one. A link to a folder does not
    /// say that it is one, and once it is gone only these names tell.
    Apps {
        folder: PathBuf,
        links: Vec<OsString>,
    },
    /// Only this, which leads to a folder of apps once it is there.
    Name(OsString),
}

/// By the number that the kernel gave the watch. It does not come again.
#[derive(Debug, Default)]
pub struct Watches(HashMap<i32, Vec<Interest>>);

/// The number of the watch, what has happened, and to which name.
pub type Event = (i32, ReadFlags, Vec<u8>);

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
    let mut add = |folder: &Path, flags, interest: &dyn Fn(&Path) -> Interest| {
        // An error if it has gone since.
        if let Ok(number) = inotify::add_watch(fd, folder, flags) {
            watches.0.entry(number).or_default().push(interest(folder));
        }
    };
    for place in places {
        if let Place::Above { folder, name } = place {
            add(folder, above, &|_| Interest::Name(name.clone()));
        }
    }
    // The flags of the last call count, should a folder be both.
    for place in places {
        if let Place::Folder(folder) = place {
            add(folder, apps, &|folder| Interest::Apps {
                folder: folder.to_owned(),
                links: links(folder),
            });
        }
    }
    watches
}

/// The links in a folder that are no desktop files by their names.
fn links(folder: &Path) -> Vec<OsString> {
    let items = fs::read_dir(folder).into_iter().flatten().flatten();
    items
        .filter(|item| item.file_type().is_ok_and(|kind| kind.is_symlink()))
        .map(|item| item.file_name())
        .filter(|name| !name.as_bytes().ends_with(b".desktop"))
        .collect()
}

impl Watches {
    /// Takes what has happened, or the first part of much. Returns whether apps
    /// may have changed. While `renew` is on its way, a folder may matter more
    /// than these know: what they do not care about goes to `doubtful`.
    pub fn noticed(&self, fd: &OwnedFd, mut doubtful: Option<&mut Vec<Event>>) -> bool {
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
                    let concerns = self.concerns(event.wd(), event.events(), name);
                    noticed |= concerns;
                    if let Some(doubtful) = doubtful.as_deref_mut().filter(|_| !concerns) {
                        if doubtful.len() < EVENTS {
                            doubtful.push((event.wd(), event.events(), name.to_vec()));
                        } else {
                            noticed = true;
                        }
                    }
                }
                Err(Errno::INTR) => {}
                // Nothing more.
                Err(_) => break,
            }
        }
        noticed
    }

    /// Whether one of these matters after all.
    pub fn concern(&self, events: &[Event]) -> bool {
        let mut events = events.iter();
        events.any(|(number, flags, name)| self.concerns(*number, *flags, name))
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
                Interest::Apps { folder, links } => {
                    let name = OsStr::from_bytes(name);
                    // Where it leads is not looked at: that may take long.
                    let is_link = || {
                        let item = fs::symlink_metadata(folder.join(name));
                        item.is_ok_and(|item| item.is_symlink())
                    };
                    flags.contains(ReadFlags::ISDIR)
                        || name.as_bytes().ends_with(b".desktop")
                        || links.iter().any(|link| link == name)
                        || flags.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) && is_link()
                }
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
        assert!(!watches.noticed(&fd, None));
        fs::write(apps.join("mimeinfo.cache"), "")?;
        fs::write(apps.join("a.desktop.new"), "")?;
        assert!(!watches.noticed(&fd, None));
        fs::rename(apps.join("a.desktop.new"), apps.join("a.desktop"))?;
        assert!(watches.noticed(&fd, None));
        assert!(!watches.noticed(&fd, None), "all was taken");
        fs::write(apps.join("a.desktop"), "changed")?;
        assert!(watches.noticed(&fd, None));
        fs::write(apps.join("wine/b.desktop"), "")?;
        assert!(watches.noticed(&fd, None));
        fs::remove_file(apps.join("a.desktop"))?;
        assert!(watches.noticed(&fd, None));
        fs::create_dir(apps.join("more"))?;
        assert!(watches.noticed(&fd, None));
        // Not yet known in there, then it is.
        let watches = renew(&fd, &scratch.dirs(), &watches);
        assert_eq!(watches.0.len(), 3);
        fs::write(apps.join("more/c.desktop"), "")?;
        assert!(watches.noticed(&fd, None));
        Ok(())
    }

    #[test]
    fn links_to_folders_are_noticed() -> TestResult {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::new("links")?;
        let apps = scratch.0.join("home/share/applications");
        let store = scratch.0.join("store");
        fs::create_dir_all(&apps)?;
        fs::create_dir_all(&store)?;
        let fd = open()?;
        let watches = renew(&fd, &scratch.dirs(), &Watches::default());
        symlink(&store, apps.join("more"))?;
        assert!(watches.noticed(&fd, None));
        let watches = renew(&fd, &scratch.dirs(), &watches);
        fs::write(store.join("a.desktop"), "")?;
        assert!(watches.noticed(&fd, None));
        fs::write(apps.join("other"), "")?;
        fs::remove_file(apps.join("other"))?;
        assert!(!watches.noticed(&fd, None));
        fs::remove_file(apps.join("more"))?;
        assert!(watches.noticed(&fd, None));
        Ok(())
    }

    #[test]
    fn a_folder_that_is_not_there_is_waited_for() -> TestResult {
        let scratch = Scratch::new("above")?;
        let fd = open()?;
        let mut watches = renew(&fd, &scratch.dirs(), &Watches::default());
        fs::write(scratch.0.join("other"), "")?;
        assert!(!watches.noticed(&fd, None));
        for folder in ["home", "home/share", "home/share/applications"] {
            fs::create_dir(scratch.0.join(folder))?;
            assert!(watches.noticed(&fd, None), "{folder}");
            watches = renew(&fd, &scratch.dirs(), &watches);
            assert_eq!(watches.0.len(), 1);
            // The end of the watch before is no news.
            assert!(!watches.noticed(&fd, None), "{folder}");
        }
        fs::write(scratch.0.join("home/share/applications/a.desktop"), "")?;
        assert!(watches.noticed(&fd, None));
        fs::rename(scratch.0.join("home"), scratch.0.join("away"))?;
        fs::remove_dir_all(scratch.0.join("away"))?;
        assert!(watches.noticed(&fd, None));
        let watches = renew(&fd, &scratch.dirs(), &watches);
        fs::create_dir_all(scratch.0.join("home/share"))?;
        assert!(watches.noticed(&fd, None));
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
        assert!(old.noticed(&fd, None));
        assert!(old.concerns(-1, ReadFlags::QUEUE_OVERFLOW, b""));
        Ok(())
    }

    #[test]
    fn what_comes_to_a_folder_that_matters_more_by_now_is_not_lost() -> TestResult {
        let scratch = Scratch::new("more")?;
        let share = scratch.0.join("home/share");
        fs::create_dir_all(&share)?;
        let fd = open()?;
        // Waits for `applications` in there.
        let old = renew(&fd, &scratch.dirs(), &Watches::default());
        // The same folder, in which now apps are.
        std::os::unix::fs::symlink(".", share.join("applications"))?;
        assert!(old.noticed(&fd, None));
        let new = renew(&fd, &scratch.dirs(), &old);
        fs::write(share.join("a.desktop"), "")?;
        let mut doubtful = Vec::new();
        assert!(!old.noticed(&fd, Some(&mut doubtful)));
        assert!(new.concern(&doubtful));
        // But not everything.
        fs::write(share.join("other"), "")?;
        doubtful.clear();
        assert!(!old.noticed(&fd, Some(&mut doubtful)));
        assert!(!doubtful.is_empty() && !new.concern(&doubtful));
        Ok(())
    }
}
