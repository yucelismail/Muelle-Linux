//! The theme from a stand-in portal (`examples/fake-portal.rs`) on a bus of
//! its own. Nothing here reaches the user's session. Needs `dbus-daemon`.

#![cfg(target_os = "linux")]

use std::{
    env, fs,
    io::{self, BufRead, BufReader, Lines, Read, Write},
    net::Shutdown,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use muelle_desktop::{Bus, Theme, watch};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SCHEME: &str = "org.freedesktop.appearance color-scheme u";
const ACCENT: &str = "org.freedesktop.appearance accent-color ddd";
const CONTRAST: &str = "org.freedesktop.appearance contrast u";
const KDE_ICONS: &str = "org.kde.kdeglobals.Icons Theme s";
const GTK_ICONS: &str = "org.gnome.desktop.interface icon-theme s";

/// Long enough for a busy computer.
const LONG: Duration = Duration::from_secs(20);
/// Long enough for something unwanted to happen.
const SHORT: Duration = Duration::from_millis(300);

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A bus without any services.
struct TestBus {
    folder: PathBuf,
    address: String,
    daemon: Process,
}

impl TestBus {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_services(name, None)
    }

    /// `script` runs when somebody calls the portal and it is not there.
    fn with_services(name: &str, script: Option<&str>) -> Result<Self, Box<dyn std::error::Error>> {
        let folder = env::temp_dir().join(format!("muelle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/linux/bus.conf");
        let mut config = fs::read_to_string(shared)?;
        if let Some(script) = script {
            fs::write(
                folder.join("portal.service"),
                format!(
                    "[D-BUS Service]\nName=org.freedesktop.portal.Desktop\n\
                     Exec=/bin/sh -c \"{script}\"\n"
                ),
            )?;
            let services = format!("<servicedir>{}</servicedir></busconfig>", folder.display());
            config = config.replace("</busconfig>", &services);
        }
        let file = folder.join("bus.conf");
        fs::write(&file, config)?;
        let address = format!("unix:path={}", folder.join("bus").display());
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", file.display()))
            .arg(format!("--address={address}"))
            .args(["--nofork", "--nopidfile", "--print-address"])
            .current_dir(&folder)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("dbus-daemon, which this test needs: {error}"))?;
        let out = daemon.stdout.take().ok_or("no stdout")?;
        let daemon = Process(daemon);
        // Printed once it listens.
        BufReader::new(out).lines().next().ok_or("no bus")??;
        Ok(Self {
            folder,
            address,
            daemon,
        })
    }

    fn portal(&self) -> Result<Portal, Box<dyn std::error::Error>> {
        self.service(&[])
    }

    fn service(&self, arguments: &[&str]) -> Result<Portal, Box<dyn std::error::Error>> {
        // In a folder beside the one of the tests or further up; that
        // depends on Cargo's version.
        let tests = env::current_exe()?;
        let program = tests
            .ancestors()
            .map(|folder| folder.join("examples/fake-portal"))
            .find(|path| path.is_file())
            .ok_or("run: cargo build -p muelle-desktop --example fake-portal")?;
        let mut child = Command::new(program)
            .args(arguments)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().ok_or("no stdin")?;
        let output = child.stdout.take().ok_or("no stdout")?;
        let mut portal = Portal {
            input,
            output: BufReader::new(output).lines(),
            process: Process(child),
        };
        assert_eq!(portal.answer()?, "ready");
        Ok(portal)
    }

    fn watch(&self) -> std::io::Result<Watcher> {
        watch_at(&self.address)
    }
}

fn watch_at(address: &str) -> std::io::Result<Watcher> {
    let (theme_sender, themes) = mpsc::channel();
    let (unread_sender, unread) = mpsc::channel();
    let (line_sender, lines) = mpsc::channel();
    watch(
        Bus::at(address),
        move |theme| {
            let _ = match theme {
                Some(theme) => theme_sender.send(theme).is_ok(),
                None => unread_sender.send(()).is_ok(),
            };
        },
        move |line: &str| {
            let _ = line_sender.send(line.to_owned());
        },
    )?;
    Ok(Watcher {
        themes,
        unread,
        lines,
    })
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

struct Portal {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    process: Process,
}

impl Portal {
    fn answer(&mut self) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.output.next().ok_or("the portal has ended")??)
    }

    fn tell(&mut self, command: &str) -> Result<String, Box<dyn std::error::Error>> {
        writeln!(self.input, "{command}")?;
        self.answer()
    }

    fn reads(&mut self) -> Result<usize, Box<dyn std::error::Error>> {
        Ok(self.tell("reads")?.parse()?)
    }

    fn wait_for_reads(&mut self, count: usize) -> TestResult {
        let deadline = Instant::now() + LONG;
        while self.reads()? < count {
            assert!(Instant::now() < deadline, "no reading number {count}");
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn quit(mut self) -> TestResult {
        writeln!(self.input, "quit")?;
        self.process.0.wait()?;
        Ok(())
    }
}

struct Watcher {
    themes: Receiver<Theme>,
    /// Each time that the theme could not be read.
    unread: Receiver<()>,
    lines: Receiver<String>,
}

impl Watcher {
    fn next(&self) -> Result<Theme, mpsc::RecvTimeoutError> {
        self.themes.recv_timeout(LONG)
    }

    fn silent(&self) -> bool {
        self.themes.recv_timeout(SHORT) == Err(mpsc::RecvTimeoutError::Timeout)
    }

    /// Whether it has not even tried to read.
    fn idle(&self) -> bool {
        self.silent() && self.unread.try_recv().is_err() && self.lines.try_recv().is_err()
    }

    /// The next line that this watcher has written.
    fn line(&self) -> Result<String, mpsc::RecvTimeoutError> {
        self.lines.recv_timeout(LONG)
    }

    /// Whether the thread has ended.
    fn ended(&self) -> bool {
        self.themes.recv_timeout(LONG) == Err(mpsc::RecvTimeoutError::Disconnected)
    }
}

#[test]
fn everything_is_read_and_each_change_is_seen() -> TestResult {
    let bus = TestBus::start("changes")?;
    let mut portal = bus.portal()?;
    portal.tell(&format!("put {SCHEME} 2"))?;
    portal.tell(&format!("put {ACCENT} 0.25 0.5 1"))?;
    portal.tell(&format!("put {CONTRAST} 1"))?;
    portal.tell(&format!("put {GTK_ICONS} Yaru"))?;
    let watcher = bus.watch()?;
    let mut expected = Theme {
        light: true,
        accent: Some([0.25, 0.5, 1.0]),
        high_contrast: true,
        icon_theme: "Yaru".to_owned(),
    };
    assert_eq!(watcher.next()?, expected);

    portal.tell(&format!("set {SCHEME} 1"))?;
    expected.light = false;
    assert_eq!(watcher.next()?, expected);
    portal.tell(&format!("set {ACCENT} 1 0 0"))?;
    expected.accent = Some([1.0, 0.0, 0.0]);
    assert_eq!(watcher.next()?, expected);
    portal.tell(&format!("set {CONTRAST} 0"))?;
    expected.high_contrast = false;
    assert_eq!(watcher.next()?, expected);
    portal.tell(&format!("set {GTK_ICONS} Adwaita"))?;
    expected.icon_theme = "Adwaita".to_owned();
    assert_eq!(watcher.next()?, expected);
    portal.tell(&format!("set {KDE_ICONS} breeze"))?;
    expected.icon_theme = "breeze".to_owned();
    assert_eq!(watcher.next()?, expected);
    Ok(())
}

/// KDE's portal has the new icon theme, but does not tell that it changed.
#[test]
fn kdes_own_signal_for_new_icons_is_heard() -> TestResult {
    let bus = TestBus::start("icons")?;
    let mut portal = bus.portal()?;
    portal.tell(&format!("put {KDE_ICONS} breeze"))?;
    let watcher = bus.watch()?;
    assert_eq!(watcher.next()?.icon_theme, "breeze");
    portal.tell(&format!("put {KDE_ICONS} Yaru"))?;
    let mut settings = bus.service(&["org.example.Settings"])?;
    settings.tell("icons")?;
    assert_eq!(watcher.next()?.icon_theme, "Yaru");
    portal.quit()?;
    // The bus may still have to notice that.
    thread::sleep(SHORT);
    settings.tell("icons")?;
    assert!(watcher.idle());
    Ok(())
}

#[test]
fn without_a_portal_new_icons_cause_no_reading() -> TestResult {
    let bus = TestBus::start("icons-alone")?;
    let watcher = bus.watch()?;
    watcher.unread.recv_timeout(LONG)?;
    watcher.line()?;
    let mut settings = bus.service(&["org.example.Settings"])?;
    settings.tell("icons")?;
    assert!(watcher.idle());
    // One that comes is still seen.
    let mut portal = bus.portal()?;
    portal.tell(&format!("set {KDE_ICONS} Yaru"))?;
    while watcher.next()?.icon_theme != "Yaru" {}
    Ok(())
}

/// Any program can send the signal, as often as it likes.
#[test]
fn a_flood_of_signals_is_a_few_readings() -> TestResult {
    let bus = TestBus::start("flood")?;
    let mut portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    let mut settings = bus.service(&["org.example.Settings"])?;
    let before = portal.reads()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        settings.tell("icons")?;
    }
    portal.tell(&format!("put {KDE_ICONS} Yaru"))?;
    settings.tell("icons")?;
    assert_eq!(watcher.next()?.icon_theme, "Yaru");
    let most = start.elapsed().as_millis() / 100 + 2;
    let reads = portal.reads()? - before;
    assert!(reads as u128 <= most, "{reads} readings, {most} at most");
    Ok(())
}

#[test]
fn an_empty_answer_is_the_default_theme() -> TestResult {
    let bus = TestBus::start("empty")?;
    let _portal = bus.portal()?;
    assert_eq!(bus.watch()?.next()?, Theme::default());
    Ok(())
}

#[test]
fn the_value_in_the_signal_is_not_believed() -> TestResult {
    let bus = TestBus::start("lie")?;
    let mut portal = bus.portal()?;
    portal.tell(&format!("put {SCHEME} 1"))?;
    let watcher = bus.watch()?;
    assert_eq!(watcher.next()?, Theme::default());
    let before = portal.reads()?;
    portal.tell(&format!("tell {SCHEME} 2"))?;
    portal.wait_for_reads(before + 1)?;
    // Read again, and nothing had changed.
    assert!(watcher.silent());
    Ok(())
}

#[test]
fn other_settings_and_programs_cause_no_reading() -> TestResult {
    let bus = TestBus::start("others")?;
    let mut portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    let before = portal.reads()?;
    portal.tell("set org.gnome.desktop.interface clock-format s 24h")?;
    portal.tell("set org.gnome.desktop.sound theme-name s x")?;
    portal.tell("set org.kde.kdeglobals.Icons Other s x")?;
    let mut other = bus.service(&["org.example.Other"])?;
    other.tell(&format!("set {SCHEME} 2"))?;
    other.quit()?;
    assert!(watcher.silent());
    assert_eq!(portal.reads()?, before);
    Ok(())
}

#[test]
fn only_the_bus_can_say_that_the_portal_has_ended() -> TestResult {
    let bus = TestBus::start("forged")?;
    let mut portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    // The names of all programs that this bus can have had.
    for number in 0..10 {
        portal.tell(&format!("forge :1.{number}"))?;
    }
    portal.tell(&format!("set {SCHEME} 2"))?;
    assert!(watcher.next()?.light);
    Ok(())
}

#[test]
fn a_change_told_to_the_dock_alone_is_ignored() -> TestResult {
    let bus = TestBus::start("whisper")?;
    let mut portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    let before = portal.reads()?;
    let mut other = bus.service(&["org.example.Other"])?;
    for number in 0..10 {
        other.tell(&format!("whisper :1.{number}"))?;
    }
    assert!(watcher.silent());
    assert_eq!(portal.reads()?, before);
    Ok(())
}

#[test]
fn a_portal_that_comes_is_read_without_a_change() -> TestResult {
    let bus = TestBus::start("comes")?;
    let watcher = bus.watch()?;
    // The first reading has found none.
    watcher.line()?;
    for scheme in [2, 1] {
        let mut portal = bus.service(&["-"])?;
        portal.tell(&format!("put {SCHEME} {scheme}"))?;
        portal.tell("own")?;
        assert_eq!(watcher.next()?.light, scheme == 2);
        portal.quit()?;
    }
    Ok(())
}

#[test]
fn only_the_first_reading_may_start_a_portal() -> TestResult {
    let bus = TestBus::start("starters")?;
    let mut portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    for scheme in [2, 1, 2] {
        portal.tell(&format!("set {SCHEME} {scheme}"))?;
        assert_eq!(watcher.next()?.light, scheme == 2);
    }
    assert_eq!(portal.tell("starters")?, "1");
    Ok(())
}

#[test]
fn a_change_during_a_reading_is_not_lost() -> TestResult {
    let bus = TestBus::start("race")?;
    let mut portal = bus.portal()?;
    portal.tell("hold")?;
    let watcher = bus.watch()?;
    portal.wait_for_reads(1)?;
    // The answer on hold still has no value. More signals than the
    // connection keeps, so the answer must get past them.
    for _ in 0..100 {
        portal.tell(&format!("set {SCHEME} 1"))?;
    }
    portal.tell(&format!("set {SCHEME} 2"))?;
    portal.tell("release")?;
    assert!(!watcher.next()?.light);
    assert!(watcher.next()?.light);
    assert!(watcher.silent());
    // All those signals are one more reading, or a few if the last ones were
    // late.
    assert!(portal.reads()? <= 5);
    Ok(())
}

#[test]
fn a_portal_may_come_late_and_come_back() -> TestResult {
    let bus = TestBus::start("late")?;
    let watcher = bus.watch()?;
    // Told at once, for whoever waits for the first answer.
    watcher.unread.recv_timeout(LONG)?;
    assert!(watcher.silent());
    let mut portal = bus.portal()?;
    portal.tell(&format!("set {SCHEME} 2"))?;
    // Its first answer may be from before the value was set.
    while !watcher.next()?.light {}
    portal.quit()?;
    // The last theme stays.
    assert!(watcher.silent());
    let mut portal = bus.portal()?;
    portal.tell(&format!("set {SCHEME} 1"))?;
    while watcher.next()?.light {}
    Ok(())
}

#[test]
fn a_portal_that_does_not_answer_is_given_up() -> TestResult {
    let bus = TestBus::start("silent")?;
    let mut portal = bus.portal()?;
    portal.tell(&format!("put {SCHEME} 2"))?;
    portal.tell("hold")?;
    let watcher = bus.watch()?;
    let line = watcher.line()?;
    assert!(
        line.starts_with("cannot read the desktop's theme: "),
        "{line}"
    );
    assert!(line.contains("no answer"), "{line}");
    watcher.unread.recv_timeout(LONG)?;
    // The same failure again is not news.
    let mut settings = bus.service(&["org.example.Settings"])?;
    settings.tell("icons")?;
    portal.wait_for_reads(2)?;
    assert!(watcher.lines.recv_timeout(Duration::from_secs(6)).is_err());
    assert!(watcher.unread.try_recv().is_err());
    portal.tell("release")?;
    // The late answer is not used.
    assert!(watcher.silent());
    portal.tell(&format!("set {SCHEME} 2"))?;
    assert!(watcher.next()?.light);
    Ok(())
}

/// The text is kept, to know the same failure again.
#[test]
fn a_long_failure_is_cut() -> TestResult {
    let bus = TestBus::start("long")?;
    let mut portal = bus.portal()?;
    portal.tell("fail 1000000")?;
    let line = bus.watch()?.line()?;
    assert!(line.ends_with("xxx"), "{line:.300}");
    assert!(line.len() < 400, "{} bytes", line.len());
    Ok(())
}

#[test]
fn a_portal_is_started_once_and_not_again() -> TestResult {
    let folder = env::temp_dir().join(format!("muelle-started-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    let marks = folder.join("marks");
    let script = format!("echo x >> {}", marks.display());
    let bus = TestBus::with_services("activation", Some(&script))?;
    let watcher = bus.watch()?;
    let deadline = Instant::now() + LONG;
    while !marks.exists() {
        assert!(Instant::now() < deadline, "the portal was not started");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(watcher.silent());
    for _ in 0..5 {
        let mut portal = bus.portal()?;
        portal.tell(&format!("set {SCHEME} 2"))?;
        // Ends while the dock is about to read.
        portal.quit()?;
    }
    thread::sleep(SHORT);
    let started = fs::read_to_string(&marks)?;
    fs::remove_dir_all(&folder)?;
    assert_eq!(started.lines().count(), 1);
    Ok(())
}

#[test]
fn the_thread_ends_with_the_bus() -> TestResult {
    let mut bus = TestBus::start("gone")?;
    let _portal = bus.portal()?;
    let watcher = bus.watch()?;
    watcher.next()?;
    bus.daemon.0.kill()?;
    assert!(watcher.ended());
    let line = watcher.line()?;
    assert!(
        line.starts_with("no more news of the desktop's theme: "),
        "{line}"
    );
    Ok(())
}

#[test]
fn a_bus_that_ends_during_a_reading_is_not_the_portals_fault() -> TestResult {
    let mut bus = TestBus::start("cut")?;
    let mut portal = bus.portal()?;
    portal.tell("hold")?;
    let watcher = bus.watch()?;
    portal.wait_for_reads(1)?;
    bus.daemon.0.kill()?;
    assert!(watcher.ended());
    let line = watcher.line()?;
    assert!(
        line.starts_with("no more news of the desktop's theme: "),
        "{line}"
    );
    Ok(())
}

#[test]
fn the_thread_ends_without_a_bus() -> TestResult {
    let nowhere = env::temp_dir().join("muelle-no-such-bus");
    let watcher = watch_at(&format!("unix:path={}", nowhere.display()))?;
    assert!(watcher.ended());
    Ok(())
}

/// Hands on what the watcher sends to the bus. `pause` runs before the second
/// rule goes on: by then the bus tells of a portal that ends.
fn hand_on(
    mut from: UnixStream,
    mut to: UnixStream,
    mut pause: Option<impl FnOnce()>,
) -> io::Result<()> {
    const RULE: &[u8] = b"AddMatch";
    let mut sent = Vec::new();
    let mut part = [0; 4096];
    loop {
        let count = from.read(&mut part)?;
        if count == 0 {
            return to.shutdown(Shutdown::Write);
        }
        sent.extend_from_slice(&part[..count]);
        let rules = sent.windows(RULE.len()).filter(|text| *text == RULE);
        if rules.count() > 1
            && let Some(pause) = pause.take()
        {
            pause();
        }
        to.write_all(&part[..count])?;
    }
}

#[test]
fn a_portal_that_ends_before_the_first_reading_is_told() -> TestResult {
    let bus = TestBus::start("early")?;
    let portal = bus.portal()?;
    let between = bus.folder.join("between");
    let listener = UnixListener::bind(&between)?;
    let watcher = watch_at(&format!("unix:path={}", between.display()))?;
    let (client, _) = listener.accept()?;
    let server = UnixStream::connect(bus.folder.join("bus"))?;
    let (mut answers, mut back) = (server.try_clone()?, client.try_clone()?);
    thread::spawn(move || io::copy(&mut answers, &mut back));
    let pause = move || {
        let _ = portal.quit();
        // The bus notices by itself.
        thread::sleep(SHORT);
    };
    thread::spawn(move || hand_on(client, server, Some(pause)));
    watcher.unread.recv_timeout(LONG)?;
    assert!(watcher.line()?.ends_with("the portal has ended"));
    assert!(watcher.idle(), "it is told once");
    // The next one is read as ever.
    let _portal = bus.portal()?;
    watcher.next()?;
    Ok(())
}
