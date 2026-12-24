//! A stream that claims to hold all sectors has no unused units (disk-layout FR-16).

mod common;

use imgtool_format::FormatError;
use imgtool_format::blob::BlobType;
use imgtool_format::manifest::{ManifestContent, StreamContent};
use imgtool_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::SessionOptions;
use imgtool_repo::{Error, Repository};

use common::fixture::{CHUNK_SIZE, backup_ids, chunk_size, content, create};

const PACK_SIZE: u32 = 256 << 10;
const CHUNKS: usize = 2;
const DETAIL: &str = "region map has an unused unit in a stream of all sectors";

/// The map of a volume of two chunks with 16 units each, valid if units may be unused.
fn map(chunks: [Chunk; CHUNKS], used: [u8; 4]) -> Vec<u8> {
    let unit = AllocationUnit::new(4096).unwrap();
    let len = CHUNKS as u64 * u64::from(CHUNK_SIZE);
    let shape = RegionShape::new(chunk_size(), unit, len).unwrap();
    RegionMap::new(&shape, chunks.to_vec(), used.to_vec())
        .unwrap()
        .encode()
}

/// Commits a backup of a volume with this map. Also returns what was to be committed.
fn commit(
    repository: &Repository,
    map: &[u8],
    stream_content: StreamContent,
) -> (ManifestContent, Result<(), Error>) {
    let cancel = CancelToken::default();
    let mut session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    let map_id = session.put(BlobType::Map, map, &cancel).unwrap();
    let mut content = content("", CHUNKS, map_id);
    content.streams[0].content = stream_content;
    let result = session.commit(content.clone(), &cancel).map(drop);
    (content, result)
}

#[test]
fn rejects_unused_unit_in_all_sectors_stream() {
    for (name, map) in [
        (
            "last unit",
            map([Chunk::Zero, Chunk::Zero], [0xff, 0xff, 0xff, 0x7f]),
        ),
        (
            "whole chunk",
            map([Chunk::Unused, Chunk::Zero], [0, 0, 0xff, 0xff]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), PACK_SIZE);

        let (content, result) = commit(&repository, &map, StreamContent::AllSectors);
        assert!(
            matches!(result, Err(Error::InvalidArgument { detail: DETAIL })),
            "{name}: {result:?}"
        );
        assert_eq!(backup_ids(&repository), [], "{name}");

        // As a reader of a backup that another writer committed.
        let shape = content.streams[0].region_shape(0, chunk_size()).unwrap();
        let corrupt = FormatError::Corrupt { detail: DETAIL };
        assert_eq!(RegionMap::parse(&map, &shape), Err(corrupt), "{name}");

        // Nothing else is wrong with the map.
        let (_, result) = commit(&repository, &map, StreamContent::UsedUnits);
        assert!(result.is_ok(), "{name}: {result:?}");
    }
}

#[test]
fn accepts_all_sectors_stream_without_unused_units() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let map = map([Chunk::Zero, Chunk::Zero], [0xff; 4]);
    let (_, result) = commit(&repository, &map, StreamContent::AllSectors);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(backup_ids(&repository).len(), 1);
}
