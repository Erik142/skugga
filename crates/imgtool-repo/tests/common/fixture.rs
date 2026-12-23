//! Small synthetic backups: one volume whose chunks are given as byte vectors.

use std::fs;
use std::path::Path;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, FileSystem, ManifestContent, PartitionStyle,
    SourceKind, Stream, StreamContent,
};
use imgtool_format::pack::{FOOTER_LEN, PackEntry, PackOutline};
use imgtool_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::session::{Session, SessionOptions};
use imgtool_repo::storage::{LocalStorage, ObjectKind, Storage};
use imgtool_repo::{CreateOptions, Error, Repository};

pub const CHUNK_SIZE: u32 = 64 << 10;
const SECTOR_SIZE: u32 = 512;
const UNIT_SIZE: u32 = 4096;

pub fn chunk_size() -> ChunkSize {
    ChunkSize::new(CHUNK_SIZE).unwrap()
}

/// Creates a repository with 64 KiB chunks.
pub fn create(path: &Path, target_pack_size: u32) -> Repository {
    let options = CreateOptions {
        chunk_size: CHUNK_SIZE,
        target_pack_size,
    };
    Repository::create(path, &options).unwrap()
}

/// Reproducible bytes that do not compress; different for each seed.
pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    // SplitMix64.
    let word = |index: u64| {
        let mut z = (seed << 32 | index).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)).to_le_bytes()
    };
    (0..).flat_map(word).take(len).collect()
}

/// One full incompressible chunk per seed.
pub fn noise_chunks(seeds: std::ops::Range<u64>) -> Vec<Vec<u8>> {
    seeds.map(|seed| noise(seed, CHUNK_SIZE as usize)).collect()
}

/// The region map of a volume with these chunks, at most 1024, in which every unit is used.
pub fn region_map(chunks: Vec<Chunk>) -> RegionMap {
    let count = chunks.len();
    let unit = AllocationUnit::new(UNIT_SIZE).unwrap();
    let len = count as u64 * u64::from(CHUNK_SIZE);
    let shape = RegionShape::new(chunk_size(), unit, len).unwrap();
    let used = vec![0xff; count * (CHUNK_SIZE / UNIT_SIZE / 8) as usize];
    RegionMap::new(&shape, chunks, used).unwrap()
}

/// A backup of a volume of `chunk_count` chunks, at most 1024, described by the map `map_id`.
pub fn content(label: &str, chunk_count: usize, map_id: BlobId) -> ManifestContent {
    let len = chunk_count as u64 * u64::from(CHUNK_SIZE);
    ManifestContent {
        info: BackupInfo {
            created: 1_800_000_000,
            source: SourceKind::Volume,
            tool_version: "test".into(),
            host: "host".into(),
            label: label.into(),
        },
        disk: Disk {
            logical_sector_size: SECTOR_SIZE,
            physical_sector_size: SECTOR_SIZE,
            total_sectors: len / u64::from(SECTOR_SIZE),
            partition_style: PartitionStyle::None,
            guid: [0; 16],
            partition_count: 0,
        },
        raw_extents: vec![],
        streams: vec![Stream {
            index: 0,
            partition_number: 0,
            type_guid: [0; 16],
            partition_guid: [0; 16],
            attributes: 0,
            first_lba: 0,
            len,
            allocation_unit: AllocationUnit::new(UNIT_SIZE).unwrap(),
            content: StreamContent::UsedUnits,
            consistency: Consistency::NotApplicable,
            encryption: Encryption::None,
            file_system: FileSystem::Ntfs,
            name: [0; 72],
            volume_serial: 0,
            map_ids: vec![map_id],
        }],
        omitted: vec![],
        statistics: None,
    }
}

/// Stores the chunks and their map. Returns what remains to be committed.
pub fn store(
    session: &mut Session<'_>,
    label: &str,
    chunks: &[Vec<u8>],
) -> Result<ManifestContent, Error> {
    let cancel = CancelToken::default();
    let ids = chunks
        .iter()
        .map(|chunk| session.put(BlobType::Data, chunk, &cancel).map(Chunk::Data))
        .collect::<Result<Vec<_>, _>>()?;
    let map = region_map(ids).encode();
    let map_id = session.put(BlobType::Map, &map, &cancel)?;
    Ok(content(label, chunks.len(), map_id))
}

/// Makes a complete backup in a session of its own.
pub fn back_up(
    repository: &Repository,
    label: &str,
    chunks: &[Vec<u8>],
) -> Result<ObjectId, Error> {
    let mut session = repository.start_session(&SessionOptions::default())?;
    let content = store(&mut session, label, chunks)?;
    session.commit(content, &CancelToken::default())
}

/// Reads the chunks of a backup made by [`back_up`].
pub fn read_chunks(repository: &Repository, id: &ObjectId) -> Result<Vec<Vec<u8>>, Error> {
    let manifest = repository.manifest(id)?;
    let reader = repository.reader()?;
    let stream = &manifest.content().streams[0];
    let shape = stream.region_shape(0, chunk_size()).unwrap();
    let map = reader.read_blob(&stream.map_ids[0])?;
    let map = RegionMap::parse(&map, &shape).unwrap();
    map.chunks()
        .iter()
        .map(|chunk| match chunk {
            Chunk::Data(id) => reader.read_blob(id),
            Chunk::Unused | Chunk::Zero => Ok(vec![0; CHUNK_SIZE as usize]),
        })
        .collect()
}

/// The ids of all valid backups, sorted by id. Fails if a manifest is damaged.
pub fn backup_ids(repository: &Repository) -> Vec<ObjectId> {
    let list = repository.backups().unwrap();
    assert!(list.damaged.is_empty(), "{:?}", list.damaged);
    let mut ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    ids.sort();
    ids
}

/// The file length and the verified directory of every pack in a repository directory.
pub fn packs(root: &Path) -> Vec<(u64, Vec<PackEntry>)> {
    let packs = LocalStorage::new(root).list(ObjectKind::Pack).unwrap();
    packs
        .iter()
        .map(|pack| {
            let file = fs::read(root.join(pack.name.to_string())).unwrap();
            let footer: &[u8; FOOTER_LEN] = file.last_chunk().unwrap();
            let outline = PackOutline::parse(file.first_chunk().unwrap(), footer, pack.len);
            let outline = outline.unwrap();
            let range = outline.directory_range();
            let directory = &file[range.start as usize..range.end as usize];
            (pack.len, outline.entries(directory, chunk_size()).unwrap())
        })
        .collect()
}
