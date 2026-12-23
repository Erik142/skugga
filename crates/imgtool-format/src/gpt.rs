//! GUID partition tables, as found on a disk and in the raw extents of a manifest.
//!
//! This parser performs no I/O. To find the tables on a disk, read [`Header::primary_range`],
//! then [`Header::backup_range`], then the [`Header::extent`] of both. [`Gpt::parse`] needs
//! only those two extents.

mod crc32;
mod header;

use std::ops::Range;

pub use header::Header;

use crate::FormatError;
use crate::bytes::Reader;
use crate::manifest::{Guid, RawExtent};

/// Largest accepted table, from the start of its extent to the end.
pub const MAX_TABLE_LEN: u64 = 1 << 20;

/// Why partition tables were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GptError {
    /// The tables may be valid, but a manifest cannot hold them.
    #[error("not supported by this version: {what}")]
    Unsupported { what: &'static str },
    #[error("the {table} partition table is invalid: {detail}")]
    Invalid {
        table: TableCopy,
        detail: &'static str,
    },
}

/// Which of the two partition tables is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TableCopy {
    /// Includes the protective MBR.
    #[error("primary")]
    Primary,
    #[error("backup")]
    Backup,
    /// They disagree.
    #[error("primary or backup")]
    Both,
}

/// A logical sector size that a GPT disk can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SectorSize {
    B512 = 512,
    B4096 = 4096,
}

impl SectorSize {
    pub const ALL: [Self; 2] = [Self::B512, Self::B4096];

    /// Accepts a size in bytes.
    pub fn new(bytes: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|size| size.bytes() == bytes)
    }

    pub const fn bytes(self) -> u32 {
        self as u32
    }
}

/// The disk that the tables describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSize {
    pub sector_size: SectorSize,
    /// In bytes.
    pub len: u64,
}

impl DiskSize {
    fn sector_len(self) -> u64 {
        self.sector_size.bytes().into()
    }

    /// The bytes of one sector, or `None` if it is not completely on the disk.
    fn sector(self, lba: u64) -> Option<Range<u64>> {
        let start = lba.checked_mul(self.sector_len())?;
        let end = start.checked_add(self.sector_len())?;
        (end <= self.len).then_some(start..end)
    }
}

/// A used entry of the partition table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    /// Position in the entry array, from 1.
    pub number: u32,
    pub type_guid: Guid,
    pub guid: Guid,
    pub attributes: u64,
    pub first_lba: u64,
    /// In bytes.
    pub len: u64,
    /// UTF-16LE, which is not guaranteed to be valid text.
    pub name: [u8; 72],
}

/// The content of the partition tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpt {
    pub sector_size: SectorSize,
    pub disk_guid: Guid,
    /// By ascending number.
    pub partitions: Vec<Partition>,
}

impl Gpt {
    /// Parses the two raw extents of a disk. Their position must be the one that the headers
    /// state.
    pub fn parse(
        disk: DiskSize,
        primary: &RawExtent,
        backup: &RawExtent,
    ) -> Result<Self, GptError> {
        let sector_len = disk.sector_size.bytes() as usize;
        let invalid = |table, detail| GptError::Invalid { table, detail };

        let sector = primary.bytes.get(sector_len..).unwrap_or_default();
        let primary_header = Header::parse_primary(disk, sector)?;
        let entries = primary_header.entries(primary)?;

        let sector_start = backup.bytes.len().saturating_sub(sector_len);
        let backup_header = primary_header.parse_backup(disk, &backup.bytes[sector_start..])?;
        backup_header.entries(backup)?;

        let partitions = primary_header
            .split_entries(entries)
            .zip(1..)
            .filter_map(|(entry, number)| partition(entry, number, disk).transpose())
            .collect::<Result<_, _>>()
            .map_err(|detail| invalid(TableCopy::Primary, detail))?;
        Ok(Self {
            sector_size: disk.sector_size,
            disk_guid: primary_header.disk_guid(),
            partitions,
        })
    }
}

/// Returns `None` for an unused entry.
fn partition(entry: &[u8], number: u32, disk: DiskSize) -> Result<Option<Partition>, &'static str> {
    let cut_off = |_: FormatError| "partition entry is cut off";
    let mut reader = Reader::new(entry);
    let type_guid = reader.array().map_err(cut_off)?;
    if type_guid == [0; 16] {
        return Ok(None);
    }
    let guid = reader.array().map_err(cut_off)?;
    let first_lba = reader.u64().map_err(cut_off)?;
    let last_lba = reader.u64().map_err(cut_off)?;
    let len = last_lba
        .checked_sub(first_lba)
        .and_then(|sectors| sectors.checked_add(1)?.checked_mul(disk.sector_len()))
        .ok_or("partition has an impossible length")?;
    Ok(Some(Partition {
        number,
        type_guid,
        guid,
        attributes: reader.u64().map_err(cut_off)?,
        first_lba,
        len,
        name: reader.array().map_err(cut_off)?,
    }))
}

#[cfg(test)]
mod tests;
