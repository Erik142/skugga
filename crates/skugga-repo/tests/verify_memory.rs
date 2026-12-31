//! Memory use of verify while it has read ahead as much as it may (verify-with-read-ahead AC-12).
//!
//! Needs 1 GiB of temporary disk. What the C code of zstd allocates is not counted.

mod common;
#[path = "support/counting_alloc.rs"]
mod counting_alloc;

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::region_map::{AllocationUnit, CHUNKS_PER_REGION, Chunk, RegionMap, RegionShape};
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use skugga_repo::{CreateOptions, Repository};

use common::fixture::{content_of, noise};
use common::hooked::open_stalled;
use common::verified::{damage, verify};
use counting_alloc::{live_bytes, peak_bytes, reset_peak};

const CONTENT_LEN: u64 = 1 << 30;
const UNIT_SIZE: u32 = 4096;
/// The 128 MiB that verify may read ahead, and 32 MiB for everything else. NFR-01 of
/// repository-maintenance allows 512 MiB.
const MAX_FIXED_BYTES: usize = 160 << 20;
const MAX_BYTES_PER_BLOB: usize = 72;
/// Verify may read 128 MiB ahead, of which what was read of noise is half. That is freed once it is
/// decoded, so a little less than the other half is sure to be in memory.
const MIN_READ_AHEAD: usize = 48 << 20;

/// Makes a backup of distinct chunks, and returns their ids.
fn fill(repository: &Repository, chunk_size: u32, is_noise: bool) -> Vec<BlobId> {
    let cancel = CancelToken::default();
    let mut session = repository.start_session(&Default::default()).unwrap();
    let count = CONTENT_LEN / u64::from(chunk_size);
    let numbers: Vec<_> = (0..count).collect();
    let mut chunk = match is_noise {
        true => noise(1, chunk_size as usize),
        false => vec![0x55; chunk_size as usize],
    };
    let (mut ids, mut maps) = (Vec::new(), Vec::new());
    for region in numbers.chunks(CHUNKS_PER_REGION as usize) {
        let put = |&number: &u64| {
            chunk[..8].copy_from_slice(&number.to_le_bytes());
            session.put(BlobType::Data, &chunk, &cancel).unwrap()
        };
        let stored: Vec<_> = region.iter().map(put).collect();
        let chunks: Vec<_> = stored.iter().copied().map(Chunk::Data).collect();
        ids.extend(stored);
        let len = chunks.len() as u64 * u64::from(chunk_size);
        let unit = AllocationUnit::new(UNIT_SIZE).unwrap();
        let shape = RegionShape::new(ChunkSize::new(chunk_size).unwrap(), unit, len).unwrap();
        let used = vec![0xff; (len / u64::from(UNIT_SIZE) / 8) as usize];
        let map = RegionMap::new(&shape, chunks, used).unwrap().encode();
        maps.push(session.put(BlobType::Map, &map, &cancel).unwrap());
    }
    let content = content_of("", CONTENT_LEN, maps);
    session.commit(content, &cancel).unwrap();
    ids
}

/// The start of each of these blobs in its pack.
fn places(repository: &Repository, blobs: &[BlobId]) -> Vec<(ObjectName, u64)> {
    let reader = repository.reader().unwrap();
    let place = |id| {
        let copy = reader.first_copy(id).unwrap();
        (ObjectName::Pack(copy.pack), copy.entry.offset.into())
    };
    blobs.iter().map(place).collect()
}

#[test]
fn verify_memory_is_bounded_with_read_ahead() {
    for is_noise in [true, false] {
        for chunk_size in [64 << 10, 256 << 10, 4 << 20] {
            let case = format!("noise: {is_noise}, {} KiB chunks", chunk_size >> 10);
            let dir = tempfile::tempdir().unwrap();
            let options = CreateOptions {
                chunk_size,
                ..CreateOptions::default()
            };
            let repository = Repository::create(dir.path(), &options).unwrap();
            let chunks = fill(&repository, chunk_size, is_noise);
            let data = places(&repository, &chunks);
            let repository = open_stalled(dir.path(), data);

            let before = live_bytes();
            reset_peak();
            let report = verify(&repository);
            let peak = peak_bytes() - before;
            println!("{case}: peak {peak} bytes");

            assert_eq!(damage(&report), [], "{case}");
            assert!(report.blobs_read > chunks.len() as u64, "{case}");
            let limit = MAX_FIXED_BYTES + chunks.len() * MAX_BYTES_PER_BLOB;
            assert!(peak <= limit, "{case}: {peak}");
            assert!(peak >= MIN_READ_AHEAD, "{case}: {peak}");
        }
    }
}
