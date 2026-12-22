use std::fs;

use super::*;

const SOON: Duration = Duration::from_secs(20);

fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script);
    command
}

fn run(script: &str, expected: usize) -> Result<Vec<u8>, Failure> {
    collect(shell(script), expected, SOON, &AtomicBool::new(false))
}

#[test]
fn all_of_the_output_is_taken() {
    assert!(matches!(run("printf abcd", 4), Ok(bytes) if bytes == b"abcd"));
    // More than a pipe holds.
    let long = run("/usr/bin/head -c 300000 /dev/zero", 300_000);
    assert!(matches!(long, Ok(bytes) if bytes.len() == 300_000));
}

#[test]
fn output_of_another_length_is_a_failure() {
    for script in ["printf abc", "printf abcde", ":", "exec /usr/bin/yes"] {
        assert!(matches!(run(script, 4), Err(Failure::Output)), "{script}");
    }
}

#[test]
fn how_it_ended_is_told() {
    for (index, reason) in REASONS.into_iter().enumerate() {
        let script = format!("printf abcd; exit {}", usize::from(FIRST_REASON) + index);
        let result = run(&script, 4);
        assert!(matches!(result, Err(Failure::Refused(told)) if told == reason));
    }
    for script in [
        "printf abcd; exit 1",
        "exit 9",
        "exit 14",
        "printf abcd; kill -9 $$",
    ] {
        assert!(matches!(run(script, 4), Err(Failure::Ended(_))), "{script}");
    }
    let missing = Command::new("/nonexistent/program");
    let result = collect(missing, 4, SOON, &AtomicBool::new(false));
    assert!(matches!(result, Err(Failure::Process(_))));
}

/// Whether it writes nothing, all of it or closes its output first.
#[test]
fn one_that_does_not_end_is_ended() {
    for script in [
        "exec /usr/bin/sleep 60",
        "printf abcd; exec /usr/bin/sleep 60",
        "exec >&-; exec /usr/bin/sleep 60",
    ] {
        let start = Instant::now();
        let never = AtomicBool::new(false);
        let result = collect(shell(script), 4, Duration::from_millis(250), &never);
        assert!(matches!(result, Err(Failure::Late)), "{script}");
        assert!(start.elapsed() >= Duration::from_millis(250));
        assert!(start.elapsed() < SOON / 2);
    }
}

#[test]
fn a_request_to_stop_is_seen_while_waiting() {
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let waiting = scope.spawn(|| collect(shell("exec /usr/bin/sleep 60"), 4, SOON, &stop));
        thread::sleep(Duration::from_millis(50));
        let asked = Instant::now();
        stop.store(true, Ordering::Relaxed);
        assert!(matches!(waiting.join(), Ok(Err(Failure::Stopped))));
        assert!(asked.elapsed() < SOON / 2);
    });
}

/// By then it has been waited for, so not even a zombie has its ID.
#[test]
fn nothing_is_left_of_it() -> io::Result<()> {
    let note = std::env::temp_dir().join(format!("muelle-process-{}", std::process::id()));
    let script = format!("echo $$ >'{}'; exec /usr/bin/sleep 60", note.display());
    let never = AtomicBool::new(false);
    let result = collect(shell(&script), 4, Duration::from_millis(500), &never);
    let id = fs::read_to_string(&note)?;
    fs::remove_file(&note)?;
    assert!(matches!(result, Err(Failure::Late)));
    assert!(!Path::new("/proc").join(id.trim()).exists());
    Ok(())
}

#[test]
fn it_has_an_empty_environment_and_no_input() {
    let script = "cat; /usr/bin/env | /usr/bin/grep -v -e ^PWD= -e ^SHLVL= -e ^_=; pwd";
    assert!(matches!(run(script, 2), Ok(bytes) if bytes == b"/\n"));
}

/// Before there is room made for the pixels, or a process.
#[test]
fn sides_no_icon_has_are_not_asked_for() {
    for sides in [(0, 48), (48, LARGEST + 1), (usize::MAX, usize::MAX)] {
        let result = request(Path::new("/"), sides, &AtomicBool::new(false));
        assert!(matches!(result, Err(Failure::Process(_))), "{sides:?}");
    }
}

#[test]
fn only_sides_of_icons_are_accepted() {
    for (text, expected) in [
        ("1", Some(1)),
        ("1024", Some(1024)),
        ("0", None),
        ("1025", None),
        ("-1", None),
        ("", None),
        ("48x", None),
    ] {
        assert_eq!(side(OsStr::new(text)), expected, "{text}");
    }
}
