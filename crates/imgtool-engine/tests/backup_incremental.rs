//! Later backups store only what changed (image-backup FR-05, FR-06, FR-12).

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
#[path = "support/stored_units.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_units;

use std::collections::HashSet;

use backup_content::{StoredStream, read_streams};
use backup_run::{new_repository, run};
use images::{Image, SECTOR, noise};
use imgtool_engine::report::Report;
use imgtool_engine::source::MemorySource;
use imgtool_format::region_map::Chunk;
use imgtool_repo::Repository;
use ntfs_partition::NtfsPartition;
use proptest::collection::btree_set;
use proptest::prelude::*;
use stored_units::Expected;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

fn back_up(repository: &Repository, image: &[u8]) -> (Report, Vec<StoredStream>) {
    let source = MemorySource::new(image.to_vec());
    let report = run(&source, repository).unwrap();
    let streams = read_streams(repository, &report.backup_id);
    (report, streams)
}

fn data_ids(streams: &[StoredStream]) -> Vec<[u8; 32]> {
    let chunks = streams.iter().flat_map(|stored| &stored.chunks);
    chunks
        .filter_map(|chunk| match chunk {
            Chunk::Data(id) => Some(*id.as_bytes()),
            Chunk::Unused | Chunk::Zero => None,
        })
        .collect()
}

/// How many region maps of `later` are in no stream of `earlier`, and their total size.
fn new_maps(
    repository: &Repository,
    earlier: &[StoredStream],
    later: &[StoredStream],
) -> (u64, u64) {
    let ids = |streams: &[StoredStream]| -> HashSet<_> {
        let maps = streams.iter().flat_map(|stored| &stored.stream.map_ids);
        maps.copied().collect()
    };
    let reader = repository.reader().unwrap();
    let new: Vec<_> = ids(later).difference(&ids(earlier)).copied().collect();
    let size = |id| reader.read_blob(id).unwrap().len() as u64;
    (new.len() as u64, new.iter().map(size).sum())
}

#[test]
fn unchanged_image_stores_nothing_new() {
    let used: Vec<u8> = (0..125)
        .map(|byte| if byte % 3 == 0 { 0x5A } else { 0 })
        .collect();
    let ntfs = NTFS.build(used, &[]);
    let other = noise(1, 3 * CHUNK + 5 * SECTOR);
    let expected = [
        Expected::all(&other, CHUNK),
        Expected::new(&ntfs.bytes, NTFS.cluster_size, &ntfs.used, CHUNK),
    ];
    let parts = [([7; 16], other), (BASIC_DATA, ntfs.bytes)];
    let image = Image::with_types(SECTOR, &parts).bytes;
    let (_directory, repository) = new_repository(CHUNK);

    let (first, first_streams) = back_up(&repository, &image);
    let (second, second_streams) = back_up(&repository, &image);

    assert!(first.new_chunks > 0);
    // New bytes include region maps, so no map was stored either.
    assert_eq!((second.new_chunks, second.new_raw_bytes), (0, 0));
    assert_eq!(second.new_stored_bytes, 0);
    assert_ne!(first.backup_id, second.backup_id);
    for streams in [
        &first_streams,
        &read_streams(&repository, &first.backup_id),
        &second_streams,
    ] {
        for (expected, stored) in expected.iter().zip(streams) {
            expected.check(stored, "unchanged");
        }
    }
}

/// Chunks of each partition of the property test. Each partition has a region map.
const PARTITION_CHUNKS: [usize; 3] = [5, 1, 6];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn changed_chunks_bound_new_data(
        changed in btree_set(0..12_usize, 0..=12),
        at in 0..CHUNK,
    ) {
        let contents: Vec<_> = (1..)
            .zip(PARTITION_CHUNKS)
            .map(|(seed, chunks)| noise(seed, chunks * CHUNK))
            .collect();
        let before = Image::new(&contents);
        let mut after = before.bytes.clone();
        let chunks = before.partitions.iter().flat_map(|it| it.clone().step_by(CHUNK));
        let chunks: Vec<_> = chunks.collect();
        for &chunk in &changed {
            after[chunks[chunk] + at] ^= 1;
        }
        let (_directory, repository) = new_repository(CHUNK);

        let (first, first_streams) = back_up(&repository, &before.bytes);
        let (second, second_streams) = back_up(&repository, &after);

        let k = changed.len() as u64;
        prop_assert!(second.new_chunks <= k);
        let (maps, map_bytes) = new_maps(&repository, &first_streams, &second_streams);
        prop_assert!(maps <= k);
        // Nothing but the new data and maps was stored.
        prop_assert_eq!(second.new_raw_bytes, second.new_chunks * CHUNK as u64 + map_bytes);
        prop_assert_eq!(second.reused_chunks, 12 - k);
        prop_assert_eq!(first.reused_chunks, 0);
        let kept = read_streams(&repository, &first.backup_id);
        for (range, (old, new)) in before.partitions.iter().zip(kept.iter().zip(&second_streams)) {
            prop_assert!(old.bytes == before.bytes[range.clone()]);
            prop_assert!(new.bytes == after[range.clone()]);
        }
    }
}

const NTFS: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 3 * SECTOR,
    flags: 0,
};

#[test]
fn changes_in_free_space_store_nothing() {
    // Most chunks have used and unused clusters.
    let used: Vec<u8> = (0..125)
        .map(|byte| if byte % 5 == 0 { 0x11 } else { 0 })
        .collect();
    let content = NTFS.build(used, &[]);
    let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
    let start = image.partitions[0].start;
    let mut changed = image.bytes.clone();
    // The system files, which the bitmap need not mark, stay as they are.
    let after_metadata = NTFS.metadata().end..content.used.len();
    let free: Vec<_> = after_metadata.filter(|&it| !content.used[it]).collect();
    assert!(!free.is_empty());
    for cluster in free {
        changed[start + cluster * NTFS.cluster_size] ^= 1;
    }
    let (_directory, repository) = new_repository(CHUNK);

    let (first, _) = back_up(&repository, &image.bytes);
    let (second, _) = back_up(&repository, &changed);

    assert!(first.new_chunks > 0);
    assert_eq!((second.new_chunks, second.new_raw_bytes), (0, 0));
}

#[test]
fn reused_counts_chunks_stored_before_this_run() {
    let (repeated, other) = (noise(1, CHUNK), noise(2, CHUNK));
    let zero = vec![0; CHUNK];
    // Four and two data chunk references of two different chunks.
    let contents = [
        [&repeated[..], &repeated, &zero, &repeated, &other].concat(),
        [&other[..], &repeated].concat(),
    ];
    let image = Image::new(&contents);
    let (_directory, repository) = new_repository(CHUNK);

    let (first, _) = back_up(&repository, &image.bytes);
    let (second, streams) = back_up(&repository, &image.bytes);

    assert_eq!((first.new_chunks, first.reused_chunks), (2, 0));
    assert_eq!(data_ids(&streams).len(), 6);
    assert_eq!((second.new_chunks, second.reused_chunks), (0, 6));

    // A chunk that the run stores is not reused where it occurs again.
    let fresh = noise(3, CHUNK);
    let image = Image::new(&[[&fresh[..], &fresh, &repeated, &fresh].concat()]);
    let (third, _) = back_up(&repository, &image.bytes);
    assert_eq!((third.new_chunks, third.reused_chunks), (1, 1));
}
