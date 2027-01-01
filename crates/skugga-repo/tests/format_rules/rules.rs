//! For each rule a valid file, a change that breaks it, and the error.

use skugga_format::header::HEADER_LEN;
use skugga_format::{Feature, FormatError};

use super::common::fixture::gpt_builder::put;
use super::edit::{edit, read_u32, remove, section, set};
use super::samples::Sample;
use super::{file_rules, manifest_rules};

pub struct Rule {
    pub id: &'static str,
    pub sample: Sample,
    change: Change,
    pub error: FormatError,
}

enum Change {
    /// The checksum fits the changed content.
    Content(fn(&mut Vec<u8>)),
    /// The checksum is that of the unchanged content.
    File(fn(&mut Vec<u8>)),
}

pub const fn rule(
    id: &'static str,
    sample: Sample,
    change: fn(&mut Vec<u8>),
    detail: &'static str,
) -> Rule {
    Rule {
        id,
        sample,
        change: Change::Content(change),
        error: FormatError::Corrupt { detail },
    }
}

const fn unsupported(
    id: &'static str,
    sample: Sample,
    change: fn(&mut Vec<u8>),
    what: Feature,
) -> Rule {
    Rule {
        id,
        sample,
        change: Change::Content(change),
        error: FormatError::Unsupported { what },
    }
}

pub const fn of_file(
    id: &'static str,
    sample: Sample,
    change: fn(&mut Vec<u8>),
    detail: &'static str,
) -> Rule {
    Rule {
        id,
        sample,
        change: Change::File(change),
        error: FormatError::Corrupt { detail },
    }
}

impl Rule {
    pub fn broken_file(&self) -> Vec<u8> {
        let mut content = self.sample.content();
        match self.change {
            Change::Content(change) => {
                change(&mut content);
                self.sample.seal(content)
            }
            Change::File(change) => {
                let mut file = self.sample.seal(content);
                change(&mut file);
                file
            }
        }
    }
}

pub fn all() -> impl Iterator<Item = &'static Rule> {
    let parts = [
        COMMON,
        CONFIG_SECTION,
        file_rules::PACKS,
        file_rules::LISTS,
        file_rules::MAPS,
        LIMITS,
    ];
    parts.into_iter().flatten().chain(manifest_rules::all())
}

const CONFIG: (u16, usize) = (100, 0);
const TOO_LARGE: &str = "file is larger than the limit";

/// Inverts a bit of a byte, counted from the end.
pub fn flip_from_end(file: &mut [u8], distance: usize) {
    let at = file.len() - distance;
    file[at] ^= 1;
}

const COMMON: &[Rule] = &[
    rule(
        "C1",
        Sample::Disk,
        |c| set(c, (1, 0), 24, &[0xff]),
        "text is not UTF-8",
    ),
    rule(
        "C2",
        Sample::Disk,
        |c| set(c, (1, 0), 9, &[1]),
        "reserved or padding bytes are not zero",
    ),
    rule(
        "C3",
        Sample::Disk,
        |c| set(c, (1, 0), 8, &[2]),
        "unlisted value for SourceKind",
    ),
    unsupported(
        "C4",
        Sample::Config,
        |c| set(c, CONFIG, 0, &[2]),
        Feature::ReservedValue {
            field: "chunking",
            value: 2,
        },
    ),
    rule(
        "C5",
        Sample::Tombstone,
        |c| c.truncate(c.len() - 1),
        "data ends too early",
    ),
    rule(
        "C6",
        Sample::Tombstone,
        |c| c.push(0),
        "tombstone file is too long",
    ),
    rule("H1", Sample::Index, |c| c[4] ^= 1, "wrong magic bytes"),
    unsupported("H2", Sample::Index, |c| c[8] = 2, Feature::MajorVersion(2)),
    rule("H3", Sample::Index, |c| c[12] = 65, "wrong header length"),
    rule(
        "H4",
        Sample::Index,
        |c| c[16] ^= 1,
        "file belongs to another repository",
    ),
    rule(
        "H5",
        Sample::Index,
        |c| c[32] ^= 1,
        "object id does not match the file",
    ),
    unsupported(
        "H6",
        Sample::Index,
        |c| c[48] = 1,
        Feature::ReservedValue {
            field: "crypto suite",
            value: 1,
        },
    ),
    unsupported(
        "H7",
        Sample::Index,
        |c| c[52] = 1,
        Feature::IncompatibleFlags(1),
    ),
    of_file(
        "T1",
        Sample::Index,
        |f| flip_from_end(f, 40),
        "checksum does not match",
    ),
    of_file(
        "T2",
        Sample::Index,
        |f| flip_from_end(f, 1),
        "end marker is missing",
    ),
];

const CONFIG_SECTION: &[Rule] = &[
    unsupported(
        "S1",
        Sample::Config,
        |c| c.extend(section(7000, true, &[])),
        Feature::Section(7000),
    ),
    rule(
        "S2",
        Sample::Config,
        |c| c.extend_from_within(HEADER_LEN..),
        "section is repeated or out of order",
    ),
    rule(
        "K1",
        Sample::Config,
        |c| remove(c, CONFIG),
        "config section is missing",
    ),
    rule(
        "K2",
        Sample::Config,
        |c| set(c, CONFIG, 1, &[23]),
        "chunk size is outside the limits",
    ),
    rule(
        "K3",
        Sample::Config,
        |c| set(c, CONFIG, 4, &[1]),
        "wrong number of chunks per region",
    ),
    rule(
        "K4",
        Sample::Config,
        |c| set(c, CONFIG, 16, &[1, 0, 0, 0x40]),
        "target pack size is above 1 GiB",
    ),
];

/// Adds an unknown optional section, so that the file is longer than `limit`.
fn grow(content: &mut Vec<u8>, limit: usize) {
    content.extend(section(7000, false, &vec![0; limit]));
}

/// Adds ids to a list that are not in it yet, so that the file is longer than `limit`. Its count
/// is at `count_at`.
fn grow_list(content: &mut Vec<u8>, count_at: usize, limit: usize) {
    let more = (limit / 16) as u32;
    let ids = (1..=u128::from(more)).flat_map(u128::to_be_bytes);
    let list = HEADER_LEN + 8;
    content.splice(list..list, ids);
    let count = read_u32(content, count_at) + more;
    put(content, count_at, &count.to_le_bytes());
}

fn add_sections(content: &mut Vec<u8>) {
    for _ in 0..512 {
        content.extend(section(7000, false, &[]));
    }
}

const LIMITS: &[Rule] = &[
    rule(
        "L1",
        Sample::Disk,
        |c| edit(c, (2, 0), |disk| disk[8..16].fill(0xff)),
        "disk size overflows",
    ),
    rule("L2", Sample::Config, |c| grow(c, 64 << 10), TOO_LARGE),
    rule("L3", Sample::Disk, |c| grow(c, 64 << 20), TOO_LARGE),
    rule(
        "L4",
        Sample::Index,
        |c| grow_list(c, HEADER_LEN + 4, 256 << 20),
        TOO_LARGE,
    ),
    rule(
        "L5",
        Sample::Tombstone,
        |c| grow_list(c, HEADER_LEN, 16 << 20),
        TOO_LARGE,
    ),
    rule("L6", Sample::Disk, add_sections, "too many sections"),
];
