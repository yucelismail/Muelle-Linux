//! Runs the built program the way a session would.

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
    };

    use super::{TestResult, program};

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
        let mut command = program();
        command
            .env("XDG_STATE_HOME", &folder.0)
            .env("XDG_CURRENT_DESKTOP", "KDE")
            .env_remove("JOURNAL_STREAM");
        if let Some(stream) = journal(&file.metadata()?) {
            command.env("JOURNAL_STREAM", stream);
        }
        assert!(command.stderr(file).status()?.success());
        Ok((
            fs::read_to_string(folder.0.join("muelle/muelle.log"))?,
            fs::read_to_string(errors)?,
        ))
    }

    #[test]
    fn the_start_is_logged_in_the_state_folder_only() -> TestResult {
        let folder = Folder::new("file")?;
        let (log, errors) = run(&folder, |_| None)?;
        let text = format!(
            " process started, version {}; desktop KDE\n",
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(log.len(), "2026-01-02 03:04:05.006".len() + text.len());
        assert!(log.ends_with(&text), "{log}");
        assert_eq!(errors, "");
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
        Ok(())
    }

    #[test]
    fn an_inherited_journal_variable_is_not_enough() -> TestResult {
        let folder = Folder::new("inherited")?;
        let (_, errors) = run(&folder, |file| {
            Some(format!("{}:{}", file.dev(), file.ino() + 1))
        })?;
        assert_eq!(errors, "");
        Ok(())
    }

    #[test]
    fn an_empty_desktop_name_is_logged_as_unknown() -> TestResult {
        let folder = Folder::new("desktop")?;
        let output = program()
            .env("XDG_STATE_HOME", &folder.0)
            .env("XDG_CURRENT_DESKTOP", "")
            .env_remove("JOURNAL_STREAM")
            .output()?;
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stderr)?, "");
        let log = fs::read_to_string(folder.0.join("muelle/muelle.log"))?;
        assert!(log.ends_with("; desktop ?\n"), "{log}");
        Ok(())
    }

    #[test]
    fn arguments_are_refused() -> TestResult {
        let folder = Folder::new("arguments")?;
        let output = program()
            .arg("--quit")
            .env("XDG_STATE_HOME", &folder.0)
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(String::from_utf8(output.stderr)?, "usage: muelle-linux\n");
        assert!(!folder.0.join("muelle").exists());
        Ok(())
    }

    #[test]
    fn arguments_are_refused_when_stderr_cannot_be_written() -> TestResult {
        let folder = Folder::new("full")?;
        let status = program()
            .arg("--quit")
            .env("XDG_STATE_HOME", &folder.0)
            .stderr(File::options().write(true).open("/dev/full")?)
            .status()?;
        assert_eq!(status.code(), Some(2));
        Ok(())
    }
}
