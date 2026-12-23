//! Partitions of a disk and the bytes of its partition tables.

use imgtool_format::gpt::{DiskSize, Gpt, Header, SectorSize};
use imgtool_format::manifest::{ExtentRole, RawExtent};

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
                    detail: "sector size is neither 512 nor 4096",
                })?;
                find_primary(source, &[sector_size])?
            }
            None => find_primary(source, &SectorSize::ALL)?,
        };

        // Both headers are checked before memory for the tables is allocated.
        let primary = Header::parse_primary(disk, &primary_sector)?;
        let backup_sector = read_range(source, primary.backup_range(disk)?)?;
        let backup = primary.parse_backup(disk, &backup_sector)?;

        let raw_extents = [
            raw_extent(source, ExtentRole::Primary, &primary)?,
            raw_extent(source, ExtentRole::Backup, &backup)?,
        ];
        let [primary, backup] = &raw_extents;
        let gpt = Gpt::parse(disk, primary, backup)?;
        Ok(Self { gpt, raw_extents })
    }
}

/// Returns the first of the sector sizes that has a GPT header, and the sector with that header.
fn find_primary(
    source: &dyn BlockSource,
    sector_sizes: &[SectorSize],
) -> Result<(DiskSize, Vec<u8>), Error> {
    for &sector_size in sector_sizes {
        let disk = DiskSize {
            sector_size,
            len: source.size(),
        };
        let Some(range) = Header::primary_range(disk) else {
            continue;
        };
        let sector = read_range(source, range)?;
        if Header::has_signature(&sector) {
            return Ok((disk, sector));
        }
    }
    Err(Error::Unsupported {
        what: "a disk without a GPT header",
    })
}

fn raw_extent(
    source: &dyn BlockSource,
    role: ExtentRole,
    header: &Header,
) -> Result<RawExtent, Error> {
    let range = header.extent();
    Ok(RawExtent {
        offset: range.start,
        role,
        bytes: read_range(source, range)?,
    })
}
