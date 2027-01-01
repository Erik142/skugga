//! What a disk holds before a restore overwrites it. All of this is untrusted.

use std::fmt;
use std::ops::Range;

use skugga_format::gpt::{DiskSize, Gpt, Header, Mbr, TableCopy};
use skugga_format::manifest::Guid;

use super::partition_name;
use crate::Error;
use crate::layout::DiskLayout;
use crate::signature::has_content;
use crate::source::MemorySource;

/// Has the primary header with both sector sizes, and the marks of the file systems.
const HEAD_LEN: u64 = 8192;
const NO_HEADER: Found = Found::DamagedGpt {
    table: TableCopy::Primary,
    detail: "header is missing",
};

/// What the first and last sectors of a disk say. As text, it continues "the disk has".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Gpt {
        /// Then it is the original disk of the backup, or has been restored from one.
        has_guid_of_backup: bool,
        partitions: Vec<FoundPartition>,
    },
    /// It may be valid, but is not read, so neither its partitions nor its GUID are known.
    UnsupportedGpt { what: &'static str },
    /// At least one of the tables is not valid, or missing.
    DamagedGpt {
        table: TableCopy,
        detail: &'static str,
    },
    /// Its partitions are not read.
    Mbr,
    /// Or a part of a volume set, which fills the disk.
    FileSystem,
    /// This does not show that the disk is empty.
    NoTable,
}

/// A partition of a GPT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundPartition {
    /// Its number in the partition table.
    pub number: u32,
    /// In bytes.
    pub len: u64,
    /// Untrusted text, which can contain control characters.
    pub name: String,
}

impl Found {
    /// `read` gets ranges of whole sectors on the disk. Only its errors are returned.
    pub(super) fn on_disk(
        disk: DiskSize,
        guid_of_backup: &Guid,
        read: impl Fn(Range<u64>) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        let head = read(0..disk.len.min(HEAD_LEN))?;
        let sector_len = disk.sector_size.bytes() as usize;
        let header = head.get(sector_len..2 * sector_len).unwrap_or_default();
        if header.starts_with(Header::SIGNATURE) {
            return Self::with_header(disk, header, guid_of_backup, read);
        }
        match Mbr::read(&head) {
            Mbr::Protective => return Ok(NO_HEADER),
            Mbr::Partitioned => return Ok(Self::Mbr),
            Mbr::Absent => {}
        }
        let head_len = head.len() as u64;
        if has_content(&MemorySource::new(head), &(0..head_len))? {
            return Ok(Self::FileSystem);
        }
        // An interrupted restore can leave the backup table alone.
        let last = read(disk.len - sector_len as u64..disk.len)?;
        Ok(match last.starts_with(Header::SIGNATURE) {
            true => NO_HEADER,
            false => Self::NoTable,
        })
    }

    /// `header` is sector 1, which has the mark of a GPT.
    fn with_header(
        disk: DiskSize,
        header: &[u8],
        guid_of_backup: &Guid,
        read: impl Fn(Range<u64>) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        match DiskLayout::from_primary(disk, header, read) {
            Ok(layout) => Ok(Self::gpt(&layout.gpt, guid_of_backup)),
            Err(Error::Unsupported { what }) => Ok(Self::UnsupportedGpt { what }),
            Err(Error::InvalidTable { table, detail }) => Ok(Self::DamagedGpt { table, detail }),
            Err(error) => Err(error),
        }
    }

    fn gpt(gpt: &Gpt, guid_of_backup: &Guid) -> Self {
        let partitions = gpt.partitions.iter().map(|partition| FoundPartition {
            number: partition.number,
            len: partition.len,
            name: partition_name(&partition.name),
        });
        Self::Gpt {
            has_guid_of_backup: gpt.disk_guid == *guid_of_backup,
            partitions: partitions.collect(),
        }
    }
}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gpt { partitions, .. } if partitions.len() == 1 => {
                f.write_str("a GPT with 1 partition")
            }
            Self::Gpt { partitions, .. } => {
                write!(f, "a GPT with {} partitions", partitions.len())
            }
            Self::UnsupportedGpt { what } => {
                write!(f, "a GPT that this version does not support ({what})")
            }
            Self::DamagedGpt { table, detail } => write!(f, "a damaged GPT ({table}: {detail})"),
            Self::Mbr => f.write_str("an MBR with partitions"),
            Self::FileSystem => f.write_str("a file system without a partition table"),
            Self::NoTable => f.write_str("no partition table, but may still hold data"),
        }
    }
}
