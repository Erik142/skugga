//! The rules of format.md section 8.

use super::common::fixture::gpt_builder::put;
use super::edit::{
    DISK, STREAM, body, count, edit, read_u32, read_u64, remove, repeat, resize_string, section,
    set,
};
use super::rules::{Rule, rule};
use super::samples::Sample;
use super::table_rules::{DISK_AND_EXTENTS, PARTITIONS, TABLES};

const INFO: (u16, usize) = (1, 0);
const THE_DISK: (u16, usize) = (DISK, 0);
const OMITTED: (u16, usize) = (5, 0);
const WRITERS: (u16, usize) = (7, 0);
const UNREADABLE: (u16, usize) = (8, 0);
/// The streams of the sample: used units, all sectors, Microsoft reserved, not stored.
const USED: (u16, usize) = (STREAM, 0);
const ALL: (u16, usize) = (STREAM, 1);
const NOT_STORED: (u16, usize) = (STREAM, 3);
/// Lengths of a failed writer in the sample and of what is before the first one.
const WRITER: usize = 24 + 6;
const WRITERS_FIXED: usize = 8;

pub fn all() -> impl Iterator<Item = &'static Rule> {
    let parts = [
        SECTIONS,
        DISK_AND_EXTENTS,
        TABLES,
        PARTITIONS,
        STREAMS,
        STREAMS_WITHOUT_CONTENT,
        OMITTED_RANGES,
        FAILED_WRITERS,
        UNREADABLE_RANGES,
    ];
    parts.into_iter().flatten()
}

fn swap_info_and_disk(content: &mut Vec<u8>) {
    let info = content[body(content, INFO)].to_vec();
    remove(content, INFO);
    let disk = body(content, THE_DISK);
    content.splice(disk.end..disk.end, section(1, true, &info));
}

/// Adds streams behind the last one.
fn add_streams(content: &mut Vec<u8>) {
    while count(content, STREAM) <= 128 {
        let last = (STREAM, count(content, STREAM) - 1);
        repeat(content, last, |stream| {
            let (index, first_lba) = (read_u32(stream, 0), read_u64(stream, 48));
            put(stream, 0, &(index + 1).to_le_bytes());
            put(stream, 48, &(first_lba + 16).to_le_bytes());
        });
    }
}

const SECTIONS: &[Rule] = &[
    rule(
        "S3",
        Sample::Disk,
        swap_info_and_disk,
        "section is repeated or out of order",
    ),
    rule(
        "S4",
        Sample::Disk,
        |c| {
            let statistics = body(c, (6, 0)).start;
            c[statistics - 14] = 1;
        },
        "section has the wrong critical flag",
    ),
    rule(
        "M1",
        Sample::Disk,
        |c| remove(c, INFO),
        "backup info or disk section is missing",
    ),
    rule(
        "M2",
        Sample::Disk,
        |c| remove(c, THE_DISK),
        "backup info or disk section is missing",
    ),
    rule(
        "M3",
        Sample::Disk,
        add_streams,
        "number of streams is not from 1 to 128",
    ),
    rule(
        "M4",
        Sample::Disk,
        |c| set(c, ALL, 0, &[0]),
        "streams are not in ascending order",
    ),
    rule(
        "I1",
        Sample::Disk,
        |c| edit(c, INFO, |info| resize_string(info, 16, 24, 1025)),
        "string is longer than 1 KiB",
    ),
];

const STREAMS: &[Rule] = &[
    rule(
        "R1",
        Sample::Disk,
        |c| set(c, ALL, 64, &[1]),
        "allocation unit is outside the limits",
    ),
    rule(
        "R2",
        Sample::LargeSectors,
        |c| set(c, USED, 64, &2048_u32.to_le_bytes()),
        "allocation unit is smaller than the logical sector size",
    ),
    rule(
        "R3",
        Sample::Disk,
        |c| edit(c, ALL, add_region),
        "stream has the wrong number of regions",
    ),
    rule(
        "R4",
        Sample::Disk,
        |c| set(c, NOT_STORED, 56, &((64_u64 << 40) + 512).to_le_bytes()),
        "stream is longer than 64 TiB",
    ),
    rule(
        "R5",
        Sample::Disk,
        |c| set(c, ALL, 56, &[1]),
        "stream length is not a multiple of the sector size",
    ),
    rule(
        "R6",
        Sample::Disk,
        |c| set(c, ALL, 48, &4000_u64.to_le_bytes()),
        "stream is outside the disk",
    ),
    rule(
        "R7",
        Sample::Disk,
        |c| set(c, ALL, 48, &100_u64.to_le_bytes()),
        "streams overlap",
    ),
    rule(
        "Q1",
        Sample::Disk,
        |c| set(c, ALL, 69, &[0]),
        "stored stream of a disk has no consistency",
    ),
    rule(
        "Q2",
        Sample::Image,
        |c| set(c, USED, 69, &[1]),
        "consistency does not match the source kind",
    ),
];

/// Adds the id of a map to a stream with one.
fn add_region(stream: &mut Vec<u8>) {
    stream[152] = 2;
    stream.extend([6; 32]);
}

const STREAMS_WITHOUT_CONTENT: &[Rule] = &[
    rule(
        "Q3",
        Sample::Disk,
        |c| set(c, NOT_STORED, 69, &[1]),
        "stream that is not stored has a consistency",
    ),
    rule(
        "N1",
        Sample::Disk,
        |c| set(c, NOT_STORED, 64, &512_u32.to_le_bytes()),
        "stream that is not stored has an allocation unit other than 4096",
    ),
    rule(
        "N2",
        Sample::Disk,
        |c| set(c, NOT_STORED, 70, &[0]),
        "encryption of a stream that is not stored does not match its type",
    ),
    rule(
        "N3",
        Sample::Disk,
        |c| set(c, NOT_STORED, 71, &[1]),
        "stream that is not stored has a file system",
    ),
    rule(
        "N4",
        Sample::Disk,
        |c| set(c, NOT_STORED, 144, &[1]),
        "stream that is not stored has a volume serial number",
    ),
];

/// The first range starts at 8 with its offset, and its length is at 16. The second starts at 32.
const OMITTED_RANGES: &[Rule] = &[
    rule(
        "O1",
        Sample::Disk,
        |c| repeat(c, OMITTED, |_| ()),
        "omitted ranges are repeated or not in ascending order",
    ),
    rule(
        "O2",
        Sample::Disk,
        |c| set(c, OMITTED, 0, &[1]),
        "omitted ranges belong to no stream",
    ),
    rule(
        "O3",
        Sample::Disk,
        |c| set(c, OMITTED, 0, &[3]),
        "omitted ranges belong to a stream that is not stored by used units",
    ),
    rule(
        "O4",
        Sample::Disk,
        |c| set(c, OMITTED, 16, &2048_u64.to_le_bytes()),
        "omitted range does not consist of whole allocation units",
    ),
    rule(
        "O5",
        Sample::Disk,
        |c| set(c, OMITTED, 16, &[0; 8]),
        "omitted range is empty",
    ),
    rule(
        "O6",
        Sample::Disk,
        |c| set(c, OMITTED, 32 + 8, &(1_u64 << 20).to_le_bytes()),
        "omitted range is outside its stream",
    ),
    rule(
        "O7",
        Sample::Disk,
        |c| set(c, OMITTED, 32, &4096_u64.to_le_bytes()),
        "omitted ranges overlap or are not in ascending order",
    ),
];

/// Copies the first failed writer until there are `count`.
pub fn resize_writers(writers: &mut Vec<u8>, count: usize) {
    let first = writers[WRITERS_FIXED..][..WRITER].to_vec();
    writers.truncate(WRITERS_FIXED);
    writers.extend(first.repeat(count));
    let counts = [count as u32; 2].map(u32::to_le_bytes).concat();
    put(writers, 0, &counts);
}

fn add_writers_to_image(content: &mut Vec<u8>) {
    let disk = Sample::Disk.content();
    content.extend(section(7, false, &disk[body(&disk, WRITERS)]));
}

const FAILED_WRITERS: &[Rule] = &[
    rule(
        "W1",
        Sample::Image,
        add_writers_to_image,
        "failed writers belong to a source that is no disk",
    ),
    rule(
        "W2",
        Sample::Disk,
        |c| edit(c, WRITERS, |writers| resize_writers(writers, 65)),
        "more than 64 failed writers are listed",
    ),
    rule(
        "W3",
        Sample::Disk,
        |c| set(c, WRITERS, 4, &[3]),
        "number of failed writers does not match their list",
    ),
    rule(
        "W4",
        Sample::Disk,
        |c| set(c, WRITERS, WRITERS_FIXED + 16, &[0]),
        "failed writer has no failure code",
    ),
    rule(
        "W5",
        Sample::Disk,
        |c| edit(c, WRITERS, |writers| resize_string(writers, 28, 32, 1025)),
        "name of a failed writer is longer than 1 KiB",
    ),
    rule(
        "W6",
        Sample::Disk,
        |c| set(c, WRITERS, WRITERS_FIXED, &[3]),
        "failed writers are not in ascending order",
    ),
];

/// Takes the ranges of a list.
fn clear_ranges(list: &mut Vec<u8>) {
    list.truncate(8);
    list[4] = 0;
}

/// The first range starts at 8 with its offset, and its length is at 16. The second starts at 24.
const UNREADABLE_RANGES: &[Rule] = &[
    rule(
        "U1",
        Sample::Disk,
        |c| repeat(c, UNREADABLE, |_| ()),
        "unreadable ranges are repeated or not in ascending order",
    ),
    rule(
        "U2",
        Sample::Disk,
        |c| set(c, UNREADABLE, 0, &[1]),
        "unreadable ranges belong to no stream",
    ),
    rule(
        "U3",
        Sample::Disk,
        |c| set(c, (8, 1), 0, &[9]),
        "unreadable ranges belong to a stream that is not stored",
    ),
    rule(
        "U4",
        Sample::Disk,
        |c| edit(c, UNREADABLE, clear_ranges),
        "list of unreadable ranges is empty",
    ),
    rule(
        "U5",
        Sample::Disk,
        |c| set(c, UNREADABLE, 8, &[1]),
        "unreadable range does not consist of whole sectors",
    ),
    rule(
        "U6",
        Sample::Disk,
        |c| set(c, UNREADABLE, 16, &[0; 8]),
        "unreadable range is empty",
    ),
    rule(
        "U7",
        Sample::Disk,
        |c| set(c, UNREADABLE, 24, &(1_u64 << 20).to_le_bytes()),
        "unreadable range is outside its stream",
    ),
    rule(
        "U8",
        Sample::Disk,
        |c| set(c, UNREADABLE, 24, &512_u64.to_le_bytes()),
        "unreadable ranges overlap, touch or are not in ascending order",
    ),
];
