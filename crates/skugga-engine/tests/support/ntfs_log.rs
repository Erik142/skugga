//! Builds the restart pages of `$LogFile`, without any code of the parser.

use crate::ntfs_volume::protect;

/// Where the parts of a page of 4096 bytes are, as Windows places them.
pub const AREA: usize = 48;
pub const CLIENTS: usize = 64;

const NO_CLIENT: u16 = 0xFFFF;

#[derive(Debug, Clone)]
pub struct RestartPage {
    pub signature: [u8; 4],
    pub size: usize,
    /// Offset of the restart area. By default it follows the fixup table.
    pub area: Option<usize>,
    pub lsn: i64,
    pub marked_clean: bool,
    pub in_use: bool,
    /// Major and minor.
    pub version: (u16, u16),
    /// Changes made before the page is protected.
    pub changes: Vec<(usize, Vec<u8>)>,
}

impl RestartPage {
    /// What Windows leaves after a clean shutdown.
    pub const CLEAN: Self = Self {
        signature: *b"RSTR",
        size: 4096,
        area: None,
        lsn: 1000,
        marked_clean: true,
        in_use: true,
        version: (1, 1),
        changes: Vec::new(),
    };

    pub fn build(&self) -> Vec<u8> {
        let units = self.size / 512;
        let after_fixups = (30 + 2 * (units + 1)).next_multiple_of(8);
        let area = self.area.unwrap_or(after_fixups);
        let mut page = vec![0; self.size];
        let mut put = |at: usize, bytes: &[u8]| page[at..at + bytes.len()].copy_from_slice(bytes);

        put(0, &self.signature);
        put(4, &30_u16.to_le_bytes());
        put(6, &(units as u16 + 1).to_le_bytes());
        put(16, &(self.size as u32).to_le_bytes());
        put(20, &4096_u32.to_le_bytes());
        put(24, &(area as u16).to_le_bytes());
        put(26, &self.version.1.to_le_bytes());
        put(28, &self.version.0.to_le_bytes());

        put(area, &self.lsn.to_le_bytes());
        // One client, in one of the two lists.
        let (free, in_use) = if self.in_use {
            (NO_CLIENT, 0)
        } else {
            (0, NO_CLIENT)
        };
        put(area + 8, &1_u16.to_le_bytes());
        put(area + 10, &free.to_le_bytes());
        put(area + 12, &in_use.to_le_bytes());
        put(area + 14, &[u8::from(self.marked_clean) * 2, 0]);
        put(area + 20, &(CLIENTS as u16 + 160).to_le_bytes());
        put(area + 22, &(CLIENTS as u16).to_le_bytes());
        put(area + CLIENTS + 16, &[0xFF; 4]);
        put(area + CLIENTS + 28, &[8]);
        put(area + CLIENTS + 32, b"N\0T\0F\0S\0");

        for (at, bytes) in &self.changes {
            put(*at, bytes);
        }
        protect(&mut page, 30);
        page
    }
}
