use super::*;
use crate::gpt::MICROSOFT_RESERVED;

mod bytes;
mod gaps;
mod maps;
mod rules;

// `gpt` has its own copy of the builder in a private test module.
#[allow(
    clippy::duplicate_mod,
    reason = "the builder of `gpt::tests` is private"
)]
#[path = "../../tests/support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const CHUNK_SIZE: ChunkSize = ChunkSize::DEFAULT;
const MIB: u64 = 1 << 20;
const TIB: u64 = 1 << 40;

fn stream(index: u32, first_lba: u64, len: u64) -> Stream {
    Stream {
        index,
        partition_number: index + 1,
        type_guid: [0x31; 16],
        partition_guid: [0x32; 16],
        attributes: 0x33,
        first_lba,
        len,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Locked,
        encryption: Encryption::Unknown,
        file_system: FileSystem::Fat,
        name: [0x34; 72],
        volume_serial: 0x35,
        map_ids: vec![BlobId::from_bytes([0x36; 32]); len.div_ceil(256 * MIB) as usize],
    }
}

/// A 1 GiB disk with two adjacent streams of 1 MiB and 257 MiB, and every section but those for
/// failed writers and unreadable ranges, which have tests of their own in
/// `tests/manifest_writers.rs` and `tests/manifest_unreadable.rs`.
fn content() -> ManifestContent {
    let range = OmittedRange {
        offset: 4096,
        len: 8192,
        reason: OmitReason::SwapFile,
    };
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 0x0102,
            source: SourceKind::Disk,
            tool_version: "1".into(),
            host: "ho".into(),
            label: "lab".into(),
        },
        disk: Disk {
            logical_sector_size: 512,
            physical_sector_size: 4096,
            total_sectors: 2 * 1024 * 1024,
            partition_style: PartitionStyle::Gpt,
            guid: [0x21; 16],
            partition_count: 2,
        },
        raw_extents: vec![],
        streams: vec![stream(0, 2048, MIB), stream(1, 4096, 257 * MIB)],
        omitted: vec![OmittedRanges {
            stream_index: 1,
            ranges: vec![range],
        }],
        statistics: Some(Statistics {
            used: 1,
            new_raw: 2,
            new_stored: 3,
            duration_ms: 4,
        }),
        failed_writers: None,
        unreadable: vec![],
    };
    with_tables(&mut content, 0);
    content
}

/// Records the first stream without its content.
fn leave_out(content: &mut ManifestContent, type_guid: Guid, encryption: Encryption) {
    let stream = &mut content.streams[0];
    stream.type_guid = type_guid;
    stream.encryption = encryption;
    stream.content = StreamContent::NotStored;
    stream.consistency = Consistency::NotApplicable;
    stream.file_system = FileSystem::Unknown;
    stream.volume_serial = 0;
    stream.map_ids.clear();
    with_tables(content, 0);
}

fn leave_out_first(content: &mut ManifestContent) {
    leave_out(content, [0x31; 16], Encryption::Unknown);
}

fn new(content: ManifestContent) -> Result<Manifest, FormatError> {
    Manifest::new(REPOSITORY, BACKUP, content, CHUNK_SIZE)
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    Manifest::parse(file, REPOSITORY, BACKUP, CHUNK_SIZE)
}

fn assert_corrupt(name: &str, result: Result<Manifest, FormatError>) {
    assert!(
        matches!(result, Err(FormatError::Corrupt { .. })),
        "{name}: {result:?}"
    );
}

#[test]
fn region_shapes_follow_the_stream_length() {
    let stream = stream(0, 0, 257 * MIB);
    let shape = |len| RegionShape::new(CHUNK_SIZE, stream.allocation_unit, len).unwrap();
    assert_eq!(stream.region_shape(0, CHUNK_SIZE), Some(shape(256 * MIB)));
    assert_eq!(stream.region_shape(1, CHUNK_SIZE), Some(shape(MIB)));
    assert_eq!(stream.region_shape(2, CHUNK_SIZE), None);
    assert_eq!(stream.region_shape(usize::MAX, CHUNK_SIZE), None);
}

#[test]
fn only_a_stream_of_all_sectors_needs_every_unit_used() {
    let mut stream = stream(0, 0, MIB);
    let any = RegionShape::new(CHUNK_SIZE, stream.allocation_unit, MIB).unwrap();
    assert_eq!(stream.region_shape(0, CHUNK_SIZE), Some(any));
    stream.content = StreamContent::AllSectors;
    let all_used = Some(any.with_all_units_used());
    assert_eq!(stream.region_shape(0, CHUNK_SIZE), all_used);
}
