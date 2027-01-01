//! Criteria that span all file types: round trip (AC-29), the limits of format.md section 12
//! (AC-31) and arbitrary input (AC-32).

use proptest::collection::{hash_map, hash_set, vec};
use proptest::prelude::*;
use proptest::sample::{Index as Pick, select};
use skugga_format::FormatError;
use skugga_format::blob::{Blob, BlobId, BlobInfo, BlobRecord, BlobType, Encoding, MAX_MAP_LEN};
use skugga_format::config::{ChunkSize, Config, MAX_CONFIG_LEN, MAX_PACK_SIZE};
use skugga_format::gpt::{DiskSize, Gpt, SectorSize};
use skugga_format::header::{
    FileHeader, FileKind, HEADER_LEN, ObjectId, TRAILER_LEN, parse_sealed, seal,
};
use skugga_format::index::{EMPTY_INDEX_LEN, Index, IndexedPack, MAX_INDEX_LEN};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, MAX_MANIFEST_LEN, Manifest,
    ManifestContent, OmitReason, OmittedRange, OmittedRanges, PartitionStyle, RawExtent,
    SourceKind, Statistics, Stream, StreamContent,
};
use skugga_format::pack::{
    FOOTER_LEN, MAX_PACK_BLOBS, PackBuilder, PackEntry, PackOutline, RecordWalk, encode_tail,
};
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use skugga_format::section::{SectionSpec, parse_sections, write_section};
use skugga_format::tombstone::{MAX_TOMBSTONE_LEN, Tombstone};

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();
gpt_builder::define_assert_tables_match!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const OBJECT: ObjectId = ObjectId::from_bytes([0x22; 16]);
const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const SECTOR: u64 = 512;
const MIB: u64 = 1 << 20;
const REGION: u64 = 256 * MIB;
const MAX_STREAM_LEN: u64 = 64 << 40;
const UNKNOWN_TAG: u16 = 7000;
/// Sectors before the first and behind the last partition: room for a table of 1 MiB.
const TABLE_ROOM: u64 = 2048;

/// Names the repository and object that every parse expects.
const HEADER: FileHeader = FileHeader::new(REPOSITORY, OBJECT);

fn parse_manifest(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, OBJECT, CHUNK)
}

fn parse_index(file: &[u8]) -> Result<Index, FormatError> {
    Index::parse(file, REPOSITORY, OBJECT, CHUNK)
}

fn parse_tombstone(file: &[u8]) -> Result<Tombstone, FormatError> {
    Tombstone::parse(file, REPOSITORY, OBJECT)
}

fn id(number: usize) -> ObjectId {
    ObjectId::from_bytes((number as u128).to_le_bytes())
}

// ---------------------------------------------------------------- AC-29

fn any_object_id() -> impl Strategy<Value = ObjectId> {
    any::<[u8; 16]>().prop_map(ObjectId::from_bytes)
}

fn any_blob_id() -> impl Strategy<Value = BlobId> {
    any::<[u8; 32]>().prop_map(BlobId::from_bytes)
}

fn any_chunk_size() -> impl Strategy<Value = ChunkSize> {
    (16_u32..=22).prop_map(|log2| ChunkSize::new(1 << log2).unwrap())
}

fn any_unit() -> impl Strategy<Value = AllocationUnit> {
    (9_u32..=21).prop_map(|log2| AllocationUnit::new(1 << log2).unwrap())
}

fn any_config() -> impl Strategy<Value = Config> {
    let parts = (
        any_object_id(),
        any_chunk_size(),
        any::<u64>(),
        0..=MAX_PACK_SIZE,
    );
    parts.prop_map(|(id, chunk, created, pack)| Config::new(id, chunk, created, pack).unwrap())
}

fn any_blob_info() -> impl Strategy<Value = BlobInfo> {
    let parts = (
        select(vec![BlobType::Data, BlobType::Map]),
        any::<bool>(),
        1..=CHUNK.bytes(),
        any::<Pick>(),
        any_blob_id(),
    );
    parts.prop_map(|(blob_type, compressed, raw_len, stored, id)| {
        let (encoding, stored_len) = if compressed {
            (Encoding::Zstd, 1 + stored.index(raw_len as usize) as u32)
        } else {
            (Encoding::Raw, raw_len)
        };
        BlobInfo {
            blob_type,
            encoding,
            raw_len,
            stored_len,
            id,
        }
    })
}

/// Entries whose records follow each other from the start of a pack.
fn contiguous(infos: impl IntoIterator<Item = BlobInfo>) -> Vec<PackEntry> {
    let mut offset = HEADER_LEN as u32;
    let entry = |info: BlobInfo| {
        let entry = PackEntry { offset, info };
        offset += info.record_len() as u32;
        entry
    };
    infos.into_iter().map(entry).collect()
}

fn any_index() -> impl Strategy<Value = Index> {
    let packs = hash_map(any_object_id(), vec(any_blob_info(), 0..6), 0..4);
    let parts = (hash_set(any_object_id(), 0..4), packs);
    parts.prop_map(|(superseded, packs)| {
        let pack = |(id, infos)| IndexedPack::new(id, contiguous(infos), CHUNK).unwrap();
        let packs = packs.into_iter().map(pack).collect();
        let superseded = superseded.into_iter().collect();
        Index::new(REPOSITORY, OBJECT, superseded, packs).unwrap()
    })
}

fn any_tombstone() -> impl Strategy<Value = Tombstone> {
    hash_set(any_object_id(), 0..8).prop_map(|packs| {
        let packs = packs.into_iter().collect();
        Tombstone::new(REPOSITORY, OBJECT, packs).unwrap()
    })
}

type Codes = (StreamContent, Consistency, Encryption, FileSystem);
type Identity = ([u8; 16], [u8; 16], u64, u64);

fn any_codes() -> impl Strategy<Value = Codes> {
    (
        select(vec![
            StreamContent::AllSectors,
            StreamContent::UsedUnits,
            StreamContent::NotStored,
        ]),
        select(vec![
            Consistency::Vss,
            Consistency::Locked,
            Consistency::StableRead,
        ]),
        select(vec![
            Encryption::None,
            Encryption::BitLocker,
            Encryption::Unknown,
        ]),
        select(vec![FileSystem::Unknown, FileSystem::Ntfs, FileSystem::Fat]),
    )
}

/// A stream at the start of the disk with the maps it needs; `place` moves it to its position.
fn unplaced_stream(identity: Identity, codes: Codes, len: u64, map_id: BlobId) -> Stream {
    let (mut type_guid, partition_guid, attributes, volume_serial) = identity;
    let (content, consistency, encryption, file_system) = codes;
    // An entry with a type of zeros is unused.
    type_guid[0] |= 1;
    Stream {
        index: 0,
        partition_number: 0,
        type_guid,
        partition_guid,
        attributes,
        first_lba: 0,
        len,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content,
        consistency,
        encryption,
        file_system,
        name: [0; 72],
        volume_serial,
        map_ids: vec![map_id; len.div_ceil(REGION) as usize],
    }
}

fn any_stream() -> impl Strategy<Value = Stream> {
    let parts = (
        any::<Identity>(),
        any_codes(),
        1..3 * REGION / SECTOR,
        any_unit(),
        [any::<u8>(); 72],
        any_blob_id(),
    );
    parts.prop_map(
        |(identity, codes, sectors, allocation_unit, name, map_id)| {
            let stream = Stream {
                allocation_unit,
                name,
                ..unplaced_stream(identity, codes, sectors * SECTOR, map_id)
            };
            match stream.content {
                StreamContent::NotStored => without_content(stream),
                StreamContent::AllSectors | StreamContent::UsedUnits => stream,
            }
        },
    )
}

fn without_content(stream: Stream) -> Stream {
    Stream {
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        consistency: Consistency::NotApplicable,
        encryption: Encryption::Unknown,
        file_system: FileSystem::Unknown,
        volume_serial: 0,
        map_ids: vec![],
        ..stream
    }
}

/// Puts the streams one after the other, with room for the tables around them, and returns the
/// number of sectors they need.
fn place(streams: &mut [Stream], source: SourceKind) -> u64 {
    let mut end = TABLE_ROOM;
    for (index, stream) in streams.iter_mut().enumerate() {
        stream.index = index as u32 * 3;
        stream.partition_number = index as u32 + 1;
        if source == SourceKind::ImageFile && stream.content != StreamContent::NotStored {
            stream.consistency = Consistency::UnchangedFile;
        }
        stream.first_lba = end;
        end += stream.len / SECTOR;
    }
    end + TABLE_ROOM
}

fn any_info() -> impl Strategy<Value = BackupInfo> {
    let text = || "\\PC{0,20}";
    let parts = (
        any::<u64>(),
        select(vec![SourceKind::Disk, SourceKind::ImageFile]),
        text(),
        text(),
        text(),
    );
    parts.prop_map(|(created, source, tool_version, host, label)| BackupInfo {
        created,
        source,
        tool_version,
        host,
        label,
    })
}

fn any_statistics() -> impl Strategy<Value = Statistics> {
    any::<[u64; 4]>().prop_map(|[used, new_raw, new_stored, duration_ms]| Statistics {
        used,
        new_raw,
        new_stored,
        duration_ms,
    })
}

fn any_omitted() -> impl Strategy<Value = Vec<OmitReason>> {
    let reasons = vec![
        OmitReason::PageFile,
        OmitReason::Hibernation,
        OmitReason::SwapFile,
        OmitReason::ShadowStorage,
    ];
    vec(select(reasons), 0..4)
}

/// The GUID and the physical sector size.
type DiskDraw = ([u8; 16], u32);

fn any_disk() -> impl Strategy<Value = DiskDraw> {
    (any::<[u8; 16]>(), (9_u32..=20).prop_map(|log2| 1 << log2))
}

fn manifest_content(info: BackupInfo, mut streams: Vec<Stream>, disk: DiskDraw) -> ManifestContent {
    let (guid, physical_sector_size) = disk;
    let total_sectors = place(&mut streams, info.source);
    let partition_count = streams.len() as u32;
    ManifestContent {
        info,
        disk: Disk {
            logical_sector_size: SECTOR as u32,
            physical_sector_size,
            total_sectors,
            partition_style: PartitionStyle::Gpt,
            guid,
            partition_count,
        },
        raw_extents: vec![],
        streams,
        omitted: vec![],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    }
}

/// The first units of the stream, one for each reason as far as there are enough.
fn omitted_from(stream: &Stream, reasons: Vec<OmitReason>) -> OmittedRanges {
    let unit = u64::from(stream.allocation_unit.bytes());
    let offsets = (0..stream.len).step_by(unit as usize);
    let range = |(offset, reason)| OmittedRange {
        offset,
        len: unit.min(stream.len - offset),
        reason,
    };
    OmittedRanges {
        stream_index: stream.index,
        ranges: offsets.zip(reasons).map(range).collect(),
    }
}

fn any_manifest() -> impl Strategy<Value = Manifest> {
    let parts = (
        any_info(),
        vec(any_stream(), 1..5),
        proptest::option::of(any_omitted()),
        proptest::option::of(any_statistics()),
        any_disk(),
    );
    parts.prop_map(|(info, streams, reasons, statistics, disk)| {
        let mut content = manifest_content(info, streams, disk);
        let mut streams = content.streams.iter();
        let by_units = streams.find(|stream| stream.content == StreamContent::UsedUnits);
        let omitted = by_units.zip(reasons);
        content.omitted = omitted
            .map(|(stream, reasons)| omitted_from(stream, reasons))
            .into_iter()
            .collect();
        with_tables(&mut content, 0);
        content.statistics = statistics;
        Manifest::new(REPOSITORY, OBJECT, content, CHUNK).unwrap()
    })
}

/// What is drawn for one chunk of a region: whether it is used, whether it is all zeros, its
/// id, and which of its units are used besides the first.
type ChunkDraw = (bool, bool, BlobId, u64);

/// A region of 1 to 1024 chunks that is a multiple of 512 bytes long.
fn any_region() -> impl Strategy<Value = (RegionShape, RegionMap)> {
    let chunk_count = prop_oneof![9 => 1_u64..12, 1 => Just(1024_u64)];
    let sizes = (any_chunk_size(), any_unit(), chunk_count, any::<Pick>());
    let shape = sizes.prop_map(|(chunk, unit, count, tail)| {
        let sectors_per_chunk = u64::from(chunk.bytes()) / SECTOR;
        let tail = 1 + tail.index(sectors_per_chunk as usize) as u64;
        let len = ((count - 1) * sectors_per_chunk + tail) * SECTOR;
        (chunk, unit, len)
    });
    shape.prop_flat_map(|(chunk, unit, len)| {
        let count = len.div_ceil(chunk.bytes().into()) as usize;
        let draws = vec(
            (any::<bool>(), any::<bool>(), any_blob_id(), any::<u64>()),
            count,
        );
        draws.prop_map(move |draws| build_region(chunk, unit, len, &draws))
    })
}

fn build_region(
    chunk: ChunkSize,
    unit: AllocationUnit,
    len: u64,
    draws: &[ChunkDraw],
) -> (RegionShape, RegionMap) {
    let shape = RegionShape::new(chunk, unit, len).unwrap();
    let unit_len = u64::from(unit.bytes());
    let chunk_len = u64::from(chunk.bytes());
    let units = len.div_ceil(unit_len) as usize;
    let mut used = vec![0_u8; units.div_ceil(8)];
    // Chunks that share a unit are all used or all unused.
    let per_unit = (unit_len / chunk_len).max(1) as usize;
    let mut chunks = Vec::with_capacity(draws.len());
    for (index, &(_, zero, id, extra)) in draws.iter().enumerate() {
        let (in_use, ..) = draws[index / per_unit * per_unit];
        chunks.push(match (in_use, zero) {
            (false, _) => Chunk::Unused,
            (true, true) => Chunk::Zero,
            (true, false) => Chunk::Data(id),
        });
        if !in_use {
            continue;
        }
        let first = (index as u64 * chunk_len / unit_len) as usize;
        let more = (1..(chunk_len / unit_len) as usize).filter(|bit| extra >> (bit % 64) & 1 != 0);
        let marked = std::iter::once(0).chain(more).map(|bit| first + bit);
        for unit in marked.filter(|&unit| unit < units) {
            used[unit / 8] |= 1 << (unit % 8);
        }
    }
    let map = RegionMap::new(&shape, chunks, used).unwrap();
    (shape, map)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn format_round_trip(
        config in any_config(),
        index in any_index(),
        manifest in any_manifest(),
        tombstone in any_tombstone(),
        (shape, map) in any_region(),
    ) {
        prop_assert_eq!(Config::parse(&config.encode()), Ok(config));
        prop_assert_eq!(parse_index(&index.encode()), Ok(index));
        assert_tables_match(manifest.content());
        prop_assert_eq!(parse_manifest(&manifest.encode()), Ok(manifest));
        prop_assert_eq!(parse_tombstone(&tombstone.encode()), Ok(tombstone));
        prop_assert_eq!(RegionMap::parse(&map.encode(), &shape), Ok(map));
    }
}

// ---------------------------------------------------------------- AC-31

#[track_caller]
fn accepts<T>(row: &str, result: Result<T, FormatError>) -> T {
    result.unwrap_or_else(|error| panic!("{row}: the maximum is refused: {error}"))
}

/// Asserts the reason too, so that a row cannot pass because of another rule.
#[track_caller]
fn rejects<T>(row: &str, result: Result<T, FormatError>, reason: &str) {
    match result {
        Err(FormatError::Corrupt { detail }) => assert_eq!(detail, reason, "{row}"),
        Err(error) => panic!("{row}: {error:?}"),
        Ok(_) => panic!("{row}: one above the limit is accepted"),
    }
}

const TOO_LARGE: &str = "file is larger than the limit";

/// Adds an unknown optional section so that the file is `len` bytes long.
fn grown(file: &[u8], len: usize) -> Vec<u8> {
    let mut grown = file[..file.len() - TRAILER_LEN].to_vec();
    let spec = SectionSpec {
        tag: UNKNOWN_TAG,
        critical: false,
        repeatable: true,
    };
    let body = vec![0; len - file.len() - 16];
    write_section(&mut grown, &spec, &body);
    seal(&mut grown);
    assert_eq!(grown.len(), len);
    grown
}

fn sample_config() -> Config {
    Config::new(REPOSITORY, CHUNK, 1, 1 << 20).unwrap()
}

/// A stream of `len` bytes from sector `first_lba`, with the maps it needs.
fn stream(index: u32, first_lba: u64, len: u64) -> Stream {
    Stream {
        index,
        partition_number: index + 1,
        type_guid: [3; 16],
        partition_guid: [4; 16],
        attributes: 0,
        first_lba,
        len,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [0; 72],
        volume_serial: 0,
        map_ids: vec![BlobId::from_bytes([5; 32]); len.div_ceil(REGION) as usize],
    }
}

/// A disk with its tables; the last stream ends [`TABLE_ROOM`] before the disk does.
fn content(streams: Vec<Stream>) -> ManifestContent {
    let end = streams.iter().map(|s| s.first_lba + s.len / SECTOR).max();
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 1,
            source: SourceKind::Disk,
            tool_version: String::new(),
            host: String::new(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: SECTOR as u32,
            physical_sector_size: 4096,
            total_sectors: end.unwrap_or(0) + TABLE_ROOM,
            partition_style: PartitionStyle::Gpt,
            guid: [0; 16],
            partition_count: streams.len() as u32,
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

/// The same streams as the backup of an image file.
fn image_content(streams: Vec<Stream>) -> ManifestContent {
    let mut content = content(streams);
    content.info.source = SourceKind::ImageFile;
    for stream in &mut content.streams {
        stream.consistency = Consistency::UnchangedFile;
    }
    content
}

fn encoded(content: ManifestContent) -> Vec<u8> {
    Manifest::new(REPOSITORY, OBJECT, content, CHUNK)
        .unwrap()
        .encode()
}

/// The sections of a manifest, for building files that the writer refuses to build.
fn sections(file: &[u8]) -> Vec<(SectionSpec, Vec<u8>)> {
    let specs: Vec<_> = (1..=6)
        .map(|tag| SectionSpec {
            tag,
            critical: tag <= 4,
            repeatable: matches!(tag, 3..=5),
        })
        .collect();
    let payload = &file[HEADER_LEN..file.len() - TRAILER_LEN];
    let parsed = parse_sections(payload, &specs, usize::MAX).unwrap();
    parsed
        .iter()
        .map(|section| {
            let spec = specs[usize::from(section.tag) - 1];
            (spec, section.body.to_vec())
        })
        .collect()
}

fn assemble(sections: &[(SectionSpec, Vec<u8>)]) -> Vec<u8> {
    let mut file = HEADER.encode(FileKind::Manifest).to_vec();
    for (spec, body) in sections {
        write_section(&mut file, spec, body);
    }
    seal(&mut file);
    file
}

/// Changes the body of the last section with this tag and corrects the checksum.
fn patched(file: &[u8], tag: u16, change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut sections = sections(file);
    let section = sections.iter_mut().rfind(|(spec, _)| spec.tag == tag);
    change(&mut section.expect("the file has the section").1);
    assemble(&sections)
}

fn put_u64(body: &mut [u8], at: usize, value: u64) {
    body[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(body: &mut [u8], at: usize, value: u32) {
    body[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn config_file_limit() {
    let file = sample_config().encode();
    accepts("repo.cfg", Config::parse(&grown(&file, MAX_CONFIG_LEN)));
    let above = Config::parse(&grown(&file, MAX_CONFIG_LEN + 8));
    rejects("repo.cfg", above, TOO_LARGE);
}

fn manifest_file_limit() {
    assert_eq!(MAX_MANIFEST_LEN, 64 << 20);
    let file = encoded(content(vec![stream(0, TABLE_ROOM, MIB)]));
    accepts("manifest", parse_manifest(&grown(&file, MAX_MANIFEST_LEN)));
    let above = parse_manifest(&grown(&file, MAX_MANIFEST_LEN + 8));
    rejects("manifest", above, TOO_LARGE);
}

/// Index and tombstone files filled with 16-byte ids.
fn id_list_file_limits() {
    // In ascending order, because sorting others takes a minute in a debug build.
    let id = |number: usize| ObjectId::from_bytes((number as u128).to_be_bytes());
    let fill = |limit: usize| (limit - EMPTY_INDEX_LEN) / 16;
    assert_eq!(MAX_INDEX_LEN, 256 << 20);
    let superseded = (0..fill(MAX_INDEX_LEN)).map(id).collect();
    let file = Index::new(REPOSITORY, OBJECT, superseded, vec![]).unwrap();
    let mut file = file.encode();
    assert_eq!(file.len(), MAX_INDEX_LEN);
    accepts("index", parse_index(&file));
    file.truncate(MAX_INDEX_LEN - TRAILER_LEN);
    file.extend_from_slice(&[0; 16]);
    put_u32(&mut file, HEADER_LEN + 4, fill(MAX_INDEX_LEN) as u32 + 1);
    seal(&mut file);
    rejects("index", parse_index(&file), TOO_LARGE);

    // A tombstone file has the same fixed length as an empty index.
    assert_eq!(MAX_TOMBSTONE_LEN, 16 << 20);
    let packs = (0..fill(MAX_TOMBSTONE_LEN)).map(id).collect();
    let file = Tombstone::new(REPOSITORY, OBJECT, packs).unwrap();
    let mut file = file.encode();
    assert_eq!(file.len(), MAX_TOMBSTONE_LEN);
    accepts("tombstone", parse_tombstone(&file));
    file.truncate(MAX_TOMBSTONE_LEN - TRAILER_LEN);
    file.extend_from_slice(&[0; 16]);
    put_u32(&mut file, HEADER_LEN, fill(MAX_TOMBSTONE_LEN) as u32 + 1);
    seal(&mut file);
    rejects("tombstone", parse_tombstone(&file), TOO_LARGE);
}

fn largest_chunk() -> ChunkSize {
    ChunkSize::new(4 << 20).unwrap()
}

fn raw_info(raw_len: u32) -> BlobInfo {
    BlobInfo {
        blob_type: BlobType::Data,
        encoding: Encoding::Raw,
        raw_len,
        stored_len: raw_len,
        id: BlobId::from_bytes([6; 32]),
    }
}

/// Reads the directory and footer that a pack with these entries would end with.
fn parse_tail(entries: &[PackEntry]) -> Result<Vec<PackEntry>, FormatError> {
    let tail = encode_tail(&HEADER, entries);
    let (directory, footer) = tail.split_last_chunk::<FOOTER_LEN>().unwrap();
    let file_len = u64::from_le_bytes(footer[16..24].try_into().unwrap());
    PackOutline::parse(&HEADER.encode(FileKind::Pack), footer, file_len)?
        .entries(directory, largest_chunk())
}

fn pack_limits() {
    // 255 records of the largest chunk, and one that fills the pack to exactly 1 GiB.
    assert_eq!(MAX_PACK_SIZE, 1 << 30);
    let filled = |last| {
        let full = std::iter::repeat_n(raw_info(4 << 20), 255);
        contiguous(full.chain([raw_info(last)]))
    };
    let entries = filled(4_169_600);
    let footer = encode_tail(&HEADER, &entries);
    let file_len = &footer[footer.len() - 48..footer.len() - 40];
    assert_eq!(file_len, u64::from(MAX_PACK_SIZE).to_le_bytes());
    accepts("pack size", parse_tail(&entries));
    let above = parse_tail(&filled(4_169_608));
    rejects("pack size", above, "pack is above 1 GiB");

    let many = |count| contiguous(std::iter::repeat_n(raw_info(1), count));
    assert_eq!(MAX_PACK_BLOBS, 1 << 20);
    let entries = accepts("blob count", parse_tail(&many(MAX_PACK_BLOBS)));
    assert_eq!(entries.len(), MAX_PACK_BLOBS);
    let above = parse_tail(&many(MAX_PACK_BLOBS + 1));
    rejects("blob count", above, "pack has too many blobs");
}

/// A record with this header and `stored` as its bytes.
fn record([blob_type, encoding]: [u8; 2], raw_len: u32, stored: &[u8]) -> Vec<u8> {
    let mut bytes = b"BLOB".to_vec();
    bytes.extend_from_slice(&[blob_type, encoding, 0, 0]);
    bytes.extend_from_slice(&raw_len.to_le_bytes());
    bytes.extend_from_slice(&(stored.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[6; 32]);
    bytes.extend_from_slice(stored);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes
}

const BLOB_LENGTH: &str = "blob length is outside the limits";

fn blob_length_limits() {
    let parse = |bytes: &[u8]| BlobRecord::parse(bytes, CHUNK).map(|record| *record.info());
    for (row, code, max) in [
        ("data blob", 1, CHUNK.bytes()),
        ("map blob", 2, MAX_MAP_LEN),
    ] {
        let stored = vec![0; max as usize + 1];
        accepts(row, parse(&record([code, 0], max, &stored[1..])));
        let above = parse(&record([code, 0], max + 1, &stored));
        rejects(row, above, BLOB_LENGTH);
    }
    assert_eq!(MAX_MAP_LEN, 2 << 20);

    let row = "stored length";
    accepts(row, parse(&record([1, 1], 100, &[0; 100])));
    rejects(row, parse(&record([1, 1], 100, &[0; 101])), BLOB_LENGTH);
    rejects(row, parse(&record([1, 0], 100, &[0; 99])), BLOB_LENGTH);
}

fn zstd_output_limit() {
    let raw = vec![7; 5000];
    let blob = Blob::new(BlobType::Data, &raw, CHUNK).unwrap().compress();
    assert_eq!(blob.info().encoding, Encoding::Zstd);
    let mut bytes = Vec::new();
    blob.write_to(&mut bytes);
    let decode = |bytes: &[u8]| BlobRecord::parse(bytes, CHUNK)?.decode();
    assert_eq!(accepts("zstd output", decode(&bytes)), raw);
    for declared in [4999, 5001] {
        put_u32(&mut bytes, 8, declared);
        let reason = "zstd frame is damaged or has the wrong length";
        rejects("zstd output", decode(&bytes), reason);
    }
}

fn section_and_stream_count_limits() {
    let unknown = SectionSpec {
        tag: UNKNOWN_TAG,
        critical: false,
        repeatable: true,
    };
    // Backup info, disk, two raw extents and one stream are five sections.
    let with_sections = |count: usize| {
        let mut all = sections(&encoded(content(vec![stream(0, TABLE_ROOM, MIB)])));
        all.resize(count, (unknown, vec![]));
        parse_manifest(&assemble(&all))
    };
    accepts("sections", with_sections(512));
    rejects("sections", with_sections(513), "too many sections");

    let streams = |range: std::ops::Range<u32>| {
        range
            .map(|index| stream(index, TABLE_ROOM + u64::from(index) * 2048, MIB))
            .collect::<Vec<_>>()
    };
    let mut full = content(streams(0..128));
    full.disk.total_sectors += 2048;
    with_tables(&mut full, 0);
    let file = encoded(full);
    accepts("streams", parse_manifest(&file));
    let mut all = sections(&file);
    let other = sections(&encoded(content(streams(128..129))));
    all.extend(other.into_iter().filter(|(spec, _)| spec.tag == 4));
    let reason = "number of streams is not from 1 to 128";
    rejects("streams", parse_manifest(&assemble(&all)), reason);
}

fn extent_and_string_limits() {
    let mut largest = content(vec![stream(0, TABLE_ROOM, 2 * MIB)]);
    // 8184 entries fill the primary table to 1 MiB.
    with_tables(&mut largest, 8184);
    assert_eq!(largest.raw_extents[0].bytes.len(), 1 << 20);
    largest.info.host = "h".repeat(1024);
    largest.info.label = "l".repeat(1024);
    largest.info.tool_version = "t".repeat(1024);
    let file = encoded(largest);
    accepts("raw extent and strings", parse_manifest(&file));

    let longer = patched(&file, 3, |body| {
        put_u32(body, 8, (1 << 20) + 1);
        // The last extent is the backup table, which is one sector shorter than the primary.
        body.resize(16 + (1 << 20) + 1, 1);
    });
    let reason = "raw extent is larger than 1 MiB";
    rejects("raw extent", parse_manifest(&longer), reason);

    // The lengths of tool version, host and label are at 16, 18 and 20; the text follows at 24.
    for (row, length_at) in [("tool version", 16), ("host", 18), ("label", 20)] {
        let longer = patched(&file, 1, |body| {
            body[length_at..length_at + 2].copy_from_slice(&1025_u16.to_le_bytes());
            let start = 24 + (length_at - 16) / 2 * 1024;
            body.insert(start, b'x');
        });
        rejects(row, parse_manifest(&longer), "string is longer than 1 KiB");
    }
}

fn stream_length_limits() {
    let mut largest = content(vec![stream(0, TABLE_ROOM, MAX_STREAM_LEN)]);
    // Room for the stream to grow by a sector.
    largest.disk.total_sectors += 1;
    with_tables(&mut largest, 0);
    let file = encoded(largest);
    accepts("stream length", parse_manifest(&file));

    // Length at 56, number of regions at 152.
    let longer = patched(&file, 4, |body| {
        put_u64(body, 56, MAX_STREAM_LEN + SECTOR);
        put_u32(body, 152, (MAX_STREAM_LEN / REGION) as u32 + 1);
        body.extend_from_slice(&[5; 32]);
    });
    let reason = "stream is longer than 64 TiB";
    rejects("stream length", parse_manifest(&longer), reason);

    let small = encoded(content(vec![stream(0, TABLE_ROOM, MIB)]));
    let odd = patched(&small, 4, |body| {
        put_u64(body, 56, MIB - 1);
    });
    let reason = "stream length is not a multiple of the sector size";
    rejects("sector multiple", parse_manifest(&odd), reason);
}

/// Two adjacent streams, the second ending with an omitted range. Behind it is room for the
/// backup table.
fn tight_content() -> ManifestContent {
    let mut tight = content(vec![
        stream(0, TABLE_ROOM, MIB),
        stream(1, TABLE_ROOM + 2048, MIB),
    ]);
    tight.omitted = vec![OmittedRanges {
        stream_index: 1,
        ranges: vec![OmittedRange {
            offset: MIB - 4096,
            len: 4096,
            reason: OmitReason::PageFile,
        }],
    }];
    tight
}

/// "Every range inside its file; records and streams must not overlap."
fn range_limits() {
    extent_range_limit();
    let tight = tight_content();
    let last_start = tight.disk.total_sectors - 2048;
    let file = encoded(tight);
    accepts("ranges", parse_manifest(&file));

    // First LBA at 48, the omitted range at 8.
    for (row, tag, at, value, reason) in [
        (
            "stream end",
            4,
            48,
            last_start + 1,
            "stream is outside the disk",
        ),
        (
            "stream overlap",
            4,
            48,
            TABLE_ROOM + 2047,
            "streams overlap",
        ),
        (
            "omitted",
            5,
            8,
            MIB - 4095,
            "omitted range is outside its stream",
        ),
    ] {
        let changed = patched(&file, tag, |body| put_u64(body, at, value));
        rejects(row, parse_manifest(&changed), reason);
    }
}

/// The backup table ends with the disk.
fn extent_range_limit() {
    let disk = content(vec![stream(0, TABLE_ROOM, MIB)]);
    let backup = &disk.raw_extents[1];
    let end = disk.disk.total_sectors * SECTOR;
    assert_eq!(backup.offset + backup.bytes.len() as u64, end);
    let above = backup.offset + 1;
    let file = encoded(disk);
    accepts("extent", parse_manifest(&file));
    // The offset of the extent is at 0.
    let changed = patched(&file, 3, |body| put_u64(body, 0, above));
    let reason = "raw extent is outside the disk";
    rejects("extent", parse_manifest(&changed), reason);
}

fn record_overlap_limit() {
    let mut entries = contiguous([raw_info(100), raw_info(100), raw_info(100)]);
    accepts("records", parse_tail(&entries));
    entries[1].offset -= 8;
    let reason = "blob records are not contiguous";
    rejects("record overlap", parse_tail(&entries), reason);
}

#[test]
fn rejects_values_outside_limits() {
    config_file_limit();
    manifest_file_limit();
    id_list_file_limits();
    pack_limits();
    blob_length_limits();
    zstd_output_limit();
    section_and_stream_count_limits();
    extent_and_string_limits();
    stream_length_limits();
    range_limits();
    record_overlap_limit();
}

// ---------------------------------------------------------------- AC-32

/// A parser may refuse bytes as corrupt or unsupported, never as a mistake of the caller.
#[track_caller]
fn typed<T>(parser: &str, result: Result<T, FormatError>) {
    assert!(
        !matches!(result, Err(FormatError::InvalidArgument { .. })),
        "{parser} blames the caller"
    );
}

fn region_shape() -> RegionShape {
    let unit = AllocationUnit::new(4096).unwrap();
    RegionShape::new(CHUNK, unit, 3 * u64::from(CHUNK.bytes())).unwrap()
}

fn walk(bytes: &[u8]) {
    let walk = match RecordWalk::new(bytes, CHUNK) {
        Ok(walk) => walk,
        Err(error) => return typed::<()>("record walk", Err(error)),
    };
    for found in walk {
        typed("record walk", found.and_then(|(_, record)| record.decode()));
    }
}

fn pack_parts(bytes: &[u8]) {
    let (Some(header), Some(footer)) = (bytes.first_chunk(), bytes.last_chunk()) else {
        return;
    };
    let outline = PackOutline::parse(header, footer, bytes.len() as u64);
    let entries = outline.and_then(|outline| {
        let range = outline.directory_range();
        outline.entries(&bytes[range.start as usize..range.end as usize], CHUNK)
    });
    match entries {
        Ok(entries) => entries.iter().for_each(|entry| {
            let blob = entry.decode_blob(&bytes[entry.offset as usize..], CHUNK);
            typed("pack entry", blob);
        }),
        Err(error) => typed::<()>("pack", Err(error)),
    }
}

/// Gives the bytes to every parser.
fn parse_with_all(bytes: &[u8]) {
    for kind in [
        FileKind::Config,
        FileKind::Pack,
        FileKind::Index,
        FileKind::Manifest,
        FileKind::Tombstone,
    ] {
        typed("header", FileHeader::parse(bytes, kind));
        typed("sealed file", parse_sealed(bytes, kind, usize::MAX));
    }
    typed("config", Config::parse(bytes));
    typed("index", parse_index(bytes));
    typed("manifest", parse_manifest(bytes));
    typed("tombstone", parse_tombstone(bytes));
    typed("sections", parse_sections(bytes, &[], 512));
    typed("region map", RegionMap::parse(bytes, &region_shape()));
    let record = BlobRecord::parse(bytes, CHUNK);
    typed("blob", record.and_then(|record| record.decode()));
    walk(bytes);
    pack_parts(bytes);
}

fn sample_pack() -> Vec<u8> {
    let mut file = Vec::new();
    let mut builder = PackBuilder::start(HEADER, &mut file);
    for (blob_type, raw) in [(BlobType::Data, &[7; 500][..]), (BlobType::Map, b"abc")] {
        let record = Blob::new(blob_type, raw, CHUNK).unwrap().compress();
        builder.append(&record, &mut file).unwrap();
    }
    builder.finish(&mut file);
    file
}

/// One valid file of each kind that ends with a trailer.
fn sealed_samples() -> Vec<Vec<u8>> {
    let pack = IndexedPack::new(id(1), contiguous([raw_info(9), raw_info(10)]), CHUNK).unwrap();
    let index = Index::new(REPOSITORY, OBJECT, vec![id(2)], vec![pack]).unwrap();
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, vec![id(3)]).unwrap();
    let streams = vec![
        stream(0, TABLE_ROOM, MIB),
        stream(1, 2 * TABLE_ROOM, 2 * REGION),
    ];
    let mut manifest = content(streams.clone());
    manifest.info.host = "host".into();
    manifest.omitted = vec![OmittedRanges {
        stream_index: 1,
        ranges: vec![OmittedRange {
            offset: 0,
            len: 4096,
            reason: OmitReason::PageFile,
        }],
    }];
    let mut image = image_content(streams);
    image.omitted = manifest.omitted.clone();
    vec![
        sample_config().encode(),
        index.encode(),
        encoded(manifest),
        tombstone.encode(),
        encoded(image),
    ]
}

fn sample_map() -> Vec<u8> {
    let chunks = vec![
        Chunk::Data(BlobId::from_bytes([7; 32])),
        Chunk::Zero,
        Chunk::Unused,
    ];
    // 64 units per chunk.
    let used = [[0xff; 8], [1; 8], [0; 8]].concat();
    RegionMap::new(&region_shape(), chunks, used)
        .unwrap()
        .encode()
}

/// Overwrites bytes, and sometimes cuts the end off or appends to it.
#[derive(Debug, Clone)]
struct Damage {
    writes: Vec<(Pick, u8)>,
    cut: Option<Pick>,
    extra: Vec<u8>,
}

impl Damage {
    fn apply(&self, bytes: &mut Vec<u8>) {
        for (at, value) in &self.writes {
            let at = at.index(bytes.len());
            bytes[at] = *value;
        }
        if let Some(cut) = &self.cut {
            bytes.truncate(cut.index(bytes.len()));
        }
        bytes.extend_from_slice(&self.extra);
    }
}

fn any_damage() -> impl Strategy<Value = Damage> {
    let value = prop_oneof![Just(0), Just(1), Just(0xff), any::<u8>()];
    let parts = (
        vec((any::<Pick>(), value), 1..6),
        proptest::option::weighted(0.2, any::<Pick>()),
        prop_oneof![4 => Just(vec![]), 1 => vec(any::<u8>(), 1..64)],
    );
    parts.prop_map(|(writes, cut, extra)| Damage { writes, cut, extra })
}

/// Damages everything before the trailer and writes a correct trailer.
fn damaged_and_resealed(file: &[u8], damage: &Damage) -> Vec<u8> {
    let mut changed = file[..file.len() - TRAILER_LEN].to_vec();
    damage.apply(&mut changed);
    seal(&mut changed);
    changed
}

/// Damages the directory or footer of a pack and corrects the footer hash.
fn damaged_pack(damage: &Damage) -> Vec<u8> {
    let mut file = sample_pack();
    let footer = file.len() - FOOTER_LEN;
    let directory = footer - 2 * 48;
    let mut tail = file.split_off(directory);
    for (at, value) in &damage.writes {
        // Only the part of the footer that the hash covers, and the directory.
        let at = at.index(2 * 48 + 24);
        tail[at] = *value;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&file[..HEADER_LEN]);
    hasher.update(&tail[..2 * 48 + 24]);
    tail[2 * 48 + 24..2 * 48 + 56].copy_from_slice(hasher.finalize().as_bytes());
    file.extend_from_slice(&tail);
    file
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn arbitrary_bytes_never_panic(
        noise in vec(any::<u8>(), 0..600),
        which in any::<Pick>(),
        damage in any_damage(),
    ) {
        parse_with_all(&noise);
        // Behind a valid header and checksum, noise reaches the payload parsers.
        for kind in [FileKind::Config, FileKind::Index, FileKind::Manifest, FileKind::Tombstone] {
            let object = if kind == FileKind::Config { REPOSITORY } else { OBJECT };
            let mut file = FileHeader::new(REPOSITORY, object).encode(kind).to_vec();
            file.extend_from_slice(&noise);
            seal(&mut file);
            parse_with_all(&file);
        }
        let mut pack = HEADER.encode(FileKind::Pack).to_vec();
        pack.extend_from_slice(&noise);
        parse_with_all(&pack);

        let samples = sealed_samples();
        parse_with_all(&damaged_and_resealed(&samples[which.index(samples.len())], &damage));
        for mut valid in [sample_map(), sample_pack()] {
            damage.apply(&mut valid);
            parse_with_all(&valid);
        }
        parse_with_all(&damaged_pack(&damage));
    }
}

/// Without this, the damaged files above could be refused before reaching a payload parser.
#[test]
fn samples_for_damage_are_valid() {
    let samples = sealed_samples();
    Config::parse(&samples[0]).unwrap();
    parse_index(&samples[1]).unwrap();
    parse_manifest(&samples[2]).unwrap();
    parse_tombstone(&samples[3]).unwrap();
    parse_manifest(&samples[4]).unwrap();
    RegionMap::parse(&sample_map(), &region_shape()).unwrap();
    let unchanged = damaged_pack(&Damage {
        writes: vec![],
        cut: None,
        extra: vec![],
    });
    assert_eq!(unchanged, sample_pack());
}
