//! Damages a repository, so that a restore from it fails.

use std::fs;
use std::path::Path;

use skugga_engine::Error;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{self, ObjectId, TRAILER_LEN};
use skugga_format::region_map::Chunk;
use skugga_repo::error::MissingObject;
use skugga_repo::reader::BlobReader;
use skugga_repo::storage::ObjectName;
use skugga_repo::{Region, Repository};

/// Where a pack holds a blob.
pub struct Record {
    pub pack: ObjectName,
    /// The position of a byte of its content.
    byte: usize,
}

impl Record {
    fn of(reader: &BlobReader<'_>, id: &BlobId) -> Self {
        let copy = reader.first_copy(id).unwrap();
        let end = u64::from(copy.entry.offset) + copy.entry.info.record_len();
        Self {
            pack: ObjectName::Pack(copy.pack),
            // The padding at the end has at most 7 bytes.
            byte: usize::try_from(end).unwrap() - 8,
        }
    }

    /// The pack with another content of the blob.
    pub fn damaged(&self, root: &Path) -> Vec<u8> {
        let mut pack = fs::read(root.join(self.pack.to_string())).unwrap();
        pack[self.byte] ^= 1;
        pack
    }
}

/// The first region map of a backup, and the first data chunk in it.
pub fn first_records(repository: &Repository, backup: &ObjectId) -> [Record; 2] {
    let reader = repository.reader().unwrap();
    let manifest = repository.manifest(backup).unwrap();
    let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
    let region = Region::all_of(&manifest, chunk_size).next().unwrap();
    let map = reader.read_blob(region.map_id).unwrap();
    let map = region.parse_map(&map).unwrap();
    let data = region.chunks(&map).find_map(|(chunk, _)| match chunk {
        Chunk::Data(id) => Some(id),
        Chunk::Unused | Chunk::Zero => None,
    });
    [region.map_id, data.unwrap()].map(|id| Record::of(&reader, id))
}

/// The manifest with a partition that starts elsewhere than its partition table says.
fn contradicting_manifest(repository: &Repository, backup: &ObjectId) -> Vec<u8> {
    let manifest = repository.manifest(backup).unwrap();
    let stream = &manifest.content().streams[0];
    // The order of these fields tells the stream from the entry in the partition tables.
    let position = [stream.attributes, stream.first_lba].map(u64::to_le_bytes);
    let position = position.concat();
    let mut file = manifest.encode();
    file.truncate(file.len() - TRAILER_LEN);
    let at = file.windows(16).position(|bytes| *bytes == position);
    let at = at.unwrap() + 8;
    // There is a gap after the partition, so this breaks no other rule.
    file[at..at + 8].copy_from_slice(&(stream.first_lba + 1).to_le_bytes());
    header::seal(&mut file);
    file
}

/// Something wrong in a repository.
pub struct Damage {
    pub case: &'static str,
    pub file: ObjectName,
    /// Nothing if the file is deleted.
    pub content: Option<Vec<u8>>,
    pub is_expected: fn(&Error, ObjectName) -> bool,
}

pub fn damages(repository: &Repository, backup: &ObjectId) -> [Damage; 3] {
    let root = repository.directory().unwrap();
    let [map, data] = first_records(repository, backup);
    [
        Damage {
            case: "deleted pack",
            file: data.pack,
            content: None,
            is_expected: |error, file| {
                matches!(error, Error::Missing { object: MissingObject::File(missing) }
                    if *missing == file)
            },
        },
        Damage {
            case: "damaged map",
            file: map.pack,
            content: Some(map.damaged(root)),
            is_expected: |error, file| matches!(error, Error::Corrupt { object, .. } if *object == file),
        },
        Damage {
            case: "contradicting manifest",
            file: ObjectName::Manifest(*backup),
            content: Some(contradicting_manifest(repository, backup)),
            is_expected: |error, file| {
                matches!(error, Error::Corrupt { object, detail }
                    if *object == file && *detail == "first LBA differs from the partition table")
            },
        },
    ]
}
