//! What takes too long for the thread of the docks: reading the installed
//! apps and processes, and saving the settings. A thread does it, which is
//! only there while it has work.

use std::{
    env,
    ffi::OsString,
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
};

use calloop::ping::Ping;
use muelle_config::{Config, ConfigError, update_intact};
use muelle_xdg::{BaseDirs, Locale};

use crate::{
    apps::{self, Catalog, Lists},
    first, helper,
    proc::{self, Process},
    watch::{self, Event, Watches},
};

/// More windows than that are not open at once.
const MOST_ASKS: usize = 512;

/// What may become of the settings file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// It could not be read at the start: it is left to be repaired, and
    /// what the dock has instead must not replace it later either.
    Never,
    /// There is none. The first scan makes one, and until then there is
    /// nothing worth saving.
    First,
    Always,
}

pub enum News {
    /// The installed apps, and what the first start pins.
    Catalog(Box<Catalog>, Option<Lists>),
    /// They cannot be read.
    NoCatalog,
    /// Of the window with this number, and its process; `None` if that cannot
    /// be read.
    Process(u64, u32, Option<Process>),
}

enum Message {
    News(News),
    Watches(Watches),
    /// The file has these now.
    Saved(Lists),
    /// The thread ends.
    End,
}

/// The part that the thread needs as well.
#[derive(Clone)]
struct Context {
    dirs: BaseDirs,
    /// The value of the `PATH` variable.
    path: OsString,
    current_desktop: String,
    settings: PathBuf,
    /// For a settings file that is gone.
    config: Arc<Config>,
    log: fn(&str),
}

struct Running {
    /// It is to tell of new watches, and has not yet.
    scans: bool,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct Worker {
    context: Context,
    keep: Keep,
    /// Without it, apps that come and go are not noticed.
    inotify: Option<Arc<OwnedFd>>,
    watches: Arc<Watches>,
    /// What these say nothing about, but those to come may.
    doubtful: Vec<Event>,
    scan: bool,
    asks: Vec<(u64, u32)>,
    /// As the dock has them, and as the file has them.
    lists: Lists,
    saved: Lists,
    /// `lists` have not been tried yet.
    save: bool,
    running: Option<Running>,
    sender: Sender<Message>,
    messages: Receiver<Message>,
    ping: Ping,
}

impl Worker {
    /// `ping` is told when `take_news` has something to take. `lists` are
    /// those of the dock before it has changed anything.
    pub fn new(
        dirs: BaseDirs,
        settings: PathBuf,
        config: Config,
        keep: Keep,
        lists: Lists,
        ping: Ping,
        log: fn(&str),
    ) -> Self {
        let inotify = watch::open().map(Arc::new);
        if let Err(error) = &inotify {
            log(&format!("new apps will not be noticed: {error}"));
        }
        let (sender, messages) = channel();
        Self {
            context: Context {
                dirs,
                path: env::var_os("PATH").unwrap_or_default(),
                current_desktop: env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                settings,
                config: Arc::new(config),
                log,
            },
            keep,
            inotify: inotify.ok(),
            watches: Arc::default(),
            doubtful: Vec::new(),
            scan: false,
            asks: Vec::new(),
            saved: lists.clone(),
            lists,
            save: false,
            running: None,
            sender,
            messages,
            ping,
        }
    }

    /// Readable when `noticed` has something to look at.
    pub fn inotify(&self) -> Option<Arc<OwnedFd>> {
        self.inotify.clone()
    }

    /// Whether apps may have come or gone.
    pub fn noticed(&mut self) -> bool {
        // What the thread watches by now is not known here yet.
        let reads = self.running.as_ref().is_some_and(|running| running.scans);
        let doubtful = reads.then_some(&mut self.doubtful);
        self.inotify
            .as_ref()
            .is_some_and(|fd| self.watches.noticed(fd, doubtful))
    }

    /// Reads the installed apps, once more if it is just doing so.
    pub fn scan(&mut self) {
        self.scan = true;
        self.start_next();
    }

    /// Looks at the processes of these windows.
    pub fn ask(&mut self, asks: Vec<(u64, u32)>) {
        for ask in asks {
            if !self.asks.contains(&ask) {
                self.asks.push(ask);
            }
        }
        // The windows of the oldest have closed by now.
        let excess = self.asks.len().saturating_sub(MOST_ASKS);
        self.asks.drain(..excess);
        self.start_next();
    }

    /// Saves these if the file does not have them.
    pub fn save(&mut self, lists: Lists) {
        if self.keep == Keep::Always && self.lists != lists {
            self.lists = lists;
            self.save = true;
            self.start_next();
        }
    }

    /// The file has these, as the dock understands them.
    pub fn saved(&mut self, lists: Lists) {
        self.lists = lists.clone();
        self.saved = lists;
        self.keep = Keep::Always;
    }

    pub fn take_news(&mut self) -> Vec<News> {
        let mut all = Vec::new();
        while let Ok(message) = self.messages.try_recv() {
            match message {
                Message::News(news) => {
                    if let (News::Catalog(_, first), Keep::First) = (&news, self.keep) {
                        // At once: the next scan must not be a first one.
                        match first {
                            Some(lists) => self.saved(lists.clone()),
                            // Saving nothing would look like the user's choice.
                            None => self.keep = Keep::Never,
                        }
                    }
                    all.push(news);
                }
                Message::Watches(watches) => {
                    // Once more, at the end of this one.
                    self.scan |= watches.concern(&std::mem::take(&mut self.doubtful));
                    self.watches = Arc::new(watches);
                    if let Some(running) = &mut self.running {
                        running.scans = false;
                    }
                }
                Message::Saved(lists) => self.saved = lists,
                Message::End => {
                    if let Some(running) = self.running.take() {
                        let _ = running.thread.join();
                    }
                    // It did not work. Once more with other work, now or later,
                    // or a disk that is full would keep the thread busy.
                    let again = self.keep == Keep::Always && self.lists != self.saved;
                    self.save |= again && (self.scan || !self.asks.is_empty());
                    self.start_next();
                    self.save |= again && self.running.is_none();
                }
            }
        }
        all
    }

    /// One at a time; the end of one starts the next.
    fn start_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        // What has been taken back meanwhile needs no writing.
        let save = std::mem::take(&mut self.save) && self.lists != self.saved;
        if !(self.scan || save || !self.asks.is_empty()) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let scan = std::mem::take(&mut self.scan);
        let work = Work {
            context: self.context.clone(),
            asks: std::mem::take(&mut self.asks),
            save: save.then(|| self.lists.clone()),
            scan: scan.then(|| Scan {
                inotify: self.inotify.clone(),
                watches: Arc::clone(&self.watches),
                first: self.keep == Keep::First,
            }),
            stop: Arc::clone(&stop),
            sender: self.sender.clone(),
            ping: self.ping.clone(),
        };
        let thread = thread::Builder::new().name("muelle-worker".into());
        match thread.spawn(move || work.run()) {
            Ok(thread) => {
                self.running = Some(Running {
                    scans: scan && self.inotify.is_some(),
                    stop,
                    thread,
                });
            }
            Err(error) => {
                (self.context.log)(&format!("no thread for apps and settings: {error}"));
                // With the next work.
                self.save = save;
                if scan {
                    let _ = self.sender.send(Message::News(News::NoCatalog));
                    self.ping.ping();
                }
            }
        }
    }

    /// Ends the thread, and saves what is not saved yet. The docks are gone
    /// by now, so this may take its time.
    pub fn finish(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop.store(true, Ordering::Relaxed);
            // One that is left behind is kept apart by the lock of the settings.
            helper::end(running.thread, "apps", self.context.log);
        }
        for message in self.messages.try_iter() {
            if let Message::Saved(lists) = message {
                self.saved = lists;
            }
        }
        if self.keep == Keep::Always && self.lists != self.saved {
            self.context.save(&self.lists, &AtomicBool::new(false));
        }
    }
}

struct Scan {
    inotify: Option<Arc<OwnedFd>>,
    /// Those from before.
    watches: Arc<Watches>,
    first: bool,
}

struct Work {
    context: Context,
    asks: Vec<(u64, u32)>,
    save: Option<Lists>,
    scan: Option<Scan>,
    /// Nothing new is begun, not even a save.
    stop: Arc<AtomicBool>,
    sender: Sender<Message>,
    ping: Ping,
}

impl Work {
    /// An error of the sender means that the dock is about to end.
    fn run(mut self) {
        let mut answered = false;
        for (window, pid) in std::mem::take(&mut self.asks) {
            if self.is_stopped() {
                break;
            }
            answered = true;
            self.send(Message::News(News::Process(window, pid, proc::read(pid))));
        }
        // The end of the dock saves by itself, and may have newer ones.
        if let Some(lists) = self.save.take()
            && !self.is_stopped()
            && self.context.save(&lists, &self.stop)
        {
            self.send(Message::Saved(lists));
        }
        if let Some(scan) = self.scan.take()
            && !self.is_stopped()
        {
            // Windows that wait for it need not wait for all the apps.
            if answered {
                self.ping.ping();
            }
            self.scan(&scan);
        }
        self.send(Message::End);
        self.ping.ping();
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn send(&self, message: Message) {
        let _ = self.sender.send(message);
    }

    fn scan(&self, scan: &Scan) {
        let Context {
            dirs,
            path,
            current_desktop,
            log,
            ..
        } = &self.context;
        if let Some(fd) = &scan.inotify {
            self.send(Message::Watches(watch::renew(fd, dirs, &scan.watches)));
        }
        let entries = apps::without_own(muelle_xdg::installed(dirs, &Locale::from_env()));
        if self.is_stopped() {
            return;
        }
        let first = if scan.first {
            let pins = first::pins(dirs, &entries, path, current_desktop);
            if self.is_stopped() {
                return;
            }
            self.context.start(pins)
        } else {
            None
        };
        if self.is_stopped() {
            return;
        }
        let catalog = Catalog::all(&entries, path);
        log(&format!("installed apps: {}", catalog.len()));
        self.send(Message::News(News::Catalog(Box::new(catalog), first)));
    }
}

impl Context {
    /// Writes the first settings, unless someone else has since. Returns what
    /// the dock is to have; `None` if nothing may be saved.
    fn start(&self, pins: Vec<String>) -> Option<Lists> {
        let mut lists = Lists {
            pinned: pins,
            ..Lists::default()
        };
        let mut found = None;
        let written = self.update(|saved| {
            found = saved.as_ref().map(Lists::of);
            if found.is_some() || lists.pinned.is_empty() {
                return None;
            }
            let mut config = Config::clone(&self.config);
            lists.put_into(&mut config);
            Some(config)
        });
        // What the file has, if there is one, is not known.
        if written.is_err() {
            return None;
        }
        if let Some(found) = found {
            lists = found;
        } else if lists.pinned.is_empty() {
            return None;
        } else {
            (self.log)(&format!("first start: pinned {}", lists.pinned.join(", ")));
        }
        Some(lists)
    }

    /// Returns whether the file has these now. Not once it is told to stop: the
    /// file may already have newer ones, from the end of the dock.
    fn save(&self, lists: &Lists, stop: &AtomicBool) -> bool {
        let mut stopped = false;
        let written = self.update(|saved| {
            // Nobody else writes meanwhile.
            stopped = stop.load(Ordering::Relaxed);
            if stopped {
                return None;
            }
            let mut config = saved.unwrap_or_else(|| Config::clone(&self.config));
            lists.put_into(&mut config);
            Some(config)
        });
        written.is_ok() && !stopped
    }

    /// Tries once more if the disk is in trouble. Someone else who is writing
    /// has been waited for already.
    fn update(
        &self,
        mut edit: impl FnMut(Option<Config>) -> Option<Config>,
    ) -> Result<(), ConfigError> {
        let path: &Path = &self.settings;
        let mut result = update_intact(path, &mut edit);
        if let Err(ConfigError::Io { source, .. }) = &result
            && source.kind() != io::ErrorKind::WouldBlock
        {
            result = update_intact(path, &mut edit);
        }
        if let Err(error) = &result {
            (self.log)(&format!("the settings are not saved: {error}"));
        }
        result
    }
}

/// The settings at the start, and whether the dock may change them.
pub fn settings(path: &Path, log: fn(&str)) -> (Config, Keep) {
    match muelle_config::load(path) {
        Ok(Some(config)) => (config, Keep::Always),
        Ok(None) => (Config::default(), Keep::First),
        Err(error) => {
            log(&format!("default settings used: {error}"));
            (Config::default(), Keep::Never)
        }
    }
}

#[cfg(test)]
mod tests;
