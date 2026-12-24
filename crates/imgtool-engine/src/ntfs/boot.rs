//! The boot sector.

use imgtool_format::gpt::SectorSize;

const BYTES_PER_SECTOR: usize = 11;
const SECTORS_PER_CLUSTER: usize = 13;
const CLUSTERS_PER_RECORD: usize = 64;
const SERIAL_NUMBER: usize = 72;

const MAX_CLUSTER_SIZE: u64 = 2 << 20;
/// Windows makes records of 1 or 4 KiB.
const MAX_RECORD_SIZE: u64 = 4096;

/// What the boot sector of an NTFS volume says. All sizes are powers of two, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NtfsBoot {
    /// From the sector size to 2 MiB.
    pub cluster_size: u32,
    /// Size of a file record in `$MFT`, from the sector size to 4 KiB.
    pub record_size: u32,
    pub serial_number: u64,
}

impl NtfsBoot {
    /// Returns `None` if a size is out of range or `sector` is cut off.
    pub(crate) fn parse(sector: &[u8]) -> Option<Self> {
        let bytes_per_sector = u16::from_le_bytes(field(sector, BYTES_PER_SECTOR)?);
        let sector_size = u64::from(SectorSize::new(bytes_per_sector.into())?.bytes());

        let [code] = field(sector, SECTORS_PER_CLUSTER)?;
        let sectors = match code {
            0..=128 => code.into(),
            129.. => power_of_two(code)?,
        };
        let cluster_size = sectors.checked_mul(sector_size)?;

        let [code] = field(sector, CLUSTERS_PER_RECORD)?;
        let record_size = match code {
            0..=127 => cluster_size.checked_mul(code.into())?,
            128.. => power_of_two(code)?,
        };

        Some(Self {
            cluster_size: checked_size(cluster_size, sector_size, MAX_CLUSTER_SIZE)?,
            record_size: checked_size(record_size, sector_size, MAX_RECORD_SIZE)?,
            serial_number: u64::from_le_bytes(field(sector, SERIAL_NUMBER)?),
        })
    }
}

fn field<const N: usize>(sector: &[u8], offset: usize) -> Option<[u8; N]> {
    sector.get(offset..)?.first_chunk().copied()
}

/// Decodes a negative size, -n for 2^n.
fn power_of_two(code: u8) -> Option<u64> {
    1_u64.checked_shl(code.cast_signed().unsigned_abs().into())
}

fn checked_size(size: u64, min: u64, max: u64) -> Option<u32> {
    let valid = size.is_power_of_two() && (min..=max).contains(&size);
    valid.then(|| u32::try_from(size).ok())?
}
