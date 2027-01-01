//! Verify and prune of backups with long lists of omitted ranges.

use skugga_format::blob::BlobType;
use skugga_format::manifest::{OmitReason, OmittedRange, OmittedRanges};
use skugga_format::region_map::{AllocationUnit, CHUNKS_PER_REGION, Chunk, RegionMap};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use tempfile::TempDir;

use super::common::fixture::{CHUNK_SIZE, chunk_size, content_of, create};
use super::common::pruned::prune;
use super::common::verified::QUICK;
use super::{MIB, peak_of};

const UNIT: u32 = 512;
const REGION: u64 = CHUNKS_PER_REGION as u64 * CHUNK_SIZE as u64;
/// Every second unit of a region.
const RANGES: u64 = REGION / UNIT as u64 / 2;

/// No two backups have the same list, but all have the same map, in which nothing is used.
fn repository_with(backups: u64) -> (TempDir, Repository) {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let cancel = CancelToken::default();
    for backup in 0..backups {
        let mut session = repository.start_session(&Default::default()).unwrap();
        let mut content = content_of("", REGION, vec![]);
        let stream = &mut content.streams[0];
        stream.allocation_unit = AllocationUnit::new(UNIT).unwrap();
        let shape = stream.region_shape(0, chunk_size()).unwrap();
        let units = (REGION / u64::from(UNIT)) as usize;
        let chunks = vec![Chunk::Unused; CHUNKS_PER_REGION as usize];
        let map = RegionMap::new(&shape, chunks, vec![0; units / 8]).unwrap();
        let map = session.put(BlobType::Map, &map.encode(), &cancel).unwrap();
        stream.map_ids = vec![map];
        let range = |number| OmittedRange {
            offset: (2 * number + u64::from(number == backup)) * u64::from(UNIT),
            len: UNIT.into(),
            reason: OmitReason::PageFile,
        };
        content.omitted = vec![OmittedRanges {
            stream_index: 0,
            ranges: (0..RANGES).map(range).collect(),
        }];
        session.commit(content, &cancel).unwrap();
    }
    (dir, repository)
}

/// What is kept of a list must not grow with the list.
pub fn omitted_lists_case() {
    let few = repository_with(2);
    let many = repository_with(7);
    let compare = |case, run: fn(&Repository)| {
        let of_few = peak_of(case, usize::MAX, || run(&few.1));
        let of_many = peak_of(case, of_few + MIB, || run(&many.1));
        println!("{case}: peak {of_few} for 2 backups, {of_many} for 7");
    };
    compare("verify", |repository| {
        let report = repository.verify(&QUICK, &CancelToken::default()).unwrap();
        assert!(report.findings.is_empty(), "{report:?}");
    });
    compare("prune", |repository| drop(prune(repository).unwrap()));
}
