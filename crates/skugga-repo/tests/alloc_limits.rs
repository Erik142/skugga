//! Memory use of the parsers on valid and hostile input (NFR-02), and of verify and prune for
//! backups with long lists.
//!
//! The counting allocator sees Rust allocations only, not those inside the zstd C library.

mod common;
#[path = "support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "alloc_limits/maintenance.rs"]
mod maintenance;

gpt_builder::define_with_tables!();

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use skugga_format::FormatError;
use skugga_format::blob::{Blob, BlobId, BlobInfo, BlobRecord, BlobType, Encoding};
use skugga_format::config::{ChunkSize, Config};
use skugga_format::header::{FileHeader, FileKind, HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use skugga_format::index::{Index, IndexedPack};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    OmitReason, OmittedRange, OmittedRanges, PartitionStyle, RawExtent, SourceKind, Stream,
    StreamContent,
};
use skugga_format::pack::{FOOTER_LEN, PackEntry, PackOutline, encode_tail};
use skugga_format::region_map::{AllocationUnit, Chunk, RegionMap, RegionShape};
use skugga_format::section::{SectionSpec, write_section};
use skugga_format::tombstone::Tombstone;

const REPOSITORY: ObjectId = ObjectId::from_bytes([1; 16]);
const OBJECT: ObjectId = ObjectId::from_bytes([2; 16]);
const CHUNK: ChunkSize = ChunkSize::DEFAULT;
const MIB: usize = 1 << 20;

/// Runs `parse` and checks that the most it had allocated at once is at most `bound`. Returns
/// that figure.
#[track_caller]
fn peak_of<T>(case: &str, bound: usize, parse: impl FnOnce() -> T) -> usize {
    reset_peak();
    let before = live_bytes();
    let result = parse();
    let used = peak_bytes() - before;
    drop(result);
    assert!(used <= bound, "{case}: {used} bytes, bound {bound}");
    used
}

/// The bound of NFR-02 for a file.
const fn bound(file: &[u8]) -> usize {
    4 * file.len() + MIB
}

/// A valid file must be accepted, and its value is large enough to be seen by the counter.
#[track_caller]
fn valid<T>(case: &str, file: &[u8], parse: impl Fn(&[u8]) -> Result<T, FormatError>) {
    let used = peak_of(case, bound(file), || {
        parse(file).unwrap_or_else(|error| panic!("{case}: {error}"))
    });
    println!("{case}: file {} bytes, peak {used}", file.len());
    assert!(used >= file.len() / 8, "{case}: {used} bytes are not seen");
}

#[track_caller]
fn hostile<T>(case: &str, file: &[u8], parse: impl Fn(&[u8]) -> Result<T, FormatError>) {
    peak_of(case, bound(file), || {
        assert!(parse(file).is_err(), "{case}: accepted");
    });
}

fn parse_index(file: &[u8]) -> Result<Index, FormatError> {
    Index::parse(file, REPOSITORY, OBJECT, CHUNK)
}

fn parse_manifest(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, OBJECT, CHUNK)
}

fn parse_tombstone(file: &[u8]) -> Result<Tombstone, FormatError> {
    Tombstone::parse(file, REPOSITORY, OBJECT)
}

/// A file with this payload and a correct trailer.
fn sealed(kind: FileKind, object: ObjectId, payload: &[u8]) -> Vec<u8> {
    let mut file = FileHeader::new(REPOSITORY, object).encode(kind).to_vec();
    file.extend_from_slice(payload);
    seal(&mut file);
    file
}

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn entries(count: usize) -> Vec<PackEntry> {
    let mut offset = HEADER_LEN as u32;
    let entry = |_| {
        let info = BlobInfo {
            blob_type: BlobType::Data,
            encoding: Encoding::Raw,
            raw_len: 1,
            stored_len: 1,
            id: BlobId::from_bytes([3; 32]),
        };
        let entry = PackEntry { offset, info };
        offset += info.record_len() as u32;
        entry
    };
    (0..count).map(entry).collect()
}

/// Different ids, none of which is [`OBJECT`].
fn ids(count: u128) -> impl Iterator<Item = ObjectId> {
    (0..count).map(|number| ObjectId::from_bytes(number.to_le_bytes()))
}

fn index_cases() {
    let index = |superseded, packs| {
        let index = Index::new(REPOSITORY, OBJECT, superseded, packs);
        index.unwrap().encode()
    };
    let packs = |count, blobs| {
        let pack = |id| IndexedPack::new(id, entries(blobs), CHUNK).unwrap();
        ids(count).map(pack).collect()
    };
    for (case, file) in [
        ("empty packs", index(vec![], packs(200_000, 0))),
        ("one blob per pack", index(vec![], packs(100_000, 1))),
        ("one large pack", index(vec![], packs(1, 200_000))),
        ("superseded ids", index(ids(500_000).collect(), vec![])),
    ] {
        valid(case, &file, parse_index);
    }
    // Pack count, then superseded count, then for a pack its id, length and blob count.
    let many_blobs = words(&[1, 0, 0, 0, 0, 0, 0x4000_0000, 0, 1 << 20, 0]);
    for (case, payload) in [
        ("pack count", words(&[u32::MAX, 0])),
        ("superseded count", words(&[0, u32::MAX])),
        ("blob count", many_blobs),
    ] {
        let file = sealed(FileKind::Index, OBJECT, &payload);
        hostile(case, &file, parse_index);
    }
    let tombstone = Tombstone::new(REPOSITORY, OBJECT, ids(500_000).collect()).unwrap();
    valid("tombstone", &tombstone.encode(), parse_tombstone);
    let file = sealed(FileKind::Tombstone, OBJECT, &words(&[u32::MAX, 0]));
    hostile("tombstone count", &file, parse_tombstone);
}

/// Of a partition behind the smallest possible partition table.
fn stream(len: u64) -> Stream {
    let region = 256 * MIB as u64;
    Stream {
        index: 0,
        partition_number: 1,
        type_guid: [5; 16],
        partition_guid: [0; 16],
        attributes: 0,
        first_lba: 3,
        len,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [0; 72],
        volume_serial: 0,
        map_ids: vec![BlobId::from_bytes([4; 32]); len.div_ceil(region) as usize],
    }
}

/// A disk with one partition, which has room for the omitted ranges.
fn one_partition(stream_len: u64, omitted: u64) -> ManifestContent {
    let range = |index| OmittedRange {
        offset: index * 4096,
        len: 4096,
        reason: OmitReason::PageFile,
    };
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 0,
            source: SourceKind::Disk,
            tool_version: String::new(),
            host: String::new(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: 512,
            physical_sector_size: 512,
            total_sectors: stream_len / 512 + 5,
            partition_style: PartitionStyle::Gpt,
            guid: [0; 16],
            partition_count: 1,
        },
        raw_extents: vec![],
        streams: vec![stream(stream_len)],
        omitted: vec![OmittedRanges {
            stream_index: 0,
            ranges: (0..omitted).map(range).collect(),
        }],
        statistics: None,
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

fn encoded(content: ManifestContent) -> Vec<u8> {
    let manifest = Manifest::new(REPOSITORY, OBJECT, content, CHUNK);
    manifest.unwrap().encode()
}

fn manifest(stream_len: u64, omitted: u64) -> Vec<u8> {
    encoded(one_partition(stream_len, omitted))
}

/// As many entries as a table of 1 MiB can hold.
const TABLE_ENTRIES: u32 = 8184;

/// A disk with 128 partitions of 4 KiB and tables of [`TABLE_ENTRIES`].
fn disk() -> ManifestContent {
    let mut content = one_partition(4096, 0);
    content.disk.total_sectors = 1 << 20;
    content.omitted.clear();
    let partition = |index| Stream {
        index,
        partition_number: index + 1,
        first_lba: 4096 + u64::from(index) * 8,
        ..stream(4096)
    };
    content.streams = (0..128).map(partition).collect();
    with_tables(&mut content, TABLE_ENTRIES);
    assert_eq!(content.raw_extents[0].bytes.len(), MIB);
    content
}

/// Replaces the tables by valid ones with the largest number of used entries.
fn with_full_tables(mut file: Vec<u8>, content: &ManifestContent) -> Vec<u8> {
    let entry = |index: u32| {
        let lba = 4096 + u64::from(index);
        Some(gpt_builder::Entry {
            type_guid: [5; 16],
            guid: [0; 16],
            first_lba: lba,
            last_lba: lba,
            attributes: 0,
            name: [0; 72],
        })
    };
    let entries = (0..TABLE_ENTRIES).map(entry).collect();
    let mut image = gpt_builder::GptImage::new(512, content.disk.total_sectors, entries);
    image.disk_guid = content.disk.guid;
    image.entry_count = TABLE_ENTRIES;
    for (extent, (_, full)) in content.raw_extents.iter().zip(image.extents()) {
        let old = &extent.bytes;
        let mut windows = file.windows(old.len());
        let start = windows.position(|window| window == old).unwrap();
        file[start..start + full.len()].copy_from_slice(&full);
    }
    file.truncate(file.len() - TRAILER_LEN);
    seal(&mut file);
    file
}

/// The entries are real, so that only the limit of their number keeps the list small.
fn failed_writers_case() {
    let count = (1 << 18) + 1;
    let mut writers = words(&[count, count]);
    for _ in 0..count {
        writers.extend(words(&[0, 0, 0, 0, 1, 0]));
    }
    let mut file = encoded(disk());
    file.truncate(file.len() - TRAILER_LEN);
    let spec = SectionSpec {
        tag: 7,
        critical: false,
        repeatable: false,
    };
    write_section(&mut file, &spec, &writers);
    seal(&mut file);
    hostile("failed writers", &file, parse_manifest);
}

fn partition_table_cases() {
    let content = disk();
    let file = encoded(content.clone());
    valid("partition tables of 1 MiB", &file, parse_manifest);

    let file = with_full_tables(file, &content);
    let case = "8184 partitions";
    let used = peak_of(case, bound(&file), || {
        let detail = "more than 128 partitions";
        assert_eq!(parse_manifest(&file), Err(FormatError::Corrupt { detail }));
    });
    println!("{case}: file {} bytes, peak {used}", file.len());
}

/// The start of a manifest up to a section that lies about its content.
fn hostile_manifest(tag: u16, body: &[u8]) -> Vec<u8> {
    let valid = manifest(512, 0);
    let mut file = valid[..HEADER_LEN].to_vec();
    let spec = SectionSpec {
        tag,
        critical: tag <= 4 || tag == 8,
        repeatable: false,
    };
    write_section(&mut file, &spec, body);
    seal(&mut file);
    file
}

fn manifest_cases() {
    valid("many maps", &manifest(64 << 40, 0), parse_manifest);
    // One more than a power of two, where a growing list has just doubled.
    let count = (1 << 18) + 1;
    let file = manifest(count * 4096, count);
    valid("many omitted ranges", &file, parse_manifest);

    let mut info = vec![0; 24];
    info[8] = 1;
    info[16..22].fill(0xff);
    let mut extent = words(&[0, 0, u32::MAX, 1]);
    extent.push(0);
    let mut stream_body = vec![0; 160];
    stream_body[65] = 2;
    stream_body[152..156].fill(0xff);
    let omitted = words(&[0, u32::MAX]);
    let unreadable = omitted.clone();
    for (case, tag, body) in [
        ("string lengths", 1, info),
        ("extent length", 3, extent),
        ("region count", 4, stream_body),
        ("omitted count", 5, omitted),
        ("unreadable count", 8, unreadable),
    ] {
        hostile(case, &hostile_manifest(tag, &body), parse_manifest);
    }

    // A section that claims to be longer than any file.
    let mut file = manifest(512, 0);
    file.truncate(file.len() - TRAILER_LEN);
    file[HEADER_LEN + 8..HEADER_LEN + 16].fill(0xff);
    seal(&mut file);
    hostile("section length", &file, parse_manifest);
}

/// The configuration is the other file made of sections.
fn config_case() {
    let mut file = Config::new(REPOSITORY, CHUNK, 0, 1).unwrap().encode();
    file.truncate(file.len() - TRAILER_LEN);
    let unknown = SectionSpec {
        tag: 9000,
        critical: false,
        repeatable: true,
    };
    for _ in 0..4000 {
        write_section(&mut file, &unknown, &[]);
    }
    seal(&mut file);
    peak_of("config sections", bound(&file), || {
        Config::parse(&file).unwrap()
    });
}

fn parse_pack(file: &[u8]) -> Result<Vec<PackEntry>, FormatError> {
    let header = file.first_chunk().expect("the file has a header");
    let footer = file.last_chunk().expect("the file has a footer");
    let file_len = u64::from_le_bytes(footer[16..24].try_into().unwrap());
    let outline = PackOutline::parse(header, footer, file_len)?;
    outline.entries(&file[HEADER_LEN..file.len() - FOOTER_LEN], CHUNK)
}

/// Header, directory and footer, which is what a reader loads of a pack.
fn pack_cases() {
    let header = FileHeader::new(REPOSITORY, OBJECT);
    let mut file = header.encode(FileKind::Pack).to_vec();
    file.extend_from_slice(&encode_tail(&header, &entries(200_000)));
    valid("pack directory", &file, parse_pack);

    let footer = file.len() - FOOTER_LEN;
    file[footer + 8..footer + 12].copy_from_slice(&u32::MAX.to_le_bytes());
    hostile("pack blob count", &file, parse_pack);
}

fn region_map_cases() {
    let chunk = ChunkSize::new(4 * MIB as u32).unwrap();
    let unit = AllocationUnit::new(512).unwrap();
    let shape = RegionShape::new(chunk, unit, 4096 * MIB as u64).unwrap();
    let map = RegionMap::new(&shape, vec![Chunk::Zero; 1024], vec![0xff; MIB]).unwrap();
    let bytes = map.encode();
    let parse = |bytes: &[u8]| RegionMap::parse(bytes, &shape);
    valid("region map", &bytes, parse);
    // Chunk count and bitmap length.
    for (case, at) in [("chunk count", 4), ("bitmap length", 12)] {
        let mut hostile_map = bytes[..16].to_vec();
        hostile_map[at..at + 4].fill(0xff);
        hostile(case, &hostile_map, parse);
    }
}

/// Decompression stays within the declared raw length, whatever the frame expands to.
fn decompression_cases() {
    let largest = ChunkSize::new(4 * MIB as u32).unwrap();
    let zeros = vec![0; 4 * MIB];
    let blob = Blob::new(BlobType::Data, &zeros, largest).unwrap();
    let mut record = Vec::new();
    blob.compress().write_to(&mut record);
    assert!(record.len() < 4096, "the frame is small");
    let decode = |record: &[u8]| BlobRecord::parse(record, largest)?.decode();

    let honest = peak_of("zstd", 4 * MIB + MIB / 16, || decode(&record).unwrap());
    assert!(honest >= 4 * MIB, "the output is not seen: {honest}");
    for (case, declared) in [
        ("small declared length", 64 << 10),
        ("above the limit", u32::MAX),
    ] {
        record[8..12].copy_from_slice(&declared.to_le_bytes());
        let allowed = if declared == u32::MAX { 0 } else { declared };
        peak_of(case, allowed as usize + MIB / 16, || {
            assert!(decode(&record).is_err(), "{case}: accepted");
        });
    }
}

/// The only test of this binary, because the counter covers the whole process.
#[test]
fn parsing_allocation_is_bounded() {
    index_cases();
    manifest_cases();
    failed_writers_case();
    partition_table_cases();
    config_case();
    pack_cases();
    region_map_cases();
    decompression_cases();
    maintenance::omitted_lists_case();
}
