use super::{DiskSize, Gpt, GptError, SectorSize, TableCopy};
use crate::manifest::{ExtentRole, RawExtent};

#[path = "../../tests/support/gpt_builder.rs"]
mod gpt_builder;

use gpt_builder::{Entry, GptImage, put, seal_header};
use proptest::prelude::*;

const SECTORS: usize = 128;
const DISK: DiskSize = DiskSize {
    sector_size: SectorSize::B512,
    len: SECTORS as u64 * 512,
};
/// First sector of the backup table.
const BACKUP: usize = SECTORS - 33;

fn image(first_lba: u64, last_lba: u64) -> Vec<u8> {
    let entry = Entry {
        type_guid: [1; 16],
        guid: [2; 16],
        first_lba,
        last_lba,
        attributes: 0,
        name: [0; 72],
    };
    GptImage::new(512, SECTORS as u64, vec![Some(entry)]).build()
}

fn extents(image: &[u8]) -> [RawExtent; 2] {
    let extent = |role, sectors: std::ops::Range<usize>| RawExtent {
        offset: sectors.start as u64 * 512,
        role,
        bytes: image[sectors.start * 512..sectors.end * 512].to_vec(),
    };
    [
        extent(ExtentRole::Primary, 0..34),
        extent(ExtentRole::Backup, BACKUP..SECTORS),
    ]
}

fn parse([primary, backup]: &[RawExtent; 2]) -> Result<Gpt, GptError> {
    Gpt::parse(DISK, primary, backup)
}

fn invalid_table(result: Result<Gpt, GptError>) -> Option<TableCopy> {
    match result {
        Err(GptError::Invalid { table, .. }) => Some(table),
        _ => None,
    }
}

#[test]
fn extents_alone_are_enough() {
    let gpt = parse(&extents(&image(40, 59))).unwrap();
    assert_eq!(gpt.partitions.len(), 1);
    assert_eq!(gpt.partitions[0].len, 20 * 512);
}

#[test]
fn damaged_byte_is_blamed_on_its_table() {
    let rows = [
        ("primary signature", 512, TableCopy::Primary),
        ("primary header", 512 + 60, TableCopy::Primary),
        ("primary entries", 34 * 512 - 1, TableCopy::Primary),
        ("backup entries", BACKUP * 512, TableCopy::Backup),
        ("backup header", (SECTORS - 1) * 512 + 60, TableCopy::Backup),
    ];
    for (case, offset, table) in rows {
        let mut image = image(40, 59);
        image[offset] ^= 1;
        assert_eq!(
            invalid_table(parse(&extents(&image))),
            Some(table),
            "{case}"
        );
    }
}

#[test]
fn header_copied_to_another_sector_is_refused() {
    let mut image = image(40, 59);
    let header = &mut image[512..1024];
    put(header, 24, &2_u64.to_le_bytes());
    seal_header(header);
    let result = parse(&extents(&image));
    assert_eq!(invalid_table(result), Some(TableCopy::Primary));
}

#[test]
fn extents_must_have_the_position_and_length_of_their_header() {
    let valid = extents(&image(40, 59));
    for (index, table) in [TableCopy::Primary, TableCopy::Backup]
        .into_iter()
        .enumerate()
    {
        let mut moved = valid.clone();
        moved[index].offset += 512;
        assert_eq!(invalid_table(parse(&moved)), Some(table), "moved");

        let mut empty = valid.clone();
        empty[index].bytes.clear();
        assert_eq!(invalid_table(parse(&empty)), Some(table), "empty");
    }
    let mut longer = valid.clone();
    longer[0].bytes.push(0);
    assert_eq!(invalid_table(parse(&longer)), Some(TableCopy::Primary));
    let mut longer = valid;
    longer[1].bytes.insert(0, 0);
    assert_eq!(invalid_table(parse(&longer)), Some(TableCopy::Backup));
}

#[test]
fn partition_length_is_checked() {
    let one_sector = parse(&extents(&image(40, 40))).unwrap();
    assert_eq!(one_sector.partitions[0].len, 512);
    for (first, last) in [(41, 40), (0, u64::MAX), (0, u64::MAX / 512)] {
        let result = parse(&extents(&image(first, last)));
        assert_eq!(
            invalid_table(result),
            Some(TableCopy::Primary),
            "{first} to {last}"
        );
    }
}

proptest! {
    /// Checksums are corrected, so that the changed fields are reached.
    #[test]
    fn changed_headers_never_panic(
        sector in prop_oneof![Just(1), Just(SECTORS - 1)],
        field in 0_usize..88,
        value: [u8; 4],
    ) {
        let mut image = image(40, 59);
        let header = &mut image[sector * 512..][..512];
        put(header, field, &value);
        seal_header(header);
        let _ = parse(&extents(&image));
    }
}
