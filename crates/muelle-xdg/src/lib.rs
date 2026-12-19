//! freedesktop.org file formats and folders, without any system library.
//!
//! Everything here only reads files and environment variables, so it compiles
//! and is tested on every system. Only the Linux dock uses it.

pub mod applications;
pub mod dirs;
pub mod entry;
pub mod exec;
pub mod locale;

pub use applications::installed;
pub use dirs::BaseDirs;
pub use entry::{DesktopAction, DesktopEntry, EntryError};
pub use exec::{CommandLine, ExecError, Target};
pub use locale::Locale;
