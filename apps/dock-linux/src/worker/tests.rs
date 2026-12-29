use std::{
    fs, io,
    time::{Duration, Instant},
};

use calloop::ping::make_ping;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> io::Result<Self> {
        let folder = env::temp_dir().join(format!("muelle-worker-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("data/applications"))?;
        let scratch = Self(folder);
        fs::write(
            scratch.0.join("data/applications/web.desktop"),
            "[Desktop Entry]\nType=Application\nName=W\nDBusActivatable=true\nCategories=WebBrowser;\n",
        )?;
        Ok(scratch)
    }

    fn settings(&self) -> PathBuf {
        self.0.join("config/config.json")
    }

    fn write(&self, text: &str) -> io::Result<()> {
        fs::create_dir_all(self.0.join("config"))?;
        fs::write(self.settings(), text)
    }

    fn saved(&self) -> Result<Option<Config>, ConfigError> {
        muelle_config::load(&self.settings())
    }

    /// As the dock starts.
    fn worker(&self) -> io::Result<Worker> {
        let dirs = BaseDirs {
            config_home: self.0.join("config"),
            config_dirs: Vec::new(),
            data_home: self.0.join("data"),
            data_dirs: Vec::new(),
            ..BaseDirs::new(|_| None, None)
        };
        let (config, keep) = settings(&self.settings(), |_| {});
        let lists = Lists::of(&config);
        let (ping, _) = make_ping()?;
        Ok(Worker::new(
            dirs,
            self.settings(),
            config,
            keep,
            lists,
            ping,
            |_| {},
        ))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Everything until the thread has ended.
fn news(worker: &mut Worker) -> Vec<News> {
    let start = Instant::now();
    let mut all = Vec::new();
    while worker.running.is_some() && start.elapsed() < Duration::from_secs(20) {
        all.extend(worker.take_news());
        thread::sleep(Duration::from_millis(1));
    }
    assert!(worker.running.is_none(), "it does not end");
    all
}

fn first(all: &[News]) -> Option<Option<&Lists>> {
    all.iter().find_map(|news| match news {
        News::Catalog(_, first) => Some(first.as_ref()),
        _ => None,
    })
}

fn recent(id: &str) -> Lists {
    Lists {
        recent: vec![id.to_owned()],
        ..Lists::default()
    }
}

#[test]
fn the_first_start_pins_what_is_there_and_only_once() -> TestResult {
    let scratch = Scratch::new("first")?;
    let mut worker = scratch.worker()?;
    // Before that there is nothing worth saving.
    worker.save(recent("a"));
    assert!(worker.running.is_none());
    worker.scan();
    let all = news(&mut worker);
    let lists = first(&all).flatten().ok_or("nothing pinned")?;
    assert_eq!(lists.pinned, ["web.desktop"]);
    let saved = scratch.saved()?.ok_or("no file")?;
    assert_eq!(&Lists::of(&saved), lists);
    assert_eq!(saved.icon_size, Config::default().icon_size);
    // From then on changes are saved. Nothing pinned is the user's choice.
    worker.saved(lists.clone());
    worker.save(Lists::default());
    news(&mut worker);
    let mut worker = scratch.worker()?;
    worker.scan();
    assert_eq!(first(&news(&mut worker)), Some(None));
    assert!(scratch.saved()?.ok_or("no file")?.pinned.is_empty());
    Ok(())
}

/// One that is not even text is no parse error.
#[test]
fn a_file_that_cannot_be_read_stops_the_first_start() -> TestResult {
    let scratch = Scratch::new("unreadable")?;
    let mut worker = scratch.worker()?;
    scratch.write("")?;
    fs::write(scratch.settings(), b"\xff")?;
    worker.scan();
    assert_eq!(first(&news(&mut worker)), Some(None));
    // Not even once it is repaired: the dock does not have its lists.
    let text = r#"{"pinned": ["mine.desktop"]}"#;
    scratch.write(text)?;
    worker.save(recent("a"));
    worker.finish();
    assert_eq!(fs::read_to_string(scratch.settings())?, text);
    Ok(())
}

#[test]
fn a_change_during_the_first_scan_does_not_start_anew() -> TestResult {
    let scratch = Scratch::new("twice")?;
    let mut worker = scratch.worker()?;
    worker.scan();
    worker.scan();
    let all = news(&mut worker);
    let firsts = all.iter().map(|news| match news {
        News::Catalog(_, first) => first.is_some(),
        _ => false,
    });
    assert_eq!(firsts.collect::<Vec<_>>(), [true, false]);
    assert_eq!(worker.keep, Keep::Always);
    Ok(())
}

#[test]
fn settings_that_come_during_the_first_start_win() -> TestResult {
    let scratch = Scratch::new("race")?;
    let mut worker = scratch.worker()?;
    let text = r#"{"pinned": ["mine.desktop"], "iconSize": 64}"#;
    scratch.write(text)?;
    worker.scan();
    let all = news(&mut worker);
    let lists = first(&all).flatten().ok_or("nothing found")?;
    assert_eq!(lists.pinned, ["mine.desktop"]);
    assert_eq!(fs::read_to_string(scratch.settings())?, text);
    Ok(())
}

#[test]
fn without_any_app_the_first_start_saves_nothing() -> TestResult {
    let scratch = Scratch::new("none")?;
    fs::remove_file(scratch.0.join("data/applications/web.desktop"))?;
    let mut worker = scratch.worker()?;
    worker.scan();
    assert_eq!(first(&news(&mut worker)), Some(None));
    worker.save(recent("a"));
    worker.finish();
    assert!(!scratch.settings().exists());
    Ok(())
}

#[test]
fn a_file_that_was_broken_at_the_start_is_never_written() -> TestResult {
    let scratch = Scratch::new("broken")?;
    scratch.write("{\"pinned\": [")?;
    let mut worker = scratch.worker()?;
    worker.scan();
    assert_eq!(first(&news(&mut worker)), Some(None));
    // The user repairs it meanwhile: what the dock has is not from there.
    let text = r#"{"pinned": ["mine.desktop"]}"#;
    scratch.write(text)?;
    worker.save(recent("a"));
    worker.finish();
    assert_eq!(fs::read_to_string(scratch.settings())?, text);
    Ok(())
}

#[test]
fn a_file_that_breaks_later_is_left_until_it_is_repaired() -> TestResult {
    let scratch = Scratch::new("breaks")?;
    scratch.write("{}")?;
    let mut worker = scratch.worker()?;
    scratch.write("{")?;
    worker.save(recent("a"));
    news(&mut worker);
    worker.save(recent("b"));
    news(&mut worker);
    assert_eq!(fs::read_to_string(scratch.settings())?, "{");
    scratch.write(r#"{"iconSize": 64}"#)?;
    worker.finish();
    let saved = scratch.saved()?.ok_or("no file")?;
    assert_eq!((saved.icon_size, saved.recent), (64, vec!["b".to_owned()]));
    Ok(())
}

#[test]
fn what_could_not_be_saved_is_tried_again_with_the_next_work() -> TestResult {
    let scratch = Scratch::new("again")?;
    scratch.write("{}")?;
    let mut worker = scratch.worker()?;
    scratch.write("{")?;
    worker.save(recent("a"));
    news(&mut worker);
    assert!(worker.running.is_none(), "not again and again");
    scratch.write("{}")?;
    worker.scan();
    news(&mut worker);
    assert_eq!(scratch.saved()?.ok_or("no file")?.recent, ["a"]);
    assert!(!worker.save);
    Ok(())
}

#[test]
fn what_could_not_be_saved_goes_with_work_that_waits_already() -> TestResult {
    let scratch = Scratch::new("waits")?;
    scratch.write("{}")?;
    let mut worker = scratch.worker()?;
    scratch.write("{")?;
    worker.save(recent("a"));
    let start = Instant::now();
    while let Some(running) = &worker.running
        && !running.thread.is_finished()
    {
        assert!(start.elapsed() < Duration::from_secs(20), "it does not end");
        thread::sleep(Duration::from_millis(1));
    }
    scratch.write("{}")?;
    // Its end is not known here yet.
    worker.scan();
    assert!(worker.scan);
    news(&mut worker);
    assert_eq!(scratch.saved()?.ok_or("no file")?.recent, ["a"]);
    Ok(())
}

#[test]
fn another_writer_is_waited_for_only_once() -> TestResult {
    let scratch = Scratch::new("lock")?;
    scratch.write("{}")?;
    let worker = scratch.worker()?;
    let lock = fs::File::create(scratch.0.join("config/config.json.lock"))?;
    lock.lock()?;
    let start = Instant::now();
    assert!(!worker.context.save(&recent("a"), &AtomicBool::new(false)));
    let waited = start.elapsed();
    assert!(waited >= Duration::from_secs(1), "{waited:?}");
    assert!(waited < Duration::from_millis(1900), "{waited:?}");
    Ok(())
}

#[test]
fn only_what_the_dock_owns_is_saved_and_only_when_it_changes() -> TestResult {
    let scratch = Scratch::new("save")?;
    scratch.write(r#"{"pinned": ["p"], "recent": ["r"]}"#)?;
    let mut worker = scratch.worker()?;
    let mut lists = worker.lists.clone();
    worker.save(lists.clone());
    assert!(worker.running.is_none(), "nothing is new");
    // Settings writes at the same time.
    for size in 40..60 {
        lists.recent = vec![format!("app-{size}")];
        worker.save(lists.clone());
        let write = |saved: Option<Config>| {
            let mut config = saved?;
            config.icon_size = size;
            Some(config)
        };
        while update_intact(&scratch.settings(), write).is_err() {}
        worker.take_news();
    }
    worker.finish();
    let saved = scratch.saved()?.ok_or("no file")?;
    assert_eq!(Lists::of(&saved), lists);
    assert_eq!((saved.icon_size, lists.pinned), (59, vec!["p".to_owned()]));
    Ok(())
}

#[test]
fn what_is_not_saved_yet_is_saved_at_the_end() -> TestResult {
    let scratch = Scratch::new("end")?;
    scratch.write("{}")?;
    let mut worker = scratch.worker()?;
    worker.scan();
    worker.save(recent("a"));
    worker.save(recent("b"));
    worker.finish();
    assert_eq!(scratch.saved()?.ok_or("no file")?.recent, ["b"]);
    Ok(())
}

#[test]
fn a_thread_that_hangs_does_not_hold_the_end() -> TestResult {
    let scratch = Scratch::new("hangs")?;
    scratch.write("{}")?;
    let mut worker = scratch.worker()?;
    let (_open, never) = channel::<()>();
    worker.running = Some(Running {
        scans: false,
        stop: Arc::default(),
        thread: thread::spawn(move || {
            let _ = never.recv();
        }),
    });
    worker.save(recent("a"));
    worker.finish();
    assert_eq!(scratch.saved()?.ok_or("no file")?.recent, ["a"]);
    Ok(())
}

/// It may have been left behind, with older lists than the end has saved.
#[test]
fn a_thread_that_is_told_to_end_saves_nothing() -> TestResult {
    let scratch = Scratch::new("late")?;
    scratch.write("{}")?;
    let worker = scratch.worker()?;
    let work = |stopped| Work {
        context: worker.context.clone(),
        asks: Vec::new(),
        save: Some(recent("old")),
        scan: None,
        stop: Arc::new(AtomicBool::new(stopped)),
        sender: worker.sender.clone(),
        ping: worker.ping.clone(),
    };
    work(true).run();
    // Also if it is told so only now, when it already waits for the file.
    let stop = AtomicBool::new(true);
    assert!(!worker.context.save(&recent("old"), &stop));
    assert_eq!(fs::read_to_string(scratch.settings())?, "{}");
    work(false).run();
    assert_eq!(scratch.saved()?.ok_or("no file")?.recent, ["old"]);
    Ok(())
}

#[test]
fn a_window_is_asked_about_once() -> TestResult {
    let mut worker = Scratch::new("asks")?.worker()?;
    let (_open, never) = channel::<()>();
    worker.running = Some(Running {
        scans: false,
        stop: Arc::default(),
        thread: thread::spawn(move || {
            let _ = never.recv();
        }),
    });
    worker.ask(vec![(1, 1), (2, 1), (1, 1)]);
    assert_eq!(worker.asks, [(1, 1), (2, 1)]);
    worker.ask((3..=600).map(|window| (window, 1)).collect());
    assert_eq!(worker.asks.len(), MOST_ASKS);
    assert_eq!(worker.asks.last(), Some(&(600, 1)));
    Ok(())
}

#[test]
fn apps_that_come_and_processes_are_told() -> TestResult {
    let scratch = Scratch::new("news")?;
    let mut worker = scratch.worker()?;
    worker.scan();
    news(&mut worker);
    assert!(!worker.noticed());
    let file = scratch.0.join("data/applications/web.desktop");
    fs::copy(&file, file.with_file_name("two.desktop"))?;
    assert!(worker.noticed());
    worker.scan();
    // The second one starts when the first ends.
    worker.ask(vec![(5, std::process::id()), (6, u32::MAX)]);
    let all = news(&mut worker);
    let apps = all.iter().find_map(|news| match news {
        News::Catalog(catalog, _) => Some(catalog.len()),
        _ => None,
    });
    assert_eq!(apps, Some(2));
    let windows = all.iter().filter_map(|news| match news {
        News::Process(window, pid, process) => {
            let exe = process.as_ref().map(|process| process.exe.is_absolute());
            Some((*window, *pid, exe))
        }
        _ => None,
    });
    let expected = [(5, std::process::id(), Some(true)), (6, u32::MAX, None)];
    assert_eq!(windows.collect::<Vec<_>>(), expected);
    Ok(())
}
