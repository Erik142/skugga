//! The repository committed under `tests/data/golden` stays readable (AC-30). Its bytes are the
//! contract of the format: after the format freeze they must never be regenerated.

use std::fs;
use std::path::{Path, PathBuf};

use skugga_format::blob::{Blob, BlobId, BlobRecord, BlobType, Encoding};
use skugga_format::config::{ChunkSize, Config};
use skugga_format::gpt::{DiskSize, Gpt, SectorSize};
use skugga_format::header::{FileHeader, FileKind, HEADER_LEN, ObjectId};
use skugga_format::index::Index;
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    OmitReason, OmittedRange, OmittedRanges, PartitionStyle, RawExtent, SourceKind, Statistics,
    Stream, StreamContent,
};
use skugga_format::pack::{FOOTER_LEN, PackEntry, PackOutline, encode_tail};
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use skugga_format::tombstone::Tombstone;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::{Session, SessionOptions};
use skugga_repo::{CreateOptions, Repository};

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();
gpt_builder::define_assert_tables_match!();

const CHUNK: usize = 64 << 10;
const UNIT: usize = 4096;
const SECTOR: u64 = 512;
const TOMBSTONE: ObjectId = ObjectId::from_bytes([0x70; 16]);
const DEAD_PACK: ObjectId = ObjectId::from_bytes([0x71; 16]);

fn chunk_size() -> ChunkSize {
    ChunkSize::new(CHUNK as u32).unwrap()
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/golden")
}

/// What one chunk of the source holds.
enum Source {
    Data(Vec<u8>),
    Zero,
    Unused,
}

/// A stream and the source of its chunks. The map id in `stream` follows from the chunks.
struct Volume {
    stream: Stream,
    chunks: Vec<Source>,
}

struct Backup {
    content: ManifestContent,
    volumes: Vec<Volume>,
}

/// Bytes that do not compress.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    let words = std::iter::repeat_with(move || {
        // SplitMix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)).to_le_bytes()
    });
    words.flatten().take(len).collect()
}

/// Bytes that compress well.
fn pattern(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add((i / 100) as u8))
        .collect()
}

/// `len` bytes of which only the first four units are used; the others are zero.
fn mostly_unused(len: usize) -> Vec<u8> {
    let mut bytes = pattern(3, 4 * UNIT);
    bytes.resize(len, 0);
    bytes
}

/// The used bitmap and shape of a volume of one region.
fn region(stream: &Stream, chunks: &[Source]) -> (RegionShape, Vec<u8>) {
    let shape = stream.region_shape(0, chunk_size()).unwrap();
    let units = (stream.len as usize).div_ceil(UNIT);
    let mut used = vec![0; units.div_ceil(8)];
    for unit in 0..units {
        let in_use = match &chunks[unit * UNIT / CHUNK] {
            Source::Unused => false,
            Source::Zero => true,
            // Only the chunk made by `mostly_unused` has unused units.
            Source::Data(bytes) => *bytes != mostly_unused(bytes.len()) || unit % 16 < 4,
        };
        used[unit / 8] |= u8::from(in_use) << (unit % 8);
    }
    (shape, used)
}

fn region_map(volume: &Volume) -> RegionMap {
    let (shape, used) = region(&volume.stream, &volume.chunks);
    let id = |bytes: &[u8]| Blob::new(BlobType::Data, bytes, chunk_size()).unwrap().id();
    let chunks = volume
        .chunks
        .iter()
        .map(|chunk| match chunk {
            Source::Data(bytes) => Chunk::Data(id(bytes)),
            Source::Zero => Chunk::Zero,
            Source::Unused => Chunk::Unused,
        })
        .collect();
    RegionMap::new(&shape, chunks, used).unwrap()
}

fn map_id(volume: &Volume) -> BlobId {
    let bytes = region_map(volume).encode();
    Blob::new(BlobType::Map, &bytes, chunk_size()).unwrap().id()
}

fn stream(index: u32, first_lba: u64, len: usize) -> Stream {
    Stream {
        index,
        partition_number: index + 1,
        type_guid: [0x10 + index as u8; 16],
        partition_guid: [0x20 + index as u8; 16],
        attributes: 1 << 63,
        first_lba,
        len: len as u64,
        allocation_unit: AllocationUnit::new(UNIT as u32).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::BitLocker,
        file_system: FileSystem::Ntfs,
        name: [b'n'; 72],
        volume_serial: 0x0123_4567_89ab_cdef,
        map_ids: vec![],
    }
}

/// A volume whose stream length is the sum of its chunk lengths.
fn volume(mut stream: Stream, chunks: Vec<Source>) -> Volume {
    let mut volume = Volume {
        stream: stream.clone(),
        chunks,
    };
    stream.map_ids = vec![map_id(&volume)];
    volume.stream = stream;
    volume
}

fn esp() -> Volume {
    let mut esp = stream(0, 34, CHUNK + UNIT);
    esp.content = StreamContent::AllSectors;
    esp.file_system = FileSystem::Fat;
    volume(
        esp,
        vec![
            Source::Data(pattern(1, CHUNK)),
            Source::Data(noise(1, UNIT)),
        ],
    )
}

fn system() -> Volume {
    // Ends in the middle of an allocation unit.
    let last = 10 * UNIT + 512;
    volume(
        stream(2, 2048, 4 * CHUNK + last),
        vec![
            Source::Data(noise(2, CHUNK)),
            Source::Data(mostly_unused(CHUNK)),
            Source::Zero,
            Source::Unused,
            Source::Data(noise(3, last)),
        ],
    )
}

fn not_stored() -> Stream {
    let mut stream = stream(1, 300, 32 * UNIT);
    stream.content = StreamContent::NotStored;
    stream.file_system = FileSystem::Unknown;
    stream.consistency = Consistency::NotApplicable;
    stream.encryption = Encryption::Unknown;
    stream.volume_serial = 0;
    stream
}

/// A GPT disk with a FAT partition, one that is not stored and an NTFS partition.
fn disk_backup() -> Backup {
    let (esp, system) = (esp(), system());
    let mut content = ManifestContent {
        info: info("golden disk", SourceKind::Disk, 1_800_000_000),
        disk: Disk {
            logical_sector_size: SECTOR as u32,
            physical_sector_size: 4096,
            total_sectors: 4096,
            partition_style: PartitionStyle::Gpt,
            guid: [0x44; 16],
            partition_count: 3,
        },
        raw_extents: vec![],
        streams: vec![esp.stream.clone(), not_stored(), system.stream.clone()],
        omitted: vec![OmittedRanges {
            stream_index: 2,
            ranges: vec![OmittedRange {
                offset: 3 * CHUNK as u64,
                len: CHUNK as u64,
                reason: OmitReason::PageFile,
            }],
        }],
        statistics: Some(Statistics {
            used: 200_000,
            new_raw: 150_000,
            new_stored: 100_000,
            duration_ms: 42,
        }),
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 128);
    Backup {
        content,
        volumes: vec![esp, system],
    }
}

/// A later backup of a small disk that shares a chunk with the first one.
fn small_disk_backup() -> Backup {
    let mut only = stream(0, 3, 2 * CHUNK);
    only.encryption = Encryption::None;
    let only = volume(
        only,
        vec![
            Source::Data(noise(2, CHUNK)),
            Source::Data(pattern(7, CHUNK)),
        ],
    );
    let mut content = ManifestContent {
        info: info("golden small disk", SourceKind::Disk, 1_800_000_100),
        disk: Disk {
            logical_sector_size: SECTOR as u32,
            physical_sector_size: SECTOR as u32,
            total_sectors: only.stream.len / SECTOR + 5,
            partition_style: PartitionStyle::Gpt,
            guid: [0x45; 16],
            partition_count: 1,
        },
        raw_extents: vec![],
        streams: vec![only.stream.clone()],
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    Backup {
        content,
        volumes: vec![only],
    }
}

fn info(label: &str, source: SourceKind, created: u64) -> BackupInfo {
    BackupInfo {
        created,
        source,
        tool_version: "0.1.0".into(),
        host: "golden-host".into(),
        label: label.into(),
    }
}

/// In the order of creation, which is the order of the backup list.
fn recorded() -> [Backup; 2] {
    [disk_backup(), small_disk_backup()]
}

fn store(session: &mut Session<'_>, volume: &Volume) {
    let cancel = CancelToken::default();
    for chunk in &volume.chunks {
        if let Source::Data(bytes) = chunk {
            session.put(BlobType::Data, bytes, &cancel).unwrap();
        }
    }
    let map = region_map(volume).encode();
    session.put(BlobType::Map, &map, &cancel).unwrap();
}

/// Run once, then commit the result:
/// `cargo test --locked -p skugga-repo --test golden -- --ignored`
#[test]
#[ignore = "writes the committed golden repository"]
fn regenerate_golden_repository() {
    let root = golden_dir();
    assert!(!root.exists(), "remove {} first", root.display());
    let options = CreateOptions {
        chunk_size: CHUNK as u32,
        target_pack_size: 32 << 10,
        ..CreateOptions::default()
    };
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    let repository = Repository::create(&root, &options).unwrap();
    let cancel = CancelToken::default();
    for backup in recorded() {
        let session_options = SessionOptions {
            index_interval: 64 << 10,
        };
        let mut session = repository.start_session(&session_options).unwrap();
        for volume in &backup.volumes {
            store(&mut session, volume);
        }
        session.commit(backup.content, &cancel).unwrap();
    }
    let tombstone = Tombstone::new(repository.id(), TOMBSTONE, vec![DEAD_PACK]).unwrap();
    fs::create_dir_all(root.join("tombstones")).unwrap();
    let name = format!("tombstones/{TOMBSTONE}.tomb");
    fs::write(root.join(name), tombstone.encode()).unwrap();
    // Lock files are not part of a repository's content.
    fs::remove_dir_all(root.join("locks")).unwrap();
}

/// Paths relative to `root` of all files below `dir`, sorted.
fn files(root: &Path, dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(root, &path));
        } else {
            let relative = path.strip_prefix(root).unwrap();
            found.push(relative.to_str().unwrap().replace('\\', "/"));
        }
    }
    found.sort();
    found
}

/// Reading takes locks, which creates files; the committed data must not change.
fn copy_of_golden() -> tempfile::TempDir {
    let copy = tempfile::tempdir().unwrap();
    let root = golden_dir();
    for file in files(&root, &root) {
        let target = copy.path().join(&file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(root.join(&file), target).unwrap();
    }
    copy
}

fn check_backup(repository: &Repository, id: &ObjectId, expected: &Backup) {
    let label = &expected.content.info.label;
    let manifest = repository.manifest(id).unwrap();
    assert_eq!(manifest.content(), &expected.content, "{label}");
    assert_tables_match(manifest.content());
    let reader = repository.reader().unwrap();
    for volume in &expected.volumes {
        let map = reader.read_blob(&volume.stream.map_ids[0]).unwrap();
        let (shape, _) = region(&volume.stream, &volume.chunks);
        let map_read = RegionMap::parse(&map, &shape).unwrap();
        assert_eq!(map_read, region_map(volume), "{label}");
        assert_eq!(map_read.encode(), map, "{label}: re-encoded map");
        let contents = map_read.chunks().iter().zip(&volume.chunks);
        let data = contents.filter_map(|pair| match pair {
            (Chunk::Data(id), Source::Data(bytes)) => Some((id, bytes)),
            _ => None,
        });
        for (id, bytes) in data {
            assert!(reader.read_blob(id).unwrap() == *bytes, "{label}: {id}");
        }
    }
}

fn object_id(file: &str) -> ObjectId {
    let stem = Path::new(file).file_stem().unwrap().to_str().unwrap();
    ObjectId::from_hex(stem).unwrap()
}

/// Encodes a pack again from its parsed header, records and directory.
fn reencoded_pack(file: &[u8]) -> (Vec<u8>, Vec<PackEntry>) {
    let header_bytes: &[u8; HEADER_LEN] = file.first_chunk().unwrap();
    let footer: &[u8; FOOTER_LEN] = file.last_chunk().unwrap();
    let outline = PackOutline::parse(header_bytes, footer, file.len() as u64).unwrap();
    let range = outline.directory_range();
    let directory = &file[range.start as usize..range.end as usize];
    let entries = outline.entries(directory, chunk_size()).unwrap();
    let header: &FileHeader = outline.header();
    let mut encoded = header.encode(FileKind::Pack).to_vec();
    for entry in &entries {
        let record = BlobRecord::parse(&file[entry.offset as usize..], chunk_size()).unwrap();
        assert_eq!(record.info(), &entry.info);
        record.write_to(&mut encoded);
        record.decode().unwrap();
    }
    encoded.extend_from_slice(&encode_tail(header, &entries));
    (encoded, entries)
}

/// Parses every file and encodes it again. Returns the blobs of the packs and of the indexes.
fn check_reencoding(root: &Path, repository: ObjectId) -> (Vec<PackEntry>, Vec<PackEntry>) {
    let (mut stored, mut indexed) = (Vec::new(), Vec::new());
    for name in files(root, root) {
        let file = fs::read(root.join(&name)).unwrap();
        let encoded = match name.split('/').next().unwrap() {
            "repo.cfg" => Config::parse(&file).unwrap().encode(),
            "index" => {
                let index = Index::parse(&file, repository, object_id(&name), chunk_size());
                let index = index.unwrap();
                indexed.extend(
                    index
                        .packs()
                        .iter()
                        .flat_map(|pack| pack.entries().to_vec()),
                );
                index.encode()
            }
            "manifests" => Manifest::parse(&file, repository, object_id(&name), chunk_size())
                .unwrap()
                .encode(),
            "tombstones" => {
                let tombstone = Tombstone::parse(&file, repository, object_id(&name)).unwrap();
                assert_eq!(tombstone.packs(), [DEAD_PACK]);
                tombstone.encode()
            }
            "packs" => {
                let (encoded, entries) = reencoded_pack(&file);
                stored.extend(entries);
                encoded
            }
            _ => panic!("unexpected file {name}"),
        };
        assert!(encoded == file, "{name} re-encodes differently");
    }
    (stored, indexed)
}

/// So that the repository cannot silently lose a kind of file.
fn check_inventory(root: &Path) {
    let names = files(root, root);
    let count = |dir: &str| names.iter().filter(|name| name.starts_with(dir)).count();
    assert_eq!(count("repo.cfg"), 1);
    assert_eq!(count("manifests/"), 2);
    assert_eq!(count("tombstones/"), 1);
    assert!(count("packs/") >= 2, "{names:?}");
    assert!(count("index/") >= 2, "{names:?}");
}

/// The indexes list exactly what the packs hold, with both blob types and both encodings.
fn check_blobs(mut stored: Vec<PackEntry>, mut indexed: Vec<PackEntry>) {
    let order = |entry: &PackEntry| (entry.info.id, entry.offset);
    stored.sort_by_key(order);
    indexed.sort_by_key(order);
    assert_eq!(stored, indexed);
    for blob_type in [BlobType::Data, BlobType::Map] {
        assert!(stored.iter().any(|e| e.info.blob_type == blob_type));
    }
    for encoding in [Encoding::Raw, Encoding::Zstd] {
        assert!(stored.iter().any(|e| e.info.encoding == encoding));
    }
}

#[test]
fn golden_repository_is_readable() {
    let copy = copy_of_golden();
    check_inventory(copy.path());
    let repository = Repository::open(copy.path()).unwrap();
    assert_eq!(repository.chunk_size(), CHUNK as u32);
    let (stored, indexed) = check_reencoding(copy.path(), repository.id());
    check_blobs(stored, indexed);

    let list = repository.backups().unwrap();
    assert!(list.damaged.is_empty(), "{:?}", list.damaged);
    let recorded = recorded();
    assert_eq!(list.valid.len(), recorded.len());
    for (backup, expected) in list.valid.iter().zip(&recorded) {
        assert_eq!(backup.info, expected.content.info);
        check_backup(&repository, &backup.id, expected);
    }
}
