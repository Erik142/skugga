//! The manifest section for the parts of a source that could not be read (format-freeze FR-15,
//! BR-06).

use skugga_format::FormatError;
use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use skugga_format::manifest::{
    BackupInfo, Consistency, Disk, Encryption, ExtentRole, FileSystem, Manifest, ManifestContent,
    PartitionStyle, RawExtent, SourceKind, Statistics, Stream, StreamContent, UnreadableRange,
    UnreadableRanges,
};
use skugga_format::region_map::AllocationUnit;
use skugga_format::section::{SectionSpec, write_section};

#[path = "support/gpt_builder.rs"]
mod gpt_builder;

gpt_builder::define_with_tables!();

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const BACKUP: ObjectId = ObjectId::from_bytes([0x22; 16]);
const SECTOR: u64 = 4096;
const STREAM_LEN: u64 = 16 * SECTOR;
const TAG: u16 = 8;
/// The indexes of two stored streams and of one without content. They differ from the positions.
const STREAMS: [u32; 3] = [2, 5, 7];

fn stream(position: u32, index: u32) -> Stream {
    let is_stored = position < 2;
    let stored = Stream {
        index,
        partition_number: position + 1,
        type_guid: [3; 16],
        partition_guid: [position as u8 + 1; 16],
        attributes: 0,
        first_lba: 64 + u64::from(position) * 16,
        len: STREAM_LEN,
        allocation_unit: AllocationUnit::new(4096).unwrap(),
        content: StreamContent::UsedUnits,
        consistency: Consistency::Vss,
        encryption: Encryption::None,
        file_system: FileSystem::Ntfs,
        name: [0; 72],
        volume_serial: 0,
        map_ids: vec![BlobId::from_bytes([4; 32])],
    };
    if is_stored {
        return stored;
    }
    Stream {
        content: StreamContent::NotStored,
        consistency: Consistency::NotApplicable,
        encryption: Encryption::Unknown,
        file_system: FileSystem::Unknown,
        map_ids: vec![],
        ..stored
    }
}

/// A disk with sectors of 4 KiB and the streams [`STREAMS`].
fn content(unreadable: Vec<UnreadableRanges>) -> ManifestContent {
    let mut content = ManifestContent {
        info: BackupInfo {
            created: 0,
            source: SourceKind::Disk,
            tool_version: String::new(),
            host: String::new(),
            label: String::new(),
        },
        disk: Disk {
            logical_sector_size: SECTOR as u32,
            // Larger, so that a check against the wrong one is noticed.
            physical_sector_size: 2 * SECTOR as u32,
            total_sectors: 256,
            partition_style: PartitionStyle::Gpt,
            guid: [5; 16],
            partition_count: 3,
        },
        raw_extents: vec![],
        streams: (0..).zip(STREAMS).map(|(at, id)| stream(at, id)).collect(),
        omitted: vec![],
        statistics: Some(Statistics {
            used: 1,
            new_raw: 2,
            new_stored: 3,
            duration_ms: 4,
        }),
        failed_writers: None,
        unreadable,
    };
    with_tables(&mut content, 0);
    content
}

/// `ranges` are offsets and lengths.
fn unreadable(stream_index: u32, ranges: &[(u64, u64)]) -> UnreadableRanges {
    let ranges = ranges.iter();
    UnreadableRanges {
        stream_index,
        ranges: ranges
            .map(|&(offset, len)| UnreadableRange { offset, len })
            .collect(),
    }
}

fn build(unreadable: Vec<UnreadableRanges>) -> Result<Manifest, FormatError> {
    let chunk_size = ChunkSize::new(64 << 10).unwrap();
    Manifest::new(REPOSITORY, BACKUP, content(unreadable), chunk_size)
}

fn parse(file: &[u8]) -> Result<Manifest, FormatError> {
    let chunk_size = ChunkSize::new(64 << 10).unwrap();
    Manifest::parse(file, REPOSITORY, BACKUP, chunk_size)
}

/// The file with these sections at its end, whatever they hold.
fn with_sections(critical: bool, bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut file = build(vec![]).unwrap().encode();
    file.truncate(file.len() - TRAILER_LEN);
    let spec = SectionSpec {
        tag: TAG,
        critical,
        repeatable: true,
    };
    for body in bodies {
        write_section(&mut file, &spec, body);
    }
    seal(&mut file);
    file
}

/// The layout as format.md has it, written without the encoder.
fn body(unreadable: &UnreadableRanges) -> Vec<u8> {
    let mut body = unreadable.stream_index.to_le_bytes().to_vec();
    body.extend((unreadable.ranges.len() as u32).to_le_bytes());
    for range in &unreadable.ranges {
        body.extend(range.offset.to_le_bytes());
        body.extend(range.len.to_le_bytes());
    }
    body
}

#[test]
fn unreadable_ranges_round_trip_in_manifest() {
    let to_the_end = (STREAM_LEN - 2 * SECTOR, 2 * SECTOR);
    let with_smallest_gap = [(0, SECTOR), (2 * SECTOR, SECTOR)];
    for (name, unreadable, total) in [
        ("none", vec![], 0),
        ("one sector", vec![unreadable(2, &[(SECTOR, SECTOR)])], 4096),
        ("to the end", vec![unreadable(5, &[to_the_end])], 8192),
        ("everything", vec![unreadable(2, &[(0, STREAM_LEN)])], 65536),
        (
            "two streams",
            vec![
                unreadable(2, &with_smallest_gap),
                unreadable(5, &[to_the_end]),
            ],
            16384,
        ),
    ] {
        let manifest = build(unreadable.clone()).unwrap();
        let file = manifest.encode();
        let bodies: Vec<_> = unreadable.iter().map(body).collect();
        assert_eq!(file, with_sections(true, &bodies), "{name}");
        let parsed = parse(&file).unwrap();
        assert_eq!(parsed.content().unreadable, unreadable, "{name}");
        assert_eq!(parsed, manifest, "{name}");
        let lens = unreadable.iter().map(UnreadableRanges::total_len);
        assert_eq!(lens.sum::<u64>(), total, "{name}");
    }

    // The section of stream 5 with one range of 0x2000 bytes at 0xe000, between the statistics
    // and the trailer.
    #[rustfmt::skip]
    let example = [
        8, 0, 1, 0, 0, 0, 0, 0, 24, 0, 0, 0, 0, 0, 0, 0,
        5, 0, 0, 0, 1, 0, 0, 0, 0, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0,
    ];
    let file = build(vec![unreadable(5, &[to_the_end])]).unwrap().encode();
    let end = file.len() - TRAILER_LEN;
    assert_eq!(file[end - example.len()..end], example);
    let without = build(vec![]).unwrap().encode();
    assert_eq!(without.len(), file.len() - example.len());
}

/// Ranges that break one rule each, and the error of that rule.
fn invalid_ranges() -> Vec<(Vec<UnreadableRanges>, &'static str)> {
    let one = |ranges: &[(u64, u64)]| vec![unreadable(2, ranges)];
    let sector = (0, SECTOR);
    let order = "unreadable ranges overlap, touch or are not in ascending order";
    let sectors = "unreadable range does not consist of whole sectors";
    let outside = "unreadable range is outside its stream";
    let repeated = "unreadable ranges are repeated or not in ascending order";
    vec![
        (
            vec![unreadable(3, &[sector])],
            "unreadable ranges belong to no stream",
        ),
        (
            vec![unreadable(7, &[sector])],
            "unreadable ranges belong to a stream that is not stored",
        ),
        (
            vec![unreadable(2, &[sector]), unreadable(2, &[sector])],
            repeated,
        ),
        (
            vec![unreadable(5, &[sector]), unreadable(2, &[sector])],
            repeated,
        ),
        (one(&[]), "list of unreadable ranges is empty"),
        (one(&[(SECTOR, 0)]), "unreadable range is empty"),
        (one(&[(512, SECTOR)]), sectors),
        (one(&[(0, SECTOR + 512)]), sectors),
        (one(&[(STREAM_LEN - SECTOR, 2 * SECTOR)]), outside),
        (one(&[(STREAM_LEN, SECTOR)]), outside),
        (one(&[(u64::MAX - SECTOR + 1, SECTOR)]), outside),
        (one(&[(SECTOR, SECTOR), sector]), order),
        (one(&[sector, sector]), order),
        (one(&[(0, 2 * SECTOR), (SECTOR, 2 * SECTOR)]), order),
        (one(&[sector, (SECTOR, SECTOR)]), order),
    ]
}

#[test]
fn rejects_invalid_unreadable_ranges() {
    for (unreadable, detail) in invalid_ranges() {
        let bodies: Vec<_> = unreadable.iter().map(body).collect();
        let parsed = parse(&with_sections(true, &bodies));
        assert_eq!(
            parsed,
            Err(FormatError::Corrupt { detail }),
            "{unreadable:?}"
        );
        let built = build(unreadable.clone());
        let expected = Err(FormatError::InvalidArgument { detail });
        assert_eq!(built, expected, "{unreadable:?}");
    }
}

/// What typed content cannot express.
#[test]
fn rejects_malformed_unreadable_sections() {
    let valid = body(&unreadable(2, &[(0, SECTOR)]));
    assert!(parse(&with_sections(true, std::slice::from_ref(&valid))).is_ok());

    let mut more_than_there_are = valid.clone();
    more_than_there_are[4] = 2;
    let mut fewer = body(&unreadable(2, &[(0, SECTOR), (2 * SECTOR, SECTOR)]));
    fewer[4] = 1;
    let mut longer = valid.clone();
    longer.extend([0; 8]);
    let mut first = build(vec![]).unwrap().encode();
    first.truncate(first.len() - TRAILER_LEN);
    let mut section = with_sections(true, std::slice::from_ref(&valid)).split_off(first.len());
    section.truncate(section.len() - TRAILER_LEN);
    first.splice(HEADER_LEN..HEADER_LEN, section);
    seal(&mut first);

    for (name, file) in [
        (
            "count too high",
            with_sections(true, &[more_than_there_are]),
        ),
        ("count too low", with_sections(true, &[fewer])),
        ("longer body", with_sections(true, &[longer])),
        ("empty body", with_sections(true, &[vec![]])),
        ("not critical", with_sections(false, &[valid])),
        ("before the other sections", first),
    ] {
        let parsed = parse(&file);
        let is_corrupt = matches!(parsed, Err(FormatError::Corrupt { .. }));
        assert!(is_corrupt, "{name}: {parsed:?}");
    }
}
