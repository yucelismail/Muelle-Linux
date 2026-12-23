//! What a process says about itself, for windows whose app ID says nothing.
//! It is private to the user and never logged.

use std::{
    fs::{self, File},
    io::Read,
    path::PathBuf,
};

/// Of a command line. The program and its script come first.
const MOST: u64 = 8 * 1024;
const MOST_ARGUMENTS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub exe: PathBuf,
    pub args: Vec<String>,
}

/// `None` if it has ended or belongs to someone else.
pub fn read(pid: u32) -> Option<Process> {
    // The kernel lets only the same user read this one.
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let mut line = Vec::new();
    if let Ok(file) = File::open(format!("/proc/{pid}/cmdline")) {
        // What was read before an error is as good.
        let _ = file.take(MOST).read_to_end(&mut line);
    }
    Some(Process {
        exe,
        args: arguments(&line),
    })
}

/// Each ends with a zero byte. One that is cut off could look like another.
fn arguments(line: &[u8]) -> Vec<String> {
    let whole = line.iter().rposition(|byte| *byte == 0).unwrap_or(0);
    line[..whole]
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .take(MOST_ARGUMENTS)
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn a_process_is_read_with_its_arguments() -> std::io::Result<()> {
        let mut child = Command::new("sleep").arg("100").spawn()?;
        // Until then it is still a copy of this one.
        let started = |process: &Process| process.args.first().is_some_and(|name| name == "sleep");
        let process = (0..200).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            read(child.id()).filter(started)
        });
        child.kill()?;
        child.wait()?;
        let process = process.ok_or(std::io::ErrorKind::NotFound)?;
        assert_eq!(process.args, ["sleep", "100"]);
        assert!(process.exe.is_absolute());
        assert_eq!(read(child.id()), None);
        // That of another user, unless the tests run as root.
        if fs::read_link("/proc/1/exe").is_err() {
            assert_eq!(read(1), None);
        }
        Ok(())
    }

    #[test]
    fn an_argument_that_is_cut_off_does_not_count() {
        assert_eq!(arguments(b"a\0b c\0--file=x"), ["a", "b c"]);
        assert_eq!(arguments(b"a\0\0\xff\0"), ["a", "\u{FFFD}"]);
        assert_eq!(arguments(&b"a\0".repeat(100)).len(), MOST_ARGUMENTS);
        assert!(arguments(b"").is_empty() && arguments(b"abc").is_empty());
    }
}
