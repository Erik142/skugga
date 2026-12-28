//! The calls into the operating system that `std` does not offer. This is the only crate of the
//! workspace with `unsafe` code.

#![deny(unsafe_op_in_unsafe_fn)]

use std::fs::File;
use std::io;

#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(any(windows, test))]
mod file_id;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use file_id::FileId;
#[cfg(windows)]
pub use windows::{Volume, allocated_size, change_time, file_id, link_count, set_sparse, volume};

/// Flushes a file or a directory to stable storage.
///
/// On macOS `std` asks the drive to empty its cache (`F_FULLFSYNC`), which some file systems and
/// SMB servers do not support. There `fsync` is used instead, which hands the data to the server
/// or the drive, but does not wait for a drive to write out its own cache.
pub fn flush(file: &File) -> io::Result<()> {
    let result = file.sync_all();
    #[cfg(target_vendor = "apple")]
    let result = apple::or_fsync(result, file);
    result
}

/// Removes the access control entries that a new file or directory inherited, so that its mode
/// alone says who has access. Does nothing on other systems than macOS.
pub fn remove_acl(file: &File) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    apple::remove_acl(file)?;
    #[cfg(not(target_vendor = "apple"))]
    let _ = file;
    Ok(())
}
