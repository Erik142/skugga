//! A valid file for each kind and each part that has rules of its own.

use skugga_format::FormatError;
use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::{ChunkSize, Config};
use skugga_format::gpt::MICROSOFT_RESERVED;
use skugga_format::header::{ObjectId, TRAILER_LEN, seal};
use skugga_format::index::{Index, IndexedPack};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FailedWriter, FailedWriters, FileSystem,
    Manifest, ManifestContent, OmitReason, OmittedRange, OmittedRanges, PartitionStyle, RawExtent,
    SourceKind, Statistics, Stream, StreamContent, UnreadableRange, UnreadableRanges,
};
use skugga_format::pack::PackOutline;
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap};
use skugga_format::tombstone::Tombstone;
use skugga_repo::Error;
use skugga_repo::cancel::CancelToken;

use super::common::fixture::{self, CHUNK_SIZE, gpt_builder, noise};
use super::edit::read_u64;
use super::pack_samples::{pack, pack_ends, read_pack, records, seal_pack};

gpt_builder::define_with_tables!();

pub const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
pub const OBJECT: ObjectId = ObjectId::from_bytes([0x22; 16]);
pub const UNIT: u64 = 4096;
const CHUNK: u64 = CHUNK_SIZE as u64;
const REGION: u64 = 1024 * CHUNK;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    Config,
    Index,
    Tombstone,
    /// Every section, and streams with each content.
    Disk,
    /// A disk with sectors of 4096 bytes.
    LargeSectors,
    Image,
    /// A blob of data that is stored raw and a compressed map.
    Pack,
    /// Like [`Pack`](Self::Pack), without reading the records.
    PackDirectory,
    /// Only the header and footer of a pack.
    PackEnds,
    /// Of the first stream of [`Disk`](Self::Disk): a data chunk, an unused one and a short one
    /// of zeros.
    Map,
    /// Of the second stream of [`Disk`](Self::Disk), which has all sectors.
    FullMap,
    /// A map of 1024 chunks.
    WholeRegion,
    /// A data blob for a whole chunk.
    Chunk,
}

impl Sample {
    pub const ALL: [Self; 13] = [
        Self::Config,
        Self::Index,
        Self::Tombstone,
        Self::Disk,
        Self::LargeSectors,
        Self::Image,
        Self::Pack,
        Self::PackDirectory,
        Self::PackEnds,
        Self::Map,
        Self::FullMap,
        Self::WholeRegion,
        Self::Chunk,
    ];

    /// What a checksum covers, which [`seal`](Self::seal) adds.
    pub fn content(self) -> Vec<u8> {
        match self {
            Self::Config => {
                let config = Config::new(REPOSITORY, chunk_size(), 7, 1 << 20).unwrap();
                unsealed(config.encode())
            }
            Self::Index => unsealed(index().encode()),
            Self::Tombstone => {
                let packs = vec![id(1), id(2)];
                unsealed(Tombstone::new(REPOSITORY, OBJECT, packs).unwrap().encode())
            }
            Self::Disk => encoded(disk()),
            Self::LargeSectors => encoded(small(SourceKind::Disk, 4096)),
            Self::Image => encoded(small(SourceKind::ImageFile, 512)),
            Self::Pack | Self::PackDirectory => pack(&records()),
            Self::PackEnds => pack_ends(3, 1000),
            Self::Map => map(),
            Self::FullMap => full_map(),
            Self::WholeRegion => whole_region(),
            Self::Chunk => noise(1, CHUNK_SIZE as usize),
        }
    }

    pub fn seal(self, mut content: Vec<u8>) -> Vec<u8> {
        match self {
            Self::Config
            | Self::Index
            | Self::Tombstone
            | Self::Disk
            | Self::LargeSectors
            | Self::Image => seal(&mut content),
            Self::Pack | Self::PackDirectory => seal_pack(&mut content),
            Self::PackEnds => content.extend([&[0; 32], &b"SKUGPKE1"[..]].concat()),
            Self::Map | Self::FullMap | Self::WholeRegion | Self::Chunk => {}
        }
        content
    }

    pub fn read(self, file: &[u8]) -> Result<(), FormatError> {
        let ids = (REPOSITORY, OBJECT);
        match self {
            Self::Config => Config::parse(file).map(drop),
            Self::Index => Index::parse(file, ids.0, ids.1, chunk_size()).map(drop),
            Self::Tombstone => Tombstone::parse(file, ids.0, ids.1).map(drop),
            Self::Disk | Self::LargeSectors | Self::Image => parse_manifest(file).map(drop),
            Self::Pack => read_pack(file, true),
            Self::PackDirectory => read_pack(file, false),
            Self::PackEnds => {
                let footer = file.last_chunk().unwrap();
                let len = read_u64(footer, 16);
                PackOutline::parse(file.first_chunk().unwrap(), footer, len).map(drop)
            }
            Self::Map => read_map(Self::Disk.content(), 0, file),
            Self::FullMap => read_map(Self::Disk.content(), 1, file),
            Self::WholeRegion => read_map(one_stream(REGION), 0, file),
            Self::Chunk => check_chunk(file),
        }
    }
}

pub fn chunk_size() -> ChunkSize {
    fixture::chunk_size()
}

pub fn id(byte: u8) -> ObjectId {
    ObjectId::from_bytes([byte; 16])
}

fn unsealed(mut file: Vec<u8>) -> Vec<u8> {
    file.truncate(file.len() - TRAILER_LEN);
    file
}

fn index() -> Index {
    let content = pack(&records());
    let file = Sample::Pack.seal(content);
    let outline = PackOutline::parse(
        file.first_chunk().unwrap(),
        file.last_chunk().unwrap(),
        file.len() as u64,
    );
    let outline = outline.unwrap();
    let range = outline.directory_range();
    let directory = &file[range.start as usize..range.end as usize];
    let entries = outline.entries(directory, chunk_size()).unwrap();
    let listed = [(id(5), entries), (id(6), vec![])];
    let packs = listed.map(|(id, entries)| IndexedPack::new(id, entries, chunk_size()).unwrap());
    Index::new(REPOSITORY, OBJECT, vec![id(8), id(9)], packs.to_vec()).unwrap()
}

// ---------------------------------------------------------------- manifests

fn parse_manifest(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, OBJECT, chunk_size())
}

fn encoded(content: ManifestContent) -> Vec<u8> {
    let manifest = Manifest::new(REPOSITORY, OBJECT, content, chunk_size());
    unsealed(manifest.unwrap().encode())
}

/// Used units of `len` bytes, for an image file if the consistency says so.
fn stream(index: u32, number: u32, first_lba: u64, len: u64) -> Stream {
    Stream {
        index,
        partition_number: number,
        type_guid: [number as u8; 16],
        partition_guid: [0x40 + number as u8; 16],
        attributes: 1,
        first_lba,
        len,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [b'n'; 72],
        volume_serial: 7,
        map_ids: vec![BlobId::from_bytes([6; 32])],
    }
}

fn not_stored(stream: Stream, encryption: Encryption) -> Stream {
    Stream {
        content: StreamContent::NotStored,
        consistency: Consistency::NotApplicable,
        encryption,
        file_system: FileSystem::Unknown,
        volume_serial: 0,
        map_ids: vec![],
        ..stream
    }
}

fn manifest_of(
    source: SourceKind,
    (sector_size, sectors): (u32, u64),
    streams: Vec<Stream>,
) -> ManifestContent {
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1,
            source,
            tool_version: "1".into(),
            host: "ho".into(),
            label: "lab".into(),
        },
        disk: Disk {
            logical_sector_size: sector_size,
            physical_sector_size: 4096,
            total_sectors: sectors,
            partition_style: PartitionStyle::Gpt,
            guid: [3; 16],
            partition_count: 0,
        },
        raw_extents: vec![],
        streams,
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

pub const DISK_SECTORS: u64 = 4096;
/// Streams of the sample in the order of the file: used units, all sectors, Microsoft reserved and
/// another one that is not stored. There are gaps between their indexes and on the disk.
pub const STREAM_INDEXES: [u32; 4] = [0, 3, 6, 9];

fn disk() -> ManifestContent {
    let [first, second, third, fourth] = STREAM_INDEXES;
    let all = Stream {
        content: StreamContent::AllSectors,
        ..stream(second, 2, 600, CHUNK)
    };
    let reserved = Stream {
        type_guid: MICROSOFT_RESERVED,
        ..stream(third, 4, 1000, 8192)
    };
    let streams = vec![
        stream(first, 1, 40, 2 * CHUNK + UNIT + 512),
        all,
        not_stored(reserved, Encryption::None),
        not_stored(stream(fourth, 3, 1100, 8192), Encryption::Unknown),
    ];
    let failed = [1, 2].map(|class| FailedWriter {
        class_id: [class; 16],
        name: "writer".into(),
        code: 5,
    });
    ManifestContent {
        omitted: vec![omitted(first)],
        statistics: Some(Statistics {
            used: 1,
            new_raw: 2,
            new_stored: 3,
            duration_ms: 4,
        }),
        failed_writers: FailedWriters::new(failed.to_vec()),
        unreadable: vec![unreadable(first, &[0, 1024]), unreadable(second, &[0])],
        ..manifest_of(SourceKind::Disk, (512, DISK_SECTORS), streams)
    }
}

/// The unit 1, and the units 4 and 5.
fn omitted(stream_index: u32) -> OmittedRanges {
    let ranges = [(1, 1), (4, 2)].map(|(unit, count)| OmittedRange {
        offset: unit * UNIT,
        len: count * UNIT,
        reason: OmitReason::PageFile,
    });
    OmittedRanges {
        stream_index,
        ranges: ranges.to_vec(),
    }
}

/// One sector at each offset.
fn unreadable(stream_index: u32, offsets: &[u64]) -> UnreadableRanges {
    let ranges = offsets
        .iter()
        .map(|&offset| UnreadableRange { offset, len: 512 });
    UnreadableRanges {
        stream_index,
        ranges: ranges.collect(),
    }
}

/// One partition.
fn small(source: SourceKind, sector_size: u32) -> ManifestContent {
    let mut only = stream(0, 1, 40, CHUNK);
    if source == SourceKind::ImageFile {
        only.consistency = Consistency::UnchangedFile;
    }
    manifest_of(source, (sector_size, 1000), vec![only])
}

/// A disk with a stream of `len` bytes.
pub fn one_stream(len: u64) -> Vec<u8> {
    let mut only = stream(0, 1, 40, len);
    only.map_ids = vec![BlobId::from_bytes([6; 32]); len.div_ceil(REGION) as usize];
    let sectors = 40 + len / 512 + 100;
    encoded(manifest_of(SourceKind::Disk, (512, sectors), vec![only]))
}

// ---------------------------------------------------------------- region maps and chunks

/// All units but the omitted ones and those of the second chunk are used.
fn map() -> Vec<u8> {
    let content = disk();
    let shape = content.streams[0].region_shape(0, chunk_size()).unwrap();
    let chunks = vec![
        Chunk::Data(BlobId::from_bytes([6; 32])),
        Chunk::Unused,
        Chunk::Zero,
    ];
    let used = vec![!0b0011_0010, 0xff, 0, 0, 0b11];
    RegionMap::new(&shape, chunks, used).unwrap().encode()
}

fn full_map() -> Vec<u8> {
    let content = disk();
    let shape = content.streams[1].region_shape(0, chunk_size()).unwrap();
    let map = RegionMap::new(&shape, vec![Chunk::Zero], vec![0xff; 2]);
    map.unwrap().encode()
}

/// A region of zeros.
fn whole_region() -> Vec<u8> {
    let stream = stream(0, 1, 40, REGION);
    let shape = stream.region_shape(0, chunk_size()).unwrap();
    let used = vec![0xff; (REGION / UNIT / 8) as usize];
    let map = RegionMap::new(&shape, vec![Chunk::Zero; 1024], used);
    map.unwrap().encode()
}

/// Reads a map for the first region of a stream, given by its position in a manifest.
fn read_map(manifest: Vec<u8>, stream: usize, map: &[u8]) -> Result<(), FormatError> {
    let manifest = parse_manifest(&Sample::Disk.seal(manifest)).unwrap();
    let stream = &manifest.content().streams[stream];
    manifest.parse_map(map, (stream, 0), chunk_size()).map(drop)
}

/// Checks a backup in which the blob is the content of a whole chunk. Another backup publishes the
/// blob, because a session does not commit a manifest that breaks the rule.
fn check_chunk(raw: &[u8]) -> Result<(), FormatError> {
    let directory = tempfile::tempdir().unwrap();
    let repository = fixture::create(directory.path(), 0);
    let cancel = CancelToken::default();
    let mut session = repository.start_session(&Default::default()).unwrap();
    let blob = session.put(BlobType::Data, raw, &cancel).unwrap();
    let map = fixture::region_map(vec![Chunk::Data(blob)]).encode();
    let map = session.put(BlobType::Map, &map, &cancel).unwrap();
    let other = fixture::store(&mut session, "", &[noise(2, CHUNK_SIZE as usize)]).unwrap();
    session.commit(other, &cancel).unwrap();

    let content = fixture::content("", 1, map);
    let manifest = Manifest::new(repository.id(), OBJECT, content, chunk_size()).unwrap();
    let reader = repository.reader().unwrap();
    match reader.check_backup(&manifest, &cancel, |_| {}) {
        Ok(()) => Ok(()),
        Err(Error::Corrupt { detail, .. }) => Err(FormatError::Corrupt { detail }),
        Err(error) => panic!("{error:?}"),
    }
}
