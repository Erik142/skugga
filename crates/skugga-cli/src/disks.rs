//! The disks of this computer: their list, the backup of one, and the restore to one.

#[cfg(not(windows))]
#[path = "disks/other.rs"]
mod system;
#[cfg(windows)]
#[path = "disks/windows.rs"]
mod system;
#[cfg(any(windows, test))]
mod text;

use skugga_engine::restore::TargetNotice;

pub(crate) use system::{back_up, list, restore};

/// Which disk a backup is restored to, and how. As in the engine's `DiskRestore`.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only Windows has disks to restore to")
)]
pub(crate) struct DiskTarget<'a> {
    /// The one that Windows gives the disk.
    pub(crate) number: u32,
    pub(crate) overwrite: bool,
    pub(crate) read_back: bool,
    pub(crate) notice: &'a dyn Fn(&TargetNotice),
}
