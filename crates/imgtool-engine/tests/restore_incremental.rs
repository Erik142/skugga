//! Each backup of a series restores the image as it was then (image-restore FR-01).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restore_run;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;

use std::fs;

use backup_run::{new_repository, run};
use images::{Image, SECTOR, noise};
use imgtool_engine::source::MemorySource;
use ntfs_partition::NtfsPartition;
use restore_run::restore_to;
use restored_image::{Held, assert_same_image, expected};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
const UNKNOWN: [u8; 16] = [7; 16];
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const NTFS: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 3 * SECTOR,
    flags: 0,
};

/// An image with `other` before an NTFS volume, and what a restore of it holds. Each byte of
/// `$Bitmap` after the system files is `used`, and so is every seventh chunk of clusters.
fn state(other: Vec<u8>, used: u8) -> (Image, Vec<u8>) {
    let bitmap = (0..125).map(|byte| if byte % 14 < 2 { 0xFF } else { used });
    let ntfs = NTFS.build(bitmap.collect(), &[]);
    let units = Held::Units {
        size: NTFS.cluster_size,
        used: ntfs.used,
    };
    let image = Image::with_types(SECTOR, &[(UNKNOWN, other), (BASIC_DATA, ntfs.bytes)]);
    let expected = expected(&image, SECTOR, &[Held::All, units]);
    (image, expected)
}

#[test]
fn every_incremental_backup_restores_its_own_state() {
    let first = noise(1, 5 * CHUNK);
    let mut second = first.clone();
    second[2 * CHUNK + 7] ^= 1;
    second[3 * CHUNK..4 * CHUNK].fill(0);
    // Half of the first content is back, and the NTFS partition starts elsewhere.
    let third = [&first[..3 * CHUNK], &second[3 * CHUNK..], &noise(2, SECTOR)].concat();
    // Clusters come into use and are freed again.
    let states = [state(first, 0x0F), state(second, 0x3C), state(third, 0)];
    let (directory, repository) = new_repository(CHUNK);

    let backups = states
        .each_ref()
        .map(|(image, _)| run(&MemorySource::new(image.bytes.clone()), &repository).unwrap());

    for later in &backups[1..] {
        assert!(later.reused_chunks > 0, "{later:?}");
        assert!(later.new_raw_bytes > 0, "{later:?}");
    }
    let targets = TempDir::new().unwrap();
    for (number, (backup, (_, expected))) in backups.iter().zip(&states).enumerate() {
        let path = targets.path().join(format!("{number}.img"));
        restore_to(&path, directory.path(), &repository, &backup.backup_id).unwrap();
        let case = format!("backup {number}");
        assert_same_image(&fs::read(&path).unwrap(), expected, &case);
    }
}
