//! The rules about the disk and the partition tables in its raw extents.

use super::common::fixture::gpt_builder::{
    ALTERNATE_LBA, DISK_GUID, ENTRIES_LBA, ENTRY_SIZE, FIRST_USABLE, HEADER_SIZE, LAST_USABLE,
    OWN_LBA, REVISION, put,
};
use super::edit::{
    DISK, EXTENT, EXTENT_FIXED, STREAM, body, edit, read_u64, remove, set, set_gpt_entry,
    set_gpt_header, set_gpt_headers,
};
use super::rules::{Rule, rule};
use super::samples::{DISK_SECTORS, Sample};

const THE_DISK: (u16, usize) = (DISK, 0);
/// The stream with all sectors.
const ALL: (u16, usize) = (STREAM, 1);
/// The entries in the tables of the sample.
const ENTRIES: usize = 4;

fn lengthen_extent(content: &mut Vec<u8>) {
    let len = (1 << 20) + 1_u32;
    edit(content, (EXTENT, 0), |body| {
        body.resize(EXTENT_FIXED + len as usize, 0);
        put(body, 8, &len.to_le_bytes());
    });
}

/// Adds a sector of zeros to a raw extent, at its start or its end. The disk gets one more too, so
/// that there is room.
fn add_sector(content: &mut Vec<u8>, copy: usize, is_at_start: bool) {
    const SECTOR: usize = 512;
    set(content, THE_DISK, 8, &(DISK_SECTORS + 1).to_le_bytes());
    edit(content, (EXTENT, copy), |body| {
        let at = if is_at_start {
            EXTENT_FIXED
        } else {
            body.len()
        };
        body.splice(at..at, [0; SECTOR]);
        let offset = read_u64(body, 0) - if is_at_start { SECTOR as u64 } else { 0 };
        put(body, 0, &offset.to_le_bytes());
        let len = (body.len() - EXTENT_FIXED) as u32;
        put(body, 8, &len.to_le_bytes());
    });
}

pub const DISK_AND_EXTENTS: &[Rule] = &[
    rule(
        "D1",
        Sample::Disk,
        |c| set(c, THE_DISK, 0, &1024_u32.to_le_bytes()),
        "logical sector size is neither 512 nor 4096",
    ),
    rule(
        "D2",
        Sample::Disk,
        |c| set(c, THE_DISK, 4, &[0; 4]),
        "physical sector size is no power of two from the logical one to 1 MiB",
    ),
    rule(
        "E1",
        Sample::Disk,
        |c| remove(c, (EXTENT, 1)),
        "a GPT disk needs one raw extent of each role",
    ),
    rule(
        "E2",
        Sample::Disk,
        |c| set(c, (EXTENT, 0), 0, &512_u64.to_le_bytes()),
        "raw extent does not match its header",
    ),
    rule(
        "E3",
        Sample::Disk,
        |c| add_sector(c, 0, false),
        "raw extent does not match its header",
    ),
    rule(
        "E4",
        Sample::Disk,
        |c| add_sector(c, 1, true),
        "raw extent does not match its header",
    ),
    rule(
        "E5",
        Sample::Disk,
        |c| add_sector(c, 1, false),
        "header has no signature",
    ),
    rule(
        "E6",
        Sample::Disk,
        lengthen_extent,
        "raw extent is larger than 1 MiB",
    ),
    rule(
        "E7",
        Sample::Disk,
        |c| set(c, (EXTENT, 1), 0, &(1_u64 << 40).to_le_bytes()),
        "raw extent is outside the disk",
    ),
];

/// Inverts a bit in the bytes of a raw extent.
fn flip_in_table(content: &mut [u8], copy: usize, at: usize) {
    let start = body(content, (EXTENT, copy)).start + EXTENT_FIXED;
    content[start + at] ^= 1;
}

/// Both headers use the entries in sector 2, and the backup header is behind them.
fn overlap_tables(content: &mut [u8]) {
    set(content, (EXTENT, 1), 0, &1024_u64.to_le_bytes());
    set_gpt_header(content, 0, ALTERNATE_LBA, &3_u64.to_le_bytes());
    set_gpt_header(content, 1, OWN_LBA, &3_u64.to_le_bytes());
    set_gpt_header(content, 1, ENTRIES_LBA, &2_u64.to_le_bytes());
}

/// The usable range and the last partition end behind the disk.
fn leave_disk(content: &mut [u8]) {
    set_gpt_headers(content, LAST_USABLE, &DISK_SECTORS.to_le_bytes());
    set_gpt_entry(content, (2, ENTRIES), 40, DISK_SECTORS);
}

/// The sector with the protective MBR comes first, then the header, then the entries.
pub const TABLES: &[Rule] = &[
    rule(
        "G1",
        Sample::Disk,
        |c| flip_in_table(c, 0, 510),
        "there is no protective MBR",
    ),
    rule(
        "G2",
        Sample::Disk,
        |c| flip_in_table(c, 0, 446 + 4),
        "there is no protective MBR",
    ),
    rule(
        "G3",
        Sample::Disk,
        |c| flip_in_table(c, 0, 512),
        "header has no signature",
    ),
    rule(
        "G4",
        Sample::Disk,
        |c| set_gpt_header(c, 0, REVISION, &[1]),
        "header revision is not 1.0",
    ),
    rule(
        "G5",
        Sample::Disk,
        |c| set_gpt_header(c, 0, HEADER_SIZE, &[91]),
        "header length is not from 92 to the sector size",
    ),
    rule(
        "G6",
        Sample::Disk,
        |c| flip_in_table(c, 0, 512 + FIRST_USABLE),
        "wrong checksum of the header",
    ),
    rule(
        "G7",
        Sample::Disk,
        |c| set_gpt_header(c, 0, OWN_LBA, &[2]),
        "header states another position",
    ),
    rule(
        "G8",
        Sample::Disk,
        |c| set_gpt_headers(c, ENTRY_SIZE, &[64]),
        "entry size is not 128 x 2^n up to 4096",
    ),
    rule(
        "G9",
        Sample::Disk,
        |c| set_gpt_header(c, 0, ENTRIES_LBA, &(1_u64 << 40).to_le_bytes()),
        "entries are beyond the end of the disk",
    ),
    rule(
        "G10",
        Sample::Disk,
        |c| set_gpt_header(c, 0, ENTRIES_LBA, &[1]),
        "entries overlap the header or are on its wrong side",
    ),
    rule(
        "G11",
        Sample::Disk,
        |c| set_gpt_header(c, 1, ENTRIES_LBA, &(DISK_SECTORS - 1).to_le_bytes()),
        "entries overlap the header or are on its wrong side",
    ),
    rule(
        "G12",
        Sample::Disk,
        |c| flip_in_table(c, 0, 1024),
        "wrong checksum of the entries",
    ),
    rule(
        "G13",
        Sample::Disk,
        |c| set_gpt_header(c, 0, ALTERNATE_LBA, &(1_u64 << 40).to_le_bytes()),
        "header states another position",
    ),
    rule(
        "G14",
        Sample::Disk,
        |c| set_gpt_header(c, 1, DISK_GUID, &[9]),
        "the headers disagree",
    ),
    rule(
        "G15",
        Sample::Disk,
        |c| set_gpt_header(c, 1, ALTERNATE_LBA, &[2]),
        "the backup header does not point to the primary",
    ),
    rule(
        "G16",
        Sample::Disk,
        |c| overlap_tables(c),
        "the tables overlap",
    ),
    rule(
        "G17",
        Sample::Disk,
        |c| set_gpt_entry(c, (0, ENTRIES), 40, 39),
        "a partition ends before it starts",
    ),
    rule(
        "G18",
        Sample::Disk,
        |c| set_gpt_headers(c, FIRST_USABLE, &[41]),
        "a partition is outside the usable range",
    ),
    rule(
        "G19",
        Sample::Disk,
        |c| leave_disk(c),
        "a partition is beyond the end of the disk",
    ),
    rule(
        "G20",
        Sample::Disk,
        |c| set_gpt_entry(c, (0, ENTRIES), 40, 600),
        "partitions overlap",
    ),
    rule(
        "G21",
        Sample::Disk,
        |c| {
            set_gpt_headers(c, FIRST_USABLE, &[2]);
            set_gpt_entry(c, (0, ENTRIES), 32, 2);
        },
        "a partition overlaps the table",
    ),
];

pub const PARTITIONS: &[Rule] = &[
    rule(
        "V1",
        Sample::Disk,
        |c| set(c, THE_DISK, 24, &[9]),
        "disk GUID differs from the partition table",
    ),
    rule(
        "V2",
        Sample::Disk,
        |c| set(c, THE_DISK, 40, &[5]),
        "partition count differs from the partition table",
    ),
    rule(
        "V3",
        Sample::Disk,
        |c| set(c, ALL, 4, &[5]),
        "partition numbers differ from the partition table",
    ),
    rule(
        "V4",
        Sample::Disk,
        |c| set(c, ALL, 8, &[9]),
        "partition type differs from the partition table",
    ),
    rule(
        "V5",
        Sample::Disk,
        |c| set(c, ALL, 24, &[9]),
        "partition GUID differs from the partition table",
    ),
    rule(
        "V6",
        Sample::Disk,
        |c| set(c, ALL, 40, &[9]),
        "partition attributes differ from the partition table",
    ),
    rule(
        "V7",
        Sample::Disk,
        |c| set(c, ALL, 72, &[9]),
        "partition name differs from the partition table",
    ),
    rule(
        "V8",
        Sample::Disk,
        |c| set(c, ALL, 48, &601_u64.to_le_bytes()),
        "first LBA differs from the partition table",
    ),
    rule(
        "V9",
        Sample::Disk,
        |c| set(c, ALL, 56, &65024_u64.to_le_bytes()),
        "stream length differs from the partition table",
    ),
];
