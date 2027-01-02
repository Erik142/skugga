//! Partitions of a disk and the bytes of its partition tables.

use std::ops::Range;

use skugga_format::gpt::{DiskSize, Gpt, Header, Mbr, SectorSize, TableCopy};
use skugga_format::manifest::{ExtentRole, RawExtent};

use crate::Error;
use crate::source::{BlockSource, read_range};

/// What the partition tables of a disk say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskLayout {
    pub gpt: Gpt,
    /// The primary and the backup table, unchanged.
    pub raw_extents: [RawExtent; 2],
}

impl DiskLayout {
    /// `sector_size` is 512 or 4096. If it is given, only that size is examined.
    pub fn read(source: &dyn BlockSource, sector_size: Option<u32>) -> Result<Self, Error> {
        let (disk, primary_sector) = match sector_size {
            Some(bytes) => {
                let sector_size = SectorSize::new(bytes).ok_or(Error::InvalidArgument {
                    detail: "sector size is neither 512 nor 4096".into(),
                })?;
                find_primary(source, &[sector_size])?
            }
            None => find_primary(source, &SectorSize::ALL)?,
        };
        Self::from_primary(disk, &primary_sector, |range| read_range(source, range))
    }

    /// Reads what the sector with the primary header leads to. `read` gets ranges of whole sectors
    /// on the disk, none longer than 1 MiB.
    pub(crate) fn from_primary(
        disk: DiskSize,
        primary_sector: &[u8],
        read: impl Fn(Range<u64>) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        // Both headers are checked before memory for the tables is allocated.
        let primary = Header::parse_primary(disk, primary_sector)?;
        let backup_sector = read(primary.backup_range(disk)?)?;
        let backup = primary.parse_backup(disk, &backup_sector)?;

        let raw_extent = |role, header: &Header| {
            let range = header.extent();
            Ok::<_, Error>(RawExtent {
                offset: range.start,
                role,
                bytes: read(range)?,
            })
        };
        let raw_extents = [
            raw_extent(ExtentRole::Primary, &primary)?,
            raw_extent(ExtentRole::Backup, &backup)?,
        ];
        let [primary, backup] = &raw_extents;
        let gpt = Gpt::parse(disk, primary, backup)?;
        Ok(Self { gpt, raw_extents })
    }
}

/// Returns the disk with the sector size whose header is valid, and the sector with that header.
/// If none is valid, a sector that at least has the signature is returned.
fn find_primary(
    source: &dyn BlockSource,
    sector_sizes: &[SectorSize],
) -> Result<(DiskSize, Vec<u8>), Error> {
    let mut signed = Vec::new();
    for &sector_size in sector_sizes {
        let disk = DiskSize {
            sector_size,
            len: source.size(),
        };
        let Some(range) = Header::primary_range(disk) else {
            continue;
        };
        let signature = range.start..range.start + Header::SIGNATURE.len() as u64;
        if read_range(source, signature)? == Header::SIGNATURE {
            signed.push((disk, read_range(source, range)?));
        }
    }

    let (mut valid, mut invalid): (Vec<_>, Vec<_>) = signed
        .into_iter()
        .partition(|(disk, sector)| Header::parse_primary(*disk, sector).is_ok());
    if valid.len() > 1 {
        return Err(Error::InvalidArgument {
            detail: "the image has partition tables for 512 and 4096 bytes, \
                     so the sector size must be stated"
                .into(),
        });
    }
    match valid.pop().or_else(|| invalid.pop()) {
        Some(found) => Ok(found),
        None => Err(without_header(source)?),
    }
}

/// Says what an image without a GPT header is.
fn without_header(source: &dyn BlockSource) -> Result<Error, Error> {
    let what = match source.size() {
        0 => "an empty file",
        1..512 => "a file shorter than one sector",
        _ => {
            let sector = read_range(source, 0..512)?;
            match Mbr::read(&sector) {
                Mbr::Protective => {
                    return Ok(Error::InvalidTable {
                        table: TableCopy::Primary,
                        detail: "header is missing",
                    });
                }
                Mbr::Partitioned => "an MBR disk",
                Mbr::Absent if sector[3..].starts_with(b"NTFS    ") => {
                    "an NTFS volume without a partition table"
                }
                Mbr::Absent => "an image without a partition table",
            }
        }
    };
    Ok(Error::Unsupported { what })
}
