//! The header of a partition table and the position of its parts.

use std::ops::Range;

use super::crc32::crc32;
use super::{DiskSize, GptError, MAX_TABLE_LEN, TableCopy};
use crate::FormatError;
use crate::bytes::Reader;
use crate::manifest::{Guid, RawExtent};

const REVISION: u32 = 0x0001_0000;
const PRIMARY_LBA: u64 = 1;
const MIN_HEADER_LEN: usize = 92;
/// Position of the header's own checksum, which counts as zero when it is computed.
const CRC_FIELD: Range<usize> = 16..20;
const ENTRY_SIZES: [u32; 6] = [128, 256, 512, 1024, 2048, 4096];

/// A header with a correct checksum whose table lies on the disk and is not too large.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    copy: TableCopy,
    alternate_lba: u64,
    common: Common,
    /// Position of the entry array on the disk.
    entries: Range<u64>,
    extent: Range<u64>,
}

impl Header {
    pub const SIGNATURE: &[u8; 8] = b"EFI PART";

    /// Where the primary header is, or `None` if the disk ends before.
    pub fn primary_range(disk: DiskSize) -> Option<Range<u64>> {
        disk.sector(PRIMARY_LBA)
    }

    /// Parses the bytes of [`Self::primary_range`]. Bytes after them are ignored.
    pub fn parse_primary(disk: DiskSize, sector: &[u8]) -> Result<Self, GptError> {
        if !disk.len.is_multiple_of(disk.sector_len()) {
            return Err(GptError::Unsupported {
                what: "an image length that is no multiple of the sector size",
            });
        }
        Self::parse(disk, TableCopy::Primary, PRIMARY_LBA, sector)
    }

    /// Where this primary header says that the backup header is.
    pub fn backup_range(&self, disk: DiskSize) -> Result<Range<u64>, GptError> {
        disk.sector(self.alternate_lba).ok_or(GptError::Invalid {
            table: TableCopy::Backup,
            detail: "header is beyond the end of the disk",
        })
    }

    /// Parses the bytes of [`Self::backup_range`], which must agree with this primary header.
    pub fn parse_backup(&self, disk: DiskSize, sector: &[u8]) -> Result<Self, GptError> {
        let backup = Self::parse(disk, TableCopy::Backup, self.alternate_lba, sector)?;
        let mut table = TableCopy::Both;
        let detail = if backup.common != self.common {
            "the headers disagree"
        } else if backup.alternate_lba != PRIMARY_LBA {
            table = TableCopy::Backup;
            "the backup header does not point to the primary"
        } else if backup.extent.start < self.extent.end {
            "the tables overlap"
        } else {
            return Ok(backup);
        };
        Err(GptError::Invalid { table, detail })
    }

    /// The bytes to keep as a raw extent, in whole sectors: from the start of the disk to the
    /// end of the entries, or from the entries to the end of the backup header.
    pub fn extent(&self) -> Range<u64> {
        self.extent.clone()
    }

    pub(super) const fn disk_guid(&self) -> Guid {
        self.common.disk_guid
    }

    /// Whether partitions may use all of these sectors. Both ends are inclusive.
    pub(super) const fn is_usable(&self, first_lba: u64, last_lba: u64) -> bool {
        self.common.first_usable <= first_lba && last_lba <= self.common.last_usable
    }

    /// The entry array inside the raw extent, after comparing its checksum.
    pub(super) fn entries<'a>(&self, raw: &'a RawExtent) -> Result<&'a [u8], GptError> {
        let invalid = |detail| GptError::Invalid {
            table: self.copy,
            detail,
        };
        let len = self.extent.end - self.extent.start;
        if raw.offset != self.extent.start || raw.bytes.len() as u64 != len {
            return Err(invalid("raw extent does not match its header"));
        }
        // The extent is at most 1 MiB and contains the entries.
        let start = (self.entries.start - self.extent.start) as usize;
        let end = (self.entries.end - self.extent.start) as usize;
        let entries = &raw.bytes[start..end];
        if crc32(entries) != self.common.entries_crc {
            return Err(invalid("wrong checksum of the entries"));
        }
        Ok(entries)
    }

    pub(super) fn split_entries<'a>(&self, entries: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
        entries.chunks_exact(self.common.entry_size as usize)
    }

    fn parse(disk: DiskSize, copy: TableCopy, lba: u64, sector: &[u8]) -> Result<Self, GptError> {
        let invalid = |detail| GptError::Invalid {
            table: copy,
            detail,
        };
        let sector = sector
            .get(..disk.sector_size.bytes() as usize)
            .ok_or_else(|| invalid("header is cut off"))?;
        verify(sector).map_err(invalid)?;
        let fields = Fields::read(sector).map_err(|_| invalid("header is cut off"))?;
        if fields.own_lba != lba {
            return Err(invalid("header states another position"));
        }
        if !ENTRY_SIZES.contains(&fields.common.entry_size) {
            return Err(invalid("entry size is not 128 x 2^n up to 4096"));
        }

        let entries = fields
            .entries(disk)
            .ok_or_else(|| invalid("entries are beyond the end of the disk"))?;
        let extent = extent(disk, copy, lba, &entries)
            .ok_or_else(|| invalid("entries overlap the header or are on its wrong side"))?;
        if extent.end - extent.start > MAX_TABLE_LEN {
            return Err(GptError::Unsupported {
                what: "a partition table above 1 MiB",
            });
        }
        Ok(Self {
            copy,
            alternate_lba: fields.alternate_lba,
            common: fields.common,
            entries,
            extent,
        })
    }
}

/// Checks signature, revision, length and checksum of the header at the start of a sector.
fn verify(sector: &[u8]) -> Result<(), &'static str> {
    const CUT_OFF: fn(FormatError) -> &'static str = |_| "header is cut off";
    if !sector.starts_with(Header::SIGNATURE) {
        return Err("header has no signature");
    }
    let mut reader = Reader::new(&sector[Header::SIGNATURE.len()..]);
    if reader.u32().map_err(CUT_OFF)? != REVISION {
        return Err("header revision is not 1.0");
    }
    let len = reader.u32().map_err(CUT_OFF)? as usize;
    let stored_crc = reader.u32().map_err(CUT_OFF)?;
    let header = sector
        .get(..len)
        .filter(|header| header.len() >= MIN_HEADER_LEN)
        .ok_or("header length is not from 92 to the sector size")?;
    let covered = header[..CRC_FIELD.start]
        .iter()
        .chain(&[0; CRC_FIELD.end - CRC_FIELD.start])
        .chain(&header[CRC_FIELD.end..]);
    if crc32(covered) != stored_crc {
        return Err("wrong checksum of the header");
    }
    Ok(())
}

/// The fields after the checksum, unchecked.
struct Fields {
    own_lba: u64,
    alternate_lba: u64,
    entries_lba: u64,
    common: Common,
}

/// The fields that are equal in both headers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Common {
    first_usable: u64,
    /// Inclusive.
    last_usable: u64,
    disk_guid: Guid,
    entry_count: u32,
    entry_size: u32,
    entries_crc: u32,
}

impl Fields {
    fn read(sector: &[u8]) -> Result<Self, FormatError> {
        let mut reader = Reader::new(sector);
        reader.take(24)?;
        let own_lba = reader.u64()?;
        let alternate_lba = reader.u64()?;
        let first_usable = reader.u64()?;
        let last_usable = reader.u64()?;
        let disk_guid = reader.array()?;
        Ok(Self {
            own_lba,
            alternate_lba,
            entries_lba: reader.u64()?,
            common: Common {
                first_usable,
                last_usable,
                disk_guid,
                entry_count: reader.u32()?,
                entry_size: reader.u32()?,
                entries_crc: reader.u32()?,
            },
        })
    }

    /// Position of the entry array, or `None` if it is not completely on the disk.
    fn entries(&self, disk: DiskSize) -> Option<Range<u64>> {
        let start = self.entries_lba.checked_mul(disk.sector_len())?;
        let len = u64::from(self.common.entry_count) * u64::from(self.common.entry_size);
        let end = start.checked_add(len)?;
        (end <= disk.len).then_some(start..end)
    }
}

/// The whole sectors of a table, or `None` if header and entries are not in their usual order.
fn extent(
    disk: DiskSize,
    copy: TableCopy,
    header_lba: u64,
    entries: &Range<u64>,
) -> Option<Range<u64>> {
    let header = disk.sector(header_lba)?;
    let entries_end = entries.end.checked_next_multiple_of(disk.sector_len())?;
    match copy {
        TableCopy::Primary => {
            (header.end <= entries.start && entries_end <= disk.len).then_some(0..entries_end)
        }
        TableCopy::Backup | TableCopy::Both => {
            (entries_end <= header.start).then_some(entries.start..header.end)
        }
    }
}
