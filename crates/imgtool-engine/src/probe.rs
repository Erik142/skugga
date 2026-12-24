//! Which file system a partition holds.

use std::ops::Range;

use crate::Error;
use crate::source::{BlockSource, read_range};

pub use crate::ntfs::boot::NtfsBoot;

const BOOT_SECTOR_LEN: u64 = 512;
const OEM_ID: Range<usize> = 3..11;

/// The file system of a partition, as its boot sector states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSystem {
    Ntfs(NtfsBoot),
    /// The content is encrypted.
    BitLocker,
    /// Anything else, including an NTFS boot sector with impossible sizes.
    Unknown,
}

impl FileSystem {
    /// `partition` is its position in the source, in bytes.
    pub fn probe(source: &dyn BlockSource, partition: Range<u64>) -> Result<Self, Error> {
        if partition.end.saturating_sub(partition.start) < BOOT_SECTOR_LEN {
            return Ok(Self::Unknown);
        }
        let sector = read_range(source, partition.start..partition.start + BOOT_SECTOR_LEN)?;
        Ok(match &sector[OEM_ID] {
            b"NTFS    " => NtfsBoot::parse(&sector).map_or(Self::Unknown, Self::Ntfs),
            b"-FVE-FS-" => Self::BitLocker,
            _ => Self::Unknown,
        })
    }
}
