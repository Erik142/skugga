//! Reads a backup using nothing but its manifest, region maps and blobs, so that it does not
//! depend on the restore code.

use imgtool_format::config::ChunkSize;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::Stream;
use imgtool_format::region_map::{Chunk, RegionMap};
use imgtool_repo::Repository;
use imgtool_repo::reader::BlobReader;

/// What a backup holds of one partition.
pub struct StoredStream {
    pub stream: Stream,
    /// All chunks in order.
    pub chunks: Vec<Chunk>,
    /// The bitmaps of all region maps: one bit per allocation unit, least significant bit first.
    pub used: Vec<u8>,
    /// The content, in which chunks without data are zero.
    pub bytes: Vec<u8>,
    /// Total size of the encoded region maps.
    pub map_bytes: u64,
}

/// The streams of a backup in the order of the manifest.
pub fn read_streams(repository: &Repository, id: &ObjectId) -> Vec<StoredStream> {
    let manifest = repository.manifest(id).unwrap();
    let reader = repository.reader().unwrap();
    let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
    let streams = manifest.content().streams.iter();
    streams
        .map(|stream| read_stream(&reader, stream, chunk_size))
        .collect()
}

fn read_stream(reader: &BlobReader<'_>, stream: &Stream, chunk_size: ChunkSize) -> StoredStream {
    let mut stored = StoredStream {
        stream: stream.clone(),
        chunks: Vec::new(),
        used: Vec::new(),
        bytes: Vec::new(),
        map_bytes: 0,
    };
    for (region, map_id) in stream.map_ids.iter().enumerate() {
        let shape = stream.region_shape(region, chunk_size).unwrap();
        let map = reader.read_blob(map_id).unwrap();
        stored.map_bytes += map.len() as u64;
        let map = RegionMap::parse(&map, &shape).unwrap();
        stored.chunks.extend(map.chunks());
        // Every region but the last one has a multiple of 8 units.
        stored.used.extend(map.used());
    }

    let len = usize::try_from(stream.len).unwrap();
    for chunk in &stored.chunks {
        let chunk_len = (len - stored.bytes.len()).min(chunk_size.bytes() as usize);
        let content = match chunk {
            Chunk::Data(id) => reader.read_blob(id).unwrap(),
            Chunk::Unused | Chunk::Zero => vec![0; chunk_len],
        };
        assert_eq!(content.len(), chunk_len, "length of a data blob");
        stored.bytes.extend(content);
    }
    stored
}
