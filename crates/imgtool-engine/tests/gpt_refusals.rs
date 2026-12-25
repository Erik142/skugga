//! Images that are refused because of their partition tables (disk-layout FR-03, 04, 05).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;

use imgtool_engine::source::Provenance;
use std::io;
use std::path::Path;

use gpt_builder::{
    ALTERNATE_LBA, DISK_GUID, ENTRIES_CRC, ENTRIES_LBA, ENTRY_COUNT, ENTRY_SIZE, Entry,
    FIRST_USABLE, GptImage, HEADER_CRC, HEADER_SIZE, LAST_USABLE, OWN_LBA, REVISION, crc32, put,
    seal_header,
};
use imgtool_engine::Error;
use imgtool_engine::layout::DiskLayout;
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::gpt::{SectorSize, TableCopy};

const SECTOR: usize = 512;
/// 512 KiB, so that no table inside the image is above 1 MiB.
const SECTORS: u64 = 1024;
/// Position of the backup header.
const LAST: u64 = SECTORS - 1;
/// Position of the backup entries.
const BACKUP: u64 = LAST - 32;
const MBR_TYPE: usize = 446 + 4;
const ENTRY_FIRST: usize = 32;
const ENTRY_LAST: usize = 40;

const fn entry(first_lba: u64, last_lba: u64) -> Entry {
    Entry {
        type_guid: [1; 16],
        guid: [2; 16],
        first_lba,
        last_lba,
        attributes: 0,
        name: [0; 72],
    }
}

fn two_partitions() -> GptImage {
    let entries = vec![Some(entry(100, 199)), Some(entry(200, 299))];
    GptImage::new(SECTOR, SECTORS, entries)
}

/// `count` partitions of one sector each.
fn small_partitions(count: u64) -> GptImage {
    let entries = (300..300 + count).map(|lba| Some(entry(lba, lba)));
    let mut image = GptImage::new(SECTOR, SECTORS, entries.collect());
    image.entry_count = 256;
    image
}

fn read(image: Vec<u8>) -> Result<DiskLayout, Error> {
    DiskLayout::read(&MemorySource::new(image), None)
}

fn header(image: &mut [u8], lba: u64) -> &mut [u8] {
    &mut image[lba as usize * SECTOR..][..SECTOR]
}

/// Changes fields of one header and corrects its checksum.
fn set(image: &mut [u8], lba: u64, fields: &[(usize, &[u8])]) {
    let header = header(image, lba);
    for (field, value) in fields {
        put(header, *field, value);
    }
    seal_header(header);
}

fn set_u32(image: &mut [u8], lba: u64, field: usize, value: u32) {
    set(image, lba, &[(field, &value.to_le_bytes())]);
}

fn set_u64(image: &mut [u8], lba: u64, field: usize, value: u64) {
    set(image, lba, &[(field, &value.to_le_bytes())]);
}

/// Changes a field of both headers.
fn set_both(image: &mut [u8], field: usize, value: u64) {
    set_u64(image, 1, field, value);
    set_u64(image, LAST, field, value);
}

/// Changes the first or last sector of the second partition in both tables.
fn set_second_entry(image: &mut [u8], field: usize, value: u64) {
    for (header_lba, entries_lba) in [(1, 2), (LAST, BACKUP)] {
        let array = &mut image[entries_lba as usize * SECTOR..][..32 * SECTOR];
        put(array, 128 + field, &value.to_le_bytes());
        let crc = crc32(array);
        set_u32(image, header_lba, ENTRIES_CRC, crc);
    }
}

/// Case, change to a valid image, table and reason of the refusal.
type Row = (&'static str, fn(&mut Vec<u8>), TableCopy, &'static str);

#[track_caller]
fn assert_refused(rows: &[Row]) {
    read(two_partitions().build()).expect("the unchanged image is valid");
    for (case, change, expected_table, expected_detail) in rows {
        let mut image = two_partitions().build();
        change(&mut image);
        let result = read(image);
        assert!(
            matches!(&result, Err(Error::InvalidTable { table, detail })
                if table == expected_table && detail == expected_detail),
            "{case}: {result:?}"
        );
    }
}

#[test]
fn refuses_inconsistent_gpt() {
    assert_refused(MBR_AND_HEADER_ROWS);
    assert_refused(BACKUP_POSITION_AND_AGREEMENT_ROWS);
    assert_refused(PLACEMENT_ROWS);
}

const MBR_AND_HEADER_ROWS: &[Row] = {
    use TableCopy::{Backup, Primary};
    const SIZE: &str = "header length is not from 92 to the sector size";
    const ENTRY: &str = "entry size is not 128 x 2^n up to 4096";
    &[
        (
            "MBR signature",
            |image| image[511] = 0,
            Primary,
            "there is no protective MBR",
        ),
        (
            "MBR type",
            |image| image[MBR_TYPE] = 0x83,
            Primary,
            "there is no protective MBR",
        ),
        (
            "primary signature",
            |image| set(image, 1, &[(0, b"EFI PARK")]),
            Primary,
            "header is missing",
        ),
        (
            "backup signature",
            |image| set(image, LAST, &[(0, b"EFI PARK")]),
            Backup,
            "header has no signature",
        ),
        (
            "primary revision",
            |image| set_u32(image, 1, REVISION, 0x0002_0000),
            Primary,
            "header revision is not 1.0",
        ),
        (
            "backup revision",
            |image| set_u32(image, LAST, REVISION, 0x0001_0001),
            Backup,
            "header revision is not 1.0",
        ),
        (
            "primary size too small",
            |image| set_u32(image, 1, HEADER_SIZE, 91),
            Primary,
            SIZE,
        ),
        (
            "primary size too large",
            |image| set_u32(image, 1, HEADER_SIZE, 513),
            Primary,
            SIZE,
        ),
        (
            "backup size too small",
            |image| set_u32(image, LAST, HEADER_SIZE, 91),
            Backup,
            SIZE,
        ),
        (
            "backup size too large",
            |image| set_u32(image, LAST, HEADER_SIZE, 513),
            Backup,
            SIZE,
        ),
        (
            "primary position",
            |image| set_u64(image, 1, OWN_LBA, 2),
            Primary,
            "header states another position",
        ),
        (
            "backup position",
            |image| set_u64(image, LAST, OWN_LBA, LAST - 1),
            Backup,
            "header states another position",
        ),
        (
            "primary header checksum",
            |image| header(image, 1)[HEADER_CRC] ^= 1,
            Primary,
            "wrong checksum of the header",
        ),
        (
            "backup header checksum",
            |image| header(image, LAST)[HEADER_CRC] ^= 1,
            Backup,
            "wrong checksum of the header",
        ),
        (
            "primary entries checksum",
            |image| image[34 * SECTOR - 1] ^= 1,
            Primary,
            "wrong checksum of the entries",
        ),
        (
            "backup entries checksum",
            |image| image[LAST as usize * SECTOR - 1] ^= 1,
            Backup,
            "wrong checksum of the entries",
        ),
        (
            "primary entry size",
            |image| set_u32(image, 1, ENTRY_SIZE, 384),
            Primary,
            ENTRY,
        ),
        (
            "backup entry size",
            |image| set_u32(image, LAST, ENTRY_SIZE, 8192),
            Backup,
            ENTRY,
        ),
    ]
};

const BACKUP_POSITION_AND_AGREEMENT_ROWS: &[Row] = {
    use TableCopy::{Backup, Both};
    const BEYOND: &str = "header is beyond the end of the disk";
    const DISAGREE: &str = "the headers disagree";
    &[
        (
            "backup header beyond the end",
            |image| set_u64(image, 1, ALTERNATE_LBA, SECTORS),
            Backup,
            BEYOND,
        ),
        (
            "image cut off before the backup table",
            |image| image.truncate(BACKUP as usize * SECTOR),
            Backup,
            BEYOND,
        ),
        (
            "image cut off before the backup header",
            |image| image.truncate(LAST as usize * SECTOR),
            Backup,
            BEYOND,
        ),
        (
            "backup header is elsewhere",
            |image| set_u64(image, 1, ALTERNATE_LBA, LAST - 40),
            Backup,
            "header has no signature",
        ),
        (
            "disk GUID",
            |image| set(image, LAST, &[(DISK_GUID, b"another GUID 012")]),
            Both,
            DISAGREE,
        ),
        (
            "first usable sector",
            |image| set_u64(image, LAST, FIRST_USABLE, 35),
            Both,
            DISAGREE,
        ),
        (
            "last usable sector",
            |image| set_u64(image, LAST, LAST_USABLE, BACKUP - 2),
            Both,
            DISAGREE,
        ),
        (
            "entry count",
            |image| set_u32(image, LAST, ENTRY_COUNT, 127),
            Both,
            DISAGREE,
        ),
        (
            "entry size",
            |image| {
                let entries_lba = (LAST - 64).to_le_bytes();
                let fields: [(usize, &[u8]); 2] =
                    [(ENTRY_SIZE, &[0, 1, 0, 0]), (ENTRIES_LBA, &entries_lba)];
                set(image, LAST, &fields);
            },
            Both,
            DISAGREE,
        ),
        (
            "entries checksum",
            |image| {
                // Both arrays match their own header.
                let array = &mut image[BACKUP as usize * SECTOR..LAST as usize * SECTOR];
                array[56] = b'x';
                let crc = crc32(array);
                set_u32(image, LAST, ENTRIES_CRC, crc);
            },
            Both,
            DISAGREE,
        ),
    ]
};

const PLACEMENT_ROWS: &[Row] = {
    use TableCopy::{Backup, Both, Primary};
    const ON_HEADER: &str = "entries overlap the header or are on its wrong side";
    const ON_TABLE: &str = "a partition overlaps the table";
    const UNUSABLE: &str = "a partition is outside the usable range";
    &[
        (
            "primary entries on their header",
            |image| set_u64(image, 1, ENTRIES_LBA, 1),
            Primary,
            ON_HEADER,
        ),
        (
            "backup entries on their header",
            |image| set_u64(image, LAST, ENTRIES_LBA, BACKUP + 1),
            Backup,
            ON_HEADER,
        ),
        (
            "primary entries on the backup table",
            |image| set_u64(image, 1, ENTRIES_LBA, BACKUP - 31),
            Both,
            "the tables overlap",
        ),
        (
            "backup entries on the primary table",
            |image| set_u64(image, LAST, ENTRIES_LBA, 33),
            Both,
            "the tables overlap",
        ),
        (
            "partition on the primary entries",
            |image| {
                set_both(image, FIRST_USABLE, 33);
                set_second_entry(image, ENTRY_FIRST, 33);
                set_second_entry(image, ENTRY_LAST, 33);
            },
            Primary,
            ON_TABLE,
        ),
        (
            "partition on the backup entries",
            |image| {
                set_both(image, LAST_USABLE, BACKUP);
                set_second_entry(image, ENTRY_LAST, BACKUP);
            },
            Backup,
            ON_TABLE,
        ),
        (
            "partition before the usable range",
            |image| set_both(image, FIRST_USABLE, 101),
            Primary,
            UNUSABLE,
        ),
        (
            "partition after the usable range",
            |image| set_both(image, LAST_USABLE, 298),
            Primary,
            UNUSABLE,
        ),
        (
            "partitions share a sector",
            |image| set_second_entry(image, ENTRY_FIRST, 199),
            Primary,
            "partitions overlap",
        ),
        (
            "partition ends before it starts",
            |image| set_second_entry(image, ENTRY_LAST, 199),
            Primary,
            "a partition ends before it starts",
        ),
        (
            "partition beyond the end",
            |image| {
                set_both(image, LAST_USABLE, u64::MAX);
                set_second_entry(image, ENTRY_LAST, SECTORS);
            },
            Primary,
            "a partition is beyond the end of the disk",
        ),
        (
            "partition end overflows",
            |image| {
                set_both(image, LAST_USABLE, u64::MAX);
                set_second_entry(image, ENTRY_LAST, u64::MAX);
            },
            Primary,
            "a partition is beyond the end of the disk",
        ),
    ]
};

#[test]
fn accepts_tables_at_the_edge_of_each_rule() {
    // Partitions touch each other, both ends of the usable range and both tables.
    let entries = vec![Some(entry(500, BACKUP - 1)), Some(entry(34, 499))];
    let image = GptImage::new(SECTOR, SECTORS, entries).build();
    assert_eq!(read(image).unwrap().gpt.partitions.len(), 2);

    let mut image = two_partitions().build();
    set_u32(&mut image, 1, HEADER_SIZE, 512);
    set_u32(&mut image, LAST, HEADER_SIZE, 512);
    read(image).expect("a header may fill its sector");

    let mut image = two_partitions().build();
    image[MBR_TYPE] = 0x07;
    image[MBR_TYPE + 3 * 16] = 0xEE;
    read(image).expect("the entry of type 0xEE may be any of the four");
}

#[test]
fn accepts_backup_gpt_before_the_end() {
    let mut image = two_partitions().build();
    let expected = read(image.clone()).unwrap();
    image.resize(image.len() + (1 << 20), 0xA5);
    assert_eq!(read(image).unwrap(), expected);
}

/// An image with tables for both sector sizes. Those for 512 bytes end where the header for
/// 4096 bytes starts.
fn two_sector_sizes() -> Vec<u8> {
    let mut small = GptImage::new(512, SECTORS, vec![Some(entry(600, 699))]);
    small.entry_count = 24;
    let mut image = small.build();
    let [(_, primary), (offset, backup)] =
        GptImage::new(4096, 64, vec![Some(entry(10, 19))]).extents();
    put(&mut image, 4096, &primary[4096..]);
    put(&mut image, offset as usize, &backup);
    image
}

#[test]
fn ambiguous_sector_size_needs_a_choice() {
    let source = MemorySource::new(two_sector_sizes());
    let result = DiskLayout::read(&source, None);
    assert!(
        matches!(&result, Err(Error::InvalidArgument { detail }) if detail.contains("sector size")),
        "{result:?}"
    );
    for (bytes, sector_size, first_lba) in
        [(512, SectorSize::B512, 600), (4096, SectorSize::B4096, 10)]
    {
        let gpt = DiskLayout::read(&source, Some(bytes)).unwrap().gpt;
        assert_eq!(gpt.sector_size, sector_size);
        assert_eq!(gpt.partitions[0].first_lba, first_lba, "{bytes}");
    }
}

#[test]
fn only_a_valid_header_makes_the_sector_size_ambiguous() {
    for (offset, expected) in [(512, SectorSize::B4096), (4096, SectorSize::B512)] {
        let mut image = two_sector_sizes();
        image[offset + HEADER_CRC] ^= 1;
        assert_eq!(read(image).unwrap().gpt.sector_size, expected);
    }
    let mut image = two_sector_sizes();
    image[512 + HEADER_CRC] ^= 1;
    image[4096 + HEADER_CRC] ^= 1;
    let result = read(image);
    assert!(
        matches!(
            result,
            Err(Error::InvalidTable {
                table: TableCopy::Primary,
                ..
            })
        ),
        "{result:?}"
    );
}

#[track_caller]
fn assert_unsupported(case: &str, result: Result<DiskLayout, Error>, expected: &str) {
    assert!(
        matches!(&result, Err(Error::Unsupported { what }) if *what == expected),
        "{case}: {result:?}"
    );
}

#[test]
fn refuses_image_without_gpt() {
    let mut mbr_disk = vec![0; 1 << 20];
    put(&mut mbr_disk, 446, &[0x80, 0, 0, 0, 0x07]);
    put(&mut mbr_disk, 510, &[0x55, 0xAA]);

    let mut ntfs_volume = vec![0; 1 << 20];
    // Boot code fills the place of the MBR entries.
    ntfs_volume[90..510].fill(0xCD);
    put(&mut ntfs_volume, 0, b"\xEB\x52\x90NTFS    ");
    put(&mut ntfs_volume, 510, &[0x55, 0xAA]);

    let rows = [
        ("MBR disk", mbr_disk, "an MBR disk"),
        (
            "NTFS volume",
            ntfs_volume,
            "an NTFS volume without a partition table",
        ),
        ("empty file", vec![], "an empty file"),
        ("100 bytes", vec![0; 100], "a file shorter than one sector"),
        (
            "zeros",
            vec![0; 1 << 20],
            "an image without a partition table",
        ),
    ];
    for (case, image, expected) in rows {
        assert_unsupported(case, read(image), expected);
    }
}

#[test]
fn protective_mbr_without_any_header_is_a_damaged_table() {
    let image = two_partitions().build();
    for len in [512, 1024, 8192] {
        let mut image = image[..len].to_vec();
        image[512..].fill(0);
        let result = read(image);
        assert!(
            matches!(
                result,
                Err(Error::InvalidTable {
                    table: TableCopy::Primary,
                    ..
                })
            ),
            "{len}: {result:?}"
        );
    }
}

#[test]
fn number_of_used_entries_is_limited() {
    for count in [1, 128] {
        let gpt = read(small_partitions(count).build()).unwrap().gpt;
        assert_eq!(gpt.partitions.len() as u64, count);
    }
    let none = read(small_partitions(0).build());
    assert_unsupported("0", none, "a disk without partitions");
    let many = read(small_partitions(129).build());
    assert_unsupported("129", many, "more than 128 partitions");
}

#[test]
fn table_length_is_limited() {
    // With MBR and header, 8184 entries make exactly 1 MiB.
    let image = |entry_count| {
        let mut image = GptImage::new(SECTOR, 8192, vec![Some(entry(3000, 3099))]);
        image.entry_count = entry_count;
        image.build()
    };
    let [primary, _] = read(image(8184)).unwrap().raw_extents;
    assert_eq!(primary.bytes.len(), 1 << 20);
    assert_unsupported(
        "8185 entries",
        read(image(8185)),
        "a partition table above 1 MiB",
    );
}

#[test]
fn image_length_is_a_multiple_of_the_sector_size() {
    for (sector_size, excess) in [(512, 1), (512, 511), (4096, 1), (4096, 512), (4096, 4095)] {
        let mut image = GptImage::new(sector_size, 128, vec![Some(entry(40, 59))]).build();
        read(image.clone()).unwrap();
        image.resize(image.len() + excess, 0);
        assert_unsupported(
            &format!("{sector_size} + {excess}"),
            read(image),
            "an image length that is no multiple of the sector size",
        );
    }
}

/// A disk of zeros except for its tables.
struct Sparse {
    size: u64,
    parts: [(u64, Vec<u8>); 2],
}

impl Sparse {
    fn byte(&self, position: u64) -> u8 {
        let find = |(start, bytes): &(u64, Vec<u8>)| {
            let index = position.checked_sub(*start)?;
            bytes.get(index as usize).copied()
        };
        self.parts.iter().find_map(find).unwrap_or(0)
    }
}

impl BlockSource for Sparse {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        for (position, byte) in (offset..).zip(buf) {
            *byte = self.byte(position);
        }
        Ok(())
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

#[test]
fn partition_length_is_limited() {
    const LIMIT: u64 = 64 << 40;
    for sector_size in [512, 4096] {
        let read = |sectors: u64| {
            let first = 2048;
            let partition = entry(first, first + sectors - 1);
            let disk_sectors = first + sectors + 2048;
            let image = GptImage::new(sector_size, disk_sectors, vec![Some(partition)]);
            let source = Sparse {
                size: disk_sectors * sector_size as u64,
                parts: image.extents(),
            };
            DiskLayout::read(&source, None)
        };
        let sectors = LIMIT / sector_size as u64;
        assert_eq!(read(sectors).unwrap().gpt.partitions[0].len, LIMIT);
        let above = read(sectors + 1);
        assert_unsupported(&format!("{sector_size}"), above, "a partition above 64 TiB");
    }
}
