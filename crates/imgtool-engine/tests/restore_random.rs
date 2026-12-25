//! Round trips of random disks (image-restore FR-01, FR-02).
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
mod restored_image;

use std::fs;

use backup_run::{new_repository, run};
use images::Image;
use imgtool_engine::source::MemorySource;
use ntfs_partition::{NtfsPartition, stamped};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use restore_run::restore_to;
use restored_image::{Held, assert_same_image, expected};
use tempfile::TempDir;

const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const OTHER: [u8; 16] = [7; 16];
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
/// Keeps the test fast. Volumes with large clusters are larger, because they need a few.
const MAX_LEN: usize = 6 << 20;

#[derive(Debug, Clone)]
enum Partition {
    Reserved,
    /// Its length in sectors.
    Unknown(usize),
    Ntfs(Volume),
}

#[derive(Debug, Clone)]
struct Volume {
    cluster_shift: u32,
    clusters: Index,
    tail_sectors: usize,
    dirty: bool,
    /// Lengths of runs of clusters that are used and unused in turn, repeated to the end.
    runs: Vec<usize>,
    /// Which cluster after the system files starts a run of zeros, and its length.
    zero: (Index, usize),
}

fn volume() -> impl Strategy<Value = Volume> {
    (
        9..=21_u32,
        any::<Index>(),
        0..40_usize,
        prop::bool::weighted(0.1),
        vec(prop_oneof![1..4_usize, 1..5000_usize], 1..12),
        (any::<Index>(), 0..5000_usize),
    )
        .prop_map(
            |(cluster_shift, clusters, tail_sectors, dirty, runs, zero)| Volume {
                cluster_shift,
                clusters,
                tail_sectors,
                dirty,
                runs,
                zero,
            },
        )
}

fn partition() -> impl Strategy<Value = Partition> {
    prop_oneof![
        1 => Just(Partition::Reserved),
        1 => (1..3000_usize).prop_map(Partition::Unknown),
        5 => volume().prop_map(Partition::Ntfs),
    ]
}

impl Volume {
    fn build(&self, sector_size: usize) -> (Vec<u8>, Held) {
        let mut partition = NtfsPartition {
            sector_size,
            cluster_size: sector_size.max(1 << self.cluster_shift),
            clusters: 1,
            tail: self.tail_sectors * sector_size,
            flags: self.dirty.into(),
        };
        // The number of clusters makes no difference for the size of `$Bitmap` up to 4096.
        let first = partition.metadata().end;
        let min = first + 4;
        let max = (MAX_LEN / partition.cluster_size).max(min + 4);
        partition.clusters = min + self.clusters.index(max - min);

        let runs = self.runs.iter().cycle().zip([true, false].iter().cycle());
        let used = runs.flat_map(|(&len, &used)| std::iter::repeat_n(used, len));
        let mut used: Vec<_> = used.take(partition.clusters).collect();
        used[partition.metadata()].fill(true);
        let bitmap = used.chunks(8).map(|bits| {
            let bits = bits.iter().rev();
            bits.fold(0, |byte, &used| byte << 1 | u8::from(used))
        });
        let (start, len) = self.zero;
        let start = first + start.index(partition.clusters - first);
        let zero = start..(start + len).min(partition.clusters);

        let content = partition.build(bitmap.collect(), &[zero]);
        let held = if self.dirty {
            Held::All
        } else {
            Held::Units {
                size: partition.cluster_size,
                used: content.used,
            }
        };
        (content.bytes, held)
    }
}

/// Type and content of a partition, and what a restored image must hold of it.
fn build(partition: &Partition, sector_size: usize) -> (([u8; 16], Vec<u8>), Held) {
    match partition {
        Partition::Reserved => ((RESERVED, stamped(8 * sector_size)), Held::Nothing),
        Partition::Unknown(sectors) => ((OTHER, stamped(sectors * sector_size)), Held::All),
        Partition::Ntfs(volume) => {
            let (content, held) = volume.build(sector_size);
            ((BASIC_DATA, content), held)
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_images_round_trip(
        sector_size in select(vec![512, 4096]),
        chunk_shift in 16..=22_u32,
        partitions in vec(partition(), 1..4),
    ) {
        let built = partitions.iter().map(|it| build(it, sector_size));
        let (contents, held): (Vec<_>, Vec<_>) = built.unzip();
        let image = Image::with_types(sector_size, &contents);
        let expected = expected(&image, sector_size, &held);
        let (directory, repository) = new_repository(1 << chunk_shift);
        let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
        let targets = TempDir::new().unwrap();
        let path = targets.path().join("restored.img");

        let report = restore_to(&path, directory.path(), &repository, &backup.backup_id).unwrap();

        assert_same_image(&fs::read(&path).unwrap(), &expected, "restored");
        let reserved = |it: &&Partition| matches!(it, Partition::Reserved);
        prop_assert_eq!(report.unstored.len(), partitions.iter().filter(reserved).count());
    }
}
