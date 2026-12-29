//! Runs the built program where there is no compositor. What needs one is in
//! `scripts/linux/test-headless.sh`.

use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn program() -> Command {
    Command::new(env!("CARGO_BIN_EXE_muelle-linux"))
}

#[cfg(not(target_os = "linux"))]
#[test]
fn other_systems_get_a_message_and_an_error() -> TestResult {
    let output = program().output()?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stderr)?.trim(), "Linux only");
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        env,
        fs::{self, File},
        io::{BufRead, BufReader},
        os::unix::fs::MetadataExt,
        path::PathBuf,
        process::{Command, Stdio},
        thread,
        time::Duration,
    };

    use super::TestResult;

    const NO_COMPOSITOR: &str = "cannot connect to a Wayland compositor: ";

    /// Never the user's own session: the dock would open there and stay.
    fn program(folder: &Folder) -> Command {
        let mut command = super::program();
        command
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("JOURNAL_STREAM")
            // Nor the user's bus. The folder below has none either.
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env("XDG_RUNTIME_DIR", &folder.0)
            .env("XDG_CONFIG_HOME", &folder.0)
            .env("XDG_STATE_HOME", &folder.0);
        command
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> std::io::Result<Self> {
            let path = env::temp_dir().join(format!("muelle-linux-{name}-{}", std::process::id()));
            // Left by a killed run with the same process ID.
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Runs the program with stderr in a file and returns the log and stderr.
    fn run(
        folder: &Folder,
        journal: impl Fn(&fs::Metadata) -> Option<String>,
    ) -> Result<(String, String), Box<dyn std::error::Error>> {
        let errors = folder.0.join("stderr");
        let file = File::create(&errors)?;
        let mut command = program(folder);
        command.env("XDG_CURRENT_DESKTOP", "KDE");
        if let Some(stream) = journal(&file.metadata()?) {
            command.env("JOURNAL_STREAM", stream);
        }
        assert_eq!(command.stderr(file).status()?.code(), Some(1));
        Ok((
            fs::read_to_string(folder.0.join("muelle/muelle.log"))?,
            fs::read_to_string(errors)?,
        ))
    }

    #[test]
    fn the_start_and_the_missing_compositor_are_logged() -> TestResult {
        let folder = Folder::new("file")?;
        let (log, errors) = run(&folder, |_| None)?;
        let text = format!(
            " process started, version {}; desktop KDE\n",
            env!("CARGO_PKG_VERSION")
        );
        let lines: Vec<&str> = log.split_inclusive('\n').collect();
        let without_bus = usize::from(cfg!(feature = "dbus"));
        assert_eq!(lines.len(), 2 + without_bus, "{log}");
        assert_eq!(lines[0].len(), "2026-01-02 03:04:05.006".len() + text.len());
        assert!(lines[0].ends_with(&text), "{log}");
        assert_eq!(log.matches("no session bus").count(), without_bus, "{log}");
        assert!(lines[1 + without_bus].contains(NO_COMPOSITOR), "{log}");
        // Only the reason to end, and only once.
        assert_eq!(errors.lines().count(), 1, "{errors}");
        assert!(errors.starts_with(&format!("muelle: {NO_COMPOSITOR}")));
        // Nor are there settings of a dock that nobody has seen.
        assert!(!folder.0.join("muelle/config.json").exists());
        Ok(())
    }

    #[test]
    fn under_the_journal_the_lines_also_go_to_stderr() -> TestResult {
        let folder = Folder::new("journal")?;
        let (log, errors) = run(&folder, |file| {
            Some(format!("{}:{}", file.dev(), file.ino()))
        })?;
        assert!(log.contains("process started"));
        assert!(errors.starts_with("muelle: process started"), "{errors}");
        assert_eq!(errors.matches(NO_COMPOSITOR).count(), 1, "{errors}");
        Ok(())
    }

    #[test]
    fn an_inherited_journal_variable_is_not_enough() -> TestResult {
        let folder = Folder::new("inherited")?;
        let (_, errors) = run(&folder, |file| {
            Some(format!("{}:{}", file.dev(), file.ino() + 1))
        })?;
        assert!(!errors.contains("process started"), "{errors}");
        Ok(())
    }

    #[test]
    fn an_empty_desktop_name_is_logged_as_unknown() -> TestResult {
        let folder = Folder::new("desktop")?;
        program(&folder).env("XDG_CURRENT_DESKTOP", "").output()?;
        let log = fs::read_to_string(folder.0.join("muelle/muelle.log"))?;
        assert!(log.contains("; desktop ?\n"), "{log}");
        Ok(())
    }

    #[test]
    fn broken_settings_are_reported_and_left_alone() -> TestResult {
        let folder = Folder::new("settings")?;
        let path = folder.0.join("muelle/config.json");
        fs::create_dir_all(folder.0.join("muelle"))?;
        fs::write(&path, "{")?;
        program(&folder).output()?;
        let log = fs::read_to_string(folder.0.join("muelle/muelle.log"))?;
        assert!(log.contains("default settings used: "), "{log}");
        // The start went on to the compositor.
        assert!(log.contains(NO_COMPOSITOR), "{log}");
        assert_eq!(fs::read_to_string(path)?, "{");
        Ok(())
    }

    #[test]
    fn arguments_are_refused() -> TestResult {
        let folder = Folder::new("arguments")?;
        let output = program(&folder).arg("--quit").output()?;
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(String::from_utf8(output.stderr)?, "usage: muelle-linux\n");
        assert!(!folder.0.join("muelle").exists());
        Ok(())
    }

    #[test]
    fn arguments_are_refused_when_stderr_cannot_be_written() -> TestResult {
        let folder = Folder::new("full")?;
        let status = program(&folder)
            .arg("--quit")
            .stderr(File::options().write(true).open("/dev/full")?)
            .status()?;
        assert_eq!(status.code(), Some(2));
        Ok(())
    }

    const RECT: &str = r#"<rect width="16" height="16" fill="red"/>"#;

    fn svg(content: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="16" height="16">{content}</svg>"#
        )
    }

    /// As the dock starts it, apart from what the test does with its output.
    fn drawing(folder: &Folder, content: &str, sides: [&str; 2]) -> std::io::Result<Command> {
        let path = folder.0.join("icon.svg");
        fs::write(&path, content)?;
        let mut command = program(folder);
        command.arg("--draw-icon").args(sides).arg(path);
        Ok(command)
    }

    #[test]
    fn an_icon_is_drawn_in_both_sizes() -> TestResult {
        let folder = Folder::new("icon")?;
        let output = drawing(&folder, &svg(RECT), ["48", "77"])?.output()?;
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stdout, [255, 0, 0, 255].repeat(48 * 48 + 77 * 77));
        assert!(output.stderr.is_empty());
        // Neither a log nor anything else.
        assert_eq!(fs::read_dir(&folder.0)?.count(), 1);
        Ok(())
    }

    #[test]
    fn an_icon_that_cannot_be_drawn_has_a_code_for_it() -> TestResult {
        let folder = Folder::new("no-icon")?;
        for (content, sides, code) in [
            ("<svg", ["48", "77"], 13),
            (&svg(RECT), ["0", "77"], 2),
            (&svg(RECT), ["48", "4096"], 2),
        ] {
            let output = drawing(&folder, content, sides)?.output()?;
            assert_eq!(output.status.code(), Some(code), "{content} {sides:?}");
            assert!(output.stdout.is_empty());
        }
        let output = program(&folder)
            .args(["--draw-icon", "48", "77"])
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        Ok(())
    }

    /// Whatever ends it, the limits or the drawing's own.
    #[test]
    fn an_icon_that_takes_too_much_ends() -> TestResult {
        let folder = Folder::new("much")?;
        let blurs = r#"<filter id="f" x="-9" y="-9" width="20" height="20"><feTurbulence numOctaves="9999999" baseFrequency=".1"/></filter><rect width="16" height="16" filter="url(#f)"/>"#;
        let mut doubled = r#"<g id="g0"><path d="M0 0h1v1z"/></g>"#.to_owned();
        for line in 1..=18 {
            let before = format!(r##"<use xlink:href="#g{}"/>"##, line - 1);
            doubled += &format!(r#"<g id="g{line}">{before}{before}</g>"#);
        }
        for content in [blurs, &doubled] {
            let start = std::time::Instant::now();
            let status = drawing(&folder, &svg(content), ["96", "154"])?
                .stdout(Stdio::null())
                .status()?;
            let seconds = start.elapsed().as_secs_f32();
            println!("{status} after {seconds:.1} s");
            assert!(!status.success());
            assert!(seconds < 20.0, "{seconds}");
        }
        Ok(())
    }

    /// While it waits for room in the pipe, which nobody reads.
    #[test]
    fn the_process_that_draws_is_confined() -> TestResult {
        let folder = Folder::new("confined")?;
        let mut child = drawing(&folder, &svg(RECT), ["96", "1024"])?
            .stdout(Stdio::piped())
            .spawn()?;
        let limits = format!("/proc/{}/limits", child.id());
        let row = |text: &str, name: &str| {
            let line = text.lines().find(|line| line.starts_with(name));
            line.map(|line| {
                line[name.len()..]
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        };
        let mut seen = (None, None);
        for _ in 0..500 {
            let text = fs::read_to_string(&limits)?;
            seen = (row(&text, "Max address space"), row(&text, "Max cpu time"));
            if seen.1.as_deref() == Some("2 2") {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.kill()?;
        child.wait()?;
        assert_eq!(seen.0.as_deref(), Some("536870912 536870912"));
        assert_eq!(seen.1.as_deref(), Some("2 2"));
        Ok(())
    }

    /// Limits that are lower already cannot be raised, and need not be.
    #[test]
    fn an_icon_is_drawn_under_lower_limits() -> TestResult {
        let folder = Folder::new("lower")?;
        let drawing = drawing(&folder, &svg(RECT), ["96", "154"])?;
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                r#"ulimit -t 1 && ulimit -v 262144 && exec "$@""#,
                "sh",
            ])
            .arg(drawing.get_program())
            .args(drawing.get_args())
            .stdout(Stdio::null())
            .status()?;
        assert!(status.success(), "{status}");
        Ok(())
    }

    /// As when the dock was killed before the process could ask to end with it.
    #[test]
    fn nothing_is_drawn_for_nobody() -> TestResult {
        let folder = Folder::new("nobody")?;
        let endless = r#"<filter id="f" x="-9" y="-9" width="20" height="20"><feTurbulence numOctaves="9999999" baseFrequency=".1"/></filter><rect width="16" height="16" filter="url(#f)"/>"#;
        let (reader, writer) = std::io::pipe()?;
        drop(reader);
        let status = drawing(&folder, &svg(endless), ["96", "154"])?
            .stdout(writer)
            .status()?;
        assert_eq!(status.code(), Some(1), "{status}");
        Ok(())
    }

    #[test]
    fn the_process_that_draws_ends_with_its_parent() -> TestResult {
        let folder = Folder::new("orphan")?;
        let drawing = drawing(&folder, &svg(RECT), ["96", "1024"])?;
        let mut parent = Command::new("/bin/sh")
            .args(["-c", r#""$@" & echo $! >&2; wait"#, "sh"])
            .arg(drawing.get_program())
            .args(drawing.get_args())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut id = String::new();
        BufReader::new(parent.stderr.take().ok_or("no stderr")?).read_line(&mut id)?;
        let stat = format!("/proc/{}/stat", id.trim());
        // It then waits for room in the pipe.
        let limits = format!("/proc/{}/limits", id.trim());
        let confined = || {
            fs::read_to_string(&limits).is_ok_and(|text| {
                let mut lines = text.lines();
                lines.any(|line| line.starts_with("Max cpu time") && line.contains(" 2 "))
            })
        };
        for _ in 0..500 {
            if confined() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(confined());
        let running = || fs::read_to_string(&stat).is_ok_and(|text| !text.contains(") Z "));
        assert!(running());
        parent.kill()?;
        parent.wait()?;
        for _ in 0..500 {
            if !running() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err("it is still there".into())
    }
}
