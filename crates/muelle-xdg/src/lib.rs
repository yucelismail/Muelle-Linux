//! freedesktop.org file formats and folders, without any system library.
//!
//! Everything here only reads files and environment variables, so it compiles
//! and is tested on every system. Only the Linux dock uses it.

pub mod applications;
pub mod defaults;
pub mod dirs;
pub mod entry;
pub mod exec;
mod files;
mod gettext;
pub mod icons;
pub mod locale;
pub mod matcher;

pub use applications::installed;
pub use dirs::BaseDirs;
pub use entry::{DesktopAction, DesktopEntry, EntryError};
pub use exec::{CommandLine, ExecError, Target};
pub use icons::{IconDirs, IconLookup};
pub use locale::Locale;
pub use matcher::{AppMatcher, Match, Rule, Window};
