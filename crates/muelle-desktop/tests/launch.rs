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
use muelle_desktop::{Bus, Environment, How, Launch, Launcher, Outcome, serve};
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
        let folder = folder(name)?;
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/linux/bus.conf");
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

#[derive(Clone, Copy, PartialEq)]
enum Behavior {
    /// The job ends with this result.
    Ends(&'static str),
    Refuses,
    /// The answer is that somebody else gave none.
    LosesTheAnswer,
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
    fn subscribe(&mut self) {
        self.subscribed = true;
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
                tell(&self.stranger, alone, &job, "from a stranger").await?;
                // On its way before the answer.
                thread::sleep(Duration::from_millis(20));
                tell(connection, None, &other, "of another job").await?;
                tell(connection, None, &job, result).await?;
            }
            Behavior::Refuses => return Err(fdo::Error::AccessDenied("no".to_owned())),
            Behavior::LosesTheAnswer => return Err(fdo::Error::NoReply("lost".to_owned())),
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
        "{{ printf '%s\\n' \"$PWD\" \"$WAYLAND_DISPLAY\" \"${{XDG_ACTIVATION_TOKEN-none}}\" \
         \"${{DESKTOP_STARTUP_ID-none}}\" \"$@\"; cat /proc/$$/stat; \
         grep SigBlk /proc/self/status; readlink /proc/$$/fd/0 /proc/$$/fd/1; }} \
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
    assert!(!with.contains_key("UnsetEnvironment"));
    assert_eq!(
        list(without, "UnsetEnvironment"),
        ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
    );
    let commands = with.get("ExecStartEx").ok_or("no command")?.try_clone()?;
    let commands: Vec<(String, Vec<String>, Vec<String>)> = Value::from(commands).try_into()?;
    let [(program, arguments, flags)] = commands.as_slice() else {
        return Err("not one command".into());
    };
    assert!(program.starts_with('/') && program.ends_with("/sh"));
    assert_eq!(arguments, &["sh", "$HOME %h", ""]);
    assert_eq!(flags, &["no-env-expand"]);
    assert!(!lines.try_iter().any(|line| line.contains("Test-App")));
    Ok(())
}

#[test]
fn a_failed_job_is_told_and_not_tried_again() -> TestResult {
    for (name, behavior, reason) in [
        ("failed", Behavior::Ends("failed"), "ended: failed"),
        ("lost", Behavior::LosesTheAnswer, "lost"),
    ] {
        let bus = TestBus::start(name)?;
        let (_systemd, units) = systemd(&bus, behavior)?;
        let (launcher, lines) = launcher(Some(&bus))?;
        let file = bus.folder.join("report");
        let error = outcome(&launcher, report(&file, &[]))?
            .err()
            .ok_or("no error")?;
        assert!(error.contains(reason), "{error}");
        assert!(lines.try_iter().any(|line| line.contains(&error)));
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
    assert_eq!(parts.next(), Some("/dev/null"));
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
    let (launcher, _lines) = launcher(None)?;
    let error = |launch| -> Result<String, Error> {
        Ok(outcome(&launcher, launch)?.err().ok_or("no error")?)
    };
    let missing = error(run("muelle-no-such-program", Vec::new()))?;
    assert!(missing.contains("no program muelle-no-such-program"));
    // There, but its interpreter is not: only starting it shows that.
    let folder = folder("broken")?;
    let script = folder.join("script");
    fs::write(&script, "#!/nowhere/interpreter\n")?;
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&script, mode)?;
    let broken = error(run(&script.to_string_lossy(), Vec::new()))?;
    fs::remove_dir_all(&folder)?;
    assert!(broken.contains("os error 2"), "{broken}");
    let mut launch = run("sh", Vec::new());
    launch.how = How::Activate;
    assert!(error(launch)?.contains("no session bus"));
    Ok(())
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
    // systemd had taken it. It is told one way or the other.
    let _ = outcomes.recv_timeout(LONG)?;
    while !lines.recv_timeout(LONG)?.contains("no more news") {}
    let file = bus.folder.join("report");
    assert_eq!(outcome(&launcher, report(&file, &[]))?, Ok(()));
    wait_for(&file)?;
    // The thread ends with the last launcher, and lets go of the log.
    drop(launcher);
    while lines.recv_timeout(LONG).is_ok() {}
    assert_eq!(lines.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    Ok(())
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
    let error = outcome(&launcher, in_terminal())?.err().ok_or("no error")?;
    assert!(error.contains("xdg-terminal-exec"), "{error}");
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

    let script = folder.join("script");
    fs::write(&script, "#!/nowhere/interpreter\n")?;
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&script, mode)?;
    let error = outcome(&launcher, run(&script.to_string_lossy(), Vec::new()))?;
    println!("{error:?}");
    assert!(error.is_err_and(|error| error.contains("ended: failed")));
    let lines: Vec<String> = lines.try_iter().collect();
    assert!(
        !lines.iter().any(|line| line.contains("without systemd")),
        "{lines:?}"
    );
    fs::remove_dir_all(&folder)?;
    Ok(())
}
