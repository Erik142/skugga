//! Builds disk images with a GPT for tests.
//!
//! Written from the UEFI specification and without any code of the parser, so that a mistake in
//! one of them does not hide in the other.

#![allow(dead_code, reason = "each test binary uses only a part")]

pub const HEADER_CRC: usize = 16;
pub const ALTERNATE_LBA: usize = 32;
pub const ENTRIES_LBA: usize = 72;
pub const ENTRY_COUNT: usize = 80;
pub const ENTRY_SIZE: usize = 84;
pub const HEADER_SIZE: usize = 12;
const ENTRY_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub type_guid: [u8; 16],
    pub guid: [u8; 16],
    pub first_lba: u64,
    /// Inclusive.
    pub last_lba: u64,
    pub attributes: u64,
    pub name: [u8; 72],
}

/// A disk of zeros with a protective MBR and both tables, the backup at the very end.
#[derive(Debug, Clone)]
pub struct GptImage {
    pub sector_size: usize,
    pub sectors: u64,
    pub disk_guid: [u8; 16],
    /// The position gives the partition number; `None` is an unused entry.
    pub entries: Vec<Option<Entry>>,
    /// Size of the entry array, at least the length of `entries`.
    pub entry_count: u32,
    /// Fills the boot code, the reserved header field and what the tables leave of their sectors.
    pub reserved: u8,
}

impl GptImage {
    pub fn new(sector_size: usize, sectors: u64, entries: Vec<Option<Entry>>) -> Self {
        Self {
            sector_size,
            sectors,
            disk_guid: *b"disk guid 012345",
            entries,
            entry_count: 128,
            reserved: 0,
        }
    }

    pub fn build(&self) -> Vec<u8> {
        let mut image = vec![0; self.sectors as usize * self.sector_size];
        let array_sectors = self.array_sectors();
        let last = self.sectors - 1;
        self.write_mbr(&mut image);
        self.write_table(&mut image, [1, last], 2);
        self.write_table(&mut image, [last, 1], last - array_sectors);
        image
    }

    /// Whole sectors that the entry array takes up.
    pub fn array_sectors(&self) -> u64 {
        (self.entry_count as usize * ENTRY_LEN).div_ceil(self.sector_size) as u64
    }

    fn write_mbr(&self, image: &mut [u8]) {
        image[..440].fill(self.reserved);
        image[446 + 4] = 0xEE;
        image[446 + 8..446 + 12].copy_from_slice(&1_u32.to_le_bytes());
        let covered = u32::try_from(self.sectors - 1).unwrap_or(u32::MAX);
        image[446 + 12..446 + 16].copy_from_slice(&covered.to_le_bytes());
        image[510..512].copy_from_slice(&[0x55, 0xAA]);
    }

    /// `positions` are the sectors of this header and of the other one.
    fn write_table(&self, image: &mut [u8], positions: [u64; 2], entries_lba: u64) {
        let array_len = self.entry_count as usize * ENTRY_LEN;
        let start = entries_lba as usize * self.sector_size;
        let end = start + self.array_sectors() as usize * self.sector_size;
        let (array, slack) = image[start..end].split_at_mut(array_len);
        slack.fill(self.reserved);
        for (slot, entry) in array.chunks_exact_mut(ENTRY_LEN).zip(&self.entries) {
            write_entry(slot, entry.as_ref());
        }
        let array_crc = crc32(array);

        let [own, other] = positions;
        let start = own as usize * self.sector_size;
        let header = &mut image[start..start + self.sector_size];
        header[20..24].fill(self.reserved);
        header[92..].fill(self.reserved);
        let first_usable = 2 + self.array_sectors();
        let last_usable = self.sectors - 2 - self.array_sectors();
        put(header, 0, b"EFI PART");
        put(header, 8, &0x0001_0000_u32.to_le_bytes());
        put(header, HEADER_SIZE, &92_u32.to_le_bytes());
        put(header, 24, &own.to_le_bytes());
        put(header, ALTERNATE_LBA, &other.to_le_bytes());
        put(header, 40, &first_usable.to_le_bytes());
        put(header, 48, &last_usable.to_le_bytes());
        put(header, 56, &self.disk_guid);
        put(header, ENTRIES_LBA, &entries_lba.to_le_bytes());
        put(header, ENTRY_COUNT, &self.entry_count.to_le_bytes());
        put(header, ENTRY_SIZE, &(ENTRY_LEN as u32).to_le_bytes());
        put(header, 88, &array_crc.to_le_bytes());
        seal_header(header);
    }
}

/// Encodes a partition name of at most 36 UTF-16 units.
pub fn name(text: &str) -> [u8; 72] {
    let mut name = [0; 72];
    for (slot, unit) in name.chunks_exact_mut(2).zip(text.encode_utf16()) {
        slot.copy_from_slice(&unit.to_le_bytes());
    }
    name
}

pub fn put(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

/// Corrects the checksum of a header of 92 bytes.
pub fn seal_header(header: &mut [u8]) {
    put(header, HEADER_CRC, &[0; 4]);
    let crc = crc32(&header[..92]);
    put(header, HEADER_CRC, &crc.to_le_bytes());
}

fn write_entry(slot: &mut [u8], entry: Option<&Entry>) {
    let Some(entry) = entry else { return };
    put(slot, 0, &entry.type_guid);
    put(slot, 16, &entry.guid);
    put(slot, 32, &entry.first_lba.to_le_bytes());
    put(slot, 40, &entry.last_lba.to_le_bytes());
    put(slot, 48, &entry.attributes.to_le_bytes());
    put(slot, 56, &entry.name);
}

/// Bit by bit, unlike the parser.
pub fn crc32(bytes: &[u8]) -> u32 {
    let shift = |crc: u32, _| (crc >> 1) ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 };
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), shift)
    })
}
