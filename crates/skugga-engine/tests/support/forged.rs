//! Backups that a session refuses to commit, so their files are written directly.

use std::fs;
use std::path::Path;

use skugga_format::blob::{BlobId, BlobInfo, BlobType, Encoding};
use skugga_format::config::ChunkSize;
use skugga_format::header::{HEADER_LEN, ObjectId};
use skugga_format::index::{Index, IndexedPack};
use skugga_format::manifest::Manifest;
use skugga_format::pack::PackEntry;
use skugga_format::region_map::{Chunk, RegionMap};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::SessionOptions;
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};

pub const FORGED: ObjectId = ObjectId::from_bytes([0xF0; 16]);

fn write(root: &Path, name: ObjectName, bytes: &[u8]) {
    let path = root.join(name.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn chunk_size(repository: &Repository) -> ChunkSize {
    ChunkSize::new(repository.chunk_size()).unwrap()
}

/// Stores a blob and publishes it by committing a backup once more.
pub fn store(
    repository: &Repository,
    backup: &ObjectId,
    blob_type: BlobType,
    raw: &[u8],
) -> BlobId {
    let cancel = CancelToken::default();
    let options = SessionOptions::default();
    let mut session = repository.start_session(&options).unwrap();
    let id = session.put(blob_type, raw, &cancel).unwrap();
    let content = repository.manifest(backup).unwrap().content().clone();
    session.commit(content, &cancel).unwrap();
    id
}

/// Adds the backup [`FORGED`]: a copy of another one, in which a chunk of the first partition
/// refers to a blob.
pub fn forge_chunk(
    root: &Path,
    repository: &Repository,
    original: &ObjectId,
    (slot, blob): (usize, BlobId),
) {
    let chunk_size = chunk_size(repository);
    let mut content = repository.manifest(original).unwrap().content().clone();
    let shape = content.streams[0].region_shape(0, chunk_size).unwrap();
    let map = repository.reader().unwrap();
    let map = map.read_blob(&content.streams[0].map_ids[0]).unwrap();
    let map = RegionMap::parse(&map, &shape).unwrap();
    let mut chunks = map.chunks().to_vec();
    chunks[slot] = Chunk::Data(blob);
    let map = RegionMap::new(&shape, chunks, map.used().to_vec()).unwrap();
    content.streams[0].map_ids[0] = store(repository, original, BlobType::Map, &map.encode());

    let manifest = Manifest::new(repository.id(), FORGED, content, chunk_size).unwrap();
    write(root, ObjectName::Manifest(FORGED), &manifest.encode());
}

/// Adds an index that lists a copy of a data blob with this raw length. The pack that should hold
/// it exists with the right length, but is empty.
pub fn forge_copy(root: &Path, repository: &Repository, id: BlobId, raw_len: u32) {
    let info = BlobInfo {
        blob_type: BlobType::Data,
        encoding: Encoding::Raw,
        raw_len,
        stored_len: raw_len,
        id,
    };
    let offset = HEADER_LEN as u32;
    let entries = vec![PackEntry { offset, info }];
    let pack = IndexedPack::new(FORGED, entries, chunk_size(repository)).unwrap();
    let content = vec![0; pack.file_len() as usize];
    write(root, ObjectName::Pack(FORGED), &content);
    let index = Index::new(repository.id(), FORGED, vec![], vec![pack]).unwrap();
    write(root, ObjectName::Index(FORGED), &index.encode());
}

/// Adds a copy of a pack with all its blobs under the id [`FORGED`].
pub fn copy_pack(root: &Path, repository: &Repository, original: ObjectId) {
    let content = fs::read(root.join(ObjectName::Pack(original).to_string())).unwrap();
    write(root, ObjectName::Pack(FORGED), &content);
    let chunk_size = chunk_size(repository);
    let indexes = LocalStorage::new(root).list(ObjectKind::Index).unwrap();
    let packs = indexes.into_iter().flat_map(|file| {
        let ObjectName::Index(id) = file.name else {
            unreachable!()
        };
        let index = fs::read(root.join(file.name.to_string())).unwrap();
        let index = Index::parse(&index, repository.id(), id, chunk_size).unwrap();
        index.packs().to_vec()
    });
    let pack = packs.into_iter().find(|pack| pack.id() == original);
    let entries = pack.unwrap().entries().to_vec();
    let pack = IndexedPack::new(FORGED, entries, chunk_size).unwrap();
    let index = Index::new(repository.id(), FORGED, vec![], vec![pack]).unwrap();
    write(root, ObjectName::Index(FORGED), &index.encode());
}
