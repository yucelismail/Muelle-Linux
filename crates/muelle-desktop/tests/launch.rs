//! Launches with a stand-in for systemd on a bus of its own, and without
//! one. Needs `dbus-daemon`. Only the ignored test, which is run by hand,
//! uses the user's systemd.

#![cfg(target_os = "linux")]

use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use futures_lite::future::block_on;
use muelle_desktop::{
    Bus, Environment, How, Kind, Launch, Launcher, MagicLamp, Outcome, Problem, Settings, Theme,
    serve,
};
use zbus::{
    Connection,
    connection::Builder,
    fdo, interface,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(300);
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
const SYSTEMD: &str = "/org/freedesktop/systemd1";

struct TestBus {
    folder: PathBuf,
    address: String,
    daemon: Child,
}

impl TestBus {
    fn start(name: &str) -> Result<Self, Error> {
        Self::with(name, "")
    }

    /// `extra` goes into the settings of the bus.
    fn with(name: &str, extra: &str) -> Result<Self, Error> {
        let folder = folder(name)?;
        let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/linux/bus.conf");
        let settings = fs::read_to_string(shared)?;
        let config = folder.join("bus.conf");
        let end = format!("{extra}</busconfig>");
        fs::write(&config, settings.replace("</busconfig>", &end))?;
        let address = format!("unix:path={}", folder.join("bus").display());
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .arg(format!("--address={address}"))
            .args(["--nofork", "--nopidfile", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("dbus-daemon, which this test needs: {error}"))?;
        let out = daemon.stdout.take().ok_or("no stdout")?;
        let bus = Self {
            folder,
            address,
            daemon,
        };
        // Printed once it listens.
        BufReader::new(out).lines().next().ok_or("no bus")??;
        Ok(bus)
    }

    fn connect(&self) -> zbus::Result<Connection> {
        block_on(Builder::address(self.address.as_str())?.build())
    }

    fn end(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        self.end();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn folder(name: &str) -> std::io::Result<PathBuf> {
    let folder = env::temp_dir().join(format!("muelle-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.systemd1")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    AlreadySubscribed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Behavior {
    /// The job ends with this result.
    Ends(&'static str),
    Refuses,
    /// The answer is that somebody else gave none.
    LosesTheAnswer,
    /// Nor does this one.
    NeverAnswers,
    /// Already leaves the first call without an answer.
    Hangs,
    /// Takes the job and never tells of its end.
    IsSilent,
}

type Properties = HashMap<String, OwnedValue>;

struct Systemd {
    behavior: Behavior,
    /// Whose signals are not to be believed.
    stranger: Connection,
    units: Arc<Mutex<Vec<(String, Properties)>>>,
    subscribed: bool,
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl Systemd {
    async fn subscribe(&mut self) -> Result<(), Refusal> {
        if self.behavior == Behavior::Hangs {
            if let Ok(mut units) = self.units.lock() {
                units.push((String::new(), Properties::new()));
            }
            return std::future::pending().await;
        }
        if self.subscribed {
            return Err(Refusal::AlreadySubscribed("twice".to_owned()));
        }
        self.subscribed = true;
        Ok(())
    }

    async fn start_transient_unit(
        &self,
        unit: String,
        mode: String,
        properties: Vec<(String, OwnedValue)>,
        auxiliary: Vec<(String, Vec<(String, OwnedValue)>)>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<OwnedObjectPath> {
        if !self.subscribed || mode != "fail" || !auxiliary.is_empty() {
            return Err(fdo::Error::InvalidArgs("not as agreed".to_owned()));
        }
        if let Ok(mut units) = self.units.lock() {
            units.push((unit.clone(), properties.into_iter().collect()));
        }
        let job = OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/7")
            .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        let other = OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/8")
            .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        // Past the rules of the bus, a signal can still be sent to one alone.
        let alone = header.sender().map(|name| name.as_str());
        let tell =
            async |from: &Connection, to: Option<&str>, job: &OwnedObjectPath, result: &str| {
                let body = (7_u32, job, unit.as_str(), result);
                from.emit_signal(to, SYSTEMD, MANAGER, "JobRemoved", &body)
                    .await
            };
        match self.behavior {
            Behavior::Ends(result) => {
                // More than any queue holds.
                for _ in 0..100 {
                    tell(&self.stranger, alone, &job, "from a stranger").await?;
                }
                // On its way before the answer.
                thread::sleep(Duration::from_millis(20));
                tell(connection, None, &other, "of another job").await?;
                tell(connection, None, &job, result).await?;
            }
            Behavior::Refuses => return Err(fdo::Error::AccessDenied("no".to_owned())),
            Behavior::LosesTheAnswer => return Err(fdo::Error::NoReply("lost".to_owned())),
            Behavior::Hangs | Behavior::NeverAnswers => std::future::pending().await,
            Behavior::IsSilent => {}
        }
        Ok(job)
    }
}

type Units = Arc<Mutex<Vec<(String, Properties)>>>;

fn systemd(bus: &TestBus, behavior: Behavior) -> zbus::Result<(Connection, Units)> {
    let units = Units::default();
    let service = Systemd {
        behavior,
        stranger: bus.connect()?,
        units: Arc::clone(&units),
        subscribed: false,
    };
    let connection = block_on(
        Builder::address(bus.address.as_str())?
            .serve_at(SYSTEMD, service)?
            .name("org.freedesktop.systemd1")?
            .build(),
    )?;
    Ok((connection, units))
}

fn environment() -> Environment {
    Environment::new(
        |name| match name {
            "PATH" => env::var_os("PATH"),
            "WAYLAND_DISPLAY" => Some("wayland-test".into()),
            _ => None,
        },
        Some("/usr".into()),
    )
}

/// Whether a line of the log tells what was started.
fn tells(line: &str) -> bool {
    ["Test", "example", "/", "sh", "muelle-no"]
        .iter()
        .any(|part| line.contains(part))
}

/// The lines of its log come with it.
fn launcher(bus: Option<&TestBus>) -> std::io::Result<(Launcher, Receiver<String>)> {
    let (sender, lines) = mpsc::channel();
    let log = move |line: &str| {
        let _ = sender.send(line.to_owned());
    };
    let bus = bus.map(|bus| Bus::at(&bus.address));
    Ok((serve(bus, environment(), |_| {}, log)?, lines))
}

/// Writes what it was given to `file`, and moves it into place when done. The
/// signals are those of `grep`: a shell blocks its own while it starts one.
fn report(file: &Path, args: &[&str]) -> Launch {
    let script = format!(
        "out=$(readlink /proc/$$/fd/1) err=$(readlink /proc/$$/fd/2); {{ printf '%s\\n' \"$PWD\" \"$WAYLAND_DISPLAY\" \"${{XDG_ACTIVATION_TOKEN-none}}\" \
         \"${{DESKTOP_STARTUP_ID-none}}\" \"$@\"; cat /proc/$$/stat; \
         grep SigBlk /proc/self/status; readlink /proc/$$/fd/0; \
         echo \"$out\"; echo \"$err\"; env; }} \
         > '{0}.new' 2>&1; mv '{0}.new' '{0}'; exec sleep 1",
        file.display()
    );
    let mut all = vec!["-c".into(), OsString::from(script), "sh".into()];
    all.extend(args.iter().map(OsString::from));
    run("sh", all)
}

fn run(program: &str, args: Vec<OsString>) -> Launch {
    Launch {
        app: "org.example.Test-App.desktop".to_owned(),
        title: "Test".to_owned(),
        how: How::Run {
            program: program.into(),
            args,
            folder: Some("/nowhere".into()),
            terminal: false,
        },
        token: None,
    }
}

fn outcome(launcher: &Launcher, launch: Launch) -> Result<Outcome, Error> {
    let (sender, outcomes) = mpsc::channel();
    launcher.start(launch, move |outcome| {
        let _ = sender.send(outcome);
    });
    let outcome = outcomes.recv_timeout(LONG)?;
    // Once only, and nothing is kept.
    assert_eq!(
        outcomes.recv_timeout(LONG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(outcome)
}

fn problem(launcher: &Launcher, launch: Launch) -> Result<Problem, Error> {
    Ok(outcome(launcher, launch)?.err().ok_or("no error")?)
}

fn wait_for(file: &Path) -> Result<String, Error> {
    let end = Instant::now() + LONG;
    while Instant::now() < end {
        if let Ok(text) = fs::read_to_string(file) {
            return Ok(text);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(format!("no {}", file.display()).into())
}

#[test]
fn a_service_gets_all_that_the_program_needs() -> TestResult {
    let bus = TestBus::start("service")?;
    let (_systemd, units) = systemd(&bus, Behavior::Ends("done"))?;
    let (launcher, lines) = launcher(Some(&bus))?;
    let mut launch = run("sh", vec!["$HOME %h".into(), "".into()]);
    launch.token = Some("token-1".to_owned());
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    assert_eq!(outcome(&launcher, run("sh", Vec::new()))?, Ok(()));

    let units = units.lock().map_err(|error| error.to_string())?;
    let [(first, with), (second, without)] = units.as_slice() else {
        return Err(format!("{} units", units.len()).into());
    };
    assert!(first.starts_with(r"app-muelle-org.example.Test\x2dApp@"));
    assert_ne!(first, second);
    let text = |name: &str| {
        with.get(name)
            .and_then(|value| <&str>::try_from(value).ok())
    };
    for (name, value) in [
        ("Description", "Test"),
        ("Type", "exec"),
        ("ExitType", "cgroup"),
        ("Slice", "app.slice"),
        ("CollectMode", "inactive-or-failed"),
        ("WorkingDirectory", "/usr"),
    ] {
        assert_eq!(text(name), Some(value), "{name}");
    }
    let list = |unit: &Properties, name: &str| -> Vec<String> {
        let value = unit.get(name).and_then(|value| value.try_clone().ok());
        value
            .and_then(|value| Vec::try_from(value).ok())
            .unwrap_or_default()
    };
    let variables = list(with, "Environment");
    for expected in [
        "WAYLAND_DISPLAY=wayland-test",
        "XDG_ACTIVATION_TOKEN=token-1",
        "DESKTOP_STARTUP_ID=token-1",
    ] {
        assert!(variables.iter().any(|variable| variable == expected));
    }
    assert!(
        variables
            .iter()
            .any(|variable| variable.starts_with("PATH=/"))
    );
    let missing = [
        "DISPLAY",
        "XAUTHORITY",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
    ];
    assert_eq!(list(with, "UnsetEnvironment"), missing);
    let tokens = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
    assert_eq!(
        list(without, "UnsetEnvironment"),
        [&missing[..], &tokens].concat()
    );
    let ignored = with.get("IgnoreSIGPIPE").ok_or("not said")?;
    assert!(!bool::try_from(ignored)?);
    let commands = with.get("ExecStartEx").ok_or("no command")?.try_clone()?;
    let commands: Vec<(String, Vec<String>, Vec<String>)> = Value::from(commands).try_into()?;
    let [(program, arguments, flags)] = commands.as_slice() else {
        return Err("not one command".into());
    };
    assert!(program.starts_with('/') && program.ends_with("/sh"));
    assert_eq!(arguments, &["sh", "$HOME %h", ""]);
    assert_eq!(flags, &["no-env-expand"]);
    // The first subscriber stays, and that is no reason to go without.
    assert!(!lines.try_iter().any(|line| line.contains("application")));
    Ok(())
}

#[test]
fn a_failed_job_is_told_and_not_tried_again() -> TestResult {
    for (name, behavior, kind) in [
        ("failed", Behavior::Ends("failed"), Kind::ServiceFailed),
        ("lost", Behavior::LosesTheAnswer, Kind::Unanswered),
        ("never", Behavior::NeverAnswers, Kind::Unanswered),
    ] {
        let bus = TestBus::start(name)?;
        let (_systemd, units) = systemd(&bus, behavior)?;
        let (launcher, lines) = launcher(Some(&bus))?;
        let file = bus.folder.join("report");
        assert_eq!(problem(&launcher, report(&file, &[]))?.kind, kind);
        let lines: Vec<String> = lines.try_iter().collect();
        assert!(lines.contains(&format!("cannot start an application: {kind}")));
        assert!(!lines.iter().any(|line| tells(line)), "{lines:?}");
        thread::sleep(SHORT);
        assert!(!file.exists());
        assert_eq!(units.lock().map_err(|error| error.to_string())?.len(), 1);
    }
    Ok(())
}

#[test]
fn a_job_without_an_end_is_no_failure() -> TestResult {
    let bus = TestBus::start("silent")?;
    let (_systemd, units) = systemd(&bus, Behavior::IsSilent)?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let start = Instant::now();
    // They wait together, not one after the other.
    let (sender, outcomes) = mpsc::channel();
    for _ in 0..4 {
        let sender = sender.clone();
        launcher.start(run("sh", Vec::new()), move |outcome| {
            let _ = sender.send(outcome);
        });
    }
    for _ in 0..4 {
        assert_eq!(outcomes.recv_timeout(LONG)?, Ok(()));
    }
    assert!(start.elapsed() < Duration::from_secs(12));
    assert_eq!(units.lock().map_err(|error| error.to_string())?.len(), 4);
    Ok(())
}

#[test]
fn without_systemd_the_program_is_on_its_own() -> TestResult {
    let bus = TestBus::start("alone")?;
    // As the dock does; its threads start with the same.
    // SAFETY: the set is this function's own and is filled before its use.
    unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&raw mut signals);
        libc::sigaddset(&raw mut signals, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &raw const signals, std::ptr::null_mut());
    }
    let (launcher, lines) = launcher(Some(&bus))?;
    let file = bus.folder.join("report");
    let mut launch = report(&file, &["two words", "$HOME", ""]);
    launch.token = Some("token-2".to_owned());
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    let text = wait_for(&file)?;
    let mut parts = text.lines();
    for expected in [
        "/usr",
        "wayland-test",
        "token-2",
        "token-2",
        "two words",
        "$HOME",
        "",
    ] {
        assert_eq!(parts.next(), Some(expected), "{text}");
    }
    let stat = parts.next().ok_or("no stat")?;
    let numbers: Vec<&str> = stat.split(' ').collect();
    let [pid, _, _, parent, _, session, terminal, ..] = numbers[..] else {
        return Err("short stat".into());
    };
    assert_ne!(parent, std::process::id().to_string(), "still a child");
    assert_ne!(session, pid, "leads its session");
    assert_ne!(session, own_session()?, "in the dock's session");
    assert_eq!(terminal, "0");
    assert_eq!(parts.next(), Some("SigBlk:\t0000000000000000"));
    for _ in 0..3 {
        assert_eq!(parts.next(), Some("/dev/null"));
    }
    assert!(
        lines
            .try_iter()
            .any(|line| line.contains("without systemd"))
    );
    Ok(())
}

fn own_session() -> Result<String, Error> {
    let stat = fs::read_to_string("/proc/self/stat")?;
    let (_, rest) = stat.rsplit_once(") ").ok_or("no name")?;
    Ok(rest.split(' ').nth(3).ok_or("short stat")?.to_owned())
}

#[test]
fn a_refusal_and_text_that_is_not_utf8_start_it_directly() -> TestResult {
    use std::os::unix::ffi::OsStringExt;
    let bus = TestBus::start("refusal")?;
    let (_systemd, units) = systemd(&bus, Behavior::Refuses)?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let file = bus.folder.join("refused");
    assert_eq!(outcome(&launcher, report(&file, &[]))?, Ok(()));
    let text = wait_for(&file)?;
    assert_eq!(text.lines().nth(2), Some("none"));

    let file = bus.folder.join("bytes");
    let mut launch = report(&file, &[]);
    if let How::Run { args, .. } = &mut launch.how {
        args.push(OsString::from_vec(vec![0xff]));
    }
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    let end = Instant::now() + LONG;
    while !file.exists() && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(fs::read(&file)?.contains(&0xff));
    assert_eq!(units.lock().map_err(|error| error.to_string())?.len(), 1);
    Ok(())
}

#[test]
fn programs_that_cannot_run_are_told() -> TestResult {
    let (launcher, lines) = launcher(None)?;
    let missing = problem(&launcher, run("muelle-no-such-program", Vec::new()))?;
    assert_eq!(missing.kind, Kind::NoProgram);
    assert_eq!(missing.detail, "muelle-no-such-program");
    // There, but its interpreter is not: only starting it shows that.
    let folder = folder("broken")?;
    let script = program_with(&folder, "#!/nowhere/interpreter\n")?;
    let broken = problem(&launcher, run(&script.to_string_lossy(), Vec::new()))?;
    fs::remove_dir_all(&folder)?;
    assert_eq!(broken.kind, Kind::Failed(std::io::ErrorKind::NotFound));
    let mut launch = run("sh", Vec::new());
    launch.how = How::Activate;
    assert_eq!(problem(&launcher, launch)?.kind, Kind::NoBus);
    let lines: Vec<String> = lines.try_iter().collect();
    assert_eq!(lines.len(), 3);
    assert!(!lines.iter().any(|line| tells(line)), "{lines:?}");
    Ok(())
}

fn program_with(folder: &Path, text: &str) -> std::io::Result<PathBuf> {
    let script = folder.join("script");
    fs::write(&script, text)?;
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&script, mode)?;
    Ok(script)
}

#[test]
fn launches_go_on_after_the_bus() -> TestResult {
    let mut bus = TestBus::start("after")?;
    let (systemd, _units) = systemd(&bus, Behavior::IsSilent)?;
    let (launcher, lines) = launcher(Some(&bus))?;
    let (sender, outcomes) = mpsc::channel();
    launcher.start(run("sh", Vec::new()), move |outcome| {
        let _ = sender.send(outcome);
    });
    thread::sleep(SHORT);
    drop(systemd);
    bus.end();
    // systemd had taken it.
    assert_eq!(outcomes.recv_timeout(LONG)?, Ok(()));
    while !lines.recv_timeout(LONG)?.contains("no more use") {}
    let file = bus.folder.join("report");
    assert_eq!(outcome(&launcher, report(&file, &[]))?, Ok(()));
    wait_for(&file)?;
    // The thread ends with the last launcher, and lets go of the log.
    drop(launcher);
    while lines.recv_timeout(LONG).is_ok() {}
    assert_eq!(lines.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    Ok(())
}

#[test]
fn launches_under_way_when_the_bus_ends_go_on() -> TestResult {
    let mut bus = TestBus::start("under-way")?;
    let (_systemd, units) = systemd(&bus, Behavior::Hangs)?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let (sender, outcomes) = mpsc::channel();
    let files = [0, 1, 2].map(|number| bus.folder.join(format!("report-{number}")));
    for file in &files {
        let sender = sender.clone();
        launcher.start(report(file, &[]), move |outcome| {
            let _ = sender.send(outcome);
        });
    }
    let end = Instant::now() + LONG;
    while units.lock().map_err(|error| error.to_string())?.is_empty() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
    }
    bus.end();
    for file in &files {
        assert_eq!(outcomes.recv_timeout(LONG)?, Ok(()));
        wait_for(file)?;
    }
    Ok(())
}

#[test]
fn a_script_that_does_not_name_its_shell_gets_one() -> TestResult {
    let bus = TestBus::start("bare")?;
    let (_systemd, units) = systemd(&bus, Behavior::Ends("done"))?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let script = program_with(&bus.folder, "exit 0\n")?;
    let script = script.to_str().ok_or("not UTF-8")?;
    let launch = run(script, vec!["one".into()]);
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    let units = units.lock().map_err(|error| error.to_string())?;
    let (_, properties) = units.first().ok_or("no unit")?;
    let commands = properties.get("ExecStartEx").ok_or("no command")?;
    let commands: Vec<(String, Vec<String>, Vec<String>)> =
        Value::from(commands.try_clone()?).try_into()?;
    let (program, arguments, _) = commands.first().ok_or("no command")?;
    assert_eq!(program, "/bin/sh");
    assert_eq!(arguments, &["sh", script, "one"]);
    Ok(())
}

/// Open files are those of the whole process, so this has one of its own.
#[test]
fn nothing_stays_open() -> TestResult {
    const ALONE: &str = "MUELLE_TEST_ALONE";
    if env::var_os(ALONE).is_none() {
        let output = Command::new(env::current_exe()?)
            .args(["--exact", "nothing_stays_open"])
            .env(ALONE, "")
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{text}");
        return Ok(());
    }
    let open = || fs::read_dir("/proc/self/fd").map(Iterator::count);
    let settles_at = |wanted: usize| -> TestResult {
        let end = Instant::now() + Duration::from_secs(10);
        while open()? != wanted {
            if Instant::now() > end {
                return Err(format!("{} open, not {wanted}", open()?).into());
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    };
    let bus = TestBus::start("open")?;
    let (_systemd, _units) = systemd(&bus, Behavior::Ends("done"))?;
    let (used, _lines) = launcher(Some(&bus))?;
    assert_eq!(outcome(&used, run("sh", Vec::new()))?, Ok(()));
    thread::sleep(SHORT);
    let before = open()?;
    for _ in 0..50 {
        assert_eq!(outcome(&used, run("sh", Vec::new()))?, Ok(()));
    }
    settles_at(before)?;

    // The connection goes with its bus, also with a launch under way.
    let mut other = TestBus::start("open-other")?;
    let (_silent, units) = systemd(&other, Behavior::IsSilent)?;
    thread::sleep(SHORT);
    let before = open()?;
    let (launcher, lines) = launcher(Some(&other))?;
    let (sender, outcomes) = mpsc::channel();
    launcher.start(run("sh", Vec::new()), move |outcome| {
        let _ = sender.send(outcome);
    });
    while units.lock().map_err(|error| error.to_string())?.is_empty() {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(open()? > before);
    other.end();
    assert_eq!(outcomes.recv_timeout(LONG)?, Ok(()));
    while !lines.recv_timeout(LONG)?.contains("no more use") {}
    settles_at(before)
}

struct Application(mpsc::Sender<HashMap<String, OwnedValue>>);

#[interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform: HashMap<String, OwnedValue>) {
        let _ = self.0.send(platform);
    }
}

#[test]
fn applications_without_a_command_are_activated() -> TestResult {
    let bus = TestBus::start("activate")?;
    let (sender, calls) = mpsc::channel();
    let _application = block_on(
        Builder::address(bus.address.as_str())?
            .serve_at("/org/example/Test_App", Application(sender))?
            .name("org.example.Test-App")?
            .build(),
    )?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let launch = |app: &str, token: Option<&str>| Launch {
        app: app.to_owned(),
        title: String::new(),
        how: How::Activate,
        token: token.map(str::to_owned),
    };
    let app = "org.example.Test-App.desktop";
    assert_eq!(outcome(&launcher, launch(app, Some("token-3")))?, Ok(()));
    let platform = calls.recv_timeout(LONG)?;
    for key in ["activation-token", "desktop-startup-id"] {
        let token = platform.get(key).ok_or("no token")?;
        assert_eq!(<&str>::try_from(token)?, "token-3");
    }
    assert_eq!(outcome(&launcher, launch(app, None))?, Ok(()));
    assert!(calls.recv_timeout(LONG)?.is_empty());
    for wrong in ["org.example.Nobody", "no name", ""] {
        assert!(outcome(&launcher, launch(wrong, None))?.is_err(), "{wrong}");
    }
    Ok(())
}

#[test]
fn a_terminal_gets_the_program_after_two_dashes() -> TestResult {
    let folder = folder("terminal")?;
    let terminal = folder.join("xdg-terminal-exec");
    let out = folder.join("arguments");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{0}.new'; mv '{0}.new' '{0}'\n",
        out.display()
    );
    fs::write(&terminal, script)?;
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&terminal, mode)?;
    let in_terminal = || {
        let mut launch = run("sh", vec!["-e".into(), "a b".into()]);
        if let How::Run { terminal, .. } = &mut launch.how {
            *terminal = true;
        }
        launch
    };
    let with_path = |path: String| {
        let variable = move |name: &str| (name == "PATH").then(|| path.clone().into());
        serve(None, Environment::new(variable, None), |_| {}, |_| {})
    };
    let launcher = with_path(format!("{}:/usr/bin:/bin", folder.display()))?;
    assert_eq!(outcome(&launcher, in_terminal())?, Ok(()));
    let arguments = wait_for(&out)?;
    let arguments: Vec<&str> = arguments.lines().collect();
    assert!(
        arguments
            .get(1)
            .is_some_and(|program| program.ends_with("/sh"))
    );
    assert_eq!(
        [arguments[0], arguments[2], arguments[3]],
        ["--", "-e", "a b"]
    );

    // The program is there, but no terminal.
    fs::remove_file(&terminal)?;
    std::os::unix::fs::symlink("/bin/sh", folder.join("sh"))?;
    let launcher = with_path(folder.display().to_string())?;
    assert_eq!(problem(&launcher, in_terminal())?.kind, Kind::NoTerminal);
    fs::remove_dir_all(&folder)?;
    Ok(())
}

#[test]
fn too_many_launches_are_turned_away_at_once() -> TestResult {
    let bus = TestBus::start("many")?;
    let (_systemd, units) = systemd(&bus, Behavior::IsSilent)?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let (sender, outcomes) = mpsc::channel();
    for _ in 0..40 {
        let sender = sender.clone();
        launcher.start(run("sh", Vec::new()), move |outcome| {
            let _ = sender.send(outcome);
        });
    }
    let outcomes: Result<Vec<_>, _> = (0..40).map(|_| outcomes.recv_timeout(LONG)).collect();
    let started = outcomes?.iter().filter(|outcome| outcome.is_ok()).count();
    assert!((8..=16).contains(&started), "{started}");
    assert_eq!(
        units.lock().map_err(|error| error.to_string())?.len(),
        started
    );
    Ok(())
}

/// With the systemd of whoever runs it: three services that end by themselves.
#[test]
#[ignore = "uses the user's own systemd"]
fn the_real_systemd() -> TestResult {
    let bus = Bus::session().ok_or("no session bus")?;
    let folder = folder("real")?;
    let (sender, lines) = mpsc::channel();
    let log = move |line: &str| {
        let _ = sender.send(line.to_owned());
    };
    let launcher = serve(Some(bus), environment(), |_| {}, log)?;
    let file = folder.join("report");
    let mut launch = report(&file, &["two words", "$HOME ${HOME} %h %%", "", "é\\x"]);
    launch.token = Some("token-4".to_owned());
    let start = Instant::now();
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    println!("started after {:?}", start.elapsed());
    let text = wait_for(&file)?;
    let got: Vec<&str> = text.lines().take(8).collect();
    let expected = [
        "/usr",
        "wayland-test",
        "token-4",
        "token-4",
        "two words",
        "$HOME ${HOME} %h %%",
        "",
        "é\\x",
    ];
    assert_eq!(got, expected);

    // The first process ends at once; what it leaves goes on.
    let left = folder.join("left");
    let script = format!("(sleep 1; touch '{}') &", left.display());
    let launch = run("sh", vec!["-c".into(), script.into()]);
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    wait_for(&left)?;

    // Without `#!`, and with a title that would be a setting of its own.
    let signals = folder.join("signals");
    let text = format!(
        "grep SigIgn /proc/self/status > '{}'\nsleep 1\n",
        signals.display()
    );
    let mut launch = run(&program_with(&folder, &text)?.to_string_lossy(), Vec::new());
    launch.title = "one\nX-Injected=two".to_owned();
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    let units = Path::new(&env::var("XDG_RUNTIME_DIR")?).join("systemd/transient");
    let mut titles = Vec::new();
    for unit in fs::read_dir(units)? {
        // Others may go meanwhile.
        let text = fs::read_to_string(unit?.path()).unwrap_or_default();
        assert!(!text.contains("\nX-Injected"));
        titles.extend(text.lines().map(str::to_owned));
    }
    assert!(
        titles
            .iter()
            .any(|line| line == "Description=one X-Injected=two")
    );
    thread::sleep(SHORT);
    assert_eq!(fs::read_to_string(&signals)?, "SigIgn:\t0000000000000000\n");

    let script = program_with(&folder, "#!/nowhere/interpreter\n")?;
    let failed = problem(&launcher, run(&script.to_string_lossy(), Vec::new()))?;
    println!("{failed:?}");
    assert_eq!(failed.kind, Kind::ServiceFailed);
    let lines: Vec<String> = lines.try_iter().collect();
    assert!(
        !lines.iter().any(|line| line.contains("without systemd")),
        "{lines:?}"
    );
    fs::remove_dir_all(&folder)?;
    Ok(())
}

/// Says light or dark, and that it has changed.
struct Portal(Arc<Mutex<u32>>);

#[interface(name = "org.freedesktop.portal.Settings")]
impl Portal {
    fn read_all(&self, _namespaces: Vec<String>) -> fdo::Result<Settings> {
        let scheme = self.0.lock().map_or(0, |scheme| *scheme);
        let value = Value::from(scheme)
            .try_into_owned()
            .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        let values = HashMap::from([("color-scheme".to_owned(), value)]);
        Ok(HashMap::from([(APPEARANCE.to_owned(), values)]))
    }
}

const APPEARANCE: &str = "org.freedesktop.appearance";
const PORTAL: &str = "/org/freedesktop/portal/desktop";

struct Desktop {
    scheme: Arc<Mutex<u32>>,
    connection: Connection,
    themes: Receiver<Option<Theme>>,
    launcher: Launcher,
    lines: Receiver<String>,
}

impl Desktop {
    fn start(bus: &TestBus) -> Result<Self, Error> {
        let scheme = Arc::new(Mutex::new(1));
        let connection = block_on(
            Builder::address(bus.address.as_str())?
                .serve_at(PORTAL, Portal(Arc::clone(&scheme)))?
                .name("org.freedesktop.portal.Desktop")?
                .build(),
        )?;
        let (sender, themes) = mpsc::channel();
        let on_theme = move |theme| {
            let _ = sender.send(theme);
        };
        let (sender, lines) = mpsc::channel();
        let log = move |line: &str| {
            let _ = sender.send(line.to_owned());
        };
        let launcher = serve(Some(Bus::at(&bus.address)), environment(), on_theme, log)?;
        Ok(Self {
            scheme,
            connection,
            themes,
            launcher,
            lines,
        })
    }

    fn change(&self, scheme: u32) -> TestResult {
        *self.scheme.lock().map_err(|error| error.to_string())? = scheme;
        let body = (APPEARANCE, "color-scheme", Value::from(scheme));
        let interface = "org.freedesktop.portal.Settings";
        block_on(self.connection.emit_signal(
            None::<&str>,
            PORTAL,
            interface,
            "SettingChanged",
            &body,
        ))?;
        Ok(())
    }

    fn is_light(&self, wait: Duration) -> Result<bool, Error> {
        Ok(self.themes.recv_timeout(wait)?.ok_or("not read")?.light)
    }
}

#[test]
fn the_theme_is_followed_while_launches_wait() -> TestResult {
    let bus = TestBus::start("theme")?;
    let (_systemd, units) = systemd(&bus, Behavior::IsSilent)?;
    let desktop = Desktop::start(&bus)?;
    assert!(!desktop.is_light(LONG)?);
    let (sender, outcomes) = mpsc::channel();
    for _ in 0..8 {
        let sender = sender.clone();
        desktop
            .launcher
            .start(run("sh", Vec::new()), move |outcome| {
                let _ = sender.send(outcome);
            });
    }
    let end = Instant::now() + LONG;
    while units.lock().map_err(|error| error.to_string())?.len() < 8 {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
    }
    desktop.change(2)?;
    assert!(desktop.is_light(LONG)?);
    // None of them had to end for that.
    assert!(outcomes.try_recv().is_err());
    for _ in 0..8 {
        assert_eq!(outcomes.recv_timeout(LONG)?, Ok(()));
    }
    Ok(())
}

#[test]
fn text_that_the_bus_would_not_take_harms_nothing_else() -> TestResult {
    let bus = TestBus::start("nul")?;
    let (_systemd, units) = systemd(&bus, Behavior::Ends("done"))?;
    let desktop = Desktop::start(&bus)?;
    assert!(!desktop.is_light(LONG)?);
    let mut token = run("sh", Vec::new());
    token.token = Some("a\0b".to_owned());
    let mut app = run("sh", Vec::new());
    app.app = "a\0b".to_owned();
    let mut activated = token.clone();
    activated.how = How::Activate;
    let argument = run("sh", vec!["a\0b".into()]);
    for launch in [argument, run("s\0h", Vec::new()), token, app, activated] {
        assert_eq!(problem(&desktop.launcher, launch)?.kind, Kind::BadText);
    }
    // The title is only shown to people.
    let mut launch = run("sh", Vec::new());
    launch.title = "a\0b\nc".to_owned();
    assert_eq!(outcome(&desktop.launcher, launch)?, Ok(()));
    let units = units.lock().map_err(|error| error.to_string())?;
    let [(_, properties)] = units.as_slice() else {
        return Err(format!("{} units", units.len()).into());
    };
    let title = properties.get("Description").ok_or("no title")?;
    assert_eq!(<&str>::try_from(title)?, "a b c");
    desktop.change(2)?;
    assert!(desktop.is_light(LONG)?);
    Ok(())
}

#[test]
fn launches_do_not_need_the_theme() -> TestResult {
    // Too few rules for the theme, and enough for one launch.
    let limit = "<limit name=\"max_match_rules_per_connection\">2</limit>";
    let mut bus = TestBus::with("rules", limit)?;
    let (_systemd, units) = systemd(&bus, Behavior::Ends("done"))?;
    let desktop = Desktop::start(&bus)?;
    assert!(desktop.lines.recv_timeout(LONG)?.contains("no more news"));
    // Whoever waits for the first theme is let go.
    assert_eq!(
        desktop.themes.recv_timeout(LONG),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    for _ in 0..3 {
        assert_eq!(outcome(&desktop.launcher, run("sh", Vec::new()))?, Ok(()));
    }
    assert_eq!(units.lock().map_err(|error| error.to_string())?.len(), 3);
    // The end of the bus is still noticed.
    bus.end();
    assert!(desktop.lines.recv_timeout(LONG)?.contains("no more use"));
    let file = bus.folder.join("report");
    assert_eq!(outcome(&desktop.launcher, report(&file, &[]))?, Ok(()));
    wait_for(&file)?;
    Ok(())
}

struct Slow(mpsc::Sender<()>);

#[interface(name = "org.freedesktop.Application")]
impl Slow {
    async fn activate(&self, _platform: HashMap<String, OwnedValue>) {
        let _ = self.0.send(());
        std::future::pending().await
    }
}

#[test]
fn an_application_that_is_slow_to_answer_is_no_failure() -> TestResult {
    let mut bus = TestBus::start("slow")?;
    let (sender, calls) = mpsc::channel();
    let _application = block_on(
        Builder::address(bus.address.as_str())?
            .serve_at("/org/example/Slow", Slow(sender))?
            .name("org.example.Slow")?
            .build(),
    )?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let mut launch = run("sh", Vec::new());
    launch.app = "org.example.Slow".to_owned();
    launch.how = How::Activate;
    assert_eq!(outcome(&launcher, launch.clone())?, Ok(()));
    assert_eq!(calls.try_iter().count(), 1);

    // It has the call, so it may start although the bus ends.
    let (sender, outcomes) = mpsc::channel();
    launcher.start(launch, move |outcome| {
        let _ = sender.send(outcome);
    });
    calls.recv_timeout(LONG)?;
    bus.end();
    let told = outcomes.recv_timeout(LONG)?;
    assert_eq!(told.map_err(|problem| problem.kind), Err(Kind::BusGone));
    Ok(())
}

const INNER: &str = "MUELLE_TEST_FOLDER";

/// The part of a dock, for the test below: starts a program and is killed.
#[test]
fn inner_dock() -> TestResult {
    let Some(folder) = env::var_os(INNER).map(PathBuf::from) else {
        return Ok(());
    };
    let (launcher, _lines) = launcher(None)?;
    let mut launch = report(&folder.join("report"), &[]);
    if let How::Run { args, .. } = &mut launch.how {
        let script = args.get_mut(1).ok_or("no script")?;
        let mut waiting = OsString::from(format!(
            // Not for ever, should the test end before.
            "n=0; until [ -e '{}/go' ]; do n=$((n+1)); [ $n -lt 1000 ] || exit; sleep 0.01; done; ",
            folder.display()
        ));
        waiting.push(&script);
        *script = waiting;
    }
    assert_eq!(outcome(&launcher, launch)?, Ok(()));
    // SAFETY: ends this process, as is wanted.
    unsafe { libc::raise(libc::SIGKILL) };
    Ok(())
}

#[test]
fn a_program_outlives_the_dock_and_gets_nothing_of_its_own() -> TestResult {
    use std::os::unix::process::ExitStatusExt;
    let folder = folder("killed")?;
    let gone = [
        "NOTIFY_SOCKET",
        "INVOCATION_ID",
        "LISTEN_FDS",
        "DISPLAY",
        "XDG_ACTIVATION_TOKEN",
        "DESKTOP_STARTUP_ID",
    ];
    let status = Command::new(env::current_exe()?)
        .args(["--exact", "inner_dock"])
        .envs(gone.map(|name| (name, "of-the-dock")))
        .env("KEPT", "of-the-user")
        .env(INNER, &folder)
        // Files, as a program that keeps a pipe open would be waited for.
        .stdout(fs::File::create(folder.join("out"))?)
        .stderr(fs::File::create(folder.join("err"))?)
        .status()?;
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    fs::write(folder.join("go"), "")?;
    let text = wait_for(&folder.join("report"))?;
    assert!(text.contains("KEPT=of-the-user"));
    assert!(!text.contains("of-the-dock"), "{text}");
    assert_eq!(text.lines().filter(|line| *line == "/dev/null").count(), 3);
    fs::remove_dir_all(&folder)?;
    Ok(())
}

/// Tells what it was asked, and does not answer one of the requests.
struct Kwin {
    asked: mpsc::Sender<(&'static str, String)>,
    hangs_at: &'static str,
}

impl Kwin {
    async fn answer(&self, method: &'static str, effect: String, answer: bool) -> bool {
        let _ = self.asked.send((method, effect));
        if method == self.hangs_at {
            std::future::pending::<()>().await;
        }
        answer
    }
}

#[interface(name = "org.kde.kwin.Effects")]
impl Kwin {
    #[zbus(name = "isEffectLoaded")]
    async fn is_loaded(&self, name: String) -> bool {
        let squash = name == "squash";
        self.answer("isEffectLoaded", name, squash).await
    }

    #[zbus(name = "loadEffect")]
    async fn load(&self, name: String) -> bool {
        self.answer("loadEffect", name, true).await
    }

    #[zbus(name = "unloadEffect")]
    async fn unload(&self, name: String) {
        self.answer("unloadEffect", name, true).await;
    }
}

/// What KWin is asked by a dock that ends while KWin does not answer this.
fn asked_when_it_hangs_at(method: &'static str) -> Result<Vec<String>, Error> {
    let bus = TestBus::start(&format!("lamp-{method}"))?;
    let (asked, requests) = mpsc::channel();
    let kwin = Kwin {
        asked,
        hangs_at: method,
    };
    let _kwin = block_on(
        Builder::address(bus.address.as_str())?
            .serve_at("/Effects", kwin)?
            .name("org.kde.KWin")?
            .build(),
    )?;
    let (launcher, _lines) = launcher(Some(&bus))?;
    let lamp = MagicLamp::begin(&launcher);
    let mut all = Vec::new();
    let mut take = |wait| -> Result<bool, Error> {
        let (name, effect) = requests.recv_timeout(wait)?;
        all.push(format!("{name} {effect}"));
        Ok(name == method)
    };
    while !take(LONG)? {}
    let start = Instant::now();
    lamp.end();
    assert!(start.elapsed() < LONG / 4);
    while take(SHORT).is_ok() {}
    Ok(all)
}

#[test]
fn a_dock_that_ends_early_leaves_kwin_as_it_was() -> TestResult {
    let looks = ["isEffectLoaded magiclamp", "isEffectLoaded squash"];
    let back = ["loadEffect squash", "unloadEffect magiclamp"];
    let changes = ["loadEffect magiclamp", "unloadEffect squash"];
    // Nothing has changed yet, and nothing does any more.
    assert_eq!(asked_when_it_hangs_at("isEffectLoaded")?, looks[..1]);
    let asked = asked_when_it_hangs_at("loadEffect")?;
    assert_eq!(asked, [&looks[..], &changes[..1], &back[..]].concat());
    let asked = asked_when_it_hangs_at("unloadEffect")?;
    assert_eq!(asked, [&looks[..], &changes[..], &back[..]].concat());
    Ok(())
}
