//! Small synthetic backups: a disk with one partition whose chunks are given as byte vectors.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use skugga_format::blob::{Blob, BlobId, BlobType, RECORD_HEADER_LEN};
use skugga_format::config::ChunkSize;
use skugga_format::header::{self, ObjectId, TRAILER_LEN};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    PartitionStyle, RawExtent, SourceKind, Stream, StreamContent,
};
use skugga_format::pack::{FOOTER_LEN, PackEntry, PackOutline};
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use skugga_repo::cancel::CancelToken;
use skugga_repo::reader::BlobReader;
use skugga_repo::session::{Session, SessionOptions};
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use skugga_repo::{CreateOptions, Error, Repository};

#[allow(
    clippy::duplicate_mod,
    reason = "some of the tests with this file use the builder themselves"
)]
#[path = "../../../skugga-format/tests/support/gpt_builder.rs"]
pub mod gpt_builder;

gpt_builder::define_with_tables!();

pub const CHUNK_SIZE: u32 = 64 << 10;
/// What the disk of a backup has in addition to its partition: the protective MBR, two table
/// headers and two entry arrays, one sector each.
pub const TABLE_SECTORS: u64 = 5;
pub const SECTOR_SIZE: u32 = 512;
const UNIT_SIZE: u32 = 4096;

pub fn chunk_size() -> ChunkSize {
    ChunkSize::new(CHUNK_SIZE).unwrap()
}

/// Creates a repository with 64 KiB chunks.
pub fn create(path: &Path, target_pack_size: u32) -> Repository {
    let options = CreateOptions {
        chunk_size: CHUNK_SIZE,
        target_pack_size,
        ..CreateOptions::default()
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

/// The region map of a partition with these chunks, at most 1024, in which every unit is used.
pub fn region_map(chunks: Vec<Chunk>) -> RegionMap {
    let len = chunks.len() as u64 * u64::from(CHUNK_SIZE);
    region_map_of(len, chunks)
}

/// Like [`region_map`] for a region of `len` bytes, whose last chunk may be short.
pub fn region_map_of(len: u64, chunks: Vec<Chunk>) -> RegionMap {
    let units = len.div_ceil(UNIT_SIZE.into()) as usize;
    let mut used = vec![0xff; units.div_ceil(8)];
    if !units.is_multiple_of(8) {
        *used.last_mut().unwrap() = (1 << (units % 8)) - 1;
    }
    region_map_with(len, chunks, used)
}

fn region_map_with(len: u64, chunks: Vec<Chunk>, used: Vec<u8>) -> RegionMap {
    let unit = AllocationUnit::new(UNIT_SIZE).unwrap();
    let shape = RegionShape::new(chunk_size(), unit, len).unwrap();
    RegionMap::new(&shape, chunks, used).unwrap()
}

/// A backup of a partition of `chunk_count` chunks, at most 1024, described by the map `map_id`.
pub fn content(label: &str, chunk_count: usize, map_id: BlobId) -> ManifestContent {
    let len = chunk_count as u64 * u64::from(CHUNK_SIZE);
    content_of(label, len, vec![map_id])
}

/// A backup of a partition of `len` bytes, a multiple of 512, with one map for each region.
pub fn content_of(label: &str, len: u64, map_ids: Vec<BlobId>) -> ManifestContent {
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1_800_000_000,
            source: SourceKind::Disk,
            tool_version: "test".into(),
            host: "host".into(),
            label: label.into(),
        },
        disk: Disk {
            logical_sector_size: SECTOR_SIZE,
            physical_sector_size: SECTOR_SIZE,
            total_sectors: len / u64::from(SECTOR_SIZE) + TABLE_SECTORS,
            partition_style: PartitionStyle::Gpt,
            guid: [0; 16],
            partition_count: 1,
        },
        raw_extents: vec![],
        streams: vec![stream(len, map_ids)],
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

/// Partition 1, behind the primary table.
fn stream(len: u64, map_ids: Vec<BlobId>) -> Stream {
    Stream {
        index: 0,
        partition_number: 1,
        type_guid: [5; 16],
        partition_guid: [0; 16],
        attributes: 0,
        first_lba: 3,
        len,
        allocation_unit: AllocationUnit::new(UNIT_SIZE).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [0; 72],
        volume_serial: 0,
        map_ids,
    }
}

/// Stores the chunks and their map. Returns what remains to be committed.
///
/// A commit accepts only full chunks here, because their number gives the length of the partition.
/// A shorter one is stored as well, but the map has a zero chunk in its place. Which units of
/// that are used depends on the blob, so that other chunks give another map.
pub fn store(
    session: &mut Session<'_>,
    label: &str,
    chunks: &[Vec<u8>],
) -> Result<ManifestContent, Error> {
    let cancel = CancelToken::default();
    let mut kinds = Vec::new();
    let mut used = Vec::new();
    for chunk in chunks {
        let id = session.put(BlobType::Data, chunk, &cancel)?;
        if chunk.len() == CHUNK_SIZE as usize {
            kinds.push(Chunk::Data(id));
            used.extend([0xff, 0xff]);
        } else {
            kinds.push(Chunk::Zero);
            used.extend([id.as_bytes()[0] | 1, id.as_bytes()[1]]);
        }
    }
    let len = chunks.len() as u64 * u64::from(CHUNK_SIZE);
    let map = region_map_with(len, kinds, used).encode();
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

/// Reads the chunks of a backup made by [`back_up`] from full chunks.
pub fn read_chunks(repository: &Repository, id: &ObjectId) -> Result<Vec<Vec<u8>>, Error> {
    let manifest = repository.manifest(id)?;
    read_from(&repository.reader()?, &manifest)
}

/// Like [`read_chunks`] with a reader that is open already.
pub fn read_from(reader: &BlobReader<'_>, manifest: &Manifest) -> Result<Vec<Vec<u8>>, Error> {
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

/// Like [`back_up`], but stores everything again, as if the repository was empty. What it has in
/// common with earlier backups is in two packs from then on.
pub fn back_up_without_reuse(repository: &Repository, root: &Path, chunks: &[Vec<u8>]) -> ObjectId {
    let (index, hidden) = (root.join("index"), root.join("hidden"));
    fs::rename(&index, &hidden).unwrap();
    let id = back_up(repository, "", chunks).unwrap();
    for file in fs::read_dir(&hidden).unwrap() {
        let file = file.unwrap();
        fs::rename(file.path(), index.join(file.file_name())).unwrap();
    }
    fs::remove_dir(hidden).unwrap();
    id
}

/// Publishes the manifest of a partition of `len` bytes with this map, which a session may refuse to
/// commit. The length decides the id.
pub fn forge_backup(root: &Path, repository: &Repository, len: u64, map: BlobId) -> ObjectId {
    let id = ObjectId::from_bytes([len.to_le_bytes(); 2].concat().try_into().unwrap());
    let content = content_of("", len, vec![map]);
    let manifest = Manifest::new(repository.id(), id, content, chunk_size()).unwrap();
    write_file(root, ObjectName::Manifest(id), &manifest.encode());
    id
}

/// Writes a file of a repository directly.
pub fn write_file(root: &Path, name: ObjectName, content: &[u8]) {
    let path = root.join(name.to_string());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// The names of all files of one kind.
pub fn names(root: &Path, kind: ObjectKind) -> Vec<ObjectName> {
    let files = LocalStorage::new(root).list(kind).unwrap();
    files.iter().map(|file| file.name).collect()
}

/// The content of all files outside `locks/`.
pub fn files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            found.insert(path.clone(), fs::read(&path).unwrap());
        } else if !path.ends_with("locks") {
            found.extend(files(&path));
        }
    }
    found
}

/// Changes a version number of a file and makes its checksum fit again. The major version is at
/// 8, the minor one at 10.
pub fn raise_version(path: &Path, position: usize) {
    let mut file = fs::read(path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[position] += 1;
    header::seal(&mut file);
    fs::write(path, file).unwrap();
}

/// The id of a data blob with this content.
pub fn data_id(raw: &[u8]) -> BlobId {
    let blob = Blob::new(BlobType::Data, raw, chunk_size()).unwrap();
    blob.id()
}

/// The ids of the maps of a backup.
pub fn map_ids(repository: &Repository, id: &ObjectId) -> Vec<BlobId> {
    let manifest = repository.manifest(id).unwrap();
    let streams = manifest.content().streams.iter();
    streams
        .flat_map(|stream| stream.map_ids.iter().copied())
        .collect()
}

/// Where a repository directory has copies of a blob: the pack and the entry for it.
pub fn copies_of(root: &Path, id: BlobId) -> Vec<(ObjectName, PackEntry)> {
    let entries = pack_files(root).into_iter().flat_map(|(name, _, entries)| {
        let entries = entries.into_iter();
        entries.map(move |entry| (name, entry))
    });
    entries.filter(|(_, entry)| entry.info.id == id).collect()
}

/// Inverts a byte of a file.
pub fn flip(root: &Path, name: ObjectName, position: usize) {
    let path = root.join(name.to_string());
    let mut bytes = fs::read(&path).unwrap();
    bytes[position] = !bytes[position];
    fs::write(path, bytes).unwrap();
}

/// Changes a byte in the content of a copy of a blob.
pub fn damage_copy(root: &Path, (pack, entry): &(ObjectName, PackEntry)) {
    flip(root, *pack, entry.offset as usize + RECORD_HEADER_LEN);
}

/// The file length and the verified directory of every pack in a repository directory.
pub fn packs(root: &Path) -> Vec<(u64, Vec<PackEntry>)> {
    let files = pack_files(root).into_iter();
    files.map(|(_, len, entries)| (len, entries)).collect()
}

/// Like [`packs`] with the names of the files.
pub fn pack_files(root: &Path) -> Vec<(ObjectName, u64, Vec<PackEntry>)> {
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
            let entries = outline.entries(directory, chunk_size()).unwrap();
            (pack.name, pack.len, entries)
        })
        .collect()
}

/// Leaves out the reads of the headers, directories and footers of packs.
pub fn record_reads(
    root: &Path,
    reads: Vec<(ObjectName, u64, u64)>,
) -> Vec<(ObjectName, u64, u64)> {
    let records: Vec<_> = pack_files(root)
        .into_iter()
        .flat_map(|(name, _, entries)| entries.into_iter().map(move |it| (name, it.offset)))
        .collect();
    let is_record = |(name, start, _): &(ObjectName, u64, u64)| {
        records
            .iter()
            .any(|(pack, at)| pack == name && u64::from(*at) == *start)
    };
    reads.into_iter().filter(is_record).collect()
}
