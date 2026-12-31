//! Round trips of random series of backups (restore-in-pack-order AC-01).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restore_run;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;

use std::fs;

use backup_run::{new_repository_with, run};
use images::{Image, SECTOR, noise};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use restore_run::restore_to;
use restored_image::{Held, assert_same_image, expected};
use skugga_engine::source::MemorySource;
use tempfile::TempDir;

/// The content repeats in units of this size, which is that of the smallest chunk.
const BLOCK: usize = 64 << 10;
const DEFAULT_PACK: u32 = 64 << 20;

/// Blocks with the same number are equal, and those with 0 are zero.
type Blocks = Vec<u64>;

#[derive(Debug, Clone)]
struct Partition {
    blocks: Blocks,
    /// Sectors after the last block.
    tail: usize,
}

fn partition(max_blocks: usize) -> impl Strategy<Value = Partition> {
    let block = prop_oneof![1 => Just(0), 2 => 1..6_u64, 4 => 6..1000_u64];
    (vec(block, 0..max_blocks), 1..128_usize).prop_map(|(blocks, tail)| Partition { blocks, tail })
}

/// Few partitions with many blocks, or so many that they are more than two windows.
fn partitions() -> impl Strategy<Value = Vec<Partition>> {
    prop_oneof![
        2 => vec(partition(40), 1..5),
        1 => vec(partition(4), 33..40),
    ]
}

fn image(partitions: &[Partition]) -> Image {
    let content = |partition: &Partition| {
        let blocks = partition.blocks.iter().map(|&number| match number {
            0 => vec![0; BLOCK],
            seed => noise(seed, BLOCK),
        });
        let tail = noise(5000, partition.tail * SECTOR);
        blocks.chain([tail]).collect::<Vec<_>>().concat()
    };
    Image::new(&partitions.iter().map(content).collect::<Vec<_>>())
}

/// Gives a block of a partition another number.
type Change = (Index, Index, u64);

fn apply(partitions: &mut [Partition], changes: &[Change]) {
    for (partition, block, number) in changes {
        let blocks = &mut partition.get_mut(partitions).blocks;
        let count = blocks.len().max(1);
        if let Some(block) = blocks.get_mut(block.index(count)) {
            *block = *number;
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn random_series_restores_in_pack_order(
        chunk_shift in 16..=22_u32,
        pack_size in select(vec![0, 300 << 10, 5 << 20, DEFAULT_PACK]),
        mut partitions in partitions(),
        runs in vec(vec((any::<Index>(), any::<Index>(), 0..1000_u64), 1..30), 0..3),
    ) {
        let (directory, repository) = new_repository_with(1 << chunk_shift, pack_size);
        let mut backups = Vec::new();
        for changes in [vec![]].iter().chain(&runs) {
            apply(&mut partitions, changes);
            let image = image(&partitions);
            let held: Vec<_> = partitions.iter().map(|_| Held::All).collect();
            let expected = expected(&image, SECTOR, &held);
            let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
            backups.push((report.backup_id, expected));
        }
        let targets = TempDir::new().unwrap();
        for (number, (backup, expected)) in backups.iter().enumerate() {
            let path = targets.path().join(number.to_string());
            restore_to(&path, directory.path(), &repository, backup).unwrap();
            assert_same_image(&fs::read(&path).unwrap(), expected, &format!("run {number}"));
        }
    }
}
