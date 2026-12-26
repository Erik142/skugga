//! Builds disk images with a GPT for tests.
//!
//! Written from the UEFI specification and without any code of the parser, so that a mistake in
//! one of them does not hide in the other.

#![allow(
    dead_code,
    unused_macros,
    unused_imports,
    reason = "each test binary uses only a part"
)]

pub const REVISION: usize = 8;
pub const HEADER_CRC: usize = 16;
pub const OWN_LBA: usize = 24;
pub const ALTERNATE_LBA: usize = 32;
pub const FIRST_USABLE: usize = 40;
pub const LAST_USABLE: usize = 48;
pub const DISK_GUID: usize = 56;
pub const ENTRIES_LBA: usize = 72;
pub const ENTRY_COUNT: usize = 80;
pub const ENTRY_SIZE: usize = 84;
pub const ENTRIES_CRC: usize = 88;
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
        for (offset, bytes) in self.extents() {
            put(&mut image, offset as usize, &bytes);
        }
        image
    }

    /// Offset and bytes of both tables, for disks that are too large to build.
    pub fn extents(&self) -> [(u64, Vec<u8>); 2] {
        let array_len = self.array_sectors() as usize * self.sector_size;
        let last = self.sectors - 1;

        let mut primary = vec![0; 2 * self.sector_size + array_len];
        self.write_mbr(&mut primary);
        let (header, array) = primary[self.sector_size..].split_at_mut(self.sector_size);
        self.write_table(header, array, [1, last]);

        let mut backup = vec![0; array_len + self.sector_size];
        let (array, header) = backup.split_at_mut(array_len);
        self.write_table(header, array, [last, 1]);
        let backup_lba = last - self.array_sectors();
        [(0, primary), (backup_lba * self.sector_size as u64, backup)]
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
    fn write_table(&self, header: &mut [u8], array: &mut [u8], positions: [u64; 2]) {
        let (array, slack) = array.split_at_mut(self.entry_count as usize * ENTRY_LEN);
        slack.fill(self.reserved);
        for (slot, entry) in array
            .as_chunks_mut::<ENTRY_LEN>()
            .0
            .iter_mut()
            .zip(&self.entries)
        {
            write_entry(slot, entry.as_ref());
        }
        let array_crc = crc32(array);

        let [own, other] = positions;
        let entries_lba = if own == 1 {
            2
        } else {
            own - self.array_sectors()
        };
        header[20..24].fill(self.reserved);
        header[92..].fill(self.reserved);
        let first_usable = 2 + self.array_sectors();
        let last_usable = self.sectors - 2 - self.array_sectors();
        put(header, 0, b"EFI PART");
        put(header, REVISION, &0x0001_0000_u32.to_le_bytes());
        put(header, HEADER_SIZE, &92_u32.to_le_bytes());
        put(header, OWN_LBA, &own.to_le_bytes());
        put(header, ALTERNATE_LBA, &other.to_le_bytes());
        put(header, FIRST_USABLE, &first_usable.to_le_bytes());
        put(header, LAST_USABLE, &last_usable.to_le_bytes());
        put(header, DISK_GUID, &self.disk_guid);
        put(header, ENTRIES_LBA, &entries_lba.to_le_bytes());
        put(header, ENTRY_COUNT, &self.entry_count.to_le_bytes());
        put(header, ENTRY_SIZE, &(ENTRY_LEN as u32).to_le_bytes());
        put(header, ENTRIES_CRC, &array_crc.to_le_bytes());
        seal_header(header);
    }
}

/// Encodes a partition name of at most 36 UTF-16 units.
pub fn name(text: &str) -> [u8; 72] {
    let mut name = [0; 72];
    for (slot, unit) in name
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(text.encode_utf16())
    {
        slot.copy_from_slice(&unit.to_le_bytes());
    }
    name
}

pub fn put(bytes: &mut [u8], offset: usize, value: &[u8]) {
    bytes[offset..offset + value.len()].copy_from_slice(value);
}

/// Corrects the checksum of a header. If it states an impossible size, 92 bytes are covered.
pub fn seal_header(header: &mut [u8]) {
    put(header, HEADER_CRC, &[0; 4]);
    let mut size = [0; 4];
    size.copy_from_slice(&header[HEADER_SIZE..HEADER_SIZE + 4]);
    let size = u32::from_le_bytes(size) as usize;
    let covered = if (92..=header.len()).contains(&size) {
        size
    } else {
        92
    };
    let crc = crc32(&header[..covered]);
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

/// Defines `with_tables`, which gives a disk manifest the partition tables that describe its
/// streams. A macro, because the test crates see the manifest types under different paths.
macro_rules! define_with_tables {
    () => {
        /// The entry array ends with the highest partition number, but has at least
        /// `min_entries` entries. The disk must have room for both tables.
        fn with_tables(content: &mut ManifestContent, min_entries: u32) {
            let sector = content.disk.logical_sector_size;
            let mut entries = Vec::new();
            for stream in &content.streams {
                let number = stream.partition_number as usize;
                entries.resize(entries.len().max(number), None);
                entries[number - 1] = Some(gpt_builder::Entry {
                    type_guid: stream.type_guid,
                    guid: stream.partition_guid,
                    first_lba: stream.first_lba,
                    last_lba: stream.first_lba + stream.len / u64::from(sector) - 1,
                    attributes: stream.attributes,
                    name: stream.name,
                });
            }
            let sectors = content.disk.total_sectors;
            let mut image = gpt_builder::GptImage::new(sector as usize, sectors, entries);
            image.disk_guid = content.disk.guid;
            image.entry_count = min_entries.max(image.entries.len() as u32);
            let tables = image.extents().into_iter();
            content.raw_extents = tables
                .zip([ExtentRole::Primary, ExtentRole::Backup])
                .map(|((offset, bytes), role)| RawExtent {
                    offset,
                    role,
                    bytes,
                })
                .collect();
            content.disk.partition_count = content.streams.len() as u32;
        }
    };
}
pub(crate) use define_with_tables;

/// Defines `assert_tables_match`: the tables of a disk manifest are accepted by the parser and
/// say what the manifest says.
macro_rules! define_assert_tables_match {
    () => {
        fn assert_tables_match(content: &ManifestContent) {
            let [primary, backup] = &content.raw_extents[..] else {
                panic!("not two raw extents");
            };
            assert_eq!(primary.role, ExtentRole::Primary);
            assert_eq!(backup.role, ExtentRole::Backup);
            assert_eq!(primary.offset, 0);
            let sector = content.disk.logical_sector_size;
            let size = DiskSize {
                sector_size: SectorSize::new(sector).unwrap(),
                len: content.disk.total_sectors * u64::from(sector),
            };
            let gpt = Gpt::parse(size, primary, backup).unwrap();
            assert_eq!(gpt.disk_guid, content.disk.guid);
            assert_eq!(gpt.partitions.len(), content.streams.len());
            assert_eq!(gpt.partitions.len(), content.disk.partition_count as usize);
            // Both by ascending number, so that two streams cannot share an entry.
            let mut streams: Vec<_> = content.streams.iter().collect();
            streams.sort_by_key(|stream| stream.partition_number);
            for (stream, entry) in streams.into_iter().zip(&gpt.partitions) {
                let stated = (stream.partition_number, stream.first_lba, stream.len);
                assert_eq!(stated, (entry.number, entry.first_lba, entry.len));
                assert_eq!(stream.type_guid, entry.type_guid);
                assert_eq!(stream.partition_guid, entry.guid);
                assert_eq!(stream.attributes, entry.attributes);
                assert_eq!(stream.name, entry.name);
            }
        }
    };
}
pub(crate) use define_assert_tables_match;
