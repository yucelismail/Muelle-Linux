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
        os::unix::fs::MetadataExt,
        path::PathBuf,
        process::Command,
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
}
