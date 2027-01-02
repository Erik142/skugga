//! Images of disks that no Windows has made, as large as a disk of the harness. Not a part of
//! `common`, because the builders have to be modules of the test itself.

use std::ops::Range;

use crate::gpt_builder::{Entry, GptImage, name};
use crate::images::{Image, SECTOR, noise};
use crate::ntfs_partition::{NtfsPartition, stamped};
use crate::restored_image::{Held, expected};

const MIB: usize = 1 << 20;
const CLUSTER: usize = 4096;
/// As Windows gives it to every partition with a file system for data.
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

/// The size of a disk of `Harness::create`.
const SMALL: usize = 64 * MIB;
/// All of a small image that is in no partition: the tables, and what [`Image::with_types`] leaves
/// free.
const OUTSIDE: usize = 74 * SECTOR;

/// An image of 64 MiB, and what a new disk must hold after it was restored. It has a partition that
/// is stored as a whole and an NTFS volume with used, zero and unused clusters.
pub fn small() -> (Image, Vec<u8>) {
    let volume = NtfsPartition {
        sector_size: SECTOR,
        cluster_size: CLUSTER,
        clusters: 32 * MIB / CLUSTER,
        tail: SECTOR,
        flags: 0,
    };
    // All of the first 4 MiB is used, nothing of the next 8, and half of the rest.
    let bitmap = (0..volume.clusters / 8).map(|byte| match byte {
        0..128 => 0xFF,
        128..384 => 0,
        _ => 0x5A,
    });
    let used_zeros = 512..768;
    let volume = volume.build(bitmap.collect(), &[used_zeros]);

    let mut other = noise(1, 8 * MIB);
    other.resize(16 * MIB, 0);
    other.extend(stamped(SMALL - OUTSIDE - volume.bytes.len() - other.len()));

    let parts = [([1; 16], other), (BASIC_DATA, volume.bytes)];
    let image = Image::with_types(SECTOR, &parts);
    assert_eq!(image.bytes.len(), SMALL);
    let units = Held::Units {
        size: CLUSTER,
        used: volume.used,
    };
    let expected = expected(&image, SECTOR, &[Held::All, units]);
    (image, expected)
}

/// As [`filled`], with so many GiB.
pub fn large(gib: u32) -> Image {
    filled((gib as usize) << 30)
}

/// An image with one partition of an unknown type, without zeros or anything that repeats itself. A
/// restore writes every sector of the disk. It can be large, so it is built in place.
pub fn filled(len: usize) -> Image {
    const BLOCK: usize = 4 * MIB;
    const STAMP_INTERVAL: usize = 64 << 10;

    let partition = MIB..len - MIB;
    let sectors = (len / SECTOR) as u64;
    let table = GptImage::new(SECTOR, sectors, vec![Some(entry(&partition))]);
    let mut bytes = table.build();
    let block = noise(2, BLOCK);
    for piece in bytes[partition.clone()].chunks_mut(BLOCK) {
        piece.copy_from_slice(&block[..piece.len()]);
    }
    for at in partition.clone().step_by(STAMP_INTERVAL) {
        bytes[at..at + 8].copy_from_slice(&(at as u64).to_le_bytes());
    }
    Image {
        bytes,
        partitions: vec![partition],
    }
}

fn entry(partition: &Range<usize>) -> Entry {
    Entry {
        type_guid: [1; 16],
        guid: [2; 16],
        first_lba: (partition.start / SECTOR) as u64,
        last_lba: (partition.end / SECTOR) as u64 - 1,
        attributes: 0,
        name: name("synthetic"),
    }
}
