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
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::{
        OnceLock,
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

use chrono::{DateTime, Local, TimeZone};
use muelle_xdg::BaseDirs;

/// Past this size the log becomes `muelle.old.log` and starts again, so
/// it never holds more than twice this.
const LIMIT: u64 = 256 * 1024;
const LINE_LIMIT: usize = 4096;
const FLUSH_LIMIT: Duration = Duration::from_millis(150);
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
                let echo = echoes();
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
        let _ = writer.try_send(Message::Line(Local::now(), clean(text)));
    }
}

/// Whether the lines also go to stderr.
pub fn echoes() -> bool {
    io::stderr().is_terminal() || stderr_is_journal()
}

/// Best-effort drain at process exit, with a fixed upper bound.
pub fn flush() {
    if let Some(Some(writer)) = WRITER.get() {
        drain(writer);
    }
}

/// Whether everything queued before was written in time. Unlike a line, the
/// request waits for room in a full queue.
fn drain(writer: &SyncSender<Message>) -> bool {
    let deadline = Instant::now() + FLUSH_LIMIT;
    let (done, wait) = mpsc::channel();
    let mut message = Message::Flush(done);
    while let Err(error) = writer.try_send(message) {
        match error {
            TrySendError::Full(back) if Instant::now() < deadline => message = back,
            _ => return false,
        }
        thread::sleep(Duration::from_millis(1));
    }
    wait.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .is_ok()
}

/// One line of bounded length. Text from outside, such as a window title,
/// must not start a new record or send escape sequences to a terminal.
pub fn clean(text: &str) -> String {
    text[..text.floor_char_boundary(LINE_LIMIT)].replace(char::is_control, " ")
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
    let mut _lock = None;
    if let Some(folder) = path.parent() {
        // 0700 is what the base directory specification asks for.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        // Two processes at the limit would both rotate, and the second would
        // replace the full backup. The log is still written where the file
        // system has no locks.
        _lock = File::open(folder)
            .and_then(|folder| folder.lock().map(|()| folder))
            .ok();
    }
    if fs::metadata(path).is_ok_and(|meta| meta.len() + record.len() as u64 > LIMIT) {
        fs::rename(path, path.with_extension("old.log"))?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?
        .write_all(record.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Barrier};

    use chrono::{FixedOffset, NaiveDate};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = env::temp_dir().join(format!("muelle-log-{name}-{}", std::process::id()));
            // Left by a killed run with the same process ID.
            let _ = fs::remove_dir_all(&path);
            Self(path)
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
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o600);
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
    fn writers_at_the_limit_rotate_once_and_lose_nothing() -> TestResult {
        const WRITERS: usize = 8;
        let folder = Folder::new("writers");
        let path = folder.0.join("muelle.log");
        let old = folder.0.join("muelle.old.log");
        let now = time().ok_or("time")?;
        fs::create_dir_all(&folder.0)?;
        for _ in 0..50 {
            fs::write(&path, "a".repeat(LIMIT as usize))?;
            let start = Barrier::new(WRITERS);
            thread::scope(|scope| {
                for _ in 0..WRITERS {
                    scope.spawn(|| {
                        start.wait();
                        write_record(&path, &now, "x")
                    });
                }
            });
            assert_eq!(fs::read_to_string(&path)?.lines().count(), WRITERS);
            assert_eq!(fs::metadata(&old)?.len(), LIMIT);
        }
        Ok(())
    }

    #[test]
    fn a_full_queue_is_drained_too() -> TestResult {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.try_send(Message::Line(Local::now(), String::new()))?;
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            for message in receiver {
                if let Message::Flush(done) = message {
                    let _ = done.send(());
                }
            }
        });
        assert!(drain(&sender));
        drop(sender);
        writer.join().map_err(|_| "writer")?;
        Ok(())
    }

    #[test]
    fn a_stuck_writer_does_not_hold_the_exit() -> TestResult {
        let (sender, _receiver) = mpsc::sync_channel(1);
        let start = Instant::now();
        // First with room for the request, then with a full queue.
        assert!(!drain(&sender));
        assert!(!drain(&sender));
        assert!(start.elapsed() >= FLUSH_LIMIT * 2);
        assert!(start.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        assert_eq!(clean("short"), "short");
        assert_eq!(clean(&"a".repeat(LINE_LIMIT + 1)).len(), LINE_LIMIT);
        assert_eq!(clean(&"€".repeat(LINE_LIMIT)).len(), LINE_LIMIT - 1);
    }

    #[test]
    fn control_characters_become_spaces() {
        assert_eq!(clean("a\r\nb\u{1b}[31mc\u{9b}d ş"), "a  b [31mc d ş");
    }
}
