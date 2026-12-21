//! Muelle for Linux. For now only the skeleton: it writes a line to the log
//! and ends. The dock's window comes in Phase 2 (plan-linux.md §11).

#[cfg(target_os = "linux")]
mod log;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use std::io::Write;

    if std::env::args_os().len() > 1 {
        // Not `eprintln!`: it panics, and changes the exit code, when stderr
        // cannot be written.
        let _ = writeln!(std::io::stderr(), "usage: muelle-linux");
        return std::process::ExitCode::from(2);
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "?".to_owned());
    log::line(&format!(
        "process started, version {}; desktop {desktop}",
        env!("CARGO_PKG_VERSION")
    ));
    log::flush();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only");
    std::process::exit(1);
}
