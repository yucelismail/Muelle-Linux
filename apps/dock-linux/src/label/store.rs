//! The pictures of all names, for each scale in use. A thread of its own has
//! them drawn (`process`), one scale after the other.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
};

use calloop::ping::Ping;

use super::{Text, process::Failure};

/// One for each scale in use; more only after screens have changed.
const KEPT: usize = 4;

type Texts = Vec<Option<Text>>;
/// `process::request`, or what a test has instead.
pub type Request = fn(&[String], u32, &AtomicBool) -> Result<Texts, Failure>;

struct Set {
    /// In 120ths.
    scale: u32,
    /// `None` until they are there.
    texts: Option<Texts>,
}

struct Running {
    scale: u32,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct Store {
    names: Arc<[String]>,
    request: Request,
    log: fn(&str),
    /// The last one was needed last.
    sets: Vec<Set>,
    running: Option<Running>,
    /// It failed, and would again.
    failed: bool,
    sender: Sender<Result<Texts, Failure>>,
    news: Receiver<Result<Texts, Failure>>,
    ping: Ping,
}

impl Store {
    /// `ping` is told when `take_news` has something to take.
    pub fn new(names: Vec<String>, ping: Ping, request: Request, log: fn(&str)) -> Self {
        let (sender, news) = channel();
        Self {
            names: names.into(),
            request,
            log,
            sets: Vec::new(),
            running: None,
            failed: false,
            sender,
            news,
            ping,
        }
    }

    /// A dock is drawn at this scale. `start_next` has the names drawn.
    pub fn need(&mut self, scale: u32) {
        let known = self.sets.iter().position(|set| set.scale == scale);
        let set = match known {
            Some(index) => self.sets.remove(index),
            None => Set { scale, texts: None },
        };
        if self.sets.len() >= KEPT {
            self.sets.remove(0);
        }
        self.sets.push(set);
    }

    pub fn text(&self, name: usize, scale: u32) -> Option<&Text> {
        let set = self.sets.iter().find(|set| set.scale == scale)?;
        set.texts.as_ref()?.get(name)?.as_ref()
    }

    /// One at a time; whoever calls `take_news` then calls this again.
    pub fn start_next(&mut self) {
        if self.failed || self.running.is_some() || self.names.is_empty() {
            return;
        }
        let Some(set) = self.sets.iter().find(|set| set.texts.is_none()) else {
            return;
        };
        let (scale, request) = (set.scale, self.request);
        let stop = Arc::new(AtomicBool::new(false));
        let (names, stopped) = (Arc::clone(&self.names), Arc::clone(&stop));
        let (sender, ping) = (self.sender.clone(), self.ping.clone());
        let work = move || {
            // An error means that the dock is about to end.
            let _ = sender.send(request(&names, scale, &stopped));
            ping.ping();
        };
        match thread::Builder::new()
            .name("muelle-labels".into())
            .spawn(work)
        {
            Ok(thread) => {
                self.running = Some(Running {
                    scale,
                    stop,
                    thread,
                });
            }
            Err(error) => {
                self.failed = true;
                (self.log)(&format!("no thread for the labels: {error}"));
            }
        }
    }

    /// Takes what the thread has brought. Returns whether there are new
    /// pictures.
    pub fn take_news(&mut self) -> bool {
        let Ok(result) = self.news.try_recv() else {
            return false;
        };
        let Some(running) = self.running.take() else {
            return false;
        };
        let _ = running.thread.join();
        let texts = match result {
            Ok(texts) => texts,
            Err(error) => {
                self.failed = true;
                (self.log)(&format!("no labels: {error}"));
                return false;
            }
        };
        let there = texts.iter().flatten().count();
        (self.log)(&format!(
            "labels ready: {there} of {}, at {}",
            self.names.len(),
            f64::from(running.scale) / 120.0
        ));
        let mut sets = self.sets.iter_mut();
        let Some(set) = sets.find(|set| set.scale == running.scale) else {
            return false;
        };
        // A copy that belongs to this thread, as with the icons: what the
        // other one held is then free.
        set.texts = Some(texts.clone());
        true
    }

    /// Ends the thread, and with it the process that draws.
    pub fn finish(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop.store(true, Ordering::Relaxed);
            let _ = running.thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use calloop::ping::make_ping;

    use super::*;

    /// As wide as the scale says; the name `-` has no picture.
    fn request(names: &[String], scale: u32, stop: &AtomicBool) -> Result<Texts, Failure> {
        if scale == 13 {
            return Err(Failure::NoFont);
        }
        if scale == 77 {
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            return Err(crate::helper::Failure::Stopped.into());
        }
        let text = Text {
            width: scale as usize,
            height: 1,
            mask: vec![255; scale as usize],
            color: None,
        };
        let texts = names.iter().map(|name| (name != "-").then(|| text.clone()));
        Ok(texts.collect())
    }

    fn store(names: &[&str]) -> std::io::Result<Store> {
        let names = names.iter().map(|&name| name.to_owned()).collect();
        Ok(Store::new(names, make_ping()?.0, request, |_| {}))
    }

    fn news(store: &mut Store) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while store.running.is_some() && Instant::now() < end {
            if store.take_news() {
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        false
    }

    fn widths(store: &Store, scale: u32) -> Vec<Option<usize>> {
        let names = 0..store.names.len();
        names
            .map(|name| store.text(name, scale).map(|text| text.width))
            .collect()
    }

    #[test]
    fn every_scale_is_drawn_once() -> std::io::Result<()> {
        let mut store = store(&["a", "-"])?;
        store.start_next();
        assert!(store.running.is_none());
        store.need(120);
        store.need(150);
        store.start_next();
        assert_eq!(widths(&store, 120), [None, None]);
        assert!(news(&mut store));
        store.start_next();
        assert!(news(&mut store));
        assert_eq!(widths(&store, 120), [Some(120), None]);
        assert_eq!(widths(&store, 150), [Some(150), None]);
        store.need(120);
        store.start_next();
        assert!(store.running.is_none());
        assert_eq!(store.text(2, 120), None);
        Ok(())
    }

    #[test]
    fn the_scales_used_last_are_kept() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        for scale in [120, 150, 180, 120, 210, 240] {
            store.need(scale);
            store.start_next();
            news(&mut store);
        }
        assert_eq!(widths(&store, 150), [None]);
        for scale in [120, 180, 210, 240] {
            assert_eq!(widths(&store, scale), [Some(scale as usize)]);
        }
        // One that is no longer wanted when it comes.
        store.need(270);
        store.start_next();
        for scale in [1, 2, 3, 4] {
            store.need(scale);
        }
        assert!(!news(&mut store));
        assert_eq!(widths(&store, 270), [None]);
        Ok(())
    }

    #[test]
    fn after_a_failure_nothing_is_tried_again() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(13);
        store.start_next();
        assert!(!news(&mut store));
        store.need(120);
        store.start_next();
        assert!(store.running.is_none());
        Ok(())
    }

    #[test]
    fn the_end_does_not_wait_for_it() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(77);
        store.start_next();
        assert!(store.running.is_some());
        store.finish();
        assert!(store.running.is_none());
        Ok(())
    }

    #[test]
    fn without_names_there_is_no_thread() -> std::io::Result<()> {
        let mut store = store(&[])?;
        store.need(120);
        store.start_next();
        assert!(store.running.is_none());
        Ok(())
    }
}
