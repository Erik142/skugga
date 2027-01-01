//! The rules of packs, index files, tombstones and region maps.

use skugga_format::blob::BlobType;
use skugga_format::header::HEADER_LEN;

use super::common::fixture::CHUNK_SIZE;
use super::common::fixture::gpt_builder::put;
use super::edit::read_u32;
use super::pack_samples::{HASHED_FOOTER, Record, pack, pack_ends, records};
use super::rules::{Rule, flip_from_end, of_file, rule};
use super::samples::{OBJECT, Sample, id};

/// The pack with a change in its second record, which is compressed, and in the entry for it.
fn change_record(content: &mut Vec<u8>, change: impl FnOnce(&mut Record)) {
    let [first, mut second] = records();
    change(&mut second);
    *content = pack(&[first, second]);
}

/// Changes the part of the footer before the hash.
fn change_footer(content: &mut [u8], at: usize, change: impl FnOnce(u32) -> u32) {
    let at = content.len() - HASHED_FOOTER + at;
    let value = read_u32(content, at);
    put(content, at, &change(value).to_le_bytes());
}

/// Where the directory starts, which has two entries.
fn directory(content: &[u8]) -> usize {
    content.len() - HASHED_FOOTER - 2 * 48
}

/// Puts bytes between the last record and the directory.
fn insert_gap(content: &mut Vec<u8>) {
    let start = directory(content);
    content.splice(start..start, [0; 8]);
    change_footer(content, 0, |offset| offset + 8);
    change_footer(content, 16, |len| len + 8);
}

/// A frame gives its content again if it is repeated, and there is room for its bytes.
fn repeat_frame(content: &mut Vec<u8>) {
    change_record(content, |it| it.stored = it.stored.repeat(2));
}

pub const PACKS: &[Rule] = &[
    rule(
        "B1",
        Sample::Pack,
        |c| c[HEADER_LEN] ^= 1,
        "blob record is missing",
    ),
    rule(
        "B2",
        Sample::Pack,
        |c| {
            *c = pack(&[Record::new(
                BlobType::Data,
                &vec![1; CHUNK_SIZE as usize + 1],
            )])
        },
        "blob length is outside the limits",
    ),
    rule(
        "B3",
        Sample::Pack,
        |c| change_record(c, |it| it.raw_len = 1),
        "blob length is outside the limits",
    ),
    rule(
        "B4",
        Sample::Pack,
        |c| change_record(c, |it| it.id[0] ^= 1),
        "blob content does not match its id",
    ),
    rule(
        "B5",
        Sample::Pack,
        |c| c[HEADER_LEN + 16] ^= 1,
        "blob record differs from its directory entry",
    ),
    rule(
        "B6",
        Sample::Pack,
        repeat_frame,
        "blob is not a single zstd frame",
    ),
    rule(
        "B7",
        Sample::Pack,
        |c| change_record(c, |it| it.raw_len += 1),
        "zstd frame is damaged or has the wrong length",
    ),
    rule(
        "P1",
        Sample::Pack,
        |c| {
            let second = directory(c) + 48;
            c[second + 32] ^= 8;
        },
        "blob records are not contiguous",
    ),
    rule(
        "P2",
        Sample::Pack,
        insert_gap,
        "blob records do not end at the directory",
    ),
    rule(
        "P3",
        Sample::Pack,
        |c| change_footer(c, 0, |it| it + 8),
        "directory is not before the footer",
    ),
    rule(
        "P4",
        Sample::PackEnds,
        |c| *c = pack_ends((1 << 20) + 1, 1 << 26),
        "pack has too many blobs",
    ),
    rule(
        "P5",
        Sample::Pack,
        |c| change_footer(c, 16, |it| it + 8),
        "pack has the wrong length",
    ),
    rule(
        "P6",
        Sample::PackEnds,
        |c| *c = pack_ends(300, 1 << 30),
        "pack is above 1 GiB",
    ),
    of_file(
        "P7",
        Sample::Pack,
        |f| flip_from_end(f, 40),
        "checksum does not match",
    ),
    of_file(
        "P8",
        Sample::Pack,
        |f| flip_from_end(f, 1),
        "end marker is missing",
    ),
];

/// Where the first listed pack is in the index, behind the prefix and two superseded ones.
const LISTED: usize = HEADER_LEN + 8 + 2 * 16;
/// The second one, behind the first one and its two entries.
const LISTED_SECOND: usize = LISTED + 32 + 2 * 48;

pub const LISTS: &[Rule] = &[
    rule(
        "X1",
        Sample::Index,
        |c| put(c, HEADER_LEN + 8, OBJECT.as_bytes()),
        "index supersedes itself",
    ),
    rule(
        "X2",
        Sample::Index,
        |c| put(c, HEADER_LEN + 8, id(9).as_bytes()),
        "index names a superseded index twice",
    ),
    rule(
        "X3",
        Sample::Index,
        |c| put(c, LISTED_SECOND, id(5).as_bytes()),
        "index lists a pack twice",
    ),
    rule(
        "X4",
        Sample::Index,
        |c| c[LISTED + 16] ^= 8,
        "blob records do not end at the directory",
    ),
    rule(
        "Y1",
        Sample::Tombstone,
        |c| put(c, HEADER_LEN + 8, id(2).as_bytes()),
        "tombstone lists a pack twice",
    ),
];

/// Kinds of three chunks at 16, ids at 24, the bitmap of 34 units at 120.
pub const MAPS: &[Rule] = &[
    rule(
        "A1",
        Sample::Map,
        |c| c[0] ^= 1,
        "region map has the wrong magic bytes",
    ),
    rule(
        "A2",
        Sample::Map,
        |c| c[4] = 4,
        "region map has the wrong number of chunks",
    ),
    rule(
        "A3",
        Sample::Map,
        |c| c[9] = 8,
        "region map has another allocation unit",
    ),
    rule(
        "A4",
        Sample::Map,
        |c| c[12] = 6,
        "region map has the wrong bitmap length",
    ),
    rule(
        "A5",
        Sample::Map,
        |c| c[122] = 1,
        "chunk kind does not match the used units",
    ),
    rule(
        "A6",
        Sample::Map,
        |c| c[124] |= 4,
        "region map has a used unit after its end",
    ),
    rule(
        "A7",
        Sample::Map,
        |c| c[24 + 32] = 1,
        "chunk without data has an id",
    ),
    rule(
        "A8",
        Sample::FullMap,
        |c| c[56] ^= 1,
        "region map has an unused unit in a stream of all sectors",
    ),
    rule(
        "A9",
        Sample::Chunk,
        |c| c.truncate(c.len() - 1),
        "the length of a data blob differs from the length of its chunk",
    ),
    rule(
        "O8",
        Sample::Map,
        |c| c[120] |= 1 << 4,
        "region map marks an omitted range as used",
    ),
];
