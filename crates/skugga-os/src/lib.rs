//! The calls into the operating system that `std` does not offer. This is the only crate of the
//! workspace with `unsafe` code.

#![deny(unsafe_op_in_unsafe_fn)]

use std::fs::File;
use std::io;
use std::path::PathBuf;

#[cfg(any(windows, test))]
mod answer;
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(any(windows, test))]
mod drive;
#[cfg(any(windows, test))]
mod file_id;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use answer::{BitmapPiece, NtfsVolume};
#[cfg(windows)]
pub use file_id::FileId;
#[cfg(windows)]
pub use windows::{
    Volume, allocated_size, allow_reads_after_the_clusters, change_time, computer_name,
    create_admin_file, create_admin_folder, create_image, disk, file_id, file_system, final_path,
    is_administrator, is_volume_dirty, link_count, lock_disk, ntfs_volume, offline, page_files,
    program_data, rights, set_sparse, shared_folder, system_partition, volume, volume_bitmap,
    volume_disks, volume_extents, volume_length, volume_names, volume_path, windows_folder,
};

/// What a disk of Windows says about itself. `None` means that the disk has no such thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskDescription {
    /// A `STORAGE_BUS_TYPE`.
    pub bus_type: i32,
    pub serial_number: Option<String>,
    pub model: Option<String>,
}

/// In bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskGeometry {
    pub size: u64,
    pub sector_size: u32,
}

/// The partition table of a disk. A disk without one has neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiskLayout {
    /// The disk GUID as it is in memory. Only a disk with a GPT has one.
    pub guid: Option<[u8; 16]>,
    /// Also those of unused entries.
    pub partitions: Vec<PartitionType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionType {
    /// The GUID as a number with the same digits as its text.
    Gpt(u128),
    Mbr(u8),
}

/// A part of a volume, in bytes from the start of its disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeExtent {
    pub disk: u32,
    pub offset: u64,
    pub len: u64,
}

/// A file with content of a virtual disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackingImage {
    pub path: PathBuf,
    /// How many further files this one is based on. The one with the most belongs to the disk
    /// itself, and the others are its parents.
    pub ancestors: u32,
}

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
