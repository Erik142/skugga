//! GUID partition tables, as found on a disk and in the raw extents of a manifest.
//!
//! This parser performs no I/O. To find the tables on a disk, read [`Header::primary_range`],
//! then [`Header::backup_range`], then the [`Header::extent`] of both. [`Gpt::parse`] needs
//! only those two extents.

mod crc32;
mod header;
mod mbr;

use std::ops::Range;

pub use header::Header;
pub use mbr::Mbr;

use crate::FormatError;
use crate::bytes::Reader;
use crate::manifest::{Guid, RawExtent};

/// Type of a Microsoft reserved partition, E3C9E316-0B5C-4DB8-817D-F92DF00215AE.
pub const MICROSOFT_RESERVED: Guid = [
    0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE,
];

/// Largest accepted table, from the start of its extent to the end.
pub const MAX_TABLE_LEN: u64 = 1 << 20;
/// Limits of a manifest (`docs/format.md` section 12).
pub(crate) const MAX_PARTITIONS: usize = 128;
pub(crate) const MAX_PARTITION_LEN: u64 = 64 << 40;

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

impl GptError {
    /// The reason without the table, for errors that hold only a fixed text.
    pub(crate) const fn detail(self) -> &'static str {
        match self {
            Self::Unsupported { what } => what,
            Self::Invalid { detail, .. } => detail,
        }
    }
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
        if Mbr::read(&primary.bytes) != Mbr::Protective {
            return Err(invalid(TableCopy::Primary, "there is no protective MBR"));
        }

        let sector_start = backup.bytes.len().saturating_sub(sector_len);
        let backup_header = primary_header.parse_backup(disk, &backup.bytes[sector_start..])?;
        backup_header.entries(backup)?;

        let partitions: Vec<_> = primary_header
            .split_entries(entries)
            .zip(1..)
            .filter_map(|(entry, number)| {
                partition(entry, number, disk, &primary_header).transpose()
            })
            .collect::<Result<_, _>>()
            .map_err(|detail| invalid(TableCopy::Primary, detail))?;
        check_overlaps(&partitions, disk, [&primary_header, &backup_header])?;
        check_limits(&partitions)?;
        Ok(Self {
            sector_size: disk.sector_size,
            disk_guid: primary_header.disk_guid(),
            partitions,
        })
    }
}

/// Returns `None` for an unused entry. A partition lies on the disk and in the usable range.
fn partition(
    entry: &[u8],
    number: u32,
    disk: DiskSize,
    header: &Header,
) -> Result<Option<Partition>, &'static str> {
    let cut_off = |_: FormatError| "partition entry is cut off";
    let mut reader = Reader::new(entry);
    let type_guid = reader.array().map_err(cut_off)?;
    if type_guid == [0; 16] {
        return Ok(None);
    }
    let guid = reader.array().map_err(cut_off)?;
    let first_lba = reader.u64().map_err(cut_off)?;
    let last_lba = reader.u64().map_err(cut_off)?;
    if last_lba < first_lba {
        return Err("a partition ends before it starts");
    }
    if !header.is_usable(first_lba, last_lba) {
        return Err("a partition is outside the usable range");
    }
    let (start, end) = disk
        .sector(first_lba)
        .zip(disk.sector(last_lba))
        .map(|(first, last)| (first.start, last.end))
        .ok_or("a partition is beyond the end of the disk")?;
    Ok(Some(Partition {
        number,
        type_guid,
        guid,
        attributes: reader.u64().map_err(cut_off)?,
        first_lba,
        len: end - start,
        name: reader.array().map_err(cut_off)?,
    }))
}

/// The partitions come from [`partition`], so their ends do not overflow.
fn check_overlaps(
    partitions: &[Partition],
    disk: DiskSize,
    [primary, backup]: [&Header; 2],
) -> Result<(), GptError> {
    let invalid = |table, detail| Err(GptError::Invalid { table, detail });
    const ON_TABLE: &str = "a partition overlaps the table";
    let mut ranges: Vec<_> = partitions
        .iter()
        .map(|partition| {
            let start = partition.first_lba * disk.sector_len();
            start..start + partition.len
        })
        .collect();
    ranges.sort_unstable_by_key(|range| range.start);

    if ranges.windows(2).any(|pair| pair[1].start < pair[0].end) {
        return invalid(TableCopy::Primary, "partitions overlap");
    }
    let overlaps = |table: Range<u64>| {
        ranges
            .iter()
            .any(|range| range.start < table.end && table.start < range.end)
    };
    if overlaps(primary.extent()) {
        return invalid(TableCopy::Primary, ON_TABLE);
    }
    if overlaps(backup.extent()) {
        return invalid(TableCopy::Backup, ON_TABLE);
    }
    Ok(())
}

fn check_limits(partitions: &[Partition]) -> Result<(), GptError> {
    let what = if partitions.is_empty() {
        "a disk without partitions"
    } else if partitions.len() > MAX_PARTITIONS {
        "more than 128 partitions"
    } else if partitions.iter().any(|it| it.len > MAX_PARTITION_LEN) {
        "a partition above 64 TiB"
    } else {
        return Ok(());
    };
    Err(GptError::Unsupported { what })
}

#[cfg(test)]
mod tests;
