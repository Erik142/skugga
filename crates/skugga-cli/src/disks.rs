//! The disks of this computer: their list, and the backup of one.

#[cfg(not(windows))]
#[path = "disks/other.rs"]
mod system;
#[cfg(windows)]
#[path = "disks/windows.rs"]
mod system;
#[cfg(any(windows, test))]
mod text;

pub(crate) use system::{back_up, list};
