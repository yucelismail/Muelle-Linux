//! Reports whether processes run elevated, as the dock decides it.
//! Usage: spike_elevated <pid> [pid...]

#[cfg(windows)]
use muelle_shell::launcher::process_is_elevated;

#[cfg(windows)]
fn main() {
    for pid in std::env::args()
        .skip(1)
        .filter_map(|arg| arg.parse::<u32>().ok())
    {
        println!("{pid}: elevated={}", process_is_elevated(pid));
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("spike_elevated runs on Windows only.");
    std::process::exit(1);
}
