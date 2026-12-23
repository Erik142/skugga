//! Memory use of the in-memory index (NFR-01).

#[path = "support/counting_alloc.rs"]
mod counting_alloc;

use std::convert::Infallible;

use counting_alloc::live_bytes;
use imgtool_format::blob::{Blob, BlobId, BlobInfo, BlobType, Encoding};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::{HEADER_LEN, ObjectId};
use imgtool_format::index::{Index, IndexedPack};
use imgtool_format::pack::PackEntry;
use imgtool_repo::mem_index::MemIndex;

const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const REPOSITORY: ObjectId = ObjectId::from_bytes([1; 16]);
const MAX_BYTES_PER_BLOB: f64 = 64.0;
/// 64 MiB packs of incompressible 256 KiB chunks. Better compression means fewer packs.
const BLOBS_PER_PACK: u32 = 256;
const PACKS_PER_INDEX: u32 = 1000;

fn blob_id(number: u32) -> BlobId {
    let raw = number.to_le_bytes();
    Blob::new(BlobType::Data, &raw, CHUNK).unwrap().id()
}

fn object_id(number: u32) -> ObjectId {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&number.to_le_bytes());
    ObjectId::from_bytes(bytes)
}

/// The entries of pack `number` if the repository holds `blobs` blobs.
fn entries(number: u32, blobs: u32) -> Vec<PackEntry> {
    let first = number * BLOBS_PER_PACK;
    let mut offset = HEADER_LEN as u32;
    (first..blobs.min(first + BLOBS_PER_PACK))
        .map(|blob| {
            let info = BlobInfo {
                blob_type: BlobType::Data,
                encoding: Encoding::Raw,
                raw_len: CHUNK.bytes(),
                stored_len: CHUNK.bytes(),
                id: blob_id(blob),
            };
            let entry = PackEntry { offset, info };
            offset += info.record_len() as u32;
            entry
        })
        .collect()
}

fn index_file(id: ObjectId, packs: impl Iterator<Item = u32>, blobs: u32) -> Vec<u8> {
    let packs = packs
        .map(|pack| IndexedPack::new(object_id(pack), entries(pack, blobs), CHUNK).unwrap())
        .collect();
    let index = Index::new(REPOSITORY, id, vec![], packs).unwrap();
    index.encode()
}

fn load_from_files(blobs: u32) -> MemIndex {
    let pack_count = blobs.div_ceil(BLOBS_PER_PACK);
    let mut first_packs = (0..pack_count).step_by(PACKS_PER_INDEX as usize);
    let ids: Vec<_> = first_packs.clone().map(object_id).collect();
    MemIndex::load(&ids, |id| {
        let first = first_packs.next().expect("each file is read once");
        let packs = first..pack_count.min(first + PACKS_PER_INDEX);
        let file = index_file(id, packs, blobs);
        let index = Index::parse(&file, REPOSITORY, id, CHUNK).unwrap();
        Ok::<_, Infallible>(Some(index))
    })
    .unwrap()
}

fn insert_as_a_session(blobs: u32) -> MemIndex {
    let mut index = MemIndex::load(&[], |_| Ok::<_, Infallible>(None)).unwrap();
    for number in 0..blobs.div_ceil(BLOBS_PER_PACK) {
        let entries = entries(number, blobs);
        let pack = index.start_pack(object_id(number));
        for entry in &entries {
            assert!(!index.is_stored(&entry.info.id));
            index.insert(pack, entry);
        }
        let written = IndexedPack::new(object_id(number), entries, CHUNK).unwrap();
        index.finish_pack(pack, written.file_len());
    }
    index
}

#[test]
fn index_memory_per_blob() {
    // The second count is just past the point where the hash table doubles, its worst case.
    for blobs in [1_000_000, (1 << 20) / 8 * 7 + 1] {
        for (name, build) in [
            ("loaded", load_from_files as fn(u32) -> MemIndex),
            ("inserted", insert_as_a_session),
        ] {
            let before = live_bytes();
            let index = build(blobs);
            let per_blob = (live_bytes() - before) as f64 / f64::from(blobs);
            println!("{name}, {blobs} blobs: {per_blob:.2} bytes per blob");
            assert!(per_blob <= MAX_BYTES_PER_BLOB, "{name}: {per_blob}");
            // Less would mean that the ids are not even in memory.
            assert!(per_blob > 32.0, "{name}: {per_blob}");
            let found = (0..blobs).filter(|&blob| index.locations(&blob_id(blob)).count() == 1);
            assert_eq!(found.count(), blobs as usize, "{name}");
        }
    }
}
