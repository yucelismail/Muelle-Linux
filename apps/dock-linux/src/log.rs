//! A small log in the user's state folder, with the format, names and limits
//! of the Windows one (`muelle-shell/src/log.rs`). Nothing is written while
//! the dock is idle.
//!
//! Lines also go to stderr when it is the systemd journal or a terminal.
//! Otherwise they do not: a dock started by the desktop's autostart may have
//! stderr in a file such as `~/.xsession-errors`, which has no size limit.

use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, IsTerminal, Write},
    os::{
        fd::AsFd,
        unix::fs::{DirBuilderExt, MetadataExt},
    },
    path::Path,
    sync::{
        OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

use chrono::{DateTime, Local, TimeZone};
use muelle_xdg::BaseDirs;

/// Past this size the log becomes `muelle.old.log` and starts again, so
/// it never holds more than twice this.
const LIMIT: u64 = 256 * 1024;
const LINE_LIMIT: usize = 4096;
static WRITER: OnceLock<Option<SyncSender<Message>>> = OnceLock::new();

enum Message {
    Line(DateTime<Local>, String),
    Flush(mpsc::Sender<()>),
}

/// Queues diagnostic output. A slow disk or a full queue never holds the UI.
pub fn line(text: &str) {
    let writer = WRITER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel(64);
        thread::Builder::new()
            .name("muelle-log".into())
            .spawn(move || {
                let path = BaseDirs::from_env().state_home.join("muelle/muelle.log");
                let echo = io::stderr().is_terminal() || stderr_is_journal();
                for message in receiver {
                    match message {
                        Message::Line(now, text) => {
                            if echo {
                                // Not `eprintln!`: it panics when stderr is gone.
                                let _ = writeln!(io::stderr(), "muelle: {text}");
                            }
                            let _ = write_record(&path, &now, &text);
                        }
                        Message::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .ok()
            .map(|_| sender)
    });
    if let Some(writer) = writer {
        let _ = writer.try_send(Message::Line(Local::now(), shorten(text).to_owned()));
    }
}

/// Best-effort drain at process exit, with a fixed upper bound.
pub fn flush() {
    if let Some(Some(writer)) = WRITER.get() {
        let (done, wait) = mpsc::channel();
        if writer.try_send(Message::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_millis(150));
        }
    }
}

fn shorten(text: &str) -> &str {
    &text[..text.floor_char_boundary(LINE_LIMIT)]
}

/// systemd sets `JOURNAL_STREAM` to the device and inode of the stream it
/// connected. Children inherit the variable even when their stderr goes
/// elsewhere, so systemd.exec(5) asks to compare it with the real one.
fn stderr_is_journal() -> bool {
    let Ok(stream) = env::var("JOURNAL_STREAM") else {
        return false;
    };
    io::stderr()
        .as_fd()
        .try_clone_to_owned()
        .and_then(|stderr| File::from(stderr).metadata())
        .is_ok_and(|meta| stream == format!("{}:{}", meta.dev(), meta.ino()))
}

fn write_record<Zone: TimeZone>(path: &Path, now: &DateTime<Zone>, text: &str) -> io::Result<()> {
    let record = format!(
        "{} {text}\n",
        now.naive_local().format("%Y-%m-%d %H:%M:%S%.3f")
    );
    if let Some(folder) = path.parent() {
        // 0700 is what the base directory specification asks for.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    if fs::metadata(path).is_ok_and(|meta| meta.len() + record.len() as u64 > LIMIT) {
        fs::rename(path, path.with_extension("old.log"))?;
    }
    // One write, so a second process cannot split the line.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(record.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::{FixedOffset, NaiveDate};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            Self(env::temp_dir().join(format!("muelle-log-{name}-{}", std::process::id())))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn time() -> Option<DateTime<FixedOffset>> {
        NaiveDate::from_ymd_opt(2026, 1, 2)?
            .and_hms_milli_opt(3, 4, 5, 6)?
            .and_local_timezone(FixedOffset::east_opt(3 * 3600)?)
            .single()
    }

    #[test]
    fn a_record_has_the_windows_format_in_local_time() -> TestResult {
        let folder = Folder::new("format");
        let path = folder.0.join("state/muelle/muelle.log");
        let now = time().ok_or("time")?;
        write_record(&path, &now, "one")?;
        write_record(&path, &now, "two")?;
        assert_eq!(
            fs::read_to_string(&path)?,
            "2026-01-02 03:04:05.006 one\n2026-01-02 03:04:05.006 two\n"
        );
        let mode = fs::metadata(path.parent().ok_or("parent")?)?.mode();
        assert_eq!(mode & 0o777, 0o700);
        Ok(())
    }

    #[test]
    fn rotation_replaces_the_previous_backup_and_bounds_both_files() -> TestResult {
        let folder = Folder::new("rotation");
        let path = folder.0.join("muelle.log");
        let old = folder.0.join("muelle.old.log");
        let now = time().ok_or("time")?;
        let message = "a".repeat(LINE_LIMIT);
        write_record(&path, &now, "first")?;
        for _ in 0..200 {
            write_record(&path, &now, &message)?;
        }
        assert!(fs::metadata(&path)?.len() <= LIMIT);
        assert!(fs::metadata(&old)?.len() <= LIMIT);
        assert!(!fs::read_to_string(&old)?.contains("first"));
        assert_eq!(fs::read_dir(&folder.0)?.count(), 2);
        Ok(())
    }

    #[test]
    fn a_file_of_exactly_the_limit_is_not_rotated() -> TestResult {
        let folder = Folder::new("limit");
        let path = folder.0.join("muelle.log");
        let old = folder.0.join("muelle.old.log");
        let now = time().ok_or("time")?;
        fs::create_dir_all(&folder.0)?;
        let record = "2026-01-02 03:04:05.006 x\n".len();
        fs::write(&path, "a".repeat(LIMIT as usize - record))?;
        write_record(&path, &now, "x")?;
        assert_eq!(fs::metadata(&path)?.len(), LIMIT);
        assert!(!old.exists());
        write_record(&path, &now, "x")?;
        assert_eq!(fs::metadata(&path)?.len(), record as u64);
        assert_eq!(fs::metadata(&old)?.len(), LIMIT);
        Ok(())
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        assert_eq!(shorten("short"), "short");
        assert_eq!(shorten(&"a".repeat(LINE_LIMIT + 1)).len(), LINE_LIMIT);
        assert_eq!(shorten(&"€".repeat(LINE_LIMIT)).len(), LINE_LIMIT - 1);
    }
}
