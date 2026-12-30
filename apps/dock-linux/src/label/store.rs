//! The pictures of all names, for each scale in use. A thread of its own has
//! them drawn (`process`), one scale after the other.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
};

use calloop::ping::Ping;

use super::{
    Text,
    process::{Failure, TRIES},
};
use crate::helper;

/// One for each scale in use; more only after screens have changed.
const KEPT: usize = 4;

type Texts = Vec<Option<Text>>;
/// `process::request`: the pictures of at least the first of the names. Or what a test has instead.
pub type Request = fn(&[Arc<str>], u32, &AtomicBool) -> Result<Texts, Failure>;

struct Set {
    /// In 120ths.
    scale: u32,
    /// `Store::turn` when a dock was last drawn at it.
    turn: u64,
    /// `None` for a name that cannot be drawn.
    texts: HashMap<Arc<str>, Option<Text>>,
}

struct Running {
    scale: u32,
    names: Arc<[Arc<str>]>,
    /// They are those of a menu.
    titles: bool,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct Store {
    /// Of what is in the dock, each once.
    names: Vec<Arc<str>>,
    /// And of the rows of menus.
    rows: Vec<Arc<str>>,
    /// And of what only the open menu has, at its scale.
    titles: (u32, Vec<Arc<str>>),
    request: Request,
    log: fn(&str),
    /// The last one was needed last.
    sets: Vec<Set>,
    /// Counts how often all docks had to be drawn again.
    turn: u64,
    running: Option<Running>,
    /// The last call failed, and nobody knows for which name: only a few are
    /// asked for at once, until all have an answer.
    careful: bool,
    /// It failed for a reason that all names share, and would again.
    failed: bool,
    sender: Sender<Result<Texts, Failure>>,
    news: Receiver<Result<Texts, Failure>>,
    ping: Ping,
}

impl Store {
    /// `ping` is told when `take_news` has something to take.
    pub fn new(names: Vec<Arc<str>>, ping: Ping, request: Request, log: fn(&str)) -> Self {
        let (sender, news) = channel();
        Self {
            names,
            rows: Vec::new(),
            titles: (0, Vec::new()),
            request,
            log,
            sets: Vec::new(),
            turn: 0,
            running: None,
            careful: false,
            failed: false,
            sender,
            news,
            ping,
        }
    }

    /// Other names are in the dock now. `start_next` has the new ones drawn;
    /// the pictures of those that are gone go.
    pub fn set_names(&mut self, names: Vec<Arc<str>>) {
        self.names = names;
        self.tidy();
    }

    /// What the menu that is open now has besides the names and the rows; the
    /// pictures for the one before go. `start_next` has them drawn, before
    /// anything else and apart from it: they come from any program, and one
    /// that cannot be drawn must not cost the dock a label.
    pub fn set_titles(&mut self, scale: u32, titles: Vec<Arc<str>>) {
        if titles.is_empty() && self.titles.1.is_empty() {
            return;
        }
        self.titles = (scale, titles);
        self.tidy();
    }

    fn wants(&self, name: &Arc<str>, scale: u32) -> bool {
        let titled = self.titles.0 == scale && self.titles.1.contains(name);
        titled || self.names.contains(name) || self.rows.contains(name)
    }

    fn tidy(&mut self) {
        let mut sets = std::mem::take(&mut self.sets);
        for set in &mut sets {
            set.texts.retain(|name, _| self.wants(name, set.scale));
        }
        self.sets = sets;
    }

    /// What the menus need besides the names, from now on. Drawn with them, so
    /// that it is there before the first menu.
    pub fn set_rows(&mut self, rows: Vec<Arc<str>>) {
        self.rows = rows;
    }

    /// A dock is drawn at this scale. `start_next` has the names drawn.
    pub fn need(&mut self, scale: u32) {
        let known = self.sets.iter().position(|set| set.scale == scale);
        let mut set = match known {
            Some(index) => self.sets.remove(index),
            None => Set {
                scale,
                turn: 0,
                texts: HashMap::new(),
            },
        };
        set.turn = self.turn;
        if self.sets.len() >= KEPT {
            self.sets.remove(0);
        }
        self.sets.push(set);
    }

    /// Every dock is about to be drawn again.
    pub fn next_turn(&mut self) {
        self.turn += 1;
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// Lets go of the scales no dock was drawn at in this turn, unless another
    /// one has begun: the names of new apps would be drawn for them, too. As
    /// with the icons all stay if no dock was drawn.
    pub fn forget_unused(&mut self, turn: u64) {
        if self.turn == turn && self.sets.iter().any(|set| set.turn == turn) {
            self.sets.retain(|set| set.turn == turn);
        }
    }

    pub fn text(&self, name: &str, scale: u32) -> Option<&Text> {
        let set = self.sets.iter().find(|set| set.scale == scale)?;
        set.texts.get(name)?.as_ref()
    }

    /// Whether there is an answer for this name: its picture, or that there is
    /// none.
    pub fn knows(&self, name: &str, scale: u32) -> bool {
        let mut sets = self.sets.iter().filter(|set| set.scale == scale);
        name.is_empty() || sets.any(|set| set.texts.contains_key(name))
    }

    /// One at a time, first for the scale that was needed last; whoever calls `take_news` then calls this again.
    pub fn start_next(&mut self) {
        if self.failed || self.running.is_some() {
            return;
        }
        let lacking = |set: &Set, names: &[&Arc<str>]| -> Arc<[Arc<str>]> {
            let names = names.iter().copied();
            let lacking = names.filter(|&name| !set.texts.contains_key(name));
            lacking.map(Arc::clone).collect()
        };
        // One that is also a name is drawn with the names.
        let known = |title: &Arc<str>| self.names.contains(title) || self.rows.contains(title);
        let titles = self.titles.1.iter().filter(|title| !known(title));
        let mut titles: Vec<_> = titles.collect();
        titles.sort_unstable();
        titles.dedup();
        let more = self.rows.iter().filter(|row| !self.names.contains(row));
        let names: Vec<_> = self.names.iter().chain(more).collect();
        let sets = || self.sets.iter().rev();
        let menu = sets().filter(|set| set.scale == self.titles.0);
        let mut all = menu
            .map(|set| (set.scale, true, lacking(set, &titles)))
            .chain(sets().map(|set| (set.scale, false, lacking(set, &names))));
        let Some((scale, titles, mut names)) = all.find(|(_, _, names)| !names.is_empty()) else {
            self.careful = false;
            return;
        };
        if self.careful && names.len() > TRIES {
            names = names[..TRIES].into();
        }
        let request = self.request;
        let stop = Arc::new(AtomicBool::new(false));
        let (asked, stopped) = (Arc::clone(&names), Arc::clone(&stop));
        let (sender, ping) = (self.sender.clone(), self.ping.clone());
        let work = move || {
            // An error means that the dock is about to end.
            let _ = sender.send(request(&asked, scale, &stopped));
            ping.ping();
        };
        match thread::Builder::new()
            .name("muelle-labels".into())
            .spawn(work)
        {
            Ok(thread) => {
                self.running = Some(Running {
                    scale,
                    names,
                    titles,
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
        // Those after the last answer are asked for again. After a failure that
        // is no name's all are, but once: others would wait behind them for ever.
        let (texts, answered) = match result {
            Ok(texts) => {
                let answered = texts.len();
                (texts, answered)
            }
            Err(error) => {
                self.failed = matches!(error, Failure::NoFontconfig | Failure::NoFont);
                (self.log)(&format!("no labels: {error}"));
                let answered = match error {
                    Failure::Names(count, _) => count,
                    _ if std::mem::replace(&mut self.careful, true) => TRIES,
                    _ => 0,
                };
                (Vec::new(), answered)
            }
        };
        let scale = running.scale;
        let Some(at) = self.sets.iter().position(|set| set.scale == scale) else {
            return false;
        };
        for (index, name) in running.names.iter().enumerate().take(answered) {
            if self.wants(name, scale) {
                // A copy that belongs to this thread, as with the icons: what
                // the other one held is then free.
                let text = texts.get(index).cloned().flatten();
                self.sets[at].texts.insert(Arc::clone(name), text);
            }
        }
        if texts.is_empty() {
            return false;
        }
        let (what, names) = if running.titles {
            ("titles", &self.titles.1)
        } else {
            ("labels", &self.names)
        };
        let there = names.iter().filter(|name| self.text(name, scale).is_some());
        (self.log)(&format!(
            "{what} ready: {} of {}, at {}",
            there.count(),
            names.len(),
            f64::from(scale) / 120.0
        ));
        true
    }

    /// Ends the thread, and with it the process that draws.
    pub fn finish(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop.store(true, Ordering::Relaxed);
            helper::end(running.thread, "labels", self.log);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use calloop::ping::make_ping;

    use super::*;

    /// As wide as the scale says; the name `-` has no picture, `!` ends the
    /// process, and `?` takes too long. No more than three at once.
    fn request(names: &[Arc<str>], scale: u32, stop: &AtomicBool) -> Result<Texts, Failure> {
        if scale == 13 {
            return Err(Failure::NoFont);
        }
        if scale == 77 {
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            return Err(crate::helper::Failure::Stopped.into());
        }
        if names.iter().any(|name| &**name == "!") {
            let tried = names.len().min(TRIES);
            return Err(Failure::Names(tried, Box::new(Failure::NoFont)));
        }
        if names.iter().any(|name| &**name == "?") {
            return Err(crate::helper::Failure::Late.into());
        }
        let text = Text {
            width: scale as usize,
            height: 1,
            mask: vec![255; scale as usize],
            color: None,
        };
        let texts = names
            .iter()
            .map(|name| (&**name != "-").then(|| text.clone()));
        Ok(texts.take(3).collect())
    }

    fn store(names: &[&str]) -> std::io::Result<Store> {
        Ok(Store::new(named(names), make_ping()?.0, request, |_| {}))
    }

    fn named(names: &[&str]) -> Vec<Arc<str>> {
        names.iter().map(|&name| name.into()).collect()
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
        let names = store.names.iter();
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
        assert_eq!(store.text("b", 120), None);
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
    fn only_new_names_are_drawn_and_old_ones_go() -> std::io::Result<()> {
        let mut store = store(&["a", "b"])?;
        store.need(120);
        store.start_next();
        assert!(news(&mut store));
        store.set_names(named(&["c", "a"]));
        assert_eq!(widths(&store, 120), [None, Some(120)]);
        assert_eq!(store.text("b", 120), None);
        store.start_next();
        let asked = store.running.as_ref().map(|now| now.names.len());
        assert_eq!(asked, Some(1));
        // Gone before its picture is there.
        store.set_names(named(&["a"]));
        news(&mut store);
        store.start_next();
        assert!(store.running.is_none());
        assert_eq!(store.sets[0].texts.len(), 1);
        Ok(())
    }

    #[test]
    fn titles_come_first_and_go_with_their_menu() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(240);
        store.need(120);
        store.set_titles(240, named(&["t", "t", "u"]));
        store.start_next();
        let asked = store.running.as_ref();
        assert_eq!(
            asked.map(|now| (now.scale, now.names.len())),
            Some((240, 2))
        );
        assert!(news(&mut store));
        assert!(store.text("t", 240).is_some() && store.text("t", 120).is_none());
        store.set_titles(240, named(&["u", "a"]));
        assert_eq!(store.text("t", 240), None);
        store.need(240);
        store.start_next();
        assert!(news(&mut store));
        // A name that both have stays.
        store.set_titles(0, Vec::new());
        assert_eq!(store.text("u", 240), None);
        assert_eq!(widths(&store, 240), [Some(240)]);
        Ok(())
    }

    #[test]
    fn a_title_that_fails_costs_no_name() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(120);
        store.set_titles(120, named(&["!", "a"]));
        store.start_next();
        assert!(!news(&mut store));
        store.start_next();
        assert!(news(&mut store));
        assert_eq!(widths(&store, 120), [Some(120)]);
        // Its menu is gone before the picture comes.
        store.set_titles(120, named(&["t"]));
        store.start_next();
        store.set_titles(0, Vec::new());
        news(&mut store);
        assert_eq!(store.sets[0].texts.len(), 1);
        Ok(())
    }

    #[test]
    fn names_without_an_answer_are_asked_for_again() -> std::io::Result<()> {
        let mut store = store(&["a", "b", "-", "c", "d"])?;
        store.need(120);
        for there in [2, 4] {
            store.start_next();
            assert!(news(&mut store));
            let widths = widths(&store, 120);
            assert_eq!(widths.iter().flatten().count(), there);
        }
        store.start_next();
        assert!(store.running.is_none());
        Ok(())
    }

    #[test]
    fn a_name_that_fails_does_not_stop_the_next_ones() -> std::io::Result<()> {
        let mut store = store(&["!"])?;
        store.need(120);
        store.start_next();
        assert!(!news(&mut store));
        store.start_next();
        assert!(store.running.is_none(), "it is tried again");
        store.set_names(named(&["!", "a"]));
        store.start_next();
        assert!(news(&mut store));
        assert_eq!(widths(&store, 120), [None, Some(120)]);
        Ok(())
    }

    #[test]
    fn a_failure_costs_only_the_first_names() -> std::io::Result<()> {
        let mut names = vec!["!"; 1];
        let others: Vec<String> = (0..TRIES).map(|name| name.to_string()).collect();
        names.extend(others.iter().map(String::as_str));
        let mut store = store(&names)?;
        store.need(120);
        store.start_next();
        assert!(!news(&mut store));
        store.start_next();
        assert!(news(&mut store));
        assert_eq!(widths(&store, 120).last(), Some(&Some(120)));
        Ok(())
    }

    #[test]
    fn what_takes_too_long_costs_only_the_names_it_is_among() -> std::io::Result<()> {
        // It is the tenth.
        let others: Vec<String> = (0..20).map(|name| name.to_string()).collect();
        let mut names: Vec<&str> = others.iter().map(String::as_str).collect();
        names.insert(9, "?");
        let mut store = store(&names)?;
        store.need(120);
        store.start_next();
        assert!(!news(&mut store));
        assert!(store.sets[0].texts.is_empty(), "nobody knows which it is");
        for _ in 0..names.len() {
            store.start_next();
            if store.running.is_none() {
                break;
            }
            news(&mut store);
        }
        assert!(store.running.is_none() && !store.careful);
        let widths = widths(&store, 120);
        assert_eq!(widths[9], None);
        let lost = widths.iter().filter(|width| width.is_none());
        assert_eq!(lost.count(), TRIES);
        Ok(())
    }

    #[test]
    fn a_scale_that_is_no_longer_used_goes() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(120);
        store.need(240);
        // The one in use comes first.
        store.start_next();
        assert_eq!(store.running.as_ref().map(|now| now.scale), Some(240));
        assert!(news(&mut store));
        let before = store.turn();
        store.next_turn();
        store.need(240);
        store.forget_unused(before);
        assert_eq!(store.sets.len(), 2);
        store.forget_unused(store.turn());
        assert_eq!(widths(&store, 240), [Some(240)]);
        store.start_next();
        assert!(store.running.is_none());
        Ok(())
    }

    #[test]
    fn while_no_dock_is_drawn_everything_stays() -> std::io::Result<()> {
        let mut store = store(&["a"])?;
        store.need(120);
        store.start_next();
        assert!(news(&mut store));
        store.next_turn();
        store.forget_unused(store.turn());
        assert_eq!(widths(&store, 120), [Some(120)]);
        Ok(())
    }

    #[test]
    fn without_a_font_nothing_is_tried_again() -> std::io::Result<()> {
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
