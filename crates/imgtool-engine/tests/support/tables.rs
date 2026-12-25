//! Looks for partition tables with the parser, not with code of the restore.

use imgtool_format::gpt::{DiskSize, Gpt, SectorSize};
use imgtool_format::manifest::{ExtentRole, RawExtent};

use crate::images::SECTOR;

const PRIMARY_LEN: usize = 34 * SECTOR;
const BACKUP_LEN: usize = 33 * SECTOR;

/// Which partition tables of an image are valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tables {
    pub primary: bool,
    pub backup: bool,
}

impl Tables {
    pub const NONE: Self = Self {
        primary: false,
        backup: false,
    };
}

/// Finds the tables of `image`, which has both, in `found`.
pub fn tables_of(image: &[u8], found: &[u8]) -> Tables {
    // The parser takes both tables. The one that is not looked for comes from the image.
    let is_valid = |primary: Option<&[u8]>, backup: Option<&[u8]>| {
        let (Some(primary), Some(backup)) = (primary, backup) else {
            return false;
        };
        let extent = |role, offset: usize, bytes: &[u8]| RawExtent {
            offset: offset as u64,
            role,
            bytes: bytes.into(),
        };
        let size = DiskSize {
            sector_size: SectorSize::B512,
            len: image.len() as u64,
        };
        let primary = extent(ExtentRole::Primary, 0, primary);
        let backup = extent(ExtentRole::Backup, image.len() - BACKUP_LEN, backup);
        Gpt::parse(size, &primary, &backup).is_ok()
    };
    let primary = |bytes| <[u8]>::get(bytes, ..PRIMARY_LEN);
    let backup = |bytes| <[u8]>::get(bytes, image.len() - BACKUP_LEN..image.len());
    assert!(is_valid(primary(image), backup(image)));
    Tables {
        primary: is_valid(primary(found), backup(image)),
        backup: is_valid(primary(image), backup(found)),
    }
}
