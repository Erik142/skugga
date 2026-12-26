//! Disk images whose partitions have given content.

use std::ops::Range;

use crate::gpt_builder::{Entry, GptImage, name};

pub const SECTOR: usize = 512;
/// Position of the first partition. It is no multiple of a chunk or an allocation unit.
const FIRST_LBA: usize = 35;
/// Sectors between two partitions, and before the backup table.
const GAP: usize = 3;
const BACKUP_TABLE: usize = 33;

pub struct Image {
    pub bytes: Vec<u8>,
    /// In bytes, by partition number.
    pub partitions: Vec<Range<usize>>,
}

impl Image {
    /// An image with 512-byte sectors whose partitions have types that no program knows. For the
    /// rest see [`Image::with_types`].
    pub fn new(contents: &[Vec<u8>]) -> Self {
        let types = (1..).map(|number| [number; 16]);
        let partitions: Vec<_> = types.zip(contents.iter().cloned()).collect();
        Self::with_types(SECTOR, &partitions)
    }

    /// Takes the type GUID and the content of each partition. The length of each content is a
    /// multiple of the sector size. What lies outside the partitions and the tables is not zero.
    pub fn with_types(sector_size: usize, contents: &[([u8; 16], Vec<u8>)]) -> Self {
        let mut entries = Vec::new();
        let mut partitions = Vec::new();
        let mut next = FIRST_LBA;
        for (seed, (type_guid, content)) in (1..).zip(contents) {
            assert!(content.len().is_multiple_of(sector_size));
            let end = next + content.len() / sector_size;
            entries.push(Some(entry(seed, *type_guid, next..end)));
            partitions.push(next * sector_size..end * sector_size);
            next = end + GAP;
        }

        let table = GptImage::new(sector_size, (next + BACKUP_TABLE) as u64, entries);
        let mut bytes = table.build();
        for partition in &partitions {
            bytes[partition.end..][..GAP * sector_size].fill(0xA5);
        }
        for (range, (_, content)) in partitions.iter().zip(contents) {
            bytes[range.clone()].copy_from_slice(content);
        }
        Self { bytes, partitions }
    }
}

fn entry(seed: u8, type_guid: [u8; 16], sectors: Range<usize>) -> Entry {
    Entry {
        type_guid,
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
