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
pub use windows::{
    Volume, allocated_size, change_time, create_admin_file, create_admin_folder, file_id,
    link_count, program_data, rights, set_sparse, volume,
};

/// Who may do what with a file or folder of Windows. Users are the text of a SID (`S-1-...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rights {
    /// Can always change the list.
    pub owner: String,
    /// `None` if there is no access list, which allows everything to everyone.
    pub entries: Option<Vec<AccessEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessEntry {
    /// `mask` is a Windows `ACCESS_MASK`. May apply only to what is made in a folder later.
    Allow {
        who: String,
        mask: u32,
    },
    Deny,
    /// A kind that is not understood. It may allow something.
    Other,
}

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
