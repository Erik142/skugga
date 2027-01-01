//! Which file system a partition holds, and which parts of it are used.

use std::ops::Range;

use skugga_format::gpt::SectorSize;

use crate::Error;
use crate::ntfs::volume::Failure;
use crate::signature;
use crate::source::{BlockSource, read_range};

pub use crate::ntfs::bitmap::UsedClusters;
pub use crate::ntfs::boot::NtfsBoot;

pub(crate) const BOOT_SECTOR_LEN: u64 = 512;
const OEM_ID: Range<usize> = 3..11;
/// Reasons to store everything.
pub(crate) const NOT_NTFS: &str = "the partition has no valid NTFS boot sector";
pub(crate) const VOLUME_SET_MEMBER: &str =
    "the partition is marked as a member of a software RAID or LVM";
const NTFS_ID: &[u8] = b"NTFS    ";

/// The file system of a partition, as its boot sector states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSystem {
    Ntfs(NtfsBoot),
    /// An NTFS boot sector with impossible sizes.
    InvalidNtfs,
    /// The content is encrypted.
    BitLocker,
    /// Anything else.
    Unknown,
}

impl FileSystem {
    /// `partition` is its position in the source, in bytes.
    pub fn probe(source: &dyn BlockSource, partition: Range<u64>) -> Result<Self, Error> {
        let sector = read_boot_sector(source, &partition)?;
        Ok(sector.map_or(Self::Unknown, |sector| Self::identify(&sector)))
    }

    /// `sector` has `BOOT_SECTOR_LEN` bytes.
    pub(crate) fn identify(sector: &[u8]) -> Self {
        match &sector[OEM_ID] {
            NTFS_ID => NtfsBoot::parse(sector).map_or(Self::InvalidNtfs, Self::Ntfs),
            b"-FVE-FS-" => Self::BitLocker,
            _ => Self::Unknown,
        }
    }
}

/// Which parts of a partition have to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allocation {
    /// Only these clusters.
    Used(UsedClusters),
    /// Everything, because there is no allocation data that can be trusted.
    AllUsed { reason: &'static str },
}

impl Allocation {
    /// `partition` is its position in the source, in bytes, and `sector_size` that of the disk.
    ///
    /// A failed read is an error and never leads to [`Allocation::AllUsed`].
    pub fn read(
        source: &dyn BlockSource,
        partition: Range<u64>,
        sector_size: SectorSize,
    ) -> Result<Self, Error> {
        let not_ntfs = Self::AllUsed { reason: NOT_NTFS };
        let Some(sector) = read_boot_sector(source, &partition)? else {
            return Ok(not_ntfs);
        };
        if &sector[OEM_ID] != NTFS_ID {
            return Ok(not_ntfs);
        }
        if signature::is_volume_set_member(source, &partition)? {
            return Ok(Self::AllUsed {
                reason: VOLUME_SET_MEMBER,
            });
        }
        match UsedClusters::read(source, &partition, &sector, sector_size) {
            Ok(used) => Ok(Self::Used(used)),
            Err(Failure::Doubt(reason)) => Ok(Self::AllUsed { reason }),
            Err(Failure::Read(error)) => Err(error),
        }
    }
}

/// Returns `None` if the partition is too short to have one.
fn read_boot_sector(
    source: &dyn BlockSource,
    partition: &Range<u64>,
) -> Result<Option<Vec<u8>>, Error> {
    if partition.end.saturating_sub(partition.start) < BOOT_SECTOR_LEN {
        return Ok(None);
    }
    read_range(source, partition.start..partition.start + BOOT_SECTOR_LEN).map(Some)
}
