//! The disks of a running Windows. As the source of a backup: reading them, snapshots (VSS) of their
//! volumes, and the state of BitLocker on those. As the target of a restore: writing those that the
//! write guard accepts. Empty on other systems.

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(all(windows, feature = "delete-snapshots", not(debug_assertions)))]
compile_error!("`delete-snapshots` is for tests, and never for a release");

#[cfg(any(windows, test))]
mod answers;
#[cfg(windows)]
mod bitlocker;
#[cfg(all(windows, feature = "delete-snapshots"))]
mod deletion;
#[cfg(windows)]
mod device;
#[cfg(windows)]
mod disk;
#[cfg(windows)]
mod ffi;
#[cfg(any(windows, test))]
mod pool;
#[cfg(windows)]
mod snapshot;
#[cfg(windows)]
mod target;
#[cfg(windows)]
pub mod vss;

#[cfg(all(windows, feature = "delete-snapshots"))]
pub use deletion::vss_delete_snapshot;
#[cfg(windows)]
pub use device::{Devices, Opened};
#[cfg(windows)]
pub use disk::{WindowsDisk, disk_numbers, file_system};
#[cfg(windows)]
pub use snapshot::VssSnapshots;
#[cfg(windows)]
pub use target::WindowsTarget;
