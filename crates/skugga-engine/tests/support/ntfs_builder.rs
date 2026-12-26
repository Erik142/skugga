//! Builds NTFS structures for tests.
//!
//! Written without any code of the parser, so that a mistake in one of them does not hide in the
//! other.

/// The fields of a boot sector, encoded as on disk.
#[derive(Debug, Clone, Copy)]
pub struct Boot {
    pub bytes_per_sector: u16,
    /// Above 128, the negated power of two of the sector count.
    pub sectors_per_cluster: u8,
    /// If negative, the negated power of two of the size in bytes.
    pub clusters_per_record: i8,
    /// Without the backup boot sector that follows the volume.
    pub total_sectors: u64,
    /// The first cluster of `$MFT`.
    pub mft_cluster: u64,
    pub serial_number: u64,
}

impl Boot {
    /// The layout that Windows uses by default: 4 KiB clusters and 1 KiB records.
    pub const DEFAULT: Self = Self {
        bytes_per_sector: 512,
        sectors_per_cluster: 8,
        clusters_per_record: -10,
        total_sectors: 0,
        mft_cluster: 4,
        serial_number: 0xF2E1_D2C3_B4A5_9682,
    };

    pub fn build(&self) -> [u8; 512] {
        let mut sector = [0; 512];
        sector[..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
        sector[3..11].copy_from_slice(b"NTFS    ");
        sector[11..13].copy_from_slice(&self.bytes_per_sector.to_le_bytes());
        sector[13] = self.sectors_per_cluster;
        sector[40..48].copy_from_slice(&self.total_sectors.to_le_bytes());
        sector[48..56].copy_from_slice(&self.mft_cluster.to_le_bytes());
        sector[64] = self.clusters_per_record.to_le_bytes()[0];
        sector[72..80].copy_from_slice(&self.serial_number.to_le_bytes());
        sector[510..].copy_from_slice(&[0x55, 0xAA]);
        sector
    }
}
