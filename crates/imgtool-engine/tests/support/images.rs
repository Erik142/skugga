//! Disk images whose partitions have given content.

use std::ops::Range;

use crate::gpt_builder::{Entry, GptImage, name};

pub const SECTOR: usize = 512;
/// Position of the first partition. It is no multiple of a chunk or an allocation unit.
const FIRST_LBA: usize = 35;
/// Sectors between two partitions, and before the backup table.
const GAP: usize = 3;
const BACKUP_TABLE: usize = 33;

/// An image with 512-byte sectors.
pub struct Image {
    pub bytes: Vec<u8>,
    /// In bytes, by partition number.
    pub partitions: Vec<Range<usize>>,
}

impl Image {
    /// The length of each content is a multiple of the sector size. What lies outside the
    /// partitions and the tables is not zero.
    pub fn new(contents: &[Vec<u8>]) -> Self {
        let mut entries = Vec::new();
        let mut partitions = Vec::new();
        let mut next = FIRST_LBA;
        for (seed, content) in (1..).zip(contents) {
            assert!(content.len().is_multiple_of(SECTOR));
            let end = next + content.len() / SECTOR;
            entries.push(Some(entry(seed, next..end)));
            partitions.push(next * SECTOR..end * SECTOR);
            next = end + GAP;
        }

        let table = GptImage::new(SECTOR, (next + BACKUP_TABLE) as u64, entries);
        let mut bytes = table.build();
        for between in gaps(&partitions) {
            bytes[between].fill(0xA5);
        }
        for (range, content) in partitions.iter().zip(contents) {
            bytes[range.clone()].copy_from_slice(content);
        }
        Self { bytes, partitions }
    }
}

fn gaps(partitions: &[Range<usize>]) -> impl Iterator<Item = Range<usize>> {
    partitions.iter().map(|it| it.end..it.end + GAP * SECTOR)
}

/// A partition of a type that no program knows.
fn entry(seed: u8, sectors: Range<usize>) -> Entry {
    Entry {
        type_guid: [seed; 16],
        guid: [seed | 0x80; 16],
        first_lba: sectors.start as u64,
        last_lba: sectors.end as u64 - 1,
        attributes: u64::from(seed) << 56 | 1,
        name: name(&format!("partition {seed}")),
    }
}

/// Reproducible bytes that do not compress; different for each seed.
pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    // SplitMix64.
    let word = |index: u64| {
        let mut z = (seed << 32 | index).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)).to_le_bytes()
    };
    (0..).flat_map(word).take(len).collect()
}
