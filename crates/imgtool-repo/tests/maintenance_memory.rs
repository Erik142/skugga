//! Memory use of verify and prune (repository-maintenance NFR-01).
//!
//! The chunks are almost empty, so the repository takes little space, but each pass over the
//! larger one hashes about 50 GB. What the C code of zstd allocates is not counted.

mod common;
#[path = "support/counting_alloc.rs"]
mod counting_alloc;

use std::ops::Range;
use std::path::Path;
use std::thread;
use std::time::Instant;

use imgtool_format::blob::{Blob, BlobId, BlobType, CompressedBlob};
use imgtool_format::header::ObjectId;
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk};
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::Session;

use common::fixture::{
    CHUNK_SIZE, chunk_size, content_of, copies_of, create, damage_copy, data_id, region_map,
};
use common::pruned::{age_tombstones, pack_ids, prune};
use common::tombstoned::{retire, write_tombstone};
use common::verified::{damage, verify};
use counting_alloc::{live_bytes, peak_bytes, reset_peak};

const MAX_FIXED_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 72;
/// The hash table doubles at 7/8 of a power of two, so both counts fill it equally.
const FEW: u64 = 250_000;
const MANY: u64 = 4 * FEW;
const PACK_SIZE: u32 = 64 << 20;
const WORKERS: u64 = 8;

/// Different for each number.
fn chunk(number: u64, len: u32) -> Vec<u8> {
    let mut chunk = vec![0; len as usize];
    chunk[..8].copy_from_slice(&number.to_le_bytes());
    chunk
}

fn compressed(numbers: Range<u64>, len: u32) -> Vec<CompressedBlob> {
    let compress = |number| {
        let raw = chunk(number, len);
        let blob = Blob::new(BlobType::Data, &raw, chunk_size()).unwrap();
        blob.compress_owned()
    };
    numbers.map(compress).collect()
}

/// Stores chunks of `len` bytes, and returns the ids of those of each region.
fn store(session: &mut Session<'_>, numbers: Range<u64>, len: u32) -> Vec<Vec<BlobId>> {
    let cancel = CancelToken::default();
    let end = numbers.end;
    let starts: Vec<_> = numbers.step_by(CHUNKS_PER_REGION as usize).collect();
    let mut ids = Vec::new();
    for starts in starts.chunks(WORKERS as usize) {
        let regions = thread::scope(|scope| {
            let region = |&start: &u64| start..end.min(start + u64::from(CHUNKS_PER_REGION));
            let regions = starts.iter().map(region);
            let threads = regions.map(|region| scope.spawn(move || compressed(region, len)));
            let threads: Vec<_> = threads.collect();
            threads
                .into_iter()
                .map(|it| it.join().unwrap())
                .collect::<Vec<_>>()
        });
        ids.extend(regions.into_iter().map(|blobs| {
            let blobs = blobs.into_iter();
            let ids = blobs.map(|blob| session.put_record(blob, &cancel).unwrap());
            ids.collect::<Vec<_>>()
        }));
    }
    ids
}

/// Makes a backup of these chunks. Returns it and its packs.
fn back_up(repository: &Repository, root: &Path, numbers: Range<u64>) -> (ObjectId, Vec<ObjectId>) {
    let cancel = CancelToken::default();
    let len = (numbers.end - numbers.start) * u64::from(CHUNK_SIZE);
    let known = pack_ids(root);
    let mut session = repository.start_session(&Default::default()).unwrap();
    let regions = store(&mut session, numbers, CHUNK_SIZE).into_iter();
    let maps = regions.map(|ids| {
        let map = region_map(ids.into_iter().map(Chunk::Data).collect()).encode();
        session.put(BlobType::Map, &map, &cancel).unwrap()
    });
    let maps = maps.collect();
    let id = session.commit(content_of("", len, maps), &cancel).unwrap();
    (id, new_packs(root, &known))
}

/// Stores chunks in packs that no backup needs, and returns these.
fn store_unused(repository: &Repository, root: &Path, numbers: Range<u64>) -> Vec<ObjectId> {
    let cancel = CancelToken::default();
    let known = pack_ids(root);
    let mut session = repository.start_session(&Default::default()).unwrap();
    store(&mut session, numbers, 512);
    let map = region_map(vec![Chunk::Zero]).encode();
    let map = session.put(BlobType::Map, &map, &cancel).unwrap();
    let content = content_of("", CHUNK_SIZE.into(), vec![map]);
    let backup = session.commit(content, &cancel).unwrap();
    repository.forget(&[backup]).unwrap();
    new_packs(root, &known)
}

fn new_packs(root: &Path, known: &[ObjectId]) -> Vec<ObjectId> {
    let mut packs = pack_ids(root);
    packs.retain(|pack| !known.contains(pack));
    packs
}

/// Runs something with `blobs` in the index, and returns this number and the peak.
fn measure<T>(case: &str, blobs: u64, run: impl FnOnce() -> T) -> ((usize, usize), T) {
    let blobs = usize::try_from(blobs).unwrap();
    let started = Instant::now();
    let before = live_bytes();
    reset_peak();
    let result = run();
    let peak = peak_bytes() - before;
    let elapsed = started.elapsed();
    println!("{case}, {blobs} blobs: peak {peak} bytes, {elapsed:.2?}");
    assert!(peak <= MAX_FIXED_BYTES + blobs * MAX_BYTES_PER_BLOB);
    // Less would mean that the ids are not even in memory.
    assert!(peak > blobs * 32, "{case}: {peak}");
    ((blobs, peak), result)
}

/// The number of blobs and the peak of each operation. A quarter of the blobs is swept. More than
/// half are copied, at least as many as the buffers of the pack writer hold. One other is damaged.
fn peaks(blobs: u64) -> [(usize, usize); 3] {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, PACK_SIZE);
    let (unused, moved) = (blobs / 4, blobs * 9 / 16);
    let dead = store_unused(&repository, root, 0..unused);
    let (_, to_empty) = back_up(&repository, root, unused..unused + moved);
    let (damaged, _) = back_up(&repository, root, unused + moved..blobs);
    let copy = copies_of(root, data_id(&chunk(blobs - 1, CHUNK_SIZE)))[0];
    damage_copy(root, &copy);

    let (verified, report) = measure("verify", blobs, || verify(&repository));
    assert_eq!(damage(&report)[0].1, [damaged]);
    assert!(report.blobs_read > blobs - unused);
    let (retired, report) = measure("retire", blobs, || retire(&repository).unwrap());
    assert_eq!(report.retired.len(), 1);
    assert!(report.verified.blobs_read > blobs);

    write_tombstone(root, &repository, [&dead[..], &to_empty].concat());
    age_tombstones(root);
    // The copies are in the index as well.
    let (pruned, report) = measure("prune", blobs + moved, || prune(&repository).unwrap());
    assert_eq!(report.deleted, dead);
    assert_eq!(report.repacked, to_empty);
    assert_eq!(report.damaged[0].backups, [damaged]);
    [verified, retired, pruned]
}

#[test]
fn maintenance_memory_is_bounded() {
    let few = peaks(FEW);
    let many = peaks(MANY);
    for (case, (few, many)) in ["verify", "retire", "prune"]
        .iter()
        .zip(few.iter().zip(&many))
    {
        let growth = many.1.saturating_sub(few.1) as f64 / (many.0 - few.0) as f64;
        println!("{case}: {growth:.2} more bytes per blob");
        assert!(growth <= MAX_BYTES_PER_BLOB as f64, "{case}: {growth}");
    }
}
