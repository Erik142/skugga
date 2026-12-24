//! The boot sector.

use std::ops::Range;

use imgtool_format::gpt::SectorSize;

const BYTES_PER_SECTOR: usize = 11;
const SECTORS_PER_CLUSTER: usize = 13;
const TOTAL_SECTORS: usize = 40;
const MFT_CLUSTER: usize = 48;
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

/// Where a volume and its `$MFT` are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Geometry {
    /// In bytes from the start of the source.
    pub start: u64,
    pub cluster_size: u64,
    pub record_size: u64,
    /// Whole clusters. They end inside the partition, so no position in them overflows.
    pub cluster_count: u64,
    /// The first cluster of `$MFT`. The first record lies inside the volume.
    mft_cluster: u64,
}

impl Geometry {
    /// `boot` is the parsed `sector`.
    pub fn parse(
        sector: &[u8],
        boot: NtfsBoot,
        partition: &Range<u64>,
    ) -> Result<Self, &'static str> {
        const CUT_OFF: &str = "the boot sector is cut off";
        let bytes_per_sector = u16::from_le_bytes(field(sector, BYTES_PER_SECTOR).ok_or(CUT_OFF)?);
        let total_sectors = u64::from_le_bytes(field(sector, TOTAL_SECTORS).ok_or(CUT_OFF)?);
        let mft_cluster = u64::from_le_bytes(field(sector, MFT_CLUSTER).ok_or(CUT_OFF)?);

        let cluster_size = u64::from(boot.cluster_size);
        let record_size = u64::from(boot.record_size);
        let len = total_sectors
            .checked_mul(bytes_per_sector.into())
            .filter(|&len| len <= partition.end.saturating_sub(partition.start))
            .ok_or("the volume is larger than its partition")?;
        let cluster_count = len / cluster_size;
        mft_cluster
            .checked_add(record_size.div_ceil(cluster_size))
            .filter(|&end| end <= cluster_count)
            .ok_or("$MFT starts outside the volume")?;
        Ok(Self {
            start: partition.start,
            cluster_size,
            record_size,
            cluster_count,
            mft_cluster,
        })
    }

    /// Where the first record of `$MFT` is in the source, in bytes.
    pub const fn first_record(&self) -> Range<u64> {
        let start = self.start + self.mft_cluster * self.cluster_size;
        start..start + self.record_size
    }
}

pub(super) fn field<const N: usize>(sector: &[u8], offset: usize) -> Option<[u8; N]> {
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
