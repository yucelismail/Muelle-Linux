//! The pictures of the icons in the dock, in every size in use, and the
//! thread that gets new ones. The thread is only there while it has work.

use std::{
    collections::HashMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use calloop::ping::Ping;
use muelle_xdg::{IconDirs, IconLookup};

use super::process::{Failure, Pair};
use crate::{helper, picture::Picture};

/// Sizes that are kept, one for each scale in use; more only while docks are
/// drawn with all of them.
const KEPT: usize = 4;
/// Rounds a drawing may be late by, until its size counts as no longer used.
const LATE: u64 = 2;
/// How long the first drawing waits for pictures: one with gray boxes
/// that change at once would flicker.
const FIRST_WAIT: Duration = Duration::from_millis(50);
/// Between two drawings while pictures come one after the other.
const PACE: Duration = Duration::from_millis(50);

/// At rest and at the largest, in pixels.
pub type Sides = (usize, usize);
/// `process::request`, or what a test has instead.
pub type Request = fn(&Path, Sides, &AtomicBool) -> Result<Pair, Failure>;

/// A file as it was when drawing it failed.
#[derive(Debug, PartialEq, Eq)]
struct Version {
    changed: [i64; 4],
    size: u64,
}

impl Version {
    fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            changed: [
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec(),
            ],
            size: meta.size(),
        })
    }
}

/// Each file once, as it was the last time.
type Failed = HashMap<PathBuf, Version>;

/// What has become of an icon.
#[derive(Debug)]
struct Drawn {
    /// None if it has none that can be drawn.
    picture: Option<Picture>,
    /// It is from the theme before.
    old: bool,
}

/// The pictures in one pair of sizes.
#[derive(Debug)]
struct Set {
    sides: Sides,
    /// When a dock was last drawn with it.
    round: u64,
    /// The same, in turns.
    turn: u64,
    /// By the name of the icon.
    pictures: HashMap<Arc<str>, Drawn>,
}

impl Set {
    fn lacks(&self, icon: &str) -> bool {
        self.pictures.get(icon).is_none_or(|drawn| drawn.old)
    }

    fn picture(&self, icon: &str) -> Option<&Picture> {
        self.pictures.get(icon)?.picture.as_ref()
    }
}

#[derive(Debug)]
struct Running {
    sides: Sides,
    /// Told to stop, so that what still comes from it is not wanted.
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Running {
    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

enum News {
    Picture(Arc<str>, Option<Picture>),
    /// The thread ends, and gives back what it was lent.
    End(Failed),
}

pub struct Gallery {
    /// The names of those in the dock, each once.
    icons: Vec<Arc<str>>,
    dirs: IconDirs,
    theme: String,
    request: Request,
    log: fn(&str),
    sets: Vec<Set>,
    /// Counts how often all docks had to be drawn again.
    round: u64,
    /// Those and the lists of icons: each has every dock drawn, but only
    /// pictures may push out a size that is late.
    turn: u64,
    running: Option<Running>,
    /// Files that are not tried again. The thread has them while it is there.
    failed: Failed,
    waited: bool,
    sender: Sender<News>,
    news: Receiver<News>,
    ping: Ping,
}

impl Gallery {
    /// `ping` is told when `take_news` has something to take.
    pub fn new(
        icons: Vec<Arc<str>>,
        dirs: IconDirs,
        ping: Ping,
        request: Request,
        log: fn(&str),
    ) -> Self {
        let (sender, news) = channel();
        Self {
            icons,
            dirs,
            theme: muelle_xdg::icons::FALLBACK_THEME.to_owned(),
            request,
            log,
            sets: Vec::new(),
            round: 0,
            turn: 0,
            running: None,
            failed: Failed::new(),
            waited: false,
            sender,
            news,
            ping,
        }
    }

    /// The pictures of the old theme stay until each new one is there.
    #[cfg(any(feature = "dbus", test))]
    pub fn set_theme(&mut self, theme: &str) {
        if self.theme == theme {
            return;
        }
        theme.clone_into(&mut self.theme);
        for set in &mut self.sets {
            for drawn in set.pictures.values_mut() {
                drawn.old = true;
            }
        }
        self.stop();
        self.start_next();
    }

    /// Other icons are in the dock now. The next drawing asks for the pictures
    /// of new ones, since only then the size for them is known; those of icons that are gone go as well.
    pub fn set_icons(&mut self, icons: Vec<Arc<str>>) {
        self.icons = icons;
        self.turn += 1;
        for set in &mut self.sets {
            set.pictures.retain(|icon, _| self.icons.contains(icon));
        }
    }

    /// Whether no app has an icon to look for.
    pub fn is_empty(&self) -> bool {
        self.icons.is_empty()
    }

    /// A dock is about to be drawn with pictures of these sizes. The first
    /// time this waits a moment for them.
    pub fn need(&mut self, sides: Sides) {
        if self.is_empty() {
            // The first app that opens must not hold up a dock that is there.
            self.waited = true;
            return;
        }
        if let Some(set) = self.sets.iter_mut().find(|set| set.sides == sides) {
            set.round = self.round;
            set.turn = self.turn;
            if self.running.is_none() && self.icons.iter().any(|icon| set.lacks(icon)) {
                self.start(sides);
            }
            return;
        }
        let sets = self.sets.iter().enumerate();
        let oldest = sets.min_by_key(|(_, set)| set.round);
        // One that is in use would be asked for again, and push out the next.
        if self.sets.len() >= KEPT
            && let Some((index, _)) = oldest.filter(|(_, set)| set.round + LATE < self.round)
        {
            let gone = self.sets.remove(index);
            if self
                .running
                .as_ref()
                .is_some_and(|now| now.sides == gone.sides)
            {
                self.stop();
            }
        }
        self.sets.push(Set {
            sides,
            round: self.round,
            turn: self.turn,
            pictures: HashMap::new(),
        });
        if self.running.is_none() {
            self.start(sides);
        }
        if !std::mem::replace(&mut self.waited, true) {
            let deadline = Instant::now() + FIRST_WAIT;
            while self.running.is_some()
                && let Ok(news) = self
                    .news
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                self.take(news);
            }
        }
    }

    /// `None` stands for a gray box. Until its own picture is there, an icon
    /// has the one of another size.
    pub fn picture(&self, icon: &str, sides: Sides) -> Option<&Picture> {
        let own = self.sets.iter().find(|set| set.sides == sides);
        match own {
            Some(set) if !set.lacks(icon) => set.picture(icon),
            _ => own
                .and_then(|set| set.picture(icon))
                .or_else(|| self.sets.iter().rev().find_map(|set| set.picture(icon))),
        }
    }

    /// The one that looks best with this side, of all that are there: no docks
    /// need to have that size.
    pub fn nearest(&self, icon: &str, side: usize) -> Option<&Picture> {
        let pictures = self.sets.iter().rev().filter_map(|set| set.picture(icon));
        pictures.min_by_key(|picture| {
            let from = picture.side_for(side);
            (from < side, from.abs_diff(side))
        })
    }

    /// Takes what the thread has brought. Returns whether the docks have to be
    /// drawn again.
    pub fn take_news(&mut self) -> bool {
        let mut changed = false;
        while let Ok(news) = self.news.try_recv() {
            changed |= self.take(news);
        }
        if changed {
            // One that was asked for in vain, by a dock that has changed its
            // size since.
            if let Some(sides) = self.running.as_ref().map(|now| now.sides)
                && let Some(index) = self.sets.iter().position(|set| set.sides == sides)
                && self.sets[index].round + LATE < self.round
            {
                self.sets.remove(index);
                self.stop();
            }
            self.round += 1;
            self.turn += 1;
        }
        changed
    }

    fn take(&mut self, news: News) -> bool {
        let Some(running) = &self.running else {
            return false;
        };
        let wanted = !running.is_stopped();
        let set = self.sets.iter_mut().find(|set| set.sides == running.sides);
        match news {
            News::Picture(icon, picture) => {
                // Its app may have been closed meanwhile.
                if let Some(set) = set.filter(|_| wanted && self.icons.contains(&icon)) {
                    // A copy that belongs to this thread. What the other one
                    // held is then free, and most of it goes back.
                    #[expect(clippy::redundant_clone, reason = "the copy is what counts")]
                    let picture = picture.clone();
                    set.pictures.insert(
                        icon,
                        Drawn {
                            picture,
                            old: false,
                        },
                    );
                    return true;
                }
                false
            }
            News::End(failed) => {
                self.failed = failed;
                if let Some(set) = set.filter(|_| wanted) {
                    let there = self.icons.iter();
                    let there = there.filter(|icon| set.picture(icon).is_some()).count();
                    (self.log)(&format!(
                        "icons shown: {there} of {}, {} and {} pixels",
                        self.icons.len(),
                        set.sides.0,
                        set.sides.1
                    ));
                }
                if let Some(running) = self.running.take() {
                    let _ = running.thread.join();
                }
                // Otherwise every dock is drawn now, and asks for what it lacks.
                if !wanted {
                    self.start_next();
                }
                wanted
            }
        }
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// Whether nothing is on its way.
    pub fn is_idle(&self) -> bool {
        self.running.is_none()
    }

    /// Lets go of the sizes no dock was drawn with in this turn. Called a while
    /// after it began, because a drawing may have to wait; when another one has
    /// begun since, it is too early again. Returns whether it was not. If none
    /// was drawn at all, they are still to come, and all sizes stay.
    pub fn forget_unused(&mut self, turn: u64) -> bool {
        let rests = self.is_idle() && self.turn == turn;
        if rests && self.sets.iter().any(|set| set.turn == turn) {
            self.sets.retain(|set| set.turn == turn);
        }
        rests
    }

    fn stop(&self) {
        if let Some(running) = &self.running {
            running.stop.store(true, Ordering::Relaxed);
        }
    }

    /// One at a time; the end of one starts the next.
    fn start_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        // Asked for by a dock that has changed its size since.
        let (round, icons) = (self.round, &self.icons);
        let lacks = |set: &Set| icons.iter().any(|icon| set.lacks(icon));
        self.sets
            .retain(|set| set.round + LATE >= round || !lacks(set));
        if let Some(set) = self.sets.iter().rev().find(|set| lacks(set)) {
            self.start(set.sides);
        }
    }

    /// Has what this size lacks drawn. Nothing else may be on its way.
    fn start(&mut self, sides: Sides) {
        let icons = &self.icons;
        let Some(set) = self.sets.iter().find(|set| set.sides == sides) else {
            return;
        };
        let missing = icons.iter().filter(|icon| set.lacks(icon));
        let stop = Arc::new(AtomicBool::new(false));
        let work = Work {
            icons: missing.map(Arc::clone).collect(),
            dirs: self.dirs.clone(),
            theme: self.theme.clone(),
            sides: set.sides,
            stop: Arc::clone(&stop),
            request: self.request,
            log: self.log,
            sender: self.sender.clone(),
            ping: self.ping.clone(),
        };
        let thread = thread::Builder::new().name("muelle-icons".into());
        let (lend, lent) = channel();
        match thread.spawn(move || work.run(lent.recv().unwrap_or_default())) {
            Ok(thread) => {
                // Only now: without a thread they would be lost.
                let _ = lend.send(std::mem::take(&mut self.failed));
                self.running = Some(Running {
                    sides: set.sides,
                    stop,
                    thread,
                });
            }
            Err(error) => (self.log)(&format!("no thread for the icons: {error}")),
        }
    }

    /// Ends the thread, and with it the process that draws.
    pub fn finish(&mut self) {
        self.stop();
        if let Some(running) = self.running.take() {
            helper::end(running.thread, "icons", self.log);
        }
    }
}

struct Work {
    icons: Vec<Arc<str>>,
    dirs: IconDirs,
    theme: String,
    sides: Sides,
    stop: Arc<AtomicBool>,
    request: Request,
    log: fn(&str),
    sender: Sender<News>,
    ping: Ping,
}

impl Work {
    /// An error of the sender means that the dock is about to end.
    fn run(mut self, mut failed: Failed) {
        let lookup = IconLookup::new(&self.dirs, &self.theme);
        let mut told = Instant::now();
        for icon in std::mem::take(&mut self.icons) {
            let picture = self.picture(&lookup, &icon, &mut failed);
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let _ = self.sender.send(News::Picture(icon, picture));
            if told.elapsed() >= PACE {
                self.ping.ping();
                told = Instant::now();
            }
        }
        // The thread of the docks waits for the end of this one, and the names
        // of a large theme take a while to go.
        drop(lookup);
        let _ = self.sender.send(News::End(failed));
        self.ping.ping();
    }

    fn picture(&self, lookup: &IconLookup, icon: &str, failed: &mut Failed) -> Option<Picture> {
        let (rest, largest) = self.sides;
        // Whole pixels: the scale is already in them.
        let Some(path) = lookup.find(icon, u32::try_from(largest).ok()?, 1) else {
            (self.log)(&format!("no icon {icon}"));
            return None;
        };
        // Before it is read, so that a change meanwhile makes it a new one.
        let version = Version::of(&path).ok()?;
        if failed.get(&path) == Some(&version) {
            return None;
        }
        match (self.request)(&path, self.sides, &self.stop) {
            Ok([small, large]) => {
                failed.remove(&path);
                Some(Picture::from_pixels((rest, small), (largest, large)))
            }
            Err(Failure::Helper(helper::Failure::Stopped)) => None,
            Err(error) => {
                (self.log)(&format!("no icon from {}: {error}", path.display()));
                if !matches!(error, Failure::Helper(helper::Failure::Process(_))) {
                    failed.insert(path, version);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
