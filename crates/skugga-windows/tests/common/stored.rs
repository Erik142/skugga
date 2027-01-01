//! What a backup holds, read with nothing but its manifest, region maps and blobs.

use skugga_format::config::ChunkSize;
use skugga_format::manifest::Stream;
use skugga_format::region_map::{Chunk, RegionMap};
use skugga_repo::Repository;

use super::compare::{Difference, differences};
use super::reference::ReferenceCopy;

/// How many differences a failed test names.
const NAMED: usize = 20;

/// Panics unless the stream has exactly the used units of the copy, with the same content.
pub fn expect_equal(repository: &Repository, stream: &Stream, copy: &ReferenceCopy) {
    let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
    let shape = copy.shape();
    assert_eq!(stream.len, shape.len);
    assert_eq!(
        u64::from(stream.allocation_unit.bytes()),
        shape.cluster_size
    );

    let reader = repository.reader().unwrap();
    let (mut used, mut chunks) = (Vec::new(), Vec::new());
    for (region, id) in stream.map_ids.iter().enumerate() {
        let shape = stream.region_shape(region, chunk_size).unwrap();
        let map = RegionMap::parse(&reader.read_blob(id).unwrap(), &shape).unwrap();
        // Every region but the last one has a multiple of 8 units.
        used.extend_from_slice(map.used());
        chunks.extend_from_slice(map.chunks());
    }
    let starts = (0..).step_by(chunk_size.bytes() as usize);
    let content = starts.zip(&chunks).map(|(start, chunk): (u64, _)| {
        let len = (stream.len - start).min(chunk_size.bytes().into());
        let content = match chunk {
            Chunk::Data(id) => reader.read_blob(id).unwrap(),
            Chunk::Unused | Chunk::Zero => vec![0; usize::try_from(len).unwrap()],
        };
        assert_eq!(content.len() as u64, len, "length of a data blob");
        content
    });
    let found = differences(copy, &used, content);
    let named: Vec<&Difference> = found.iter().take(NAMED).collect();
    assert!(found.is_empty(), "{} differences: {named:?}", found.len());
}
