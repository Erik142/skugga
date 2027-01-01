//! Backups can share a region map and have different omitted ranges (format.md section 8).

mod common;

use std::path::Path;

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::header::ObjectId;
use skugga_format::manifest::{Manifest, OmitReason, OmittedRange, OmittedRanges};
use skugga_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap};
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::MissingObject;
use skugga_repo::storage::ObjectName;
use skugga_repo::verify::DamagedObject;
use skugga_repo::{Error, Repository};

use common::fixture::{
    CHUNK_SIZE, chunk_size, content_of, copies_of, create, record_reads, write_file,
};
use common::pruned::prune;
use common::verified::{QUICK, damage, open_logged};

const REGION: u64 = CHUNKS_PER_REGION as u64 * CHUNK_SIZE as u64;
const UNIT: u64 = 4096;

/// Publishes the backup of a partition with a region for each of these units, which is omitted
/// there. All regions have the same map, in which the first unit of each chunk is used.
fn back_up(root: &Path, repository: &Repository, id: u8, units: &[u64]) -> (ObjectId, BlobId) {
    let cancel = CancelToken::default();
    let mut session = repository.start_session(&Default::default()).unwrap();
    let whole = content_of("", REGION, vec![]);
    let shape = whole.streams[0].region_shape(0, chunk_size()).unwrap();
    let chunks = vec![Chunk::Zero; CHUNKS_PER_REGION as usize];
    let used = [1, 0].repeat(CHUNKS_PER_REGION as usize);
    let map = RegionMap::new(&shape, chunks, used).unwrap().encode();
    let map = session.put(BlobType::Map, &map, &cancel).unwrap();
    // Only for publishing the map: a session would refuse the backups that break the rule.
    let other = content_of("", REGION, vec![map]);
    session.commit(other, &cancel).unwrap();

    let len = units.len() as u64 * REGION;
    let mut content = content_of("", len, vec![map; units.len()]);
    let range = |(unit, region)| OmittedRange {
        offset: region * REGION + unit * UNIT,
        len: UNIT,
        reason: OmitReason::PageFile,
    };
    content.omitted = vec![OmittedRanges {
        stream_index: 0,
        ranges: units.iter().copied().zip(0..).map(range).collect(),
    }];
    let id = ObjectId::from_bytes([id; 16]);
    let manifest = Manifest::new(repository.id(), id, content, chunk_size()).unwrap();
    write_file(root, ObjectName::Manifest(id), &manifest.encode());
    (id, map)
}

#[test]
fn shared_map_with_different_omitted_ranges_is_read_once() {
    type Run = fn(&Repository);
    let runs: [(&str, Run); 2] = [
        ("prune", |repository| drop(prune(repository).unwrap())),
        ("verify", |repository| {
            let report = repository.verify(&QUICK, &CancelToken::default());
            assert_eq!(damage(&report.unwrap()), []);
        }),
    ];
    for (case, run) in runs {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let (_, map) = back_up(dir.path(), &repository, 1, &[1, 2, 3, 4, 5]);
        let (pack, entry) = copies_of(dir.path(), map)[0];
        let (repository, faults) = open_logged(dir.path());

        run(&repository);

        let reads = record_reads(dir.path(), faults.reads()).into_iter();
        let of_map = reads.filter(|(file, at, _)| (*file, *at) == (pack, entry.offset.into()));
        assert_eq!(of_map.count(), 1, "{case}");
    }
}

/// Also if the map was read for a region in which the unused units are omitted.
#[test]
fn each_use_of_a_shared_map_is_checked_against_its_omitted_ranges() {
    for units in [&[0][..], &[1, 0], &[1, 2, 0, 3]] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        back_up(dir.path(), &repository, 1, &[1, 2]);
        let (wrong, _) = back_up(dir.path(), &repository, 2, units);
        let file = ObjectName::Manifest(wrong);

        let report = repository.verify(&QUICK, &CancelToken::default());
        let expected = [(DamagedObject::File(file), vec![wrong])];
        assert_eq!(damage(&report.unwrap()), expected, "{units:?}");

        let error = prune(&repository).unwrap_err();
        let is_named =
            |object: &MissingObject| matches!(object, MissingObject::File(name) if *name == file);
        assert!(
            matches!(&error, Error::PruneStopped { object, source, .. }
                if is_named(object) && matches!(**source, Error::Corrupt { .. })),
            "{units:?}: {error:?}"
        );
    }
}
